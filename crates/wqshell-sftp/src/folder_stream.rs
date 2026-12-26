//! Read-only directory operations over a separate SSH exec channel.
use super::{Sftp, TarUnavailable};
use anyhow::{Context, ensure};
use russh::{ChannelMsg, ChannelWriteHalf, client::Msg};
use std::time::Duration;
use tokio::io::{AsyncWrite, AsyncWriteExt};

struct Session(Option<ChannelWriteHalf<Msg>>);

impl Drop for Session {
    fn drop(&mut self) {
        if let Some(writer) = self.0.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            runtime.spawn(async move {
                let _ = writer.close().await;
            });
        }
    }
}

fn quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn folder_args(remote: &str) -> anyhow::Result<(String, String)> {
    let (parent, name) = remote
        .trim_end_matches('/')
        .rsplit_once('/')
        .context("missing folder name")?;
    ensure!(
        remote.starts_with('/')
            && !name.is_empty()
            && !matches!(name, "." | "..")
            && !remote.contains('\0'),
        "invalid remote folder"
    );
    Ok((
        quote(if parent.is_empty() { "/" } else { parent }),
        quote(&format!("./{name}")),
    ))
}

impl Sftp {
    async fn read_command(
        &self,
        command: String,
        output: &mut (impl AsyncWrite + Unpin),
        limit: u64,
        mut report: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        ensure!(
            !self.is_elevated(),
            "cannot stream an elevated SFTP session"
        );
        let (mut reader, writer) = self.handle.channel_open_session().await?.split();
        let session = Session(Some(writer));
        session.0.as_ref().unwrap().exec(true, command).await?;
        let mut total = 0u64;
        let mut status = None;
        let mut errors = Vec::new();
        while let Some(message) = reader.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    total = total
                        .checked_add(data.len() as u64)
                        .context("stream overflow")?;
                    ensure!(total <= limit, "directory sample too large");
                    output.write_all(&data).await?;
                    report(total);
                }
                ChannelMsg::ExtendedData { data, .. } => {
                    errors.extend_from_slice(&data[..data.len().min(4096 - errors.len())]);
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Failure if total == 0 => return Err(TarUnavailable.into()),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        if status == Some(127) && total == 0 {
            return Err(TarUnavailable.into());
        }
        ensure!(
            status == Some(0),
            "remote folder command failed ({status:?}): {}",
            String::from_utf8_lossy(&errors).trim()
        );
        output.flush().await?;
        Ok(total)
    }

    /// NUL-terminated size/name pairs. Slow or unsupported find falls back to SFTP.
    pub async fn folder_sample(&self, remote: &str) -> Option<Vec<u8>> {
        let (parent, name) = folder_args(remote).ok()?;
        let command = format!(r#"cd {parent} && LC_ALL=C find {name} -type f -printf '%s %f\0'"#);
        let mut sample = Vec::new();
        tokio::time::timeout(
            Duration::from_secs(4),
            self.read_command(command, &mut sample, 512 * 1024, |_| {}),
        )
        .await
        .ok()?
        .ok()?;
        Some(sample)
    }

    pub async fn stream_folder(
        &self,
        remote: &str,
        gzip: bool,
        file: &mut tokio::fs::File,
        report: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        let (parent, name) = folder_args(remote)?;
        let flags = if gzip { "-czf" } else { "-cf" };
        let gzip_check = if gzip {
            "command -v gzip >/dev/null 2>&1 || exit 127;"
        } else {
            ""
        };
        let command = format!(
            "unset TAR_OPTIONS; export COPYFILE_DISABLE=1; command -v tar >/dev/null 2>&1 || exit 127; {gzip_check} cd {parent} && exec tar {flags} - {name}"
        );
        self.read_command(command, file, u64::MAX, report).await
    }
}
