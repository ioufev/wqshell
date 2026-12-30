use super::{TransferMode, TransferUpdate, archive_member, directory::Archive, profile::Profile};
use crate::i18n::t;
use anyhow::{Context, ensure};
use std::{
    io::Read,
    path::{Path, PathBuf},
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use wqshell_sftp::Sftp;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(super) enum Conflict {
    New,
    Skip,
    Overwrite,
}

pub(super) struct Folder {
    mode: TransferMode,
    conflict: Option<Conflict>, // None keeps the gzip archive.
    direct: Archive,
}

fn classify(sample: &[u8]) -> Option<TransferMode> {
    let mut profile = Profile::default();
    for row in sample.strip_suffix(&[0])?.split(|b| *b == 0) {
        let (size, name) = std::str::from_utf8(row).ok()?.split_once(' ')?;
        profile.add(Path::new(name), size.parse().ok()?);
    }
    Some(profile.mode())
}

impl Folder {
    pub(super) fn new(mode: TransferMode, conflict: Option<Conflict>) -> Self {
        Self {
            mode,
            conflict,
            direct: Archive::default(),
        }
    }

    pub(super) async fn run(
        &mut self,
        sftp: &Sftp,
        remote: &str,
        local: &Path,
        mut update: impl FnMut(TransferUpdate),
    ) -> anyhow::Result<u64> {
        let parent = local.parent().context("missing download directory")?;
        tokio::fs::create_dir_all(parent).await?;
        if self.conflict.is_none() {
            ensure!(
                !local.try_exists()?,
                "{}",
                t!("The download destination already exists.")
            );
        }
        if sftp.is_elevated() {
            self.mode = TransferMode::Direct;
        } else if self.mode == TransferMode::Auto {
            update(TransferUpdate::Phase(t!("Checking folder…").into_owned()));
            self.mode = sftp
                .folder_sample(remote)
                .await
                .as_deref()
                .and_then(classify)
                .unwrap_or(TransferMode::Direct);
        }
        if self.mode != TransferMode::Direct {
            let gzip = self.mode == TransferMode::Gzip;
            update(TransferUpdate::Phase(
                if gzip {
                    t!("Streaming compressed folder…")
                } else {
                    t!("Streaming folder…")
                }
                .into_owned(),
            ));
            let archive = tempfile::NamedTempFile::new_in(parent)?;
            let mut sink = tokio::fs::File::from_std(archive.reopen()?);
            let result = sftp
                .stream_folder(remote, gzip, &mut sink, |n| {
                    update(TransferUpdate::Bytes(n))
                })
                .await;
            drop(sink);
            match result {
                Ok(bytes) => {
                    update(TransferUpdate::Phase(
                        t!("Checking downloaded archive…").into_owned(),
                    ));
                    let name =
                        archive_member(remote.rsplit('/').next().unwrap_or_default())?.to_owned();
                    let keep = self.conflict.is_none();
                    let cancel = Cancel(Arc::default());
                    let flag = cancel.0.clone();
                    let (archive, stage) = tokio::task::spawn_blocking(move || {
                        let stage = if keep {
                            None
                        } else {
                            Some(tempfile::tempdir_in(archive.path().parent().unwrap())?)
                        };
                        unpack(
                            archive.reopen()?,
                            gzip,
                            &name,
                            stage.as_ref().map(|d| d.path()),
                            &flag,
                        )?;
                        Ok::<_, anyhow::Error>((archive, stage))
                    })
                    .await??;
                    if let (Some(stage), Some(policy)) = (stage, self.conflict) {
                        drop(archive);
                        update(TransferUpdate::Phase(t!("Saving folder…").into_owned()));
                        publish(stage.path(), local, policy).await?;
                    } else {
                        archive.persist_noclobber(local).map_err(|e| e.error)?;
                    }
                    return Ok(bytes);
                }
                Err(error) if error.is::<wqshell_sftp::TarUnavailable>() => {
                    self.mode = TransferMode::Direct
                }
                Err(error) => return Err(error),
            }
        }
        update(TransferUpdate::Phase(
            t!("Downloading with SFTP…").into_owned(),
        ));
        let mut first = true;
        self.direct
            .run_inner(sftp, remote, local, self.conflict, |n| {
                update(if std::mem::take(&mut first) {
                    TransferUpdate::Offset(n)
                } else {
                    TransferUpdate::Bytes(n)
                })
            })
            .await
    }
}

struct Cancel(Arc<AtomicBool>);
impl Drop for Cancel {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

// Never use archive-supplied paths, links, owners or permissions directly.
fn relative_member(raw: &[u8], name: &str) -> anyhow::Result<PathBuf> {
    let path = std::str::from_utf8(raw)?;
    let path = path.strip_prefix("./").unwrap_or(path);
    let mut parts = path.strip_suffix('/').unwrap_or(path).split('/');
    ensure!(
        parts.next() == Some(name),
        "unexpected archive root: {path:?} (expected {name:?})"
    );
    let mut relative = PathBuf::new();
    for part in parts {
        relative.push(archive_member(part)?);
    }
    Ok(relative)
}

fn unpack(
    input: impl Read,
    gzip: bool,
    name: &str,
    dest: Option<&Path>,
    cancel: &AtomicBool,
) -> anyhow::Result<()> {
    let reader: Box<dyn Read + '_> = if gzip {
        Box::new(flate2::read::GzDecoder::new(input))
    } else {
        Box::new(input)
    };
    let mut archive = tar::Archive::new(reader);
    let mut root = false;
    let mut buffer = [0u8; 65536];
    for item in archive.entries()? {
        ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        let mut file = item?;
        let path = relative_member(&file.path_bytes(), name)?;
        let kind = file.header().entry_type();
        ensure!(
            kind.is_dir() || kind.is_file(),
            "unsupported archive item: {}",
            path.display()
        );
        if path.as_os_str().is_empty() {
            ensure!(!root && kind.is_dir(), "invalid archive root");
            root = true;
            continue;
        }
        let mut out = if let Some(base) = dest {
            let target = base.join(path);
            if kind.is_dir() {
                std::fs::create_dir(&target)?;
                continue;
            }
            Some(std::fs::File::create_new(target)?)
        } else {
            None
        };
        let mut left = file.size();
        while left > 0 {
            ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
            let n = file.read(&mut buffer)?;
            ensure!(n > 0, "truncated archive entry");
            if let Some(out) = &mut out {
                std::io::Write::write_all(out, &buffer[..n])?;
            }
            left -= n as u64;
        }
    }
    ensure!(root, "missing archive root");
    let mut reader = archive.into_inner();
    loop {
        ensure!(!cancel.load(Ordering::Relaxed), "cancelled");
        let n = reader.read(&mut buffer)?;
        if n == 0 {
            break;
        }
        ensure!(
            buffer[..n].iter().all(|b| *b == 0),
            "unexpected archive trailer"
        );
    }
    Ok(())
}

// Both transfer paths use a private stage on the destination filesystem.
// Merge regular files only. Never follow links in an existing directory tree.
pub(super) async fn publish(root: &Path, target: &Path, policy: Conflict) -> anyhow::Result<()> {
    use tokio::fs;
    if policy == Conflict::New {
        ensure!(
            matches!(fs::symlink_metadata(target).await, Err(e) if e.kind() == std::io::ErrorKind::NotFound),
            "{}",
            t!("The download destination already exists.")
        );
        return Ok(fs::rename(root, target).await?);
    }
    let mut pending = vec![(root.to_owned(), target.to_owned())];
    while let Some((source, dest)) = pending.pop() {
        match fs::create_dir(&dest).await {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                ensure!(
                    fs::symlink_metadata(&dest).await?.is_dir(),
                    "unsafe directory: {}",
                    dest.display()
                );
            }
            Err(e) => return Err(e.into()),
        }
        let mut entries = fs::read_dir(&source).await?;
        while let Some(entry) = entries.next_entry().await? {
            let to = dest.join(entry.file_name());
            let kind = entry.file_type().await?;
            if kind.is_dir() {
                pending.push((entry.path(), to));
                continue;
            }
            ensure!(kind.is_file(), "invalid staged file");
            match fs::hard_link(entry.path(), &to).await {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                    if policy == Conflict::Skip {
                        continue;
                    }
                    ensure!(
                        fs::symlink_metadata(&to).await?.is_file(),
                        "unsafe destination: {}",
                        to.display()
                    );
                    fs::rename(entry.path(), to).await?;
                }
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sample_and_paths() {
        assert_eq!(classify(b"10 app.js\0"), Some(TransferMode::Gzip));
        assert_eq!(classify(b"10 app.jar\0"), Some(TransferMode::Direct));
        assert_eq!(
            classify(&b"10 app.jar\0".repeat(20)),
            Some(TransferMode::Tar)
        );
        assert_eq!(classify(b"10 app.js"), None);
        for bad in [
            "dir/../bad",
            "dir//bad",
            "/dir/bad",
            "dir/C:bad",
            "other/bad",
            "dir/..\\bad",
        ] {
            assert!(relative_member(bad.as_bytes(), "dir").is_err());
        }
    }
    #[tokio::test]
    async fn merge_files() -> anyhow::Result<()> {
        let a = tempfile::tempdir()?;
        let b = tempfile::tempdir()?;
        std::fs::write(a.path().join("file"), "new")?;
        let path = b.path().join("file");
        std::fs::write(&path, "old")?;
        publish(a.path(), b.path(), Conflict::Skip).await?;
        assert_eq!(std::fs::read_to_string(&path)?, "old");
        publish(a.path(), b.path(), Conflict::Overwrite).await?;
        assert_eq!(std::fs::read_to_string(&path)?, "new");
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires a loopback SSH server with shared scratch space"]
    async fn folder_stream_round_trip() -> anyhow::Result<()> {
        let sftp = Arc::new(
            wqshell_sftp::connect(
                &std::env::var("WQSHELL_TEST_HOST")?,
                std::env::var("WQSHELL_TEST_PORT")?.parse()?,
                &std::env::var("WQSHELL_TEST_USER")?,
                wqshell_sftp::Auth::Key {
                    path: PathBuf::from(std::env::var("WQSHELL_TEST_KEY")?),
                    passphrase: None,
                },
            )
            .await?,
        );
        let root = PathBuf::from(std::env::var("WQSHELL_TEST_DIR")?);
        let local = tempfile::tempdir_in(&root)?;
        let destination = tempfile::tempdir_in(&root)?;

        let source = local.path().join("a folder's test");
        std::fs::create_dir_all(source.join("empty"))?;
        std::fs::write(source.join("config.yaml"), "hello")?;
        for mode in [
            TransferMode::Tar,
            TransferMode::Gzip,
            TransferMode::Auto,
            TransferMode::Direct,
        ] {
            let target = destination.path().join(format!("{mode:?}"));
            let mut job = Folder::new(mode, Some(Conflict::New));
            job.run(&sftp, source.to_str().unwrap(), &target, |_| {})
                .await?;
            if matches!(mode, TransferMode::Tar | TransferMode::Gzip) {
                assert_eq!(
                    job.mode == TransferMode::Direct,
                    std::env::var_os("WQSHELL_NO_TAR").is_some()
                );
            }
            assert!(target.join("empty").is_dir());
            assert_eq!(
                std::fs::read_to_string(target.join("config.yaml"))?,
                "hello"
            );
        }
        let archive = destination.path().join("test.tar.gz");
        Folder::new(TransferMode::Gzip, None)
            .run(&sftp, source.to_str().unwrap(), &archive, |_| {})
            .await?;
        unpack(
            std::fs::File::open(archive)?,
            true,
            "a folder's test",
            None,
            &AtomicBool::new(false),
        )?;
        Ok(())
    }
}

#[cfg(all(test, unix))]
#[test]
fn refuses_symlink_entries() -> anyhow::Result<()> {
    let source = tempfile::tempdir()?;
    let stage = tempfile::tempdir()?;
    std::os::unix::fs::symlink("../outside", source.path().join("link"))?;
    let mut writer = tar::Builder::new(Vec::new());
    writer.follow_symlinks(false);
    writer.append_dir_all("dir", source.path())?;
    assert!(
        unpack(
            writer.into_inner()?.as_slice(),
            false,
            "dir",
            Some(stage.path()),
            &AtomicBool::new(false)
        )
        .is_err()
    );
    assert!(std::fs::symlink_metadata(stage.path().join("link")).is_err());
    Ok(())
}
