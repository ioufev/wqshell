//! Staged single-file transfers.

use super::*;
use std::io::SeekFrom;
use std::sync::Arc;
use std::time::SystemTime;
use tokio::io::AsyncSeekExt as _;

#[derive(Debug)]
pub struct TransferChanged;

impl std::fmt::Display for TransferChanged {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("source or destination changed; start a new transfer")
    }
}

impl std::error::Error for TransferChanged {}

#[derive(Default)]
pub struct DownloadCheckpoint {
    approved: Option<Option<LocalStamp>>,
    pub record: Option<Recorder>,
    partial: Option<(tempfile::NamedTempFile, FileStamp, Option<LocalStamp>)>,
}

#[derive(Default)]
pub struct UploadCheckpoint {
    pub record: Option<Recorder>,
    partial: Option<(RemoteStage, LocalStamp)>,
    confirmed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct LocalStamp {
    size: u64,
    modified: SystemTime,
}

impl LocalStamp {
    fn from_metadata(metadata: std::fs::Metadata) -> anyhow::Result<Self> {
        anyhow::ensure!(metadata.is_file(), "expected a regular file");
        Ok(Self {
            size: metadata.len(),
            modified: metadata.modified()?,
        })
    }

    async fn destination(path: &Path) -> anyhow::Result<Option<Self>> {
        match tokio::fs::symlink_metadata(path).await {
            Ok(metadata) => Ok(Some(Self::from_metadata(metadata)?)),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }
}

pub type Recorder = Box<dyn Fn(&SavedProgress) -> anyhow::Result<()> + Send + Sync>;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
pub struct SavedProgress(Partial);

#[derive(Clone, serde::Serialize, serde::Deserialize)]
enum Partial {
    Download(std::path::PathBuf, FileStamp, Option<LocalStamp>),
    Upload(String, LocalStamp, Option<UploadTarget>, u64),
}

impl SavedProgress {
    pub fn upload_stage(&self) -> Option<&str> {
        match &self.0 {
            Partial::Upload(path, ..) => Some(path),
            _ => None,
        }
    }

    /// Discard never needs to reopen the file for writing.
    pub fn discard_download(&self, local: &Path) -> anyhow::Result<()> {
        let Partial::Download(path, ..) = &self.0 else {
            return Err(TransferChanged.into());
        };
        remove_partial(path, local)
    }

    pub fn download(&self, local: &Path) -> anyhow::Result<DownloadCheckpoint> {
        let Partial::Download(path, source, target) = &self.0 else {
            return Err(TransferChanged.into());
        };
        let name = path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        anyhow::ensure!(
            path.parent() == local.parent()
                && path != local
                && name.starts_with(".wqshell-")
                && name.ends_with(".part")
                && path.symlink_metadata()?.is_file(),
            TransferChanged
        );
        let file = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(path)?;
        let mut temp = tempfile::TempPath::try_from_path(path)?;
        temp.disable_cleanup(true);
        Ok(DownloadCheckpoint {
            approved: None,
            partial: Some((
                tempfile::NamedTempFile::from_parts(file, temp),
                source.clone(),
                *target,
            )),
            record: None,
        })
    }

    pub fn upload(
        &self,
        remote: &str,
        session: &Arc<Sftp>,
    ) -> anyhow::Result<(UploadCheckpoint, Option<UploadTarget>)> {
        let Partial::Upload(path, source, target, confirmed) = &self.0 else {
            return Err(TransferChanged.into());
        };
        let parent = remote.rsplit_once('/').map_or("", |(parent, _)| parent);
        let id = path
            .strip_prefix(&format!("{parent}/.wqshell-"))
            .and_then(|s| s.strip_suffix(".part"))
            .ok_or(TransferChanged)?;
        anyhow::ensure!(
            uuid::Uuid::parse_str(id).is_ok() && remote != path && *confirmed <= source.size,
            TransferChanged
        );
        Ok((
            UploadCheckpoint {
                partial: Some((
                    RemoteStage {
                        path: path.clone(),
                        session: Arc::downgrade(session),
                        runtime: tokio::runtime::Handle::current(),
                        keep: true,
                    },
                    *source,
                )),
                confirmed: *confirmed,
                record: None,
            },
            target.clone(),
        ))
    }
}

struct RemoteStage {
    keep: bool,
    path: String,
    session: std::sync::Weak<Sftp>,
    runtime: tokio::runtime::Handle,
}

impl Drop for RemoteStage {
    fn drop(&mut self) {
        if self.keep {
            return;
        }
        let Some(session) = self.session.upgrade() else {
            return;
        };
        let path = self.path.clone();
        self.runtime.spawn(async move {
            let _ = session.remove_file(&path).await;
        });
    }
}

fn remove_partial(path: &Path, local: &Path) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    anyhow::ensure!(
        path.parent() == local.parent()
            && path != local
            && name
                .strip_prefix(".wqshell-")
                .and_then(|n| n.strip_suffix(".part"))
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|c| c.is_ascii_alphanumeric())),
        TransferChanged
    );
    let result = path.symlink_metadata().and_then(|meta| {
        if !meta.is_file() {
            return Err(std::io::Error::other("Invalid download temporary file"));
        }
        std::fs::remove_file(path)
    });
    match result {
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        other => Ok(other?),
    }
}

impl DownloadCheckpoint {
    /// Capture the destination before queueing, including the absence of a file.
    pub fn for_destination(path: &Path) -> anyhow::Result<Self> {
        let target = match std::fs::symlink_metadata(path) {
            Ok(metadata) => Some(LocalStamp::from_metadata(metadata)?),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
            Err(error) => return Err(error.into()),
        };
        Ok(Self {
            approved: Some(target),
            ..Default::default()
        })
    }

    async fn checked_target(&self, path: &Path) -> anyhow::Result<Option<LocalStamp>> {
        let target = LocalStamp::destination(path).await?;
        if self.partial.is_none() && self.approved.is_some_and(|expected| expected != target) {
            return Err(TransferChanged.into());
        }
        Ok(target)
    }

    pub fn discard_download(&mut self, local: &Path) -> anyhow::Result<()> {
        if let Some((temp, ..)) = &mut self.partial {
            temp.disable_cleanup(true);
            remove_partial(temp.path(), local)?;
            self.partial = None;
        }
        Ok(())
    }

    pub fn discard(&mut self) {
        if let Some((mut temp, _, _)) = self.partial.take() {
            temp.disable_cleanup(false);
        }
    }
}

impl UploadCheckpoint {
    pub async fn cancel(&mut self, session: &Arc<Sftp>) -> anyhow::Result<()> {
        if let Some((stage, _)) = self.partial.as_mut() {
            session.remove_stage(&stage.path).await?;
            stage.keep = true;
        }
        self.partial = None;
        Ok(())
    }
}

impl Sftp {
    pub async fn download_resumable(
        &self,
        remote: &str,
        local: &Path,
        checkpoint: &mut DownloadCheckpoint,
        mut progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        let mut input = self.session.open(remote).await?;
        let stamp = file_stamp(&input.metadata().await?).context("remote file size unavailable")?;
        let target = checkpoint.checked_target(local).await?;
        if let Some((_, previous, destination)) = &checkpoint.partial {
            if (previous, destination) != (&stamp, &target) {
                checkpoint.discard();
                return Err(TransferChanged.into());
            }
            if stamp.modified.is_none() {
                checkpoint.discard();
            }
        }
        if checkpoint.partial.is_none() {
            let parent = local
                .parent()
                .filter(|path| !path.as_os_str().is_empty())
                .unwrap_or(Path::new("."));
            let partial = tempfile::Builder::new()
                .prefix(".wqshell-")
                .suffix(".part")
                .tempfile_in(parent)?;
            checkpoint.partial = Some((partial, stamp.clone(), target));
        }
        let (partial, _, _) = checkpoint.partial.as_mut().unwrap();
        if let Some(record) = &checkpoint.record {
            record(&SavedProgress(Partial::Download(
                partial.path().into(),
                stamp.clone(),
                target,
            )))?;
            partial.disable_cleanup(true);
        }
        let mut output = tokio::fs::File::from_std(partial.reopen()?);
        let offset = output.metadata().await?.len();
        validate_offset(offset, stamp.size)?;
        input.seek(SeekFrom::Start(offset)).await?;
        output.seek(SeekFrom::Start(offset)).await?;
        let complete =
            copy_remaining(&mut input, &mut output, offset, stamp.size, &mut progress).await?;
        output.sync_all().await?;
        drop(output);
        let source = file_stamp(&input.metadata().await?);
        input.close().await?;
        if source.as_ref() != Some(&stamp)
            || file_stamp(&self.session.metadata(remote).await?).as_ref() != Some(&stamp)
            || LocalStamp::destination(local).await? != target
        {
            checkpoint.discard();
            return Err(TransferChanged.into());
        }
        let (partial, stamp, target) = checkpoint.partial.take().unwrap();
        let published = if target.is_some() {
            partial.persist(local)
        } else {
            partial.persist_noclobber(local)
        };
        if let Err(error) = published {
            checkpoint.partial = Some((error.file, stamp, target));
            return Err(error.error).context("cannot publish the downloaded file");
        }
        Ok(complete)
    }

    pub async fn upload_resumable(
        self: &Arc<Self>,
        local: &Path,
        remote: &str,
        target: Option<&UploadTarget>,
        checkpoint: &mut UploadCheckpoint,
        mut progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        if let Some((stage, _)) = &mut checkpoint.partial {
            stage.session = Arc::downgrade(self);
        }
        let mut input = tokio::fs::File::open(local).await?;
        let source = LocalStamp::from_metadata(input.metadata().await?)?;
        if self.upload_target(remote).await?.as_ref() != target
            || checkpoint
                .partial
                .as_ref()
                .is_some_and(|(_, stamp)| *stamp != source)
        {
            checkpoint.cancel(self).await?;
            return Err(TransferChanged.into());
        }

        let resumed = if let Some((stage, _)) = &checkpoint.partial {
            self.upload_target(&stage.path).await?
        } else {
            None
        };
        let (mut output, offset) = if let Some(staged) = resumed {
            let stage = &checkpoint.partial.as_ref().unwrap().0;
            anyhow::ensure!(
                staged.regular,
                "upload staging path is no longer a regular file"
            );
            let offset = staged
                .stamp
                .context("upload staging size unavailable")?
                .size;
            validate_offset(offset, source.size)?;
            let output = self
                .session
                .open_with_flags(&stage.path, OpenFlags::WRITE)
                .await?;
            (output, offset.min(checkpoint.confirmed))
        } else {
            let parent = remote.rsplit_once('/').map_or("", |(parent, _)| parent);
            let path = format!("{parent}/.wqshell-{}.part", uuid::Uuid::new_v4());
            let output = self
                .session
                .open_with_flags(
                    &path,
                    OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                )
                .await?;
            checkpoint.partial = Some((
                RemoteStage {
                    path,
                    session: Arc::downgrade(self),
                    keep: false,
                    runtime: tokio::runtime::Handle::current(),
                },
                source,
            ));
            (output, 0)
        };

        let stage = &mut checkpoint.partial.as_mut().unwrap().0;
        let save = |n| -> anyhow::Result<()> {
            if let Some(record) = &checkpoint.record {
                record(&SavedProgress(Partial::Upload(
                    stage.path.clone(),
                    source,
                    target.cloned(),
                    n,
                )))?;
            }
            Ok(())
        };
        save(offset)?;
        stage.keep = checkpoint.record.is_some();
        input.seek(SeekFrom::Start(offset)).await?;
        output.seek(SeekFrom::Start(offset)).await?;
        checkpoint.confirmed = offset;
        while checkpoint.confirmed < source.size {
            // Checkpoint only bytes acknowledged by the server.
            let end = checkpoint
                .confirmed
                .saturating_add(4 * 1024 * 1024)
                .min(source.size);
            checkpoint.confirmed = copy_remaining(
                &mut input,
                &mut output,
                checkpoint.confirmed,
                end,
                &mut progress,
            )
            .await?;
            save(checkpoint.confirmed)?;
        }
        let complete = checkpoint.confirmed;
        output.close().await?;
        let staged_path = &checkpoint.partial.as_ref().unwrap().0.path;
        if LocalStamp::from_metadata(input.metadata().await?)? != source
            || LocalStamp::from_metadata(tokio::fs::metadata(local).await?)? != source
            || self.upload_target(remote).await?.as_ref() != target
        {
            checkpoint.cancel(self).await?;
            return Err(TransferChanged.into());
        }
        let staged = self.upload_target(staged_path).await?;
        anyhow::ensure!(
            staged
                .and_then(|target| target.stamp)
                .is_some_and(|stamp| stamp.size == source.size),
            "staged upload size does not match the source"
        );
        if let Some(target) = target {
            if !self
                .replace_uploaded_file(staged_path, remote, target)
                .await?
            {
                checkpoint.cancel(self).await?;
                return Err(TransferChanged.into());
            }
        } else {
            self.publish_new_upload(staged_path, remote).await?;
        }
        // Both rename and hardlink publication consumed the temporary name.
        // A delayed Drop cleanup must never remove a newly created file there.
        if let Some((mut stage, _)) = checkpoint.partial.take() {
            stage.keep = true;
        }
        Ok(complete)
    }
}

fn validate_offset(offset: u64, total: u64) -> anyhow::Result<()> {
    anyhow::ensure!(offset <= total, "partial file exceeds the source size");
    Ok(())
}

async fn copy_remaining(
    input: &mut (impl tokio::io::AsyncRead + Unpin),
    output: &mut (impl tokio::io::AsyncWrite + Unpin),
    offset: u64,
    total: u64,
    progress: &mut impl FnMut(u64),
) -> anyhow::Result<u64> {
    let mut transferred = offset;
    let mut buffer = vec![0u8; CHUNK];
    progress(transferred);
    while transferred < total {
        let limit = (total - transferred).min(CHUNK as u64) as usize;
        let read = input.read(&mut buffer[..limit]).await?;
        anyhow::ensure!(read > 0, "source ended before the expected size");
        output.write_all(&buffer[..read]).await?;
        transferred += read as u64;
        progress(transferred);
    }
    output.flush().await?;
    Ok(transferred)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn queued_download_rejects_new_or_changed_destination() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("file");
        let first = DownloadCheckpoint::for_destination(&path).unwrap();
        std::fs::write(&path, "created").unwrap();
        assert!(
            first
                .checked_target(&path)
                .await
                .unwrap_err()
                .is::<TransferChanged>()
        );
        let second = DownloadCheckpoint::for_destination(&path).unwrap();
        assert!(second.checked_target(&path).await.is_ok());
        std::fs::write(&path, "changed length").unwrap();
        assert!(
            second
                .checked_target(&path)
                .await
                .unwrap_err()
                .is::<TransferChanged>()
        );
    }

    #[tokio::test]
    async fn copies_only_remaining_bytes_and_rejects_short_sources() {
        let mut output = b"abc".to_vec();
        let mut progress = Vec::new();
        assert_eq!(
            copy_remaining(&mut &b"def"[..], &mut output, 3, 6, &mut |n| progress
                .push(n))
            .await
            .unwrap(),
            6
        );
        assert_eq!(output, b"abcdef");
        assert_eq!(progress, [3, 6]);
        assert!(
            copy_remaining(&mut &b"d"[..], &mut output, 3, 6, &mut |_| {})
                .await
                .is_err()
        );
        assert!(validate_offset(7, 6).is_err());
    }
}

#[test]
fn restored_download_must_be_a_regular_sibling_stage() {
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("final");
    let path = dir.path().join(".wqshell-test.part");
    std::fs::write(&path, b"temp").unwrap();
    let saved = SavedProgress(Partial::Download(
        path.clone(),
        FileStamp {
            size: 6,
            modified: Some(1),
        },
        None,
    ));
    assert!(saved.download(&dest).is_ok());
    assert!(saved.discard_download(&path).is_err());
    assert!(
        saved
            .discard_download(&dir.path().join("other/final"))
            .is_err()
    );
    std::fs::write(&dest, b"keep").unwrap();
    saved.discard_download(&dest).unwrap();
    assert!(!path.exists());
    saved.discard_download(&dest).unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"keep");
    std::fs::write(&path, b"temp").unwrap();
    assert!(path.exists());
    assert!(saved.download(&path).is_err());
    assert!(saved.download(&dir.path().join("other/final")).is_err());
    #[cfg(unix)]
    {
        std::fs::remove_file(&path).unwrap();
        std::os::unix::fs::symlink(&dest, &path).unwrap();
        assert!(saved.download(&dest).is_err());
        assert!(saved.discard_download(&dest).is_err());
    }
}
