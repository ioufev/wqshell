use aes_gcm::{
    Aes256Gcm, KeyInit, Nonce,
    aead::{Aead, Payload},
};
use anyhow::{Result, anyhow, ensure};
use argon2::{Algorithm, Argon2, Params, Version};
use zeroize::Zeroizing;

use super::history::MAX_PACK;

const MAGIC: &[u8; 8] = b"WQSHSYN1";
const HEADER: usize = 8 + 16 + 12;
pub const MAX_ENVELOPE: usize = MAX_PACK + HEADER + 16 + 20;

pub struct Encryption {
    salt: [u8; 16],
    key: Zeroizing<[u8; 32]>,
}

impl Encryption {
    pub fn new(password: &str, envelope: Option<&[u8]>) -> Result<Self> {
        ensure!(!password.is_empty(), "enter the sync password");
        let mut salt = [0u8; 16];
        if let Some(envelope) = envelope {
            Self::check_header(envelope)?;
            salt.copy_from_slice(&envelope[8..24]);
        } else {
            random(&mut salt)?;
        }
        let mut key = Zeroizing::new([0; 32]);
        let params = Params::new(65_536, 3, 1, Some(32))?;
        Argon2::new(Algorithm::Argon2id, Version::V0x13, params)
            .hash_password_into(password.as_bytes(), &salt, &mut *key)
            .map_err(|_| anyhow!("cannot derive the synchronization key"))?;
        Ok(Self { salt, key })
    }

    fn check_header(bytes: &[u8]) -> Result<()> {
        ensure!(
            bytes.len() >= HEADER + 16 && bytes.len() <= MAX_ENVELOPE && bytes.starts_with(MAGIC),
            "invalid or unsupported encrypted wqshell history"
        );
        Ok(())
    }

    pub fn seal(&self, bytes: &[u8]) -> Result<Vec<u8>> {
        ensure!(
            bytes.len() <= MAX_PACK + 20,
            "configuration history is too large"
        );
        let mut nonce = [0u8; 12];
        random(&mut nonce)?;
        let mut envelope = MAGIC.to_vec();
        envelope.extend_from_slice(&self.salt);
        envelope.extend_from_slice(&nonce);
        let ciphertext = Aes256Gcm::new((&*self.key).into())
            .encrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: bytes,
                    aad: &envelope,
                },
            )
            .map_err(|_| anyhow!("could not encrypt configuration history"))?;
        envelope.extend_from_slice(&ciphertext);
        Ok(envelope)
    }

    pub fn open(&self, envelope: &[u8]) -> Result<Zeroizing<Vec<u8>>> {
        Self::check_header(envelope)?;
        ensure!(envelope[8..24] == self.salt, "sync location was replaced");
        let nonce: [u8; 12] = envelope[24..HEADER].try_into()?;
        let bytes = Aes256Gcm::new((&*self.key).into())
            .decrypt(
                &Nonce::from(nonce),
                Payload {
                    msg: &envelope[HEADER..],
                    aad: &envelope[..HEADER],
                },
            )
            .map_err(|_| anyhow!("incorrect sync password or damaged history"))?;
        Ok(Zeroizing::new(bytes))
    }
}

fn random(bytes: &mut [u8]) -> Result<()> {
    getrandom::getrandom(bytes).map_err(|error| anyhow!("cannot generate sync randomness: {error}"))
}
