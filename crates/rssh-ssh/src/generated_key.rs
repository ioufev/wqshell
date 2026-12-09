use std::{fs, path::Path};

use anyhow::Context as _;
use russh::keys::{
    HashAlg, PrivateKey, load_public_key,
    ssh_key::{LineEnding, private::Ed25519Keypair},
};
use zeroize::Zeroizing;

pub struct GeneratedKey(PrivateKey);

impl GeneratedKey {
    pub fn generate() -> anyhow::Result<Self> {
        let mut seed = Zeroizing::new([0; 32]);
        getrandom::fill(&mut *seed)
            .map_err(|error| anyhow::anyhow!("system random source: {error}"))?;
        Ok(Self(PrivateKey::from(Ed25519Keypair::from_seed(&seed))))
    }

    pub fn public_key(&self) -> anyhow::Result<String> {
        Ok(self.0.public_key().to_openssh()?)
    }

    pub fn fingerprint(&self) -> String {
        self.0.fingerprint(HashAlg::Sha256).to_string()
    }

    pub fn write_private_key(
        &self,
        mut output: impl std::io::Write,
        passphrase: &str,
    ) -> anyhow::Result<()> {
        let encrypted;
        let key = if passphrase.is_empty() {
            &self.0
        } else {
            encrypted = self.0.encrypt(&mut getrandom::SysRng, passphrase)?;
            &encrypted
        };
        output.write_all(key.to_openssh(LineEnding::LF)?.as_bytes())?;
        Ok(())
    }
}

/// Read public data without unlocking the private key.
pub fn read_public_key(private_path: &Path) -> anyhow::Result<String> {
    let mut public_path = private_path.as_os_str().to_owned();
    public_path.push(".pub");
    let private =
        Zeroizing::new(fs::read(private_path).context("cannot read the private key file")?);
    if let Ok(key) = PrivateKey::from_openssh(private.as_slice()) {
        return Ok(key.public_key().to_openssh()?);
    }
    let public = load_public_key(Path::new(&public_path))
        .context("no readable OpenSSH key or companion public key")?;
    Ok(public.to_openssh()?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn generated_key_round_trips_with_and_without_a_passphrase() {
        let key = GeneratedKey::generate().unwrap();
        let public = key.public_key().unwrap();
        assert!(public.starts_with("ssh-ed25519 "));
        assert!(key.fingerprint().starts_with("SHA256:"));
        assert_ne!(
            public,
            GeneratedKey::generate().unwrap().public_key().unwrap()
        );
        for passphrase in ["", "test passphrase"] {
            let mut bytes = Zeroizing::new(Vec::new());
            key.write_private_key(&mut *bytes, passphrase).unwrap();
            let file = tempfile::NamedTempFile::new().unwrap();
            fs::write(file.path(), bytes.as_slice()).unwrap();
            assert_eq!(read_public_key(file.path()).unwrap(), public);
            let parsed = PrivateKey::from_openssh(bytes.as_slice()).unwrap();
            assert_eq!(parsed.public_key().to_openssh().unwrap(), public);
            assert_eq!(parsed.is_encrypted(), !passphrase.is_empty());
            if !passphrase.is_empty() {
                assert!(parsed.decrypt("wrong").is_err());
                assert!(parsed.decrypt(passphrase).is_ok());
            }
        }
    }
}
