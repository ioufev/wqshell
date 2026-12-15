use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result, ensure};
use wqshell_hosts::SecretStore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::Location;

const SYNC_PASSWORD_KEY: &str = "sync/encryption-password";

#[derive(Serialize, Deserialize)]
pub struct Saved {
    pub location: Location,
    pub automatic: bool,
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

pub fn load(root: &Path) -> Result<Option<Saved>> {
    match fs::read(root.join("location.json")) {
        Ok(json) => {
            let data: serde_json::Value = serde_json::from_slice(&json)?;
            if data.get("location").and_then(serde_json::Value::as_str) == Some("OneDrive") {
                return Ok(None);
            }
            Ok(Some(serde_json::from_value(data)?))
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

fn key(location: &Location) -> Result<String> {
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
        load(root)?.is_none(),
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
    let time = fs::read_to_string(root.join("last-success"))
        .ok()?
        .parse()
        .ok()?;
    chrono::DateTime::from_timestamp(time, 0).map(|time| time.with_timezone(&chrono::Local))
}

pub fn record_success(root: &Path) -> Result<()> {
    use std::io::Write as _;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    write!(file, "{}", chrono::Utc::now().timestamp())?;
    file.persist(root.join("last-success"))?;
    Ok(())
}

pub fn set_automatic(root: &Path, automatic: bool) -> Result<()> {
    let mut settings = load(root)?.context("no configured sync location")?;
    settings.automatic = automatic;
    save_location(root, &settings)
}

fn save_location(root: &Path, settings: &Saved) -> Result<()> {
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(file.as_file_mut(), settings)?;
    file.as_file().sync_all()?;
    file.persist(root.join("location.json"))?;
    Ok(())
}

pub fn save(
    root: &Path,
    vault: &dyn SecretStore,
    settings: &Saved,
    password: &str,
    token: &str,
) -> Result<()> {
    save_credentials(vault, &settings.location, password, token)?;
    save_location(root, settings)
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
    fn retired_storage_is_disconnected_without_changing_local_settings() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("location.json");
        let old = br#"{"location":"OneDrive","automatic":true}"#;
        fs::write(&path, old).unwrap();

        assert!(load(directory.path()).unwrap().is_none());
        assert_eq!(fs::read(&path).unwrap(), old);

        save_location(directory.path(), &Saved {
            location: Location::GoogleDrive,
            automatic: false,
        }).unwrap();
        let saved = load(directory.path()).unwrap().unwrap();
        assert_eq!(saved.location, Location::GoogleDrive);
        assert!(!saved.automatic);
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
