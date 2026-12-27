//! SFTP file operations over an authenticated SSH connection.

mod folder_stream;
mod resumable;
pub use resumable::{DownloadCheckpoint, SavedProgress, TransferChanged, UploadCheckpoint};

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use russh::Disconnect;
use russh::client::Handle;
use russh_sftp::client::{SftpSession, error::Error as SftpError};
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, StatusCode};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt};
pub use wqshell_ssh::Auth;
use wqshell_ssh::{ClientHandler, open_handle, open_handle_through};

const CHUNK: usize = 64 * 1024;
const MAX_TEXT_SIZE: u64 = 5 * 1024 * 1024;
const REMOTE_FILE_CHANGED: &str = "remote file changed; reload before saving";

/// The size and modification time of a remote file.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FileStamp {
    pub size: u64,
    pub modified: Option<u64>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum TextEncoding {
    #[default]
    Utf8,
    Utf8Bom,
    Utf16Le,
    Utf16Be,
    Gb18030,
}

impl TextEncoding {
    pub const ALL: [Self; 5] = [
        Self::Utf8,
        Self::Utf8Bom,
        Self::Utf16Le,
        Self::Utf16Be,
        Self::Gb18030,
    ];

    pub fn label(self) -> &'static str {
        match self {
            Self::Utf8 => "UTF-8",
            Self::Utf8Bom => "UTF-8 BOM",
            Self::Utf16Le => "UTF-16 LE",
            Self::Utf16Be => "UTF-16 BE",
            Self::Gb18030 => "GB18030",
        }
    }
}

/// A decoded remote text file and its on-disk format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    pub original: Arc<[u8]>,
    pub text: String,
    pub stamp: FileStamp,
    pub bom: bool,
    pub crlf: bool,
    pub preview: bool,
    pub encoding: TextEncoding,
}

/// One remote directory entry, ready for display.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub size: u64,
    /// Modification time as seconds since the Unix epoch, when reported.
    pub modified: Option<u64>,
    pub permissions: Option<String>,
    pub owner: Option<String>,
    pub group: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct UploadTarget {
    pub regular: bool,
    pub directory: bool,
    pub stamp: Option<FileStamp>,
}

/// A live SFTP channel on a shared or dedicated SSH connection.
pub struct Sftp {
    session: SftpSession,
    handle: Arc<Handle<ClientHandler>>,
    elevated: bool,
    shared: Option<Arc<wqshell_ssh::Transport>>,
    /// The jump chain carrying this session, kept alive until close.
    jumps: Vec<Handle<ClientHandler>>,
}

impl std::fmt::Debug for Sftp {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Sftp").finish_non_exhaustive()
    }
}

/// Connect, authenticate and start the SFTP subsystem.
/// Must run inside a tokio runtime.
pub async fn connect(host: &str, port: u16, username: &str, auth: Auth) -> anyhow::Result<Sftp> {
    tokio::time::timeout(
        Duration::from_secs(30),
        connect_inner(host, port, username, auth),
    )
    .await
    .with_context(|| format!("connection to {host}:{port} timed out"))?
}

async fn connect_inner(host: &str, port: u16, username: &str, auth: Auth) -> anyhow::Result<Sftp> {
    let handle = open_handle(host, port, username, auth).await?;
    open_sftp(handle, Vec::new()).await
}

/// Connect to `host` through a chain of jump hosts (ProxyJump), ordered from
/// the client outward. The chain is owned by the returned session and
/// disconnected when it closes. An empty chain connects directly.
pub async fn connect_jumps(
    jumps: &[wqshell_ssh::JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
) -> anyhow::Result<Sftp> {
    tokio::time::timeout(
        Duration::from_secs(30) * (jumps.len() as u32 + 1),
        connect_jumps_inner(jumps, host, port, username, auth),
    )
    .await
    .with_context(|| format!("connection to {host}:{port} timed out"))?
}

async fn connect_jumps_inner(
    jumps: &[wqshell_ssh::JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
) -> anyhow::Result<Sftp> {
    let mut handles: Vec<Handle<ClientHandler>> = Vec::new();
    for hop in jumps {
        let handle = match handles.last() {
            None => open_handle(&hop.host, hop.port, &hop.username, hop.auth.clone()).await?,
            Some(prev) => {
                open_handle_through(prev, &hop.host, hop.port, &hop.username, hop.auth.clone())
                    .await?
            }
        };
        handles.push(handle);
    }
    let handle = match handles.last() {
        None => open_handle(host, port, username, auth).await?,
        Some(prev) => open_handle_through(prev, host, port, username, auth).await?,
    };
    open_sftp(handle, handles).await
}

async fn open_sftp(
    handle: Handle<ClientHandler>,
    jumps: Vec<Handle<ClientHandler>>,
) -> anyhow::Result<Sftp> {
    open_channel(Arc::new(handle), jumps, None).await
}

/// Open a subsystem without a second network connection or authentication.
pub async fn connect_shared(transport: Arc<wqshell_ssh::Transport>) -> anyhow::Result<Sftp> {
    tokio::time::timeout(
        Duration::from_secs(12),
        open_channel(transport.handle().clone(), Vec::new(), Some(transport)),
    )
    .await
    .context("shared SFTP channel timed out")?
}

async fn open_channel(
    handle: Arc<Handle<ClientHandler>>,
    jumps: Vec<Handle<ClientHandler>>,
    shared: Option<Arc<wqshell_ssh::Transport>>,
) -> anyhow::Result<Sftp> {
    let channel = handle
        .channel_open_session()
        .await
        .context("cannot open a session channel")?;
    channel
        .request_subsystem(true, "sftp")
        .await
        .context("the server rejected the SFTP subsystem")?;
    let session = SftpSession::new(channel.into_stream())
        .await
        .map_err(|err| anyhow!("cannot start the SFTP session: {err}"))?;
    Ok(Sftp {
        session,
        handle,
        shared,
        elevated: false,
        jumps,
    })
}

#[derive(Debug)]
pub struct SudoPasswordRequired;

impl std::fmt::Display for SudoPasswordRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the remote sudo command requires a password")
    }
}

impl std::error::Error for SudoPasswordRequired {}

pub fn is_remote_permission_denied(error: &anyhow::Error) -> bool {
    error.chain().any(|cause| {
        let status_error = cause.downcast_ref::<SftpError>().or_else(|| {
            cause.downcast_ref::<std::io::Error>()?.get_ref()?.downcast_ref::<SftpError>()
        });
        matches!(status_error, Some(SftpError::Status(status)) if status.status_code == StatusCode::PermissionDenied)
    })
}

fn sudo_sftp_command(prompt: &str, ready: &str) -> String {
    format!(
        concat!(
            "for sftp in /usr/lib/openssh/sftp-server /usr/libexec/openssh/sftp-server ",
            "/usr/lib/ssh/sftp-server /usr/libexec/sftp-server; do ",
            "if [ -x \"$sftp\" ]; then exec /usr/bin/sudo -S -p '{}' -u root -- /bin/sh -c ",
            "'printf \"%s\\n\" \"$1\" >&2; exec \"$2\"' sh '{}' \"$sftp\"; fi; done; ",
            "printf '%s\\n' 'OpenSSH sftp-server executable not found' >&2; exit 1"
        ),
        prompt, ready
    )
}

impl Sftp {
    pub fn is_elevated(&self) -> bool {
        self.elevated
    }

    /// Start an independent, sudo-authorized SFTP channel on the existing SSH connection.
    pub async fn elevate(&self, password: Option<String>) -> anyhow::Result<Self> {
        let password = password.map(zeroize::Zeroizing::new);
        let token = uuid::Uuid::new_v4();
        let prompt = format!("wqshell-sudo-password-{token}");
        let ready = format!("wqshell-sudo-ready-{token}");
        let mut channel =
            tokio::time::timeout(Duration::from_secs(10), self.handle.channel_open_session())
                .await
                .context("opening the sudo SSH channel timed out")??;
        let setup = tokio::time::timeout(Duration::from_secs(15), async {
            channel
                .exec(true, sudo_sftp_command(&prompt, &ready))
                .await?;
            let mut stderr = Vec::new();
            let mut sent_password = false;
            while let Some(message) = channel.wait().await {
                match message {
                    russh::ChannelMsg::ExtendedData { data, ext: 1 } => {
                        stderr.extend_from_slice(&data);
                        anyhow::ensure!(stderr.len() <= 8192, "too much output from sudo");
                        let output = String::from_utf8_lossy(&stderr);
                        if output.contains(&ready) {
                            return Ok(());
                        }
                        if output.contains(&prompt) {
                            let password = password.as_ref().ok_or(SudoPasswordRequired)?;
                            anyhow::ensure!(!sent_password, "sudo rejected the password");
                            anyhow::ensure!(
                                !password.contains(['\r', '\n', '\0']),
                                "invalid sudo password"
                            );
                            let mut line = password.as_bytes().to_vec();
                            line.push(b'\n');
                            channel.data_bytes(line).await?;
                            sent_password = true;
                            stderr.clear();
                        }
                    }
                    russh::ChannelMsg::Eof | russh::ChannelMsg::Close => break,
                    _ => {}
                }
            }
            bail!(
                "sudo could not start the file session: {}",
                String::from_utf8_lossy(&stderr).trim()
            )
        })
        .await
        .context("waiting for sudo timed out")
        .and_then(|result| result);
        if let Err(error) = setup {
            let _ = channel.eof().await;
            let _ = channel.close().await;
            return Err(error);
        }
        let session = tokio::time::timeout(
            Duration::from_secs(15),
            SftpSession::new(channel.into_stream()),
        )
        .await
        .context("starting the elevated SFTP protocol timed out")??;
        Ok(Self {
            session,
            handle: self.handle.clone(),
            elevated: true,
            shared: self.shared.clone(),
            jumps: Vec::new(),
        })
    }

    /// Resolve a path (including `~` and `.`) to an absolute remote path.
    pub async fn canonicalize(&self, path: &str) -> anyhow::Result<String> {
        tokio::time::timeout(Duration::from_secs(30), self.session.canonicalize(path))
            .await
            .map_err(|_| anyhow!("resolving {path} timed out"))?
            .map_err(|err| anyhow!("cannot resolve {path}: {err}"))
    }

    /// Follow symlinks when deciding whether a path can be browsed.
    pub async fn is_directory(&self, path: &str) -> anyhow::Result<bool> {
        let attrs = tokio::time::timeout(Duration::from_secs(30), self.session.metadata(path))
            .await
            .map_err(|_| anyhow!("inspecting {path} timed out"))?
            .with_context(|| format!("cannot inspect {path}"))?;
        Ok(attrs.is_dir())
    }

    /// List a directory, directories first then names, case-insensitively.
    pub async fn list_dir(&self, path: &str) -> anyhow::Result<Vec<Entry>> {
        let read_dir = tokio::time::timeout(Duration::from_secs(30), self.session.read_dir(path))
            .await
            .map_err(|_| anyhow!("listing {path} timed out"))?
            .with_context(|| format!("cannot list {path}"))?;
        let mut entries: Vec<Entry> = read_dir
            .map(|entry| {
                let metadata = entry.metadata();
                let (owner, group) = longname_owner_group(entry.longname()).unwrap_or_default();
                Entry {
                    name: entry.file_name(),
                    path: entry.path(),
                    is_dir: entry.file_type().is_dir(),
                    is_symlink: entry.file_type().is_symlink(),
                    size: metadata.len(),
                    modified: metadata.mtime.map(u64::from),
                    permissions: format_permissions(&metadata, entry.file_type()),
                    owner: display_id(metadata.user.as_deref(), owner, metadata.uid),
                    group: display_id(metadata.group.as_deref(), group, metadata.gid),
                }
            })
            .collect();
        sort_entries(&mut entries);
        Ok(entries)
    }

    /// Read a UTF-8 text file, following symlinks and normalizing uniform CRLF.
    pub async fn read_text(&self, path: &str) -> anyhow::Result<TextFile> {
        tokio::time::timeout(
            Duration::from_secs(30),
            self.read_text_inner(path, false, false),
        )
        .await
        .map_err(|_| anyhow!("reading text from {path} timed out"))?
    }

    /// Open large logs as a bounded, read-only tail.
    pub async fn open_editor_text(
        &self,
        path: &str,
        allow_preview: bool,
    ) -> anyhow::Result<TextFile> {
        tokio::time::timeout(
            Duration::from_secs(30),
            self.read_text_inner(path, allow_preview, true),
        )
        .await
        .context("reading remote text timed out")?
    }

    async fn read_text_inner(
        &self,
        path: &str,
        allow_preview: bool,
        allow_legacy_encoding: bool,
    ) -> anyhow::Result<TextFile> {
        // SFTP STAT follows symlinks, unlike LSTAT.
        let metadata = self
            .session
            .metadata(path)
            .await
            .map_err(|err| anyhow!("cannot stat {path}: {err}"))?;
        if metadata.is_dir() {
            bail!("cannot read {path}: path is a directory");
        }
        let preview = allow_preview && metadata.size.is_some_and(|size| size > MAX_TEXT_SIZE);
        if !preview && metadata.size.is_some_and(|size| size > MAX_TEXT_SIZE) {
            bail!("cannot read {path}: file exceeds the maximum text size of 5 MiB");
        }

        let mut remote_file = self
            .session
            .open(path)
            .await
            .map_err(|err| anyhow!("cannot open {path} for reading: {err}"))?;
        let limit = if preview { 256 * 1024 } else { MAX_TEXT_SIZE };
        let mut signature = [0; 2];
        if preview {
            remote_file.read_exact(&mut signature).await?;
            let start = metadata.size.unwrap() - limit;
            remote_file.seek(std::io::SeekFrom::Start(start)).await?;
        }
        let mut bytes = Vec::new();
        if let Some(size) = metadata.size {
            bytes.reserve(size.min(limit) as usize);
        }
        let mut buffer = vec![0u8; CHUNK];
        loop {
            let remaining = (limit + u64::from(!preview)).saturating_sub(bytes.len() as u64);
            if remaining == 0 {
                break;
            }
            let chunk = remaining.min(buffer.len() as u64) as usize;
            let read = remote_file
                .read(&mut buffer[..chunk])
                .await
                .map_err(|err| anyhow!("cannot read {path}: {err}"))?;
            if read == 0 {
                break;
            }
            if bytes.len() as u64 + read as u64 > MAX_TEXT_SIZE {
                bail!("cannot read {path}: file exceeds the maximum text size of 5 MiB");
            }
            bytes.extend_from_slice(&buffer[..read]);
        }
        remote_file
            .close()
            .await
            .map_err(|err| anyhow!("cannot close {path} after reading: {err}"))?;

        let utf16 = if preview {
            &signature
        } else {
            bytes.get(..2).unwrap_or(&[])
        };
        let wide_encoding = match utf16 {
            [0xff, 0xfe] => Some(TextEncoding::Utf16Le),
            [0xfe, 0xff] => Some(TextEncoding::Utf16Be),
            _ => None,
        };
        let start = if preview && wide_encoding.is_none() {
            bytes.iter().position(|&byte| byte == b'\n').map_or_else(
                || {
                    bytes
                        .iter()
                        .take_while(|&&byte| byte & 0xc0 == 0x80)
                        .count()
                },
                |index| index + 1,
            )
        } else {
            0
        };
        let bytes_to_decode = &bytes[start..];
        let encoding = wide_encoding.unwrap_or_else(|| {
            if bytes_to_decode.starts_with(&[0xef, 0xbb, 0xbf]) {
                TextEncoding::Utf8Bom
            } else if allow_legacy_encoding && std::str::from_utf8(bytes_to_decode).is_err() {
                TextEncoding::Gb18030
            } else {
                TextEncoding::Utf8
            }
        });
        let bytes_to_decode = if preview && wide_encoding.is_some() {
            let newline = if encoding == TextEncoding::Utf16Le {
                [10, 0]
            } else {
                [0, 10]
            };
            let start = bytes_to_decode
                .chunks_exact(2)
                .position(|word| word == newline)
                .map_or(0, |index| (index + 1) * 2);
            &bytes_to_decode[start..]
        } else {
            bytes_to_decode
        };
        let (text, crlf) = decode_with_encoding(bytes_to_decode, encoding)
            .with_context(|| format!("cannot decode {path}"))?;
        let bom = encoding == TextEncoding::Utf8Bom;
        Ok(TextFile {
            text,
            stamp: FileStamp {
                size: bytes.len() as u64,
                modified: metadata.mtime.map(u64::from),
            },
            original: bytes.into(),
            bom,
            crlf,
            preview,
            encoding,
        })
    }

    /// Stage the complete edit before atomically replacing its remote target.
    pub async fn write_text(
        &self,
        path: &str,
        text: &str,
        expected: &FileStamp,
        bom: bool,
        crlf: bool,
    ) -> anyhow::Result<FileStamp> {
        let encoding = if bom {
            TextEncoding::Utf8Bom
        } else {
            TextEncoding::Utf8
        };
        self.write_editor_text(path, text, expected, encoding, crlf)
            .await
    }

    pub async fn write_editor_text(
        &self,
        path: &str,
        text: &str,
        expected: &FileStamp,
        encoding: TextEncoding,
        crlf: bool,
    ) -> anyhow::Result<FileStamp> {
        self.write_checked_edit(path, text, expected, encoding, crlf, None)
            .await
            .map(|(stamp, _)| stamp)
    }

    /// Check the original bytes too, since SFTP modification times can be coarse.
    pub async fn write_checked_edit(
        &self,
        path: &str,
        text: &str,
        expected: &FileStamp,
        encoding: TextEncoding,
        crlf: bool,
        original: Option<&[u8]>,
    ) -> anyhow::Result<(FileStamp, Arc<[u8]>)> {
        let bytes = encode_with_encoding(text, encoding, crlf)?;
        let (target, metadata) = tokio::time::timeout(Duration::from_secs(30), async {
            // Keeping the link path separate preserves the link itself.
            let target = self.canonicalize(path).await?;
            let metadata = self.session.symlink_metadata(&target).await?;
            anyhow::ensure!(
                metadata.file_type().is_file() && stamp_matches(file_stamp(&metadata), expected),
                "{REMOTE_FILE_CHANGED}"
            );
            Ok::<_, anyhow::Error>((target, metadata))
        })
        .await
        .context("checking remote file before saving timed out")??;
        let parent = target
            .rsplit_once('/')
            .context("missing remote parent directory")?
            .0;
        let stage = format!("{parent}/.wqshell-edit-{}.part", uuid::Uuid::new_v4());
        let mut stage_created = false;
        let result = tokio::time::timeout(Duration::from_secs(30), async {
            let mut file = self
                .session
                .open_with_flags_and_attributes(
                    &stage,
                    OpenFlags::CREATE | OpenFlags::EXCLUDE | OpenFlags::WRITE,
                    FileAttributes {
                        permissions: Some(0o600),
                        ..FileAttributes::empty()
                    },
                )
                .await?;
            stage_created = true;
            file.write_all(&bytes).await?;
            file.flush().await?;
            let staged = file.metadata().await?;
            if metadata.uid.zip(metadata.gid).is_some()
                && (staged.uid, staged.gid) != (metadata.uid, metadata.gid)
            {
                file.set_metadata(FileAttributes {
                    uid: metadata.uid,
                    gid: metadata.gid,
                    ..FileAttributes::empty()
                })
                .await
                .context("cannot preserve remote file owner and group")?;
            }
            let permissions = metadata
                .permissions
                .context("remote file permissions unavailable")?;
            file.set_metadata(FileAttributes {
                permissions: Some(permissions & 0o7777),
                ..FileAttributes::empty()
            })
            .await
            .context("cannot preserve remote file permissions")?;
            let stamp =
                file_stamp(&file.metadata().await?).context("cannot inspect the staged edit")?;
            file.close().await?;
            anyhow::ensure!(
                stamp.size == bytes.len() as u64,
                "staged edit size mismatch"
            );
            anyhow::ensure!(
                self.canonicalize(path).await? == target,
                "{REMOTE_FILE_CHANGED}"
            );
            if let Some(original) = original {
                let mut current = self.session.open(&target).await?;
                let mut source = Vec::with_capacity(original.len());
                (&mut current)
                    .take(original.len() as u64 + 1)
                    .read_to_end(&mut source)
                    .await?;
                current.close().await?;
                verify_source(&source, original)?;
            }
            let confirmed = UploadTarget {
                regular: true,
                directory: false,
                stamp: Some(expected.clone()),
            };
            anyhow::ensure!(
                self.replace_uploaded_file(&stage, &target, &confirmed)
                    .await?,
                "{REMOTE_FILE_CHANGED}"
            );
            Ok((stamp, bytes.into()))
        })
        .await
        .context("saving remote text timed out")
        .and_then(|result| result);
        if result.is_err() && stage_created {
            let _ = tokio::time::timeout(Duration::from_secs(2), self.remove_file(&stage)).await;
        }
        result
    }

    /// Execute a non-interactive command on a separate channel of this SSH connection.
    pub async fn exec_with_output(
        &self,
        command: &str,
        mut output: impl FnMut(bool, &[u8]),
    ) -> anyhow::Result<u32> {
        let mut channel = self.handle.channel_open_session().await?;
        channel.exec(true, command).await?;
        channel.eof().await?;
        let mut status = None;
        while let Some(message) = channel.wait().await {
            match message {
                russh::ChannelMsg::Data { data } => output(false, &data),
                russh::ChannelMsg::ExtendedData { data, .. } => output(true, &data),
                russh::ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                russh::ChannelMsg::ExitSignal { .. } => status = Some(128),
                russh::ChannelMsg::Close => break,
                _ => {}
            }
        }
        status.context("the server did not report an exit status")
    }

    pub async fn extract_upload(&self, archive: &str, directory: &str) -> anyhow::Result<()> {
        struct CloseChannel(Option<russh::ChannelWriteHalf<russh::client::Msg>>);
        impl Drop for CloseChannel {
            fn drop(&mut self) {
                if let Some(channel) = self.0.take() {
                    tokio::spawn(async move {
                        let _ = channel.close().await;
                    });
                }
            }
        }

        let (mut reader, writer) = self.handle.channel_open_session().await?.split();
        let writer = CloseChannel(Some(writer));
        let command = extract_upload_command(archive, directory);
        writer.0.as_ref().unwrap().exec(true, command).await?;
        let mut status = None;
        let mut errors = Vec::new();
        while let Some(message) = reader.wait().await {
            match message {
                russh::ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                russh::ChannelMsg::ExtendedData { data, .. } => {
                    let remaining = 4096usize.saturating_sub(errors.len());
                    errors.extend(data.iter().take(remaining));
                }
                russh::ChannelMsg::Close => break,
                _ => {}
            }
        }
        if status == Some(127) {
            return Err(TarUnavailable.into());
        }
        anyhow::ensure!(
            status == Some(0),
            "remote tar failed ({status:?}): {}",
            String::from_utf8_lossy(&errors).trim()
        );
        Ok(())
    }

    pub async fn create_dir(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .create_dir(path)
            .await
            .with_context(|| format!("cannot create directory {path}"))
    }

    pub async fn restrict_directory(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .set_metadata(
                path,
                FileAttributes {
                    permissions: Some(0o700),
                    ..FileAttributes::default()
                },
            )
            .await
            .with_context(|| format!("cannot restrict access to {path}"))
    }

    pub async fn create_file(&self, path: &str) -> anyhow::Result<()> {
        let remote_file = self
            .session
            .open_with_flags(
                path,
                OpenFlags::CREATE | OpenFlags::WRITE | OpenFlags::EXCLUDE,
            )
            .await
            .map_err(|err| anyhow!("cannot create file {path}: {err}"))?;
        remote_file
            .close()
            .await
            .map_err(|err| anyhow!("cannot close {path} after creating it: {err}"))
    }

    pub async fn remove_file(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .remove_file(path)
            .await
            .map_err(|err| anyhow!("cannot delete {path}: {err}"))
    }

    pub async fn remove_dir(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .remove_dir(path)
            .await
            .map_err(|err| anyhow!("cannot delete directory {path}: {err}"))
    }

    pub async fn rename(&self, from: &str, to: &str) -> anyhow::Result<()> {
        self.session
            .rename(from, to)
            .await
            .map_err(|err| anyhow!("cannot rename {from} to {to}: {err}"))
    }

    pub async fn upload_target(&self, path: &str) -> anyhow::Result<Option<UploadTarget>> {
        match self.session.symlink_metadata(path).await {
            Ok(attributes) => Ok(Some(UploadTarget {
                regular: attributes.file_type().is_file(),
                directory: attributes.file_type().is_dir(),
                stamp: file_stamp(&attributes),
            })),
            Err(SftpError::Status(status)) if status.status_code == StatusCode::NoSuchFile => {
                Ok(None)
            }
            Err(error) => Err(error).with_context(|| format!("cannot inspect {path}")),
        }
    }

    async fn remove_stage(&self, path: &str) -> anyhow::Result<()> {
        match self.session.remove_file(path).await {
            Ok(()) => Ok(()),
            Err(SftpError::Status(s)) if s.status_code == StatusCode::NoSuchFile => Ok(()),
            Err(e) => Err(e).with_context(|| format!("cannot remove temporary file {path}")),
        }
    }

    /// Publish a staged upload at an unoccupied name.
    pub async fn publish_new_upload(&self, from: &str, to: &str) -> anyhow::Result<()> {
        if self.session.hardlink(from, to).await? {
            // A hard link publishes without clobbering. Both names still exist.
            self.remove_stage(from)
                .await
                .with_context(|| format!("published {to}, but failed to clean up {from}"))?;
            return Ok(());
        }
        // SFTP v3 rename fails when the destination already exists.
        self.rename(from, to).await
    }

    /// Atomically replace an existing regular file on servers supporting OpenSSH rename.
    /// Returns false if the destination changed after confirmation.
    pub async fn replace_uploaded_file(
        &self,
        from: &str,
        to: &str,
        expected: &UploadTarget,
    ) -> anyhow::Result<bool> {
        anyhow::ensure!(
            expected.regular && expected.stamp.is_some(),
            "cannot replace a non-regular or unknown file"
        );
        anyhow::ensure!(
            self.session.supports_posix_rename(),
            "the SFTP server does not support atomic replacement; choose another name"
        );
        if self.upload_target(to).await?.as_ref() != Some(expected) {
            return Ok(false);
        }
        self.session
            .posix_rename(from, to)
            .await
            .with_context(|| format!("cannot replace {to}"))?;
        Ok(true)
    }

    /// Download a remote file, reporting transferred bytes through `progress`.
    pub async fn download(
        &self,
        remote: &str,
        local: &Path,
        mut progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        let mut remote_file = self
            .session
            .open(remote)
            .await
            .map_err(|err| anyhow!("cannot open {remote}: {err}"))?;
        let mut local_file = tokio::fs::File::create(local)
            .await
            .with_context(|| format!("cannot create {}", local.display()))?;
        let mut buffer = vec![0u8; CHUNK];
        let mut transferred = 0u64;
        loop {
            let read = remote_file
                .read(&mut buffer)
                .await
                .map_err(|err| anyhow!("read from {remote} failed: {err}"))?;
            if read == 0 {
                break;
            }
            local_file
                .write_all(&buffer[..read])
                .await
                .with_context(|| format!("write to {} failed", local.display()))?;
            transferred += read as u64;
            progress(transferred);
        }
        local_file
            .flush()
            .await
            .with_context(|| format!("cannot flush {}", local.display()))?;
        Ok(transferred)
    }

    /// Upload a local file, reporting transferred bytes through `progress`.
    pub async fn upload(
        &self,
        local: &Path,
        remote: &str,
        progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        self.upload_with_flags(local, remote, OpenFlags::TRUNCATE, progress)
            .await
    }

    pub async fn upload_new(
        &self,
        local: &Path,
        remote: &str,
        progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        self.upload_with_flags(local, remote, OpenFlags::EXCLUDE, progress)
            .await
    }

    async fn upload_with_flags(
        &self,
        local: &Path,
        remote: &str,
        flags: OpenFlags,
        mut progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        let mut local_file = tokio::fs::File::open(local)
            .await
            .with_context(|| format!("cannot open {}", local.display()))?;
        let mut remote_file = self
            .session
            .open_with_flags(remote, OpenFlags::CREATE | flags | OpenFlags::WRITE)
            .await
            .with_context(|| format!("cannot create {remote}"))?;
        let mut buffer = vec![0u8; CHUNK];
        let mut transferred = 0u64;
        loop {
            let read = local_file
                .read(&mut buffer)
                .await
                .with_context(|| format!("read from {} failed", local.display()))?;
            if read == 0 {
                break;
            }
            remote_file
                .write_all(&buffer[..read])
                .await
                .with_context(|| format!("write to {remote} failed"))?;
            transferred += read as u64;
            progress(transferred);
        }
        remote_file
            .flush()
            .await
            .with_context(|| format!("cannot flush {remote}"))?;
        remote_file
            .close()
            .await
            .map_err(|err| anyhow!("cannot close {remote}: {err}"))?;
        Ok(transferred)
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed() || self.session.is_closed()
    }

    /// Close only this channel when another consumer owns the transport.
    pub async fn close(&self) {
        let _ = self.session.close().await;
        if self.elevated || self.shared.is_some() {
            return;
        }
        let _ = self
            .handle
            .disconnect(Disconnect::ByApplication, "sftp closed", "en")
            .await;
        for jump in &self.jumps {
            let _ = jump
                .disconnect(Disconnect::ByApplication, "sftp closed", "en")
                .await;
        }
    }
}

fn longname_owner_group(longname: &str) -> Option<(Option<&str>, Option<&str>)> {
    // SFTP v3 longname is display text. Interpret only a recognizable Unix listing prefix.
    let mut fields = longname.split_ascii_whitespace();
    let mode = fields.next()?.as_bytes();
    let permissions = mode.get(1..10)?;
    if !(10..=11).contains(&mode.len())
        || !matches!(
            mode[0],
            b'-' | b'd' | b'l' | b'b' | b'c' | b'p' | b's' | b'?'
        )
        || !permissions.iter().all(|byte| b"rwxstST-".contains(byte))
    {
        return None;
    }
    fields.next()?.parse::<u64>().ok()?;
    let owner = fields.next()?;
    let group = fields.next()?;
    fields.next()?.parse::<u64>().ok()?;
    let name = |value: &str| {
        !value.bytes().all(|byte| byte.is_ascii_digit()) && !value.chars().any(char::is_control)
    };
    Some((name(owner).then_some(owner), name(group).then_some(group)))
}

fn display_id(name: Option<&str>, listing_name: Option<&str>, id: Option<u32>) -> Option<String> {
    name.filter(|name| !name.is_empty())
        .or(listing_name)
        .map(str::to_owned)
        .or_else(|| id.map(|id| id.to_string()))
}

#[derive(Debug)]
pub struct TarUnavailable;
impl std::fmt::Display for TarUnavailable {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Remote tar is unavailable")
    }
}
impl std::error::Error for TarUnavailable {}

fn extract_upload_command(archive: &str, directory: &str) -> String {
    fn quote(path: &str) -> String {
        format!("'{}'", path.replace('\'', "'\\''"))
    }

    let flags = if archive.ends_with(".tar") {
        "-xof"
    } else {
        "-xzof"
    };
    format!(
        "unset TAR_OPTIONS; command -v tar >/dev/null 2>&1 || exit 127; exec tar {flags} {} -C {}",
        quote(archive),
        quote(directory)
    )
}

fn format_permissions(
    metadata: &russh_sftp::protocol::FileAttributes,
    file_type: FileType,
) -> Option<String> {
    metadata.permissions?;
    let type_flag = match file_type {
        FileType::Dir => 'd',
        FileType::File => '-',
        FileType::Symlink => 'l',
        FileType::Other => '?',
    };
    Some(format!("{type_flag}{}", metadata.permissions()))
}

fn sort_entries(entries: &mut [Entry]) {
    entries.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });
}

fn file_stamp(metadata: &FileAttributes) -> Option<FileStamp> {
    Some(FileStamp {
        size: metadata.size?,
        modified: metadata.mtime.map(u64::from),
    })
}

fn stamp_matches(actual: Option<FileStamp>, expected: &FileStamp) -> bool {
    actual.is_some_and(|stamp| stamp == *expected)
}

fn verify_source(current: &[u8], original: &[u8]) -> anyhow::Result<()> {
    anyhow::ensure!(current == original, "{REMOTE_FILE_CHANGED}");
    Ok(())
}

#[test]
fn same_length_edits_and_appends_are_conflicts() {
    assert!(verify_source(b"abc", b"abc").is_ok());
    for bytes in [&b"abd"[..], b"abcd", b"ab"] {
        assert!(verify_source(bytes, b"abc").is_err());
    }
}

pub fn decode_with_encoding(
    bytes: &[u8],
    encoding: TextEncoding,
) -> anyhow::Result<(String, bool)> {
    let text = match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => {
            let (text, _, crlf) = decode_text(bytes)?;
            return Ok((text, crlf));
        }
        TextEncoding::Utf16Le | TextEncoding::Utf16Be => {
            let (bom, convert): (_, fn([u8; 2]) -> u16) = match encoding {
                TextEncoding::Utf16Le => ([0xff, 0xfe], u16::from_le_bytes),
                _ => ([0xfe, 0xff], u16::from_be_bytes),
            };
            let bytes = bytes.strip_prefix(&bom).unwrap_or(bytes);
            anyhow::ensure!(bytes.len().is_multiple_of(2), "incomplete UTF-16 code unit");
            let words: Vec<_> = bytes
                .chunks_exact(2)
                .map(|word| convert([word[0], word[1]]))
                .collect();
            String::from_utf16(&words)?
        }
        TextEncoding::Gb18030 => encoding_rs::GB18030
            .decode_without_bom_handling_and_without_replacement(bytes)
            .context("file is not valid GB18030")?
            .into_owned(),
    };
    anyhow::ensure!(!text.contains('\0'), "file contains NUL bytes");
    Ok(normalize_crlf(&text))
}

fn encode_with_encoding(text: &str, encoding: TextEncoding, crlf: bool) -> anyhow::Result<Vec<u8>> {
    let utf8 = encode_text(text, encoding == TextEncoding::Utf8Bom, crlf)?;
    let source = std::str::from_utf8(&utf8)?;
    let bytes = match encoding {
        TextEncoding::Utf8 | TextEncoding::Utf8Bom => return Ok(utf8),
        TextEncoding::Gb18030 => {
            let (bytes, _, errors) = encoding_rs::GB18030.encode(source);
            anyhow::ensure!(!errors, "text cannot be represented as GB18030");
            bytes.into_owned()
        }
        TextEncoding::Utf16Le => [0xff, 0xfe]
            .into_iter()
            .chain(source.encode_utf16().flat_map(u16::to_le_bytes))
            .collect(),
        TextEncoding::Utf16Be => [0xfe, 0xff]
            .into_iter()
            .chain(source.encode_utf16().flat_map(u16::to_be_bytes))
            .collect(),
    };
    anyhow::ensure!(
        bytes.len() as u64 <= MAX_TEXT_SIZE,
        "encoded text exceeds the maximum text size of 5 MiB"
    );
    Ok(bytes)
}

fn decode_text(bytes: &[u8]) -> anyhow::Result<(String, bool, bool)> {
    anyhow::ensure!(!bytes.contains(&0), "file contains NUL bytes");
    let decoded = std::str::from_utf8(bytes).context("file is not valid UTF-8")?;
    let bom = decoded.starts_with('\u{feff}');
    let text = if bom {
        &decoded['\u{feff}'.len_utf8()..]
    } else {
        decoded
    };
    let (text, crlf) = normalize_crlf(text);
    Ok((text, bom, crlf))
}

fn normalize_crlf(text: &str) -> (String, bool) {
    let bytes = text.as_bytes();
    let mut index = 0;
    let mut saw_crlf = false;
    while index < bytes.len() {
        match bytes[index] {
            b'\r' if bytes.get(index + 1) == Some(&b'\n') => {
                saw_crlf = true;
                index += 2;
            }
            b'\r' | b'\n' => return (text.to_owned(), false),
            _ => index += 1,
        }
    }
    if saw_crlf {
        (text.replace("\r\n", "\n"), true)
    } else {
        (text.to_owned(), false)
    }
}

fn encode_text(text: &str, bom: bool, crlf: bool) -> anyhow::Result<Vec<u8>> {
    anyhow::ensure!(!text.contains('\0'), "text contains NUL bytes");
    let added_bytes = if crlf {
        text.as_bytes()
            .iter()
            .enumerate()
            .filter(|(index, byte)| {
                **byte == b'\n' && text.as_bytes().get(index.wrapping_sub(1)) != Some(&b'\r')
            })
            .count()
    } else {
        0
    };
    let bom_bytes = if bom { 3 } else { 0 };
    let capacity = text
        .len()
        .checked_add(added_bytes)
        .and_then(|size| size.checked_add(bom_bytes))
        .ok_or_else(|| anyhow!("text exceeds the maximum text size of 5 MiB"))?;
    anyhow::ensure!(
        capacity <= MAX_TEXT_SIZE as usize,
        "text exceeds the maximum text size of 5 MiB"
    );

    let mut bytes = Vec::with_capacity(capacity);
    if bom {
        bytes.extend_from_slice(&[0xef, 0xbb, 0xbf]);
    }
    if crlf {
        let mut index = 0;
        while index < text.len() {
            if text.as_bytes()[index] == b'\n'
                && text.as_bytes().get(index.wrapping_sub(1)) != Some(&b'\r')
            {
                bytes.push(b'\r');
            }
            bytes.push(text.as_bytes()[index]);
            index += 1;
        }
    } else {
        bytes.extend_from_slice(text.as_bytes());
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    #[test]
    fn sudo_is_only_suggested_for_remote_permission_errors() {
        use russh_sftp::protocol::Status;
        let denied = SftpError::Status(Status {
            id: 1,
            status_code: StatusCode::PermissionDenied,
            error_message: "access denied".into(),
            language_tag: "en".into(),
        });
        assert!(is_remote_permission_denied(&anyhow::Error::new(
            denied.clone()
        )));
        assert!(is_remote_permission_denied(&anyhow::Error::new(
            std::io::Error::from(denied)
        )));
        assert!(!is_remote_permission_denied(&anyhow::Error::new(
            std::io::Error::from(std::io::ErrorKind::PermissionDenied)
        )));
    }

    #[test]
    fn editor_encodings_round_trip_chinese_text_with_crlf() {
        for encoding in TextEncoding::ALL {
            let bytes = encode_with_encoding("第一行\n第二行\n", encoding, true).unwrap();
            let (text, crlf) = decode_with_encoding(&bytes, encoding).unwrap();
            assert_eq!(text, "第一行\n第二行\n");
            assert!(crlf, "{encoding:?}");
        }
    }

    #[test]
    fn ownership_names_from_unix_sftp_listings() {
        let (owner, group) = super::longname_owner_group(
            "drwxr-xr-x    2 deploy   web-team     4096 Dec  7 16:20 file with spaces",
        )
        .unwrap();
        assert_eq!(
            super::display_id(None, owner, Some(1000)).as_deref(),
            Some("deploy")
        );
        assert_eq!(
            super::display_id(None, group, Some(1001)).as_deref(),
            Some("web-team")
        );
        assert_eq!(
            super::longname_owner_group("-rw-r--r-- 1 1000 1001 42 Dec 7 file"),
            Some((None, None))
        );
        assert!(super::longname_owner_group("2026-12-07 deploy web-team file").is_none());
    }

    #[test]
    fn extraction_handles_spaces_quotes_and_empty_directories() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let input = temp.path().join("source");
        for (name, flag) in [("an 'archive'.tar.gz", "-czf"), ("plain.tar", "-cf")] {
            let archive = temp.path().join(name);
            let destination = temp.path().join(format!("a 'directory' {flag}"));
            std::fs::create_dir_all(input.join("config/empty"))?;
            std::fs::write(input.join("config/app.yaml"), b"enabled: true")?;
            std::fs::create_dir(&destination)?;
            assert!(
                std::process::Command::new("tar")
                    .arg(flag)
                    .arg(&archive)
                    .arg("-C")
                    .arg(&input)
                    .arg("config")
                    .status()?
                    .success()
            );
            let command = super::extract_upload_command(
                archive.to_str().unwrap(),
                destination.to_str().unwrap(),
            );
            assert!(
                std::process::Command::new("sh")
                    .arg("-c")
                    .arg(command)
                    .status()?
                    .success()
            );
            assert_eq!(
                std::fs::read(destination.join("config/app.yaml"))?,
                b"enabled: true"
            );
            assert!(destination.join("config/empty").is_dir());
        }
        let command = super::extract_upload_command("missing.tar", ".");
        let missing = std::process::Command::new("sh")
            .arg("-c")
            .arg(format!("PATH=/nonexistent; {command}"))
            .status()?;
        assert_eq!(missing.code(), Some(127));
        Ok(())
    }

    use super::*;

    #[test]
    fn encoding_applies_bom_and_crlf_without_changing_other_text() {
        assert_eq!(
            encode_text("plain\nλ\r", false, false).unwrap(),
            "plain\nλ\r".as_bytes()
        );
        assert_eq!(
            encode_text("first\nsecond\r", true, true).unwrap(),
            b"\xef\xbb\xbffirst\r\nsecond\r"
        );
        assert_eq!(encode_text("", true, true).unwrap(), b"\xef\xbb\xbf");
        assert_eq!(
            encode_text("first\r\nsecond\n", false, true).unwrap(),
            b"first\r\nsecond\r\n"
        );
    }

    #[test]
    fn encoding_rejects_nul_and_files_larger_than_five_mib() {
        let err = encode_text("before\0after", false, false).unwrap_err();
        assert!(err.to_string().contains("NUL"));

        let text = "x".repeat((MAX_TEXT_SIZE - 3) as usize);
        assert_eq!(
            encode_text(&text, true, false).unwrap().len() as u64,
            MAX_TEXT_SIZE
        );
        let err = encode_text(&format!("{text}x"), true, false).unwrap_err();
        assert!(err.to_string().contains("5 MiB"));
    }

    #[test]
    fn decoding_strips_only_a_leading_bom_and_requires_utf8() {
        let (text, bom, crlf) = decode_text(b"\xef\xbb\xbfhello\r\n").unwrap();
        assert_eq!(text, "hello\n");
        assert!(bom);
        assert!(crlf);

        let (text, bom, crlf) = decode_text("hello\u{feff}".as_bytes()).unwrap();
        assert_eq!(text, "hello\u{feff}");
        assert!(!bom);
        assert!(!crlf);

        let err = decode_text(b"hello\xff").unwrap_err();
        assert!(format!("{err:#}").contains("valid UTF-8"));
        let err = decode_text(b"hello\0").unwrap_err();
        assert!(err.to_string().contains("NUL"));
    }

    #[test]
    fn decoding_normalizes_only_uniform_crlf() {
        for (input, expected, crlf) in [
            ("first\r\nsecond\r\n", "first\nsecond\n", true),
            ("first\r\n", "first\n", true),
            ("first\nsecond", "first\nsecond", false),
            ("first\r\nsecond\n", "first\r\nsecond\n", false),
            ("first\rsecond\r\n", "first\rsecond\r\n", false),
            ("first\r\nsecond\rthird", "first\r\nsecond\rthird", false),
            ("no line breaks", "no line breaks", false),
            ("", "", false),
        ] {
            let (text, bom, normalized) = decode_text(input.as_bytes()).unwrap();
            assert_eq!(text, expected, "input: {input:?}");
            assert_eq!(normalized, crlf, "input: {input:?}");
            assert!(!bom);
        }
    }

    #[test]
    fn stamps_require_exact_size_and_mtime_including_missing_values() {
        let expected = FileStamp {
            size: 42,
            modified: Some(100),
        };
        assert!(stamp_matches(Some(expected.clone()), &expected));
        assert!(!stamp_matches(
            Some(FileStamp {
                size: 43,
                modified: Some(100),
            }),
            &expected
        ));
        assert!(!stamp_matches(
            Some(FileStamp {
                size: 42,
                modified: Some(101),
            }),
            &expected
        ));
        assert!(!stamp_matches(
            Some(FileStamp {
                size: 42,
                modified: None,
            }),
            &expected
        ));
        assert!(!stamp_matches(None, &expected));

        let expected = FileStamp {
            size: 0,
            modified: None,
        };
        assert!(!stamp_matches(
            Some(FileStamp {
                size: 0,
                modified: Some(100),
            }),
            &expected
        ));
    }

    #[test]
    fn metadata_without_size_cannot_produce_a_stamp() {
        let metadata = FileAttributes {
            size: Some(42),
            mtime: Some(100),
            ..Default::default()
        };
        assert_eq!(
            file_stamp(&metadata),
            Some(FileStamp {
                size: 42,
                modified: Some(100),
            })
        );
        assert_eq!(file_stamp(&FileAttributes::default()), None);
    }

    #[tokio::test]
    async fn connection_to_a_closed_port_fails() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let err = connect("127.0.0.1", port, "nobody", Auth::Agent)
            .await
            .expect_err("a closed port must fail");
        assert!(
            err.to_string().contains("cannot connect"),
            "unexpected error: {err:#}"
        );
    }

    #[test]
    fn metadata_uses_names_and_falls_back_to_numeric_ids() {
        assert_eq!(
            display_id(Some("deploy"), Some("other"), Some(1000)).as_deref(),
            Some("deploy")
        );
        assert_eq!(display_id(None, None, Some(1000)).as_deref(), Some("1000"));
        assert_eq!(
            display_id(Some(""), None, Some(1000)).as_deref(),
            Some("1000")
        );
        assert_eq!(display_id(None, None, None), None);
    }

    #[test]
    fn permissions_include_the_file_type_and_rwx_bits() {
        use russh_sftp::protocol::{FileAttributes, FileMode};
        let metadata = FileAttributes {
            permissions: Some(FileMode::DIR.bits() | 0o755),
            ..Default::default()
        };
        assert_eq!(
            format_permissions(&metadata, FileType::Dir).as_deref(),
            Some("drwxr-xr-x")
        );
    }

    #[test]
    fn entries_sort_directories_first_then_case_insensitive() {
        let entry = |name: &str, is_dir: bool| Entry {
            name: name.into(),
            path: name.into(),
            is_dir,
            is_symlink: false,
            size: 0,
            modified: None,
            permissions: None,
            owner: None,
            group: None,
        };
        let mut entries = vec![
            entry("zeta.txt", false),
            entry("Beta", true),
            entry("alpha", true),
            entry("Apple.txt", false),
        ];
        sort_entries(&mut entries);
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, ["alpha", "Beta", "Apple.txt", "zeta.txt"]);
    }
}
