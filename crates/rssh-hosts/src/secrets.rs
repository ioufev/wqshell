use std::collections::HashMap;
use std::sync::Mutex;

use anyhow::{Context, Result};

/// Secrets never go into the database; they live behind this trait so tests
/// can substitute memory for the system keychain.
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

/// The system keychain: macOS Keychain, Windows Credential Manager, Linux
/// Secret Service.
pub struct KeyringStore {
    service: String,
}

impl KeyringStore {
    pub fn new(service: impl Into<String>) -> Self {
        Self {
            service: service.into(),
        }
    }

    fn entry(&self, key: &str) -> Result<keyring::Entry> {
        keyring::Entry::new(&self.service, key).context("opening keychain entry")
    }
}

impl SecretStore for KeyringStore {
    fn set(&self, key: &str, secret: &str) -> Result<()> {
        self.entry(key)?
            .set_password(secret)
            .with_context(|| format!("saving secret {key} to the keychain"))
    }

    fn get(&self, key: &str) -> Result<Option<String>> {
        match self.entry(key)?.get_password() {
            Ok(secret) => Ok(Some(secret)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(err) => Err(err).with_context(|| format!("reading secret {key} from the keychain")),
        }
    }

    fn delete(&self, key: &str) -> Result<()> {
        match self.entry(key)?.delete_credential() {
            Ok(()) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(err) => {
                Err(err).with_context(|| format!("deleting secret {key} from the keychain"))
            }
        }
    }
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

    /// Touches the real macOS Keychain; run manually with --ignored.
    #[test]
    #[ignore]
    fn keychain_roundtrip() {
        let store = KeyringStore::new("rssh-test");
        let key = host_password_key("test-host");
        store.set(&key, "test-secret").unwrap();
        assert_eq!(store.get(&key).unwrap().as_deref(), Some("test-secret"));
        store.delete(&key).unwrap();
        assert_eq!(store.get(&key).unwrap(), None);
    }
}
