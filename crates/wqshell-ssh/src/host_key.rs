//! Host identity verification shared by direct, jump-host and SFTP connections.

use std::fmt;
use std::fs::OpenOptions;
use std::path::{Path, PathBuf};

use anyhow::{Context as _, ensure};
use russh::keys::known_hosts::{known_host_keys_path, learn_known_hosts_path};
use russh::keys::{HashAlg, PublicKey};

#[derive(Clone, Debug)]
pub struct HostKeyChallenge {
    host: String,
    port: u16,
    key: PublicKey,
    previous: Vec<String>,
}

impl HostKeyChallenge {
    pub fn host(&self) -> &str {
        &self.host
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn algorithm(&self) -> String {
        self.key.algorithm().to_string()
    }

    pub fn fingerprint(&self) -> String {
        fingerprint(&self.key)
    }

    pub fn previous_fingerprints(&self) -> &[String] {
        &self.previous
    }

    /// Persist this exact key after the user verifies and accepts its fingerprint.
    pub fn remember(&self) -> anyhow::Result<()> {
        self.remember_in(&known_hosts_path()?)
    }

    fn remember_in(&self, path: &Path) -> anyhow::Result<()> {
        ensure!(
            self.previous.is_empty(),
            "a changed host key cannot be accepted"
        );
        ensure!(
            !self.host.is_empty()
                && !self.host.chars().any(|ch| {
                    ch.is_whitespace()
                        || ch.is_control()
                        || matches!(ch, ',' | '|' | '#' | '@' | '[' | ']' | '*' | '?' | '!')
                }),
            "invalid host name for known_hosts"
        );

        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let lock = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("wqshell-lock"))?;
        lock.lock().context("cannot lock the host key database")?;

        // Another wqshell window may already have saved this host while the prompt was open.
        match verify_key(&self.host, self.port, &self.key, path) {
            Ok(()) => Ok(()),
            Err(error)
                if error
                    .downcast_ref::<Self>()
                    .is_some_and(|key| key.previous.is_empty()) =>
            {
                learn_known_hosts_path(&self.host, self.port, &self.key, path)
                    .context("cannot record the host key in known_hosts")
            }
            Err(error) => Err(error),
        }
    }
}

impl fmt::Display for HostKeyChallenge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let reason = if self.previous.is_empty() {
            "unverified host key"
        } else {
            "host key changed"
        };
        write!(
            f,
            "{reason} for {}:{} ({})",
            self.host,
            self.port,
            self.fingerprint()
        )
    }
}

impl std::error::Error for HostKeyChallenge {}

fn fingerprint(key: &PublicKey) -> String {
    key.fingerprint(HashAlg::Sha256).to_string()
}

fn known_hosts_path() -> anyhow::Result<PathBuf> {
    std::env::home_dir()
        .map(|home| home.join(".ssh").join("known_hosts"))
        .context("cannot locate known_hosts")
}

pub(super) fn verify_host_key(host: &str, port: u16, key: &PublicKey) -> anyhow::Result<()> {
    verify_key(host, port, key, &known_hosts_path()?)
}

fn verify_key(host: &str, port: u16, key: &PublicKey, path: &Path) -> anyhow::Result<()> {
    match std::fs::File::open(path) {
        Ok(_) => {}
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error).context("cannot read known_hosts"),
    }
    let recorded = known_host_keys_path(host, port, path)
        .context("cannot verify the host key in known_hosts")?;
    let mut matched = false;
    let mut conflicting_algorithm_key = false;
    for (_, recorded) in &recorded {
        if recorded.algorithm() == key.algorithm() {
            if recorded.key_data() == key.key_data() {
                matched = true;
            } else {
                conflicting_algorithm_key = true;
            }
        }
    }
    if matched && !conflicting_algorithm_key {
        return Ok(());
    }
    let previous = recorded.iter().map(|(_, key)| fingerprint(key)).collect();
    Err(HostKeyChallenge {
        host: host.to_string(),
        port,
        key: key.clone(),
        previous,
    }
    .into())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(bytes: u8) -> PublicKey {
        PublicKey::new(
            russh::keys::ssh_key::public::Ed25519PublicKey([bytes; 32]).into(),
            "",
        )
    }

    #[tokio::test]
    async fn ssh_handshake_returns_the_untrusted_fingerprint() {
        use russh::keys::{PrivateKey, ssh_key::private::Ed25519Keypair};
        use russh::server;
        use std::sync::{Arc, Mutex};

        struct TestServer;
        impl server::Handler for TestServer {
            type Error = russh::Error;
        }

        let private = PrivateKey::new(Ed25519Keypair::from_seed(&[7; 32]).into(), "").unwrap();
        let expected = fingerprint(private.public_key());
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .unwrap();
        let address = listener.local_addr().unwrap();
        let server_task = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let config = {
                let mut config = server::Config::default();
                config.keys = vec![private];
                config
            };
            if let Ok(session) = server::run_stream(Arc::new(config), stream, TestServer).await {
                let _ = session.await;
            }
        });

        let handler = crate::ClientHandler {
            host: "wqshell-host-key-test.invalid".into(),
            port: address.port(),
            forwards: Arc::new(Mutex::new(Default::default())),
        };
        let result = tokio::time::timeout(
            std::time::Duration::from_secs(5),
            russh::client::connect(crate::client_config(), address, handler),
        )
        .await
        .unwrap();
        let challenge = result
            .err()
            .unwrap()
            .downcast::<HostKeyChallenge>()
            .unwrap();
        assert_eq!(challenge.fingerprint(), expected);
        assert!(challenge.previous_fingerprints().is_empty());
        server_task.abort();
    }

    #[test]
    fn first_key_requires_confirmation_and_changed_key_cannot_replace_it() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let stored = key(1);
        let changed = key(2);
        let first = verify_key("example.test", 2222, &stored, &path)
            .unwrap_err()
            .downcast::<HostKeyChallenge>()
            .unwrap();
        assert!(first.previous_fingerprints().is_empty());
        assert!(!path.exists());
        first.remember_in(&path).unwrap();
        first.remember_in(&path).unwrap();
        assert!(verify_key("example.test", 2222, &stored, &path).is_ok());

        let mismatch = verify_key("example.test", 2222, &changed, &path)
            .unwrap_err()
            .downcast::<HostKeyChallenge>()
            .unwrap();
        assert_eq!(mismatch.previous_fingerprints(), &[fingerprint(&stored)]);
        assert_eq!(mismatch.fingerprint(), fingerprint(&changed));
        assert!(mismatch.remember_in(&path).is_err());
        assert!(verify_key("example.test", 2222, &stored, &path).is_ok());
    }
}

mod management;
pub use management::{KnownHosts, KnownKey};
