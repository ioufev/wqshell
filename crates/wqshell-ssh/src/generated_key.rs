use std::{fs, path::Path};

use anyhow::Context as _;
use russh::keys::{
    HashAlg, PrivateKey, decode_secret_key, load_public_key,
    ssh_key::{
        LineEnding,
        private::{Ed25519Keypair, RsaKeypair},
        rand_core::UnwrapErr,
    },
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

    pub fn generate_rsa(bits: usize) -> anyhow::Result<Self> {
        anyhow::ensure!(
            matches!(bits, 2048 | 3072 | 4096),
            "unsupported RSA key size"
        );
        Ok(Self(PrivateKey::from(RsaKeypair::random(
            &mut UnwrapErr(getrandom::SysRng),
            bits,
        )?)))
    }

    pub fn load(path: &Path, passphrase: Option<&str>) -> anyhow::Result<Self> {
        let contents = Zeroizing::new(fs::read_to_string(path).context("cannot read private key")?);
        if passphrase.is_none()
            && (contents
                .lines()
                .any(|line| line == "-----BEGIN ENCRYPTED PRIVATE KEY-----")
                || (contents.starts_with("PuTTY-User-Key-File-")
                    && contents
                        .lines()
                        .nth(1)
                        .is_some_and(|line| line == "Encryption: aes256-cbc")))
        {
            return Err(russh::keys::Error::KeyIsEncrypted.into());
        }
        Ok(Self(decode_secret_key(&contents, passphrase)?))
    }

    pub fn needs_passphrase(error: &anyhow::Error) -> bool {
        matches!(
            error.downcast_ref::<russh::keys::Error>(),
            Some(russh::keys::Error::KeyIsEncrypted)
        )
    }

    pub fn comment(&self) -> String {
        self.0.comment().to_string()
    }

    pub fn with_comment(&self, comment: &str) -> Self {
        let mut key = self.0.clone();
        key.set_comment(comment);
        Self(key)
    }

    pub fn algorithm(&self) -> String {
        self.0.algorithm().to_string()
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

/// Identify the private key itself, including encrypted OpenSSH keys with an embedded public key.
pub fn shared_key_id(path: &Path, passphrase: Option<&str>) -> anyhow::Result<String> {
    let contents = Zeroizing::new(fs::read_to_string(path).context("cannot read private key")?);
    let key = match PrivateKey::from_openssh(contents.as_str()) {
        Ok(key) => key,
        Err(_) => decode_secret_key(&contents, passphrase)?,
    };
    let fingerprint = key.fingerprint(HashAlg::Sha256).to_string();
    let hash = fingerprint
        .strip_prefix("SHA256:")
        .context("invalid public key fingerprint")?;
    Ok(hash.replace('+', "-").replace('/', "_"))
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
    fn rsa_generation_produces_an_openssh_key() {
        let key = GeneratedKey::generate_rsa(2048).unwrap();
        assert!(key.public_key().unwrap().starts_with("ssh-rsa "));
        assert!(GeneratedKey::generate_rsa(1024).is_err());
    }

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
            if !passphrase.is_empty() {
                let error = GeneratedKey::load(file.path(), None).err().unwrap();
                assert!(GeneratedKey::needs_passphrase(&error));
            }
            let loaded =
                GeneratedKey::load(file.path(), (!passphrase.is_empty()).then_some(passphrase))
                    .unwrap();
            assert_eq!(loaded.public_key().unwrap(), public);
            assert_eq!(
                loaded.with_comment("deployment").fingerprint(),
                loaded.fingerprint()
            );
            assert!(
                loaded
                    .with_comment("deployment")
                    .public_key()
                    .unwrap()
                    .ends_with(" deployment")
            );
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
