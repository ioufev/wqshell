//! Staged single-file transfers. Checkpoints belong to the current application session.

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
    partial: Option<(tempfile::NamedTempFile, FileStamp, Option<LocalStamp>)>,
}

#[derive(Default)]
pub struct UploadCheckpoint {
    partial: Option<(RemoteStage, LocalStamp)>,
    confirmed: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

struct RemoteStage {
    path: String,
    session: Arc<Sftp>,
    runtime: tokio::runtime::Handle,
}

impl Drop for RemoteStage {
    fn drop(&mut self) {
        let session = self.session.clone();
        let path = self.path.clone();
        self.runtime.spawn(async move {
            let _ = session.remove_file(&path).await;
        });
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
        let target = LocalStamp::destination(local).await?;
        if let Some((_, previous, destination)) = &checkpoint.partial {
            if (previous, destination) != (&stamp, &target) {
                checkpoint.partial = None;
                return Err(TransferChanged.into());
            }
            if stamp.modified.is_none() {
                checkpoint.partial = None;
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
        let (partial, _, _) = checkpoint.partial.as_ref().unwrap();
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
            checkpoint.partial = None;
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
            stage.session = self.clone();
        }
        let mut input = tokio::fs::File::open(local).await?;
        let source = LocalStamp::from_metadata(input.metadata().await?)?;
        if self.upload_target(remote).await?.as_ref() != target
            || checkpoint
                .partial
                .as_ref()
                .is_some_and(|(_, stamp)| *stamp != source)
        {
            checkpoint.partial = None;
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
                    session: self.clone(),
                    runtime: tokio::runtime::Handle::current(),
                },
                source,
            ));
            (output, 0)
        };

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
        }
        let complete = checkpoint.confirmed;
        output.close().await?;
        let staged_path = &checkpoint.partial.as_ref().unwrap().0.path;
        if LocalStamp::from_metadata(input.metadata().await?)? != source
            || LocalStamp::from_metadata(tokio::fs::metadata(local).await?)? != source
            || self.upload_target(remote).await?.as_ref() != target
        {
            checkpoint.partial = None;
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
                checkpoint.partial = None;
                return Err(TransferChanged.into());
            }
        } else {
            self.publish_new_upload(staged_path, remote).await?;
        }
        checkpoint.partial = None;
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
