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
pub(crate) struct Settings {
    pub(super) mode: Mode,
    #[serde(default)]
    pub terminal: String,
    pub address: String,
}

fn automatic() -> Option<ureq::Proxy> {
    let proxy = ureq::Proxy::try_from_env();
    #[cfg(target_os = "macos")]
    if proxy.is_none() {
        let output = std::process::Command::new("/usr/sbin/scutil")
            .arg("--proxy")
            .output()
            .ok()?;
        return mac_proxy(&String::from_utf8_lossy(&output.stdout));
    }
    proxy
}

#[cfg(any(target_os = "macos", test))]
fn mac_proxy(text: &str) -> Option<ureq::Proxy> {
    let fields: std::collections::HashMap<_, _> = text
        .lines()
        .filter_map(|line| line.trim().split_once(" : "))
        .collect();
    ["HTTPS", "HTTP", "SOCKS"].into_iter().find_map(|kind| {
        let get = |suffix: &str| fields.get(format!("{kind}{suffix}").as_str()).copied();
        if get("Enable")? != "1" {
            return None;
        }
        let scheme = if kind == "SOCKS" { "socks5" } else { "http" };
        let host = get("Proxy")?;
        let port = get("Port")?.parse::<u16>().ok().filter(|p| *p != 0)?;
        ureq::Proxy::new(&format!("{scheme}://{host}:{port}")).ok()
    })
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
            ..Default::default()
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
        if !self.terminal.is_empty() {
            Self::local_endpoint(ureq::Proxy::new(&self.terminal)?)?;
            Self::validate_url(&self.terminal)?;
        }
        if self.mode != Mode::Manual {
            return Ok(());
        }
        Self::validate_url(&self.address)
    }

    fn validate_url(value: &str) -> Result<()> {
        let invalid = || {
            anyhow::anyhow!(
                "{}",
                t!("Enter an HTTP or SOCKS5 URL with a host and port, without credentials.")
            )
        };
        let address = url::Url::parse(value.trim()).map_err(|_| invalid())?;
        ensure!(
            !value
                .trim()
                .chars()
                .any(|ch| ch.is_control() || ch.is_whitespace())
                && matches!(address.scheme(), "http" | "socks5")
                && address.host().is_some()
                && address.port_or_known_default().is_some_and(|port| port > 0)
                && address.username().is_empty()
                && address.password().is_none()
                && matches!(address.path(), "" | "/")
                && address.query().is_none()
                && address.fragment().is_none(),
            invalid()
        );
        ureq::Proxy::new(value.trim()).map_err(|_| invalid())?;
        Ok(())
    }

    pub fn http(&self) -> Result<ureq::config::ConfigBuilder<ureq::typestate::AgentScope>> {
        self.validate()?;
        let builder = ureq::Agent::config_builder();
        Ok(match self.mode {
            Mode::Auto => builder.proxy(automatic()),
            Mode::Direct => builder.proxy(None),
            Mode::Manual => builder.proxy(Some(ureq::Proxy::new(self.address.trim())?)),
        })
    }

    fn local_endpoint(proxy: ureq::Proxy) -> Result<(std::net::SocketAddr, bool)> {
        use ureq::ProxyProtocol::*;
        let ip = match proxy.host() {
            "localhost" => std::net::IpAddr::V4(std::net::Ipv4Addr::LOCALHOST),
            host => host
                .trim_matches(['[', ']'])
                .parse()
                .ok()
                .filter(std::net::IpAddr::is_loopback)
                .ok_or_else(|| {
                    anyhow::anyhow!(
                        "{}",
                        t!("Set a loopback HTTP or SOCKS5 proxy in Connection and network.")
                    )
                })?,
        };
        ensure!(
            matches!(proxy.protocol(), Http | Socks5 | Socks5h)
                && proxy.username().is_none()
                && proxy.password().is_none()
                && proxy.port() != 0,
            "{}",
            t!("Set a loopback HTTP or SOCKS5 proxy in Connection and network.")
        );
        Ok(((ip, proxy.port()).into(), !matches!(proxy.protocol(), Http)))
    }

    pub(crate) fn terminal_endpoint() -> Result<(std::net::SocketAddr, bool)> {
        let root = super::config::root()
            .ok_or_else(|| anyhow::anyhow!("{}", t!("Cannot locate the local sync folder.")))?;
        let settings = Self::load(&root)?;
        settings.check_terminal_endpoint()
    }

    pub(super) fn check_terminal_endpoint(&self) -> Result<(std::net::SocketAddr, bool)> {
        self.validate()?;
        let proxy = if self.terminal.is_empty() {
            self.http()?.build().proxy().cloned().ok_or_else(|| {
                anyhow::anyhow!(
                    "{}",
                    t!("Set a loopback HTTP or SOCKS5 proxy in Connection and network.")
                )
            })?
        } else {
            ureq::Proxy::new(&self.terminal)?
        };
        let endpoint = Self::local_endpoint(proxy)?;
        std::net::TcpStream::connect_timeout(&endpoint.0, Duration::from_secs(3)).map_err(
            |err| {
                anyhow::anyhow!(
                    "{} {} ({err})",
                    t!("Cannot connect to local proxy"),
                    endpoint.0
                )
            },
        )?;
        Ok(endpoint)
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
            ..Default::default()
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
    fn terminal_requires_local_proxy_and_supports_socks() {
        let settings = Settings {
            mode: Mode::Manual,
            address: "socks5://127.0.0.1:1080".into(),
            ..Default::default()
        };
        let proxy = settings.http().unwrap().build().proxy().unwrap().clone();
        assert_eq!(
            Settings::local_endpoint(proxy).unwrap(),
            ("127.0.0.1:1080".parse().unwrap(), true)
        );
        assert!(
            Settings::local_endpoint(ureq::Proxy::new("http://192.0.2.1:7890").unwrap()).is_err()
        );
        assert!(
            Settings::local_endpoint(ureq::Proxy::new("http://user:pass@localhost:7890").unwrap())
                .is_err()
        );
        let system = mac_proxy(
            "HTTPEnable : 0\n SOCKSEnable : 1\n SOCKSProxy : 127.0.0.1\n SOCKSPort : 1080",
        )
        .unwrap();
        assert!(Settings::local_endpoint(system).unwrap().1);
    }

    #[test]
    fn manual_proxy_rejects_credentials_and_non_proxy_urls() {
        for address in [
            "",
            "http://usr:secret@127.0.0.1:7890",
            "http://127.0.0.1:7890/path",
            "http://127.0.0.1:0",
            "socks4://127.0.0.1:7890",
        ] {
            let settings = Settings {
                mode: Mode::Manual,
                address: address.into(),
                ..Default::default()
            };
            assert!(settings.validate().is_err(), "{address}");
        }
    }
}
