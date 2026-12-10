use std::{
    fs,
    path::{Path, PathBuf},
};

use anyhow::{Context, Result};
use rssh_hosts::SecretStore;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use zeroize::Zeroizing;

use super::Location;

#[derive(Serialize, Deserialize)]
pub struct Saved {
    pub location: Location,
    pub automatic: bool,
}

#[derive(Serialize, Deserialize)]
struct Credentials {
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
    dirs::data_dir().map(|dir| dir.join("rssh").join("sync"))
}

pub fn load(root: &Path) -> Result<Option<Saved>> {
    match fs::read(root.join("location.json")) {
        Ok(json) => Ok(Some(serde_json::from_slice(&json)?)),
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

pub fn secrets(
    vault: &dyn SecretStore,
    location: &Location,
) -> Result<(Zeroizing<String>, Zeroizing<String>)> {
    let json = Zeroizing::new(
        vault
            .get(&key(location)?)?
            .context("sync credentials are unavailable")?,
    );
    let mut credentials: Credentials = serde_json::from_str(&json)?;
    Ok((
        Zeroizing::new(std::mem::take(&mut credentials.password)),
        Zeroizing::new(std::mem::take(&mut credentials.token)),
    ))
}

pub fn save(
    root: &Path,
    vault: &dyn SecretStore,
    settings: &Saved,
    password: &str,
    token: &str,
) -> Result<()> {
    save_credentials(vault, &settings.location, password, token)?;
    let mut file = tempfile::NamedTempFile::new_in(root)?;
    serde_json::to_writer(file.as_file_mut(), settings)?;
    file.as_file().sync_all()?;
    file.persist(root.join("location.json"))?;
    Ok(())
}

pub fn save_credentials(
    vault: &dyn SecretStore,
    location: &Location,
    password: &str,
    token: &str,
) -> Result<()> {
    let json = Zeroizing::new(serde_json::to_string(&Credentials {
        password: password.to_owned(),
        token: token.to_owned(),
    })?);
    vault.set(&key(location)?, &json)?;
    Ok(())
}
