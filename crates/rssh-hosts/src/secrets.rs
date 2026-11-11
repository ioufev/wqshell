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
