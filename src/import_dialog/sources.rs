//! Import only connection metadata. Never evaluate startup commands or read key files.
use anyhow::{Result, ensure};
use std::{collections::HashMap, fs, io::Read, path::Path};
use wqshell_hosts::ssh_config::{self, SshConfigEntry};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Source {
    FinalShell,
    Xshell,
    SecureCRT,
    MobaXterm,
    OpenSSH,
}

#[derive(Default)]
pub(super) struct Preview {
    pub entries: Vec<SshConfigEntry>,
    pub folders: Vec<Vec<String>>,
    pub skipped: usize,
    bytes: usize,
    visited: usize,
}

impl Source {
    pub fn directory(self) -> bool {
        matches!(self, Self::FinalShell | Self::Xshell | Self::SecureCRT)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::FinalShell => "FinalShell",
            Self::Xshell => "Xshell",
            Self::SecureCRT => "SecureCRT",
            Self::MobaXterm => "MobaXterm",
            Self::OpenSSH => "OpenSSH",
        }
    }

    pub(super) fn read(self, path: &Path) -> Result<Preview> {
        let mut data = Preview::default();
        match self {
            Self::OpenSSH => {
                data.entries = ssh_config::load(path)?;
                data.folders.resize(data.entries.len(), vec![]);
            }
            Self::MobaXterm => {
                let text = data.text(path)?;
                data.moba(&text);
            }
            _ => {
                let nested = match self {
                    Self::FinalShell => path.join("conn"),
                    Self::SecureCRT => path.join("Sessions"),
                    _ => path.to_owned(),
                };
                let root = if nested.is_dir() && !nested.is_symlink() {
                    nested.as_path()
                } else {
                    path
                };
                data.walk(self, root, &[])?;
            }
        }
        Ok(data)
    }
}

impl Preview {
    fn text(&mut self, path: &Path) -> Result<String> {
        ensure!(
            path.is_file() && !path.is_symlink(),
            "Expected a regular file"
        );
        let mut bytes = Vec::new();
        fs::File::open(path)?
            .take(4_194_305)
            .read_to_end(&mut bytes)?;
        self.bytes += bytes.len();
        ensure!(bytes.len() <= 4_194_304, "File exceeds 4 MiB");
        let (encoding, offset) = encoding_rs::Encoding::for_bom(&bytes).unwrap_or_else(|| {
            (
                if std::str::from_utf8(&bytes).is_ok() {
                    encoding_rs::UTF_8
                } else {
                    encoding_rs::GBK
                },
                0,
            )
        });
        let (text, bad) = encoding.decode_without_bom_handling(&bytes[offset..]);
        ensure!(!bad, "Unsupported text encoding");
        Ok(text.into_owned())
    }

    fn add(&mut self, folders: &[String], name: &str, host: &str, user: &str, port: &str) {
        let host = host.trim();
        let port = match port.trim() {
            "" => Some(22),
            n => n.parse::<u16>().ok().filter(|p| *p != 0),
        };
        if host.is_empty()
            || host.contains(char::is_whitespace)
            || port.is_none()
            || user.contains(char::is_control)
        {
            self.skipped += 1;
            return;
        }
        self.entries.push(SshConfigEntry {
            alias: if name.trim().is_empty() {
                host
            } else {
                name.trim()
            }
            .to_owned(),
            hostname: Some(host.to_owned()),
            user: Some(user.trim().to_owned()),
            port,
            ..Default::default()
        });
        self.folders.push(folders.to_vec());
    }

    fn walk(&mut self, source: Source, dir: &Path, folders: &[String]) -> Result<()> {
        ensure!(folders.len() <= 24, "Too many nested folders");
        let mut paths = vec![];
        for item in fs::read_dir(dir)? {
            self.visited += 1;
            ensure!(self.visited <= 10000, "Too many files");
            paths.push(item?.path());
        }
        paths.sort();
        for path in paths {
            ensure!(self.bytes <= 64 * 1024 * 1024, "Source exceeds 64 MiB");
            if path.is_symlink() {
                continue;
            }
            let name = path.file_name().unwrap_or_default().to_string_lossy();
            if path.is_dir() {
                let mut child = folders.to_vec();
                let mut label = name.to_string();
                let meta = path.join("folder.json");
                if source == Source::FinalShell && meta.is_file() && !meta.is_symlink() {
                    let json: serde_json::Value = serde_json::from_str(&self.text(&meta)?)?;
                    if deleted(&json) {
                        continue;
                    }
                    if let Some(title) = json["name"].as_str().filter(|n| !n.trim().is_empty()) {
                        label = title.to_owned();
                    }
                }
                child.push(label);
                self.walk(source, &path, &child)?;
                continue;
            }
            let suffix = match source {
                Source::FinalShell => "_connect_config.json",
                Source::Xshell => ".xsh",
                Source::SecureCRT => ".ini",
                _ => unreachable!(),
            };
            if !name.to_ascii_lowercase().ends_with(suffix) {
                continue;
            }
            let Ok(text) = self.text(&path) else {
                self.skipped += 1;
                continue;
            };
            if source == Source::FinalShell {
                let Ok(json) = serde_json::from_str::<serde_json::Value>(&text) else {
                    self.skipped += 1;
                    continue;
                };
                let field = |k: &str| match &json[k] {
                    serde_json::Value::Number(n) => n.to_string(),
                    v => v.as_str().unwrap_or_default().to_string(),
                };
                if deleted(&json) || !matches!(field("conection_type").as_str(), "" | "100") {
                    self.skipped += 1;
                    continue;
                }
                self.add(
                    folders,
                    &field("name"),
                    &field("host"),
                    &field("user_name"),
                    &field("port"),
                );
            } else {
                let stem = path.file_stem().unwrap_or_default().to_string_lossy();
                self.session(source, folders, &stem, &text);
            }
        }
        Ok(())
    }

    fn session(&mut self, source: Source, folders: &[String], name: &str, text: &str) {
        let mut fields = HashMap::new();
        let mut section = String::new();
        for line in text.lines().map(str::trim) {
            if line.starts_with('[') {
                section = line.to_ascii_lowercase();
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let key = key.trim().to_ascii_lowercase();
            let field = match (source, section.as_str(), key.as_str()) {
                (Source::Xshell, "[connection]", "protocol")
                | (Source::SecureCRT, _, "s:\"protocol name\"") => "protocol",
                (Source::Xshell, "[connection]", "host")
                | (Source::SecureCRT, _, "s:\"hostname\"") => "host",
                (Source::Xshell, "[connection]", "port") => "port",
                (Source::SecureCRT, _, "d:\"[ssh2] port\"") => "hex",
                (Source::Xshell, "[connection:authentication]", "username")
                | (Source::SecureCRT, _, "s:\"username\"") => "user",
                _ => continue,
            };
            fields.insert(field, value.trim());
        }
        let get = |key| fields.get(key).copied().unwrap_or("");
        if !matches!(
            get("protocol").to_ascii_uppercase().as_str(),
            "SSH" | "SSH2" | ""
        ) {
            self.skipped += 1;
            return;
        }
        let port = if get("hex").is_empty() {
            get("port").to_owned()
        } else {
            u16::from_str_radix(get("hex"), 16).unwrap_or(0).to_string()
        };
        self.add(folders, name, get("host"), get("user"), &port);
    }

    fn moba(&mut self, text: &str) {
        for section in text.split("\n[") {
            let mut lines = section.lines();
            let first = lines.next().unwrap_or("").trim_start_matches('[');
            if first.ends_with(']') && !first.to_ascii_lowercase().starts_with("bookmarks") {
                continue;
            }
            let fields: Vec<_> = section
                .lines()
                .filter_map(|line| line.split_once('='))
                .collect();
            let folders: Vec<_> = fields
                .iter()
                .find(|(k, _)| k.eq_ignore_ascii_case("SubRep"))
                .map(|(_, v)| {
                    v.split(['\\', '/'])
                        .filter(|s| !s.is_empty())
                        .take(24)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            for (name, value) in fields {
                if !value.starts_with('#') {
                    continue;
                }
                let mut parts = value.split('#').nth(2).unwrap_or("").split('%');
                if parts.next() != Some("0") {
                    self.skipped += 1;
                    continue;
                }
                let host = parts.next().unwrap_or("");
                let port = parts.next().unwrap_or("");
                let user = parts.next().filter(|u| *u != "<default>").unwrap_or("");
                self.add(&folders, name, host, user, port);
            }
        }
    }
}

fn deleted(json: &serde_json::Value) -> bool {
    !matches!(
        json["delete_time"].to_string().as_str(),
        "null" | "0" | "\"0\"" | "\"\""
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use wqshell_hosts::Store;

    #[test]
    fn finalshell_import_preserves_groups_and_skips_duplicates() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path().join("conn/01");
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("folder.json"), r#"{"name":"生产"}"#).unwrap();
        fs::write(dir.join("1_connect_config.json"),r#"{"name":"web","host":"example.com","port":"2222","user_name":"ops","conection_type":100,"password":"ignored"}"#).unwrap();
        fs::write(
            dir.join("2_connect_config.json"),
            r#"{"host":"other","conection_type":101}"#,
        )
        .unwrap();
        fs::write(
            dir.join("3_connect_config.json"),
            r#"{"host":"old","delete_time":1}"#,
        )
        .unwrap();
        let data = Source::FinalShell.read(temp.path()).unwrap();
        assert_eq!(data.skipped, 2);
        let hosts = ssh_config::plan_import(&data.entries, &[]);
        assert_eq!(hosts.len(), 1);
        let rows = vec![(hosts[0].host.clone(), data.folders[0].clone())];
        let store = Store::open_in_memory().unwrap();
        assert_eq!(store.import_sessions(&rows).unwrap(), 1);
        assert_eq!(store.import_sessions(&rows).unwrap(), 0);
        let groups = store.groups().unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].name, "生产");
        let host = &store.hosts().unwrap()[0];
        assert_eq!(host.group_id.as_ref(), Some(&groups[0].id));
        assert_eq!(host.port, 2222);
        assert_eq!(host.username, "ops");
    }

    #[test]
    fn windows_sessions_and_bookmarks() {
        let temp = tempfile::tempdir().unwrap();
        let dir = temp.path();
        let xsh = "[CONNECTION]\r\nHost=example.com\r\nPort=2222\r\nProtocol=SSH\r\n[CONNECTION:AUTHENTICATION]\r\nUserName=ops";
        let bytes: Vec<_> = "\u{feff}"
            .encode_utf16()
            .chain(xsh.encode_utf16())
            .flat_map(u16::to_le_bytes)
            .collect();
        fs::write(dir.join("web.xsh"), bytes).unwrap();
        fs::write(dir.join("web.ini"),"S:\"Protocol Name\"=SSH2\nS:\"Hostname\"=example.com\nD:\"[SSH2] Port\"=000008ae\nS:\"Username\"=ops").unwrap();
        let moba = dir.join("export.mxtsessions");
        fs::write(&moba,"[Bookmarks]\r\nSubRep=prod\\db\r\nweb=#109#0%example.com%2222%ops%0#font\r\nother=#109#1%telnet").unwrap();
        for source in [Source::Xshell, Source::SecureCRT, Source::MobaXterm] {
            let data = source
                .read(if source.directory() { dir } else { &moba })
                .unwrap();
            assert_eq!(data.entries.len(), 1, "{source:?}");
            let entry = &data.entries[0];
            assert_eq!(entry.alias, "web");
            assert_eq!(entry.hostname.as_deref(), Some("example.com"));
            assert_eq!(entry.port, Some(2222));
            assert_eq!(entry.user.as_deref(), Some("ops"));
            if source == Source::MobaXterm {
                assert_eq!(data.folders[0], ["prod", "db"]);
            }
        }
    }
}
