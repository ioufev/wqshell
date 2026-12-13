use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::Write as _;
use std::path::Path;
use std::sync::Mutex;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt as _, PermissionsExt};

use aes_gcm::{
    Aes256Gcm, KeyInit as _, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Context as _, Result, bail, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use rusqlite::{Connection, OptionalExtension, params};
use zeroize::Zeroizing;

pub trait SecretStore: Send + Sync {
    fn set(&self, key: &str, secret: &str) -> Result<()>;
    fn get(&self, key: &str) -> Result<Option<String>>;
    fn delete(&self, key: &str) -> Result<()>;
}

pub fn host_password_key(host_id: &str) -> String {
    format!("host/{host_id}/password")
}

pub fn host_key_passphrase_key(host_id: &str) -> String {
    format!("host/{host_id}/key-passphrase")
}

pub fn credential_password_key(credential_id: &str) -> String {
    format!("credential/{credential_id}/password")
}

pub fn credential_passphrase_key(credential_id: &str) -> String {
    format!("credential/{credential_id}/key-passphrase")
}

pub fn key_passphrase_key(key_path: &str) -> String {
    format!("passphrase:{}", key_path.trim())
}

pub fn saved_key_passphrase(
    secrets: &dyn SecretStore,
    key_path: &str,
    legacy_key: Option<&str>,
) -> Result<Option<String>> {
    if key_path.trim().is_empty() {
        return Ok(None);
    }
    if let Some(passphrase) = secrets.get(&key_passphrase_key(key_path))? {
        return Ok(Some(passphrase));
    }
    match legacy_key {
        Some(key) => secrets.get(key),
        None => Ok(None),
    }
}

const KEY_FILE_HEADER: &str = "WQSHELL-VAULT-KEY-1\n";
const KEY_SIZE: usize = 32;
const SALT_SIZE: usize = 16;
const NONCE_SIZE: usize = 12;
const VAULT_VERSION: i64 = 1;

struct VaultKey(Zeroizing<[u8; KEY_SIZE]>);

pub struct EncryptedSecretStore {
    connection: Mutex<Connection>,
    key: VaultKey,
}

impl EncryptedSecretStore {
    pub fn open(key_path: &Path, vault_path: &Path) -> Result<Self> {
        if !key_path.exists() && vault_path.exists() {
            bail!(
                "the secret vault exists but its key file is missing: {}",
                key_path.display()
            );
        }
        let raw_key = load_or_create_key(key_path)?;
        if let Some(parent) = vault_path.parent() {
            fs::create_dir_all(parent)
                .with_context(|| format!("creating vault directory {}", parent.display()))?;
        }
        let mut connection = Connection::open(vault_path)
            .with_context(|| format!("opening secret vault {}", vault_path.display()))?;
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        restrict_permissions(vault_path)?;
        let salt = initialize_vault(&mut connection)?;
        let key = derive_key(&raw_key, &salt)?;
        Ok(Self {
            connection: Mutex::new(connection),
            key: VaultKey(key),
        })
    }

    fn cipher(&self) -> Aes256Gcm {
        Aes256Gcm::new((&*self.key.0).into())
    }

    fn connection(&self) -> Result<std::sync::MutexGuard<'_, Connection>> {
        self.connection
            .lock()
            .map_err(|_| anyhow::anyhow!("the secret vault lock is poisoned"))
    }
}

impl SecretStore for EncryptedSecretStore {
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        let mut nonce_bytes = [0u8; NONCE_SIZE];
        getrandom::getrandom(&mut nonce_bytes)
            .map_err(|err| anyhow::anyhow!("generating a secret vault nonce: {err}"))?;
        let ciphertext = self
            .cipher()
            .encrypt(
                &Nonce::from(nonce_bytes),
                Payload {
                    msg: secret.as_bytes(),
                    aad: key.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("encrypting secret {key}"))?;
        self.connection()?.execute(
            "INSERT INTO secrets (secret_key, nonce, ciphertext) VALUES (?1, ?2, ?3)
             ON CONFLICT(secret_key) DO UPDATE SET nonce = excluded.nonce, ciphertext = excluded.ciphertext",
            params![key, nonce_bytes.as_slice(), ciphertext.as_slice()],
        )?;
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        let connection = self.connection()?;
        let row = connection
            .query_row(
                "SELECT nonce, ciphertext FROM secrets WHERE secret_key = ?1",
                [key],
                |row| Ok((row.get::<_, Vec<u8>>(0)?, row.get::<_, Vec<u8>>(1)?)),
            )
            .optional()?;
        let Some((nonce, ciphertext)) = row else {
            return Ok(None);
        };
        ensure!(nonce.len() == NONCE_SIZE, "invalid nonce for secret {key}");
        let nonce_array: [u8; NONCE_SIZE] = nonce.try_into().expect("validated nonce length");
        let plaintext = self
            .cipher()
            .decrypt(
                &Nonce::from(nonce_array),
                Payload {
                    msg: &ciphertext,
                    aad: key.as_bytes(),
                },
            )
            .map_err(|_| anyhow::anyhow!("secret vault authentication failed for {key}"))?;
        Ok(Some(
            String::from_utf8(plaintext).with_context(|| format!("decoding secret {key}"))?,
        ))
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.connection()?
            .execute("DELETE FROM secrets WHERE secret_key = ?1", [key])?;
        Ok(())
    }
}

fn initialize_vault(connection: &mut Connection) -> Result<Zeroizing<[u8; SALT_SIZE]>> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    ensure!(
        version <= VAULT_VERSION,
        "unsupported secret vault version {version}"
    );
    if version == 0 {
        let mut salt = Zeroizing::new([0u8; SALT_SIZE]);
        getrandom::getrandom(&mut *salt)
            .map_err(|err| anyhow::anyhow!("generating the secret vault salt: {err}"))?;
        let transaction = connection.transaction()?;
        transaction.execute_batch(
            "CREATE TABLE metadata (
                 id INTEGER PRIMARY KEY CHECK (id = 1),
                 salt BLOB NOT NULL
             );
             CREATE TABLE secrets (
                 secret_key TEXT PRIMARY KEY,
                 nonce BLOB NOT NULL,
                 ciphertext BLOB NOT NULL
             );",
        )?;
        transaction.execute(
            "INSERT INTO metadata (id, salt) VALUES (1, ?1)",
            [salt.as_slice()],
        )?;
        transaction.execute("PRAGMA user_version = 1", [])?;
        transaction.commit()?;
        return Ok(salt);
    }
    let salt = connection.query_row("SELECT salt FROM metadata WHERE id = 1", [], |row| {
        row.get::<_, Vec<u8>>(0)
    })?;
    ensure!(salt.len() == SALT_SIZE, "invalid secret vault salt");
    Ok(Zeroizing::new(
        salt.try_into().expect("validated salt length"),
    ))
}

fn derive_key(
    raw_key: &[u8; KEY_SIZE],
    salt: &[u8; SALT_SIZE],
) -> Result<Zeroizing<[u8; KEY_SIZE]>> {
    let mut key = Zeroizing::new([0u8; KEY_SIZE]);
    let params = Params::new(19_456, 2, 1, Some(KEY_SIZE)).context("invalid Argon2 parameters")?;
    Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
        .hash_password_into(raw_key, salt, &mut *key)
        .map_err(|_| anyhow::anyhow!("deriving the secret vault key"))?;
    Ok(key)
}

fn load_or_create_key(path: &Path) -> Result<Zeroizing<[u8; KEY_SIZE]>> {
    if path.exists() {
        restrict_permissions(path)?;
        return read_key(path);
    }
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("creating key directory {}", parent.display()))?;
    }
    let mut raw_key = Zeroizing::new([0u8; KEY_SIZE]);
    getrandom::getrandom(&mut *raw_key)
        .map_err(|err| anyhow::anyhow!("generating the secret vault key: {err}"))?;
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = match options.open(path) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => return read_key(path),
        Err(err) => {
            return Err(err).with_context(|| format!("creating key file {}", path.display()));
        }
    };
    let result = (|| -> Result<()> {
        file.write_all(KEY_FILE_HEADER.as_bytes())?;
        let encoded_key = Zeroizing::new(encode_hex(&*raw_key));
        file.write_all(encoded_key.as_bytes())?;
        file.write_all(b"\n")?;
        file.sync_all()?;
        restrict_permissions(path)
    })();
    if result.is_err() {
        let _ = fs::remove_file(path);
    }
    result?;
    Ok(raw_key)
}

fn read_key(path: &Path) -> Result<Zeroizing<[u8; KEY_SIZE]>> {
    let len = fs::metadata(path)?.len();
    ensure!(len <= 1024, "invalid key file size");
    let contents = Zeroizing::new(
        fs::read_to_string(path).with_context(|| format!("reading key file {}", path.display()))?,
    );
    let encoded = (*contents)
        .strip_prefix(KEY_FILE_HEADER)
        .context("unsupported key file format")?
        .trim();
    ensure!(encoded.len() == KEY_SIZE * 2, "invalid key file key length");
    let mut key = Zeroizing::new([0u8; KEY_SIZE]);
    decode_hex(encoded, &mut *key)?;
    Ok(key)
}

fn encode_hex(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        output.push(HEX[(byte >> 4) as usize] as char);
        output.push(HEX[(byte & 0x0f) as usize] as char);
    }
    output
}

fn decode_hex(encoded: &str, output: &mut [u8]) -> Result<()> {
    fn nibble(byte: u8) -> Result<u8> {
        match byte {
            b'0'..=b'9' => Ok(byte - b'0'),
            b'a'..=b'f' => Ok(byte - b'a' + 10),
            b'A'..=b'F' => Ok(byte - b'A' + 10),
            _ => bail!("invalid hexadecimal key data"),
        }
    }
    let bytes = encoded.as_bytes();
    for (index, output) in output.iter_mut().enumerate() {
        *output = nibble(bytes[index * 2])? << 4 | nibble(bytes[index * 2 + 1])?;
    }
    Ok(())
}

fn restrict_permissions(path: &Path) -> Result<()> {
    #[cfg(unix)]
    fs::set_permissions(path, fs::Permissions::from_mode(0o600))
        .with_context(|| format!("restricting permissions for {}", path.display()))?;
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[derive(Default)]
pub struct MemorySecretStore {
    entries: Mutex<HashMap<String, String>>,
}

impl SecretStore for MemorySecretStore {
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        self.entries
            .lock()
            .unwrap()
            .insert(key.to_string(), secret.to_string());
        Ok(())
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        Ok(self.entries.lock().unwrap().get(key).cloned())
    }

    fn delete(&self, key: &str) -> Result<()> {
        self.entries.lock().unwrap().remove(key);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn paths(directory: &Path) -> (std::path::PathBuf, std::path::PathBuf) {
        (directory.join("vault.key"), directory.join("secrets.vault"))
    }

    #[test]
    fn memory_store_roundtrip() {
        let store = MemorySecretStore::default();
        let key = host_password_key("h1");
        assert_eq!(store.get(&key).unwrap(), None);
        store.set(&key, "s3cret").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("s3cret"));
        store.set(&key, "updated").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("updated"));
        store.delete(&key).unwrap();
        assert_eq!(store.get(&key).unwrap(), None);
        store.delete(&key).unwrap();
    }

    #[test]
    fn key_names_are_distinct() {
        assert_ne!(host_password_key("x"), host_key_passphrase_key("x"));
        assert_ne!(host_password_key("x"), credential_password_key("x"));
        assert_ne!(credential_password_key("x"), credential_passphrase_key("x"));
        assert_ne!(
            key_passphrase_key("/key"),
            credential_passphrase_key("/key")
        );
    }

    #[test]
    fn key_file_passphrases_are_shared_and_legacy_entries_still_work() {
        let store = MemorySecretStore::default();
        let path = "/tmp/id_ed25519";
        let legacy = credential_passphrase_key("credential-1");
        store.set(&key_passphrase_key(path), "shared").unwrap();
        assert_eq!(
            saved_key_passphrase(&store, path, Some(&legacy))
                .unwrap()
                .as_deref(),
            Some("shared")
        );

        store.delete(&key_passphrase_key(path)).unwrap();
        store.set(&legacy, "legacy").unwrap();
        assert_eq!(
            saved_key_passphrase(&store, path, Some(&legacy))
                .unwrap()
                .as_deref(),
            Some("legacy")
        );
    }

    #[test]
    fn encrypted_store_roundtrip_and_reopen() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        let key = host_password_key("host-1");
        {
            let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
            assert_eq!(store.get(&key).unwrap(), None);
            store.set(&key, "s3cret").unwrap();
            store.set(&key, "updated").unwrap();
            assert_eq!(store.get(&key).unwrap().as_deref(), Some("updated"));
        }
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("updated"));
        store.delete(&key).unwrap();
        assert_eq!(store.get(&key).unwrap(), None);
        store.delete(&key).unwrap();
    }

    #[test]
    fn vault_and_key_file_do_not_contain_plaintext() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        store
            .set("host/h1/password", "unique-plaintext-secret")
            .unwrap();
        for path in [&key_path, &vault_path] {
            let contents = fs::read(path).unwrap();
            assert!(
                !contents
                    .windows(23)
                    .any(|window| window == b"unique-plaintext-secret")
            );
        }
    }

    #[test]
    fn wrong_key_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        let other_directory = tempfile::tempdir().unwrap();
        let (other_key, other_vault) = paths(other_directory.path());
        EncryptedSecretStore::open(&other_key, &other_vault).unwrap();
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        store.set("host/h1/password", "secret").unwrap();
        fs::copy(other_key, &key_path).unwrap();
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        assert!(store.get("host/h1/password").is_err());
    }

    #[test]
    fn missing_key_does_not_replace_an_existing_vault() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        store.set("host/h1/password", "secret").unwrap();
        fs::remove_file(&key_path).unwrap();
        assert!(EncryptedSecretStore::open(&key_path, &vault_path).is_err());
        assert!(!key_path.exists());
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        store.set("host/h1/password", "secret").unwrap();
        let connection = Connection::open(&vault_path).unwrap();
        connection
            .execute(
                "UPDATE secrets SET ciphertext = zeroblob(length(ciphertext))",
                [],
            )
            .unwrap();
        assert!(store.get("host/h1/password").is_err());
    }

    #[test]
    fn ciphertext_cannot_be_moved_between_secret_keys() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        let store = EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        store.set("host/h1/password", "first").unwrap();
        store.set("host/h2/password", "second").unwrap();
        let connection = Connection::open(&vault_path).unwrap();
        let rows: Vec<(Vec<u8>, Vec<u8>)> = connection
            .prepare("SELECT nonce, ciphertext FROM secrets ORDER BY secret_key")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        connection.execute(
            "UPDATE secrets SET nonce = ?1, ciphertext = ?2 WHERE secret_key = 'host/h1/password'",
            params![rows[1].0.as_slice(), rows[1].1.as_slice()],
        ).unwrap();
        assert!(store.get("host/h1/password").is_err());
    }

    #[test]
    fn malformed_key_file_is_rejected() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        fs::write(&key_path, "invalid vault key").unwrap();
        assert!(EncryptedSecretStore::open(&key_path, &vault_path).is_err());
        assert!(!vault_path.exists());
    }

    #[cfg(unix)]
    #[test]
    fn key_file_is_owner_only() {
        let directory = tempfile::tempdir().unwrap();
        let (key_path, vault_path) = paths(directory.path());
        EncryptedSecretStore::open(&key_path, &vault_path).unwrap();
        for path in [&key_path, &vault_path] {
            let permissions = fs::metadata(path).unwrap().permissions();
            assert_eq!(permissions.mode() & 0o777, 0o600);
        }
    }
}
