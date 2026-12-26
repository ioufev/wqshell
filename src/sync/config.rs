use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use wqshell_hosts::SecretStore;
use zeroize::Zeroizing;

use super::Location;
use rusqlite::{Connection, OptionalExtension, params};

const SYNC_PASSWORD_KEY: &str = "sync/encryption-password";

#[derive(Serialize, Deserialize)]
pub struct Saved {
    pub location: Location,
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    password: String,
    token: String,
}

impl Drop for Credentials {
    fn drop(&mut self) {
        use zeroize::Zeroize;
        self.password.zeroize();
        self.token.zeroize();
    }
}

pub fn root() -> Option<PathBuf> {
    dirs::data_dir().map(|dir| dir.join("wqshell").join("sync"))
}

fn database(root: &Path) -> Result<Connection> {
    fs::create_dir_all(root)?;
    let mut db = Connection::open(root.join("profiles.sqlite3"))?;
    if db.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))? == 0 {
        let tx = db.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        if tx.pragma_query_value(None, "user_version", |row| row.get::<_, i32>(0))? == 0 {
            tx.execute_batch(
                "CREATE TABLE sync_profiles (
                id TEXT PRIMARY KEY, location TEXT NOT NULL, active INTEGER NOT NULL DEFAULT 0,
                last_success INTEGER, legacy_history INTEGER NOT NULL DEFAULT 0
            );
            CREATE UNIQUE INDEX one_active ON sync_profiles(active) WHERE active=1;
            PRAGMA user_version=1;",
            )?;
            let old = root.join("location.json");
            if old.try_exists()? {
                let data: serde_json::Value = serde_json::from_slice(&fs::read(&old)?)?;
                if data["location"].get("Folder").is_none() {
                    let saved: Saved = serde_json::from_value(data)?;
                    let time = fs::read_to_string(root.join("last-success"))
                        .ok()
                        .and_then(|s| s.trim().parse::<i64>().ok());
                    tx.execute(
                        "INSERT INTO sync_profiles VALUES (?1,?2,1,?3,1)",
                        params![
                            key(&saved.location)?,
                            serde_json::to_string(&saved.location)?,
                            time
                        ],
                    )?;
                    tx.commit()?;
                    let _ = fs::remove_file(old);
                    let _ = fs::remove_file(root.join("last-success"));
                    return Ok(db);
                }
            }
        }
        tx.commit()?;
    }
    Ok(db)
}

pub fn load(root: &Path) -> Result<Option<Saved>> {
    let json: Option<String> = database(root)?
        .query_row(
            "SELECT location FROM sync_profiles WHERE active=1",
            [],
            |r| r.get(0),
        )
        .optional()?;
    json.map(|s| {
        Ok(Saved {
            location: serde_json::from_str(&s)?,
        })
    })
    .transpose()
}

pub fn profiles(root: &Path) -> Result<Vec<Location>> {
    let db = database(root)?;
    let mut query =
        db.prepare("SELECT location FROM sync_profiles ORDER BY active DESC,last_success DESC,id")?;
    query
        .query_map([], |row| row.get::<_, String>(0))?
        .map(|s| Ok(serde_json::from_str(&s?)?))
        .collect()
}

pub fn activate(root: &Path, location: Option<&Location>) -> Result<()> {
    let _lock = super::sync_lock(root)?;
    let mut db = database(root)?;
    let tx = db.transaction()?;
    tx.execute("UPDATE sync_profiles SET active=0 WHERE active=1", [])?;
    if let Some(location) = location {
        ensure!(
            tx.execute(
                "UPDATE sync_profiles SET active=1 WHERE id=?1",
                [key(location)?]
            )? == 1,
            "Sync profile not found"
        );
    }
    tx.commit()?;
    Ok(())
}

pub fn forget(root: &Path, vault: &dyn SecretStore, location: &Location) -> Result<()> {
    let _lock = super::sync_lock(root)?;
    let mut db = database(root)?;
    let tx = db.transaction()?;
    let id = key(location)?;
    ensure!(
        tx.execute("DELETE FROM sync_profiles WHERE id=?1", [&id])? == 1,
        "Sync profile not found"
    );
    vault.delete(&id)?;
    tx.commit()?;
    Ok(())
}

pub fn history_path(root: &Path, location: &Location) -> Result<PathBuf> {
    let id = key(location)?;
    let legacy: bool = database(root)?.query_row(
        "SELECT EXISTS(SELECT 1 FROM sync_profiles WHERE id=?1 AND legacy_history=1)",
        [&id],
        |r| r.get(0),
    )?;
    Ok(if legacy {
        root.join("history.git")
    } else {
        root.join(format!("history-{}.git", id.trim_start_matches("sync/")))
    })
}

pub(super) fn key(location: &Location) -> Result<String> {
    use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
    Ok(format!(
        "sync/{}",
        URL_SAFE_NO_PAD.encode(Sha256::digest(serde_json::to_vec(location)?))
    ))
}

fn credentials(vault: &dyn SecretStore, location: &Location) -> Result<Option<Credentials>> {
    let json = vault.get(&key(location)?)?.map(Zeroizing::new);
    json.map(|json| serde_json::from_str(&json).map_err(Into::into))
        .transpose()
}

pub fn password(
    vault: &dyn SecretStore,
    legacy: Option<&Location>,
) -> Result<Option<Zeroizing<String>>> {
    if let Some(password) = vault.get(SYNC_PASSWORD_KEY)? {
        return Ok(Some(Zeroizing::new(password)));
    }
    Ok(
        match legacy
            .map(|location| credentials(vault, location))
            .transpose()?
            .flatten()
        {
            Some(mut credentials) if !credentials.password.is_empty() => {
                Some(Zeroizing::new(std::mem::take(&mut credentials.password)))
            }
            _ => None,
        },
    )
}

pub fn save_password(vault: &dyn SecretStore, value: &str) -> Result<()> {
    ensure!(
        value.chars().count() >= 12,
        "sync password must contain at least 12 characters"
    );
    match password(vault, None)? {
        Some(saved) => ensure!(
            saved.as_str() == value,
            "a sync password is already configured"
        ),
        None => vault.set(SYNC_PASSWORD_KEY, value)?,
    }
    Ok(())
}

pub fn clear_unconnected_password(root: &Path, vault: &dyn SecretStore) -> Result<()> {
    ensure!(
        profiles(root)?.is_empty(),
        "a sync location is already configured"
    );
    vault.delete(SYNC_PASSWORD_KEY)
}

pub fn token(vault: &dyn SecretStore, location: &Location) -> Result<Option<Zeroizing<String>>> {
    Ok(credentials(vault, location)?
        .map(|mut credentials| Zeroizing::new(std::mem::take(&mut credentials.token))))
}

pub fn secrets(
    vault: &dyn SecretStore,
    location: &Location,
) -> Result<(Zeroizing<String>, Zeroizing<String>)> {
    Ok((
        password(vault, Some(location))?.context("sync password is unavailable")?,
        token(vault, location)?.context("sync credentials are unavailable")?,
    ))
}

pub fn last_success(root: &Path) -> Option<chrono::DateTime<chrono::Local>> {
    let time: i64 = database(root)
        .ok()?
        .query_row(
            "SELECT last_success FROM sync_profiles WHERE active=1",
            [],
            |r| r.get(0),
        )
        .ok()?;
    chrono::DateTime::from_timestamp(time, 0).map(|time| time.with_timezone(&chrono::Local))
}

pub fn save(
    root: &Path,
    vault: &dyn SecretStore,
    settings: &Saved,
    password: &str,
    token: &str,
) -> Result<()> {
    save_credentials(vault, &settings.location, password, token)?;
    let mut db = database(root)?;
    let tx = db.transaction()?;
    tx.execute("UPDATE sync_profiles SET active=0 WHERE active=1", [])?;
    tx.execute(
        "INSERT INTO sync_profiles(id,location,active,last_success) VALUES(?1,?2,1,?3)
        ON CONFLICT(id) DO UPDATE SET active=1,last_success=excluded.last_success",
        params![
            key(&settings.location)?,
            serde_json::to_string(&settings.location)?,
            chrono::Utc::now().timestamp()
        ],
    )?;
    tx.commit()?;
    Ok(())
}

pub fn save_credentials(
    vault: &dyn SecretStore,
    location: &Location,
    password: &str,
    token: &str,
) -> Result<()> {
    save_password(vault, password)?;
    let json = Zeroizing::new(serde_json::to_string(&Credentials {
        password: String::new(),
        token: token.to_owned(),
    })?);
    vault.set(&key(location)?, &json)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use wqshell_hosts::MemorySecretStore;

    #[test]
    fn switching_disconnect_and_forget_keep_profiles_independent() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let vault = MemorySecretStore::default();
        let password = "test shared password";
        let gist = Location::Gist("abc".into());
        let dav = Location::WebDav {
            address: "https://dav.jianguoyun.com/dav/wqshell/".into(),
            username: "example".into(),
        };
        for (location, token) in [(gist.clone(), "token-A"), (dav.clone(), "password-B")] {
            save(root, &vault, &Saved { location }, password, token).unwrap();
        }
        database(root)
            .unwrap()
            .execute(
                "UPDATE sync_profiles SET last_success=123 WHERE id=?1",
                [key(&gist).unwrap()],
            )
            .unwrap();
        assert_eq!(profiles(root).unwrap(), [dav.clone(), gist.clone()]);
        assert_ne!(
            history_path(root, &gist).unwrap(),
            history_path(root, &dav).unwrap()
        );
        activate(root, Some(&gist)).unwrap();
        assert_eq!(last_success(root).unwrap().timestamp(), 123);
        assert_eq!(secrets(&vault, &gist).unwrap().1.as_str(), "token-A");
        assert!(activate(root, Some(&Location::GoogleDrive)).is_err());
        assert_eq!(load(root).unwrap().unwrap().location, gist);
        activate(root, None).unwrap();
        assert!(load(root).unwrap().is_none());
        assert!(clear_unconnected_password(root, &vault).is_err());
        activate(root, Some(&dav)).unwrap();
        assert_ne!(last_success(root).unwrap().timestamp(), 123);
        forget(root, &vault, &gist).unwrap();
        assert!(token(&vault, &gist).unwrap().is_none());
        assert_eq!(secrets(&vault, &dav).unwrap().1.as_str(), "password-B");
        assert_eq!(load(root).unwrap().unwrap().location, dav);
        forget(root, &vault, &dav).unwrap();
        assert!(profiles(root).unwrap().is_empty());
        assert!(load(root).unwrap().is_none());
        assert!(super::password(&vault, None).unwrap().is_some());
    }

    #[test]
    fn old_automatic_setting_is_ignored_and_not_written_again() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("location.json");
        fs::write(&file, br#"{"location":"GoogleDrive","automatic":true}"#).unwrap();
        let saved = load(root.path()).unwrap().unwrap();
        assert_eq!(saved.location, Location::GoogleDrive);

        assert!(!file.exists());
        assert_eq!(profiles(root.path()).unwrap(), [Location::GoogleDrive]);
        assert_eq!(
            history_path(root.path(), &saved.location).unwrap(),
            root.path().join("history.git")
        );
    }

    #[test]
    fn old_folder_settings_are_disconnected_without_touching_files() {
        let root = tempfile::tempdir().unwrap();
        let path = root.path().join("location.json");
        let old = br#"{"location":{"Folder":"/old/sync"},"automatic":true}"#;
        fs::write(&path, old).unwrap();

        assert!(load(root.path()).unwrap().is_none());
        assert_eq!(fs::read(path).unwrap(), old);
    }

    #[test]
    fn sync_password_migrates_from_legacy_credentials_and_is_shared_by_providers() {
        let vault = MemorySecretStore::default();
        let old = Location::Gist("1234".into());
        let new = Location::GoogleDrive;
        vault
            .set(
                &key(&old).unwrap(),
                r#"{"password":"legacy password","token":"gist token"}"#,
            )
            .unwrap();
        let (password, token) = secrets(&vault, &old).unwrap();
        assert_eq!(password.as_str(), "legacy password");
        assert_eq!(token.as_str(), "gist token");
        save_credentials(&vault, &old, &password, &token).unwrap();
        save_credentials(&vault, &new, &password, "drive token").unwrap();
        let (password, token) = secrets(&vault, &new).unwrap();
        assert_eq!(password.as_str(), "legacy password");
        assert_eq!(token.as_str(), "drive token");
        assert!(
            !vault
                .get(&key(&new).unwrap())
                .unwrap()
                .unwrap()
                .contains("legacy password")
        );
        assert!(save_password(&vault, "different password").is_err());
    }
}
