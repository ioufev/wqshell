use std::{path::Path, time::Duration};

use anyhow::{Result, ensure};
use serde::{Deserialize, Serialize};

use super::{Location, backend::Gist};
use crate::i18n::t;

#[derive(Clone, Copy, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(super) enum Mode {
    #[default]
    Auto,
    Direct,
    Manual,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Settings {
    pub mode: Mode,
    pub address: String,
}

impl Settings {
    pub fn load(root: &Path) -> Result<Self> {
        match std::fs::read(root.join("proxy.json")) {
            Ok(data) => Ok(serde_json::from_slice(&data)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(&self, root: &Path) -> Result<()> {
        self.validate()?;
        std::fs::create_dir_all(root)?;
        let mut file = tempfile::NamedTempFile::new_in(root)?;
        let mut saved = self.clone();
        let manual = Self {
            mode: Mode::Manual,
            address: saved.address.clone(),
        };
        if manual.validate().is_err() {
            saved.address.clear();
        }
        serde_json::to_writer(file.as_file_mut(), &saved)?;
        file.as_file().sync_all()?;
        file.persist(root.join("proxy.json"))?;
        Ok(())
    }

    pub fn validate(&self) -> Result<()> {
        if self.mode != Mode::Manual {
            return Ok(());
        }
        let invalid = || {
            anyhow::anyhow!(
                "{}",
                t!("Enter an HTTP proxy address such as http://127.0.0.1:7890.")
            )
        };
        let address = url::Url::parse(self.address.trim()).map_err(|_| invalid())?;
        ensure!(
            !self
                .address
                .trim()
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
                && address.scheme() == "http"
                && address.host().is_some()
                && address.port_or_known_default().is_some_and(|port| port > 0)
                && address.username().is_empty()
                && address.password().is_none()
                && address.path() == "/"
                && address.query().is_none()
                && address.fragment().is_none(),
            invalid()
        );
        ureq::Proxy::new(self.address.trim()).map_err(|_| invalid())?;
        Ok(())
    }

    pub fn http(&self) -> Result<ureq::config::ConfigBuilder<ureq::typestate::AgentScope>> {
        self.validate()?;
        let builder = ureq::Agent::config_builder();
        Ok(match self.mode {
            Mode::Auto => builder,
            Mode::Direct => builder.proxy(None),
            Mode::Manual => builder.proxy(Some(ureq::Proxy::new(self.address.trim())?)),
        })
    }

    pub fn git(&self) -> git2::ProxyOptions<'_> {
        let mut options = git2::ProxyOptions::new();
        match self.mode {
            Mode::Auto => {
                options.auto();
            }
            Mode::Direct => {}
            Mode::Manual => {
                options.url(self.address.trim());
            }
        }
        options
    }

    pub fn test(&self, location: Option<&Location>, token: &str) -> Result<()> {
        self.validate()?;
        if let Some(Location::Gist(id)) = location {
            return Gist::with_proxy(id, token, self.clone())?.test_connection();
        }
        let endpoint = match location {
            Some(Location::WebDav { address, .. } | Location::S3 { address, .. }) => address,
            Some(Location::GoogleDrive) => "https://www.googleapis.com/drive/v3/files",
            Some(Location::OneDrive) => "https://graph.microsoft.com/v1.0/me/drive",
            _ => "https://gist.github.com/",
        };
        let agent: ureq::Agent = self
            .http()?
            .max_redirects(0)
            .http_status_as_error(false)
            .timeout_global(Some(Duration::from_secs(12)))
            .build()
            .into();
        let status = agent.head(endpoint).call()?.status();
        ensure!(
            status.as_u16() != 407 && !status.is_server_error(),
            "HTTP {status}"
        );
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn proxy_settings_default_to_auto_and_round_trip_without_a_sync_location() {
        let directory = tempfile::tempdir().unwrap();
        let root = directory.path().join("sync");
        assert!(Settings::load(&root).unwrap().mode == Mode::Auto);
        let manual = Settings {
            mode: Mode::Manual,
            address: "http://127.0.0.1:7890".into(),
        };
        manual.save(&root).unwrap();
        let loaded = Settings::load(&root).unwrap();
        assert!(loaded.mode == Mode::Manual);
        assert_eq!(loaded.address, manual.address);
        assert!(!root.join("location.json").exists());
        let direct = Settings {
            mode: Mode::Direct,
            ..loaded
        };
        assert!(direct.http().unwrap().build().proxy().is_none());
    }

    #[test]
    fn manual_proxy_rejects_credentials_and_non_proxy_urls() {
        for address in [
            "",
            "http://usr:secret@127.0.0.1:7890",
            "http://127.0.0.1:7890/path",
            "http://127.0.0.1:0",
            "socks5://127.0.0.1:7890",
        ] {
            let settings = Settings {
                mode: Mode::Manual,
                address: address.into(),
            };
            assert!(settings.validate().is_err(), "{address}");
        }
    }
}
