//! Edit only the selected host token. Keep all unrelated bytes verbatim.
use super::{fingerprint, known_hosts_path};
use anyhow::{Context, ensure};
use std::{fs, io::Write, ops::Range, path::PathBuf};

#[derive(Debug)]
pub struct KnownKey {
    pub host: String,
    pub algorithm: String,
    pub fingerprint: String,
    remove: Option<Range<usize>>,
}
impl KnownKey {
    pub fn removable(&self) -> bool {
        self.remove.is_some()
    }
}

pub struct KnownHosts {
    path: PathBuf,
    bytes: Vec<u8>,
    keys: Vec<KnownKey>,
}

impl KnownHosts {
    pub fn read() -> anyhow::Result<Self> {
        Self::read_path(known_hosts_path()?)
    }
    pub fn keys(&self) -> &[KnownKey] {
        &self.keys
    }

    fn read_path(path: PathBuf) -> anyhow::Result<Self> {
        let bytes = match fs::read(&path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(e) => return Err(e.into()),
        };
        let mut keys = Vec::new();
        let mut offset = 0;
        for line in bytes.split_inclusive(|b| *b == b'\n') {
            let start = offset;
            offset += line.len();
            let mut tokens = line
                .split(|b| b.is_ascii_whitespace())
                .filter(|s| !s.is_empty());
            let Some(names) = tokens.next() else { continue };
            if matches!(names[0], b'#' | b'@') {
                continue;
            }
            let (Some(alg), Some(blob)) = (tokens.next(), tokens.next()) else {
                continue;
            };
            let (Ok(names), Ok(alg), Ok(blob)) = (
                std::str::from_utf8(names),
                std::str::from_utf8(alg),
                std::str::from_utf8(blob),
            ) else {
                continue;
            };
            let Ok(key) = russh::keys::parse_public_key_base64(blob) else {
                continue;
            };
            if key.algorithm().to_string() != alg || names.chars().any(char::is_control) {
                continue;
            }
            let simple =
                !names.contains(['*', '?', '!']) && names.split(',').all(|s| !s.is_empty());
            let mut pos = start + line.iter().take_while(|c| c.is_ascii_whitespace()).count();
            let fp = fingerprint(&key);
            for host in names.split(',') {
                let end = pos + host.len();
                let remove = simple.then(|| {
                    if names == host {
                        start..offset
                    } else if line.get(end - start) == Some(&b',') {
                        pos..end + 1
                    } else {
                        pos - 1..end
                    }
                });
                keys.push(KnownKey {
                    host: host.to_owned(),
                    algorithm: alg.to_owned(),
                    fingerprint: fp.clone(),
                    remove,
                });
                pos = end + 1;
            }
        }
        Ok(Self { path, bytes, keys })
    }

    /// Use the lock shared with first-connection approval. Never apply stale offsets.
    pub fn remove(&self, index: usize) -> anyhow::Result<()> {
        let range = self
            .keys
            .get(index)
            .and_then(|k| k.remove.as_ref())
            .context("read-only entry")?;
        let path = &self.path;
        let lock = fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .open(path.with_extension("wqshell-lock"))?;
        lock.try_lock().context("known_hosts is busy")?;
        let meta = fs::symlink_metadata(path)?;
        ensure!(
            meta.is_file() && !meta.permissions().readonly(),
            "known_hosts is not a writable regular file"
        );
        let mut tmp = tempfile::NamedTempFile::new_in(path.parent().context("missing parent")?)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            ensure!(
                meta.nlink() == 1 && meta.uid() == tmp.as_file().metadata()?.uid(),
                "refusing to replace a shared known_hosts file"
            );
        }
        tmp.write_all(&self.bytes[..range.start])?;
        tmp.write_all(&self.bytes[range.end..])?;
        tmp.as_file().set_permissions(meta.permissions())?;
        tmp.as_file().sync_all()?;
        ensure!(
            fs::read(path)? == self.bytes && fs::symlink_metadata(path)?.is_file(),
            "known_hosts changed"
        );
        tmp.persist(path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host_key::{HostKeyChallenge, verify_key};
    #[test]
    fn removal_preserves_other_aliases_and_requires_new_approval() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let key = russh::keys::PublicKey::new(
            russh::keys::ssh_key::public::Ed25519PublicKey([1; 32]).into(),
            "",
        );
        let public = key.to_openssh().unwrap();
        let prefix = format!("# header\r\n@revoked special {public}\r\nbad line\n");
        let suffix = format!("\t*.example {public}\n[::1]:2222 {public}");
        for (names, remain) in [
            ("one,two,three", "two,three"),
            ("two,one,three", "two,three"),
            ("two,three,one", "two,three"),
        ] {
            fs::write(
                &path,
                format!("{prefix}{names} {public} comment\r\n{suffix}"),
            )
            .unwrap();
            let db = KnownHosts::read_path(path.clone()).unwrap();
            assert_eq!(db.keys().len(), 5);
            assert!(!db.keys()[3].removable());
            assert!(db.remove(3).is_err());
            let idx = db.keys().iter().position(|k| k.host == "one").unwrap();
            db.remove(idx).unwrap();
            assert_eq!(
                fs::read_to_string(&path).unwrap(),
                format!("{prefix}{remain} {public} comment\r\n{suffix}")
            );
            assert!(db.remove(idx).is_err());
            verify_key("two", 22, &key, &path).unwrap();
            assert!(
                verify_key("one", 22, &key, &path)
                    .unwrap_err()
                    .downcast_ref::<HostKeyChallenge>()
                    .unwrap()
                    .previous_fingerprints()
                    .is_empty()
            );
        }
        let db = KnownHosts::read_path(path.clone()).unwrap();
        db.remove(3).unwrap();
        assert!(
            fs::read_to_string(path)
                .unwrap()
                .ends_with(&format!("*.example {public}\n"))
        );
    }

    #[test]
    fn stale_snapshot_and_symlink_leave_file_untouched() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        assert!(
            KnownHosts::read_path(path.clone())
                .unwrap()
                .keys()
                .is_empty()
        );
        let key = russh::keys::PublicKey::new(
            russh::keys::ssh_key::public::Ed25519PublicKey([3; 32]).into(),
            "",
        );
        let line = format!("host {}\n", key.to_openssh().unwrap());
        fs::write(&path, &line).unwrap();
        let db = KnownHosts::read_path(path.clone()).unwrap();
        let changed = format!("{line}# changed\n");
        fs::write(&path, &changed).unwrap();
        assert!(db.remove(0).is_err());
        #[cfg(unix)]
        {
            let link = dir.path().join("link");
            std::os::unix::fs::symlink(&path, &link).unwrap();
            assert!(KnownHosts::read_path(link).unwrap().remove(0).is_err());
        }
        assert_eq!(fs::read_to_string(path).unwrap(), changed);
    }
}
