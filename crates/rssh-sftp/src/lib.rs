//! SFTP file operations over an authenticated SSH connection.

mod resumable;
pub use resumable::{DownloadCheckpoint, TransferChanged, UploadCheckpoint};

use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
pub use rssh_ssh::Auth;
use rssh_ssh::{ClientHandler, open_handle, open_handle_through};
use russh::Disconnect;
use russh::client::Handle;
use russh_sftp::client::{RawSftpSession, SftpSession, error::Error as SftpError};
use russh_sftp::protocol::{FileAttributes, FileType, OpenFlags, Packet, StatusCode};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CHUNK: usize = 64 * 1024;
const MAX_TEXT_SIZE: u64 = 5 * 1024 * 1024;
const REMOTE_FILE_CHANGED: &str = "remote file changed; reload before saving";

/// The size and modification time of a remote file.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct FileStamp {
    pub size: u64,
    pub modified: Option<u64>,
}

/// A decoded remote text file and its on-disk format.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TextFile {
    pub text: String,
    pub stamp: FileStamp,
    pub bom: bool,
    pub crlf: bool,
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

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UploadTarget {
    pub regular: bool,
    pub directory: bool,
    pub stamp: Option<FileStamp>,
}

/// A live SFTP session. Dropping it closes the underlying SSH connection.
pub struct Sftp {
    session: SftpSession,
    handle: Handle<ClientHandler>,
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
    jumps: &[rssh_ssh::JumpHop],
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
    jumps: &[rssh_ssh::JumpHop],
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
        jumps,
    })
}

impl Sftp {
    /// Resolve a path (including `~` and `.`) to an absolute remote path.
    pub async fn canonicalize(&self, path: &str) -> anyhow::Result<String> {
        tokio::time::timeout(Duration::from_secs(30), self.session.canonicalize(path))
            .await
            .map_err(|_| anyhow!("resolving {path} timed out"))?
            .map_err(|err| anyhow!("cannot resolve {path}: {err}"))
    }

    /// List a directory, directories first then names, case-insensitively.
    pub async fn list_dir(&self, path: &str) -> anyhow::Result<Vec<Entry>> {
        let read_dir = tokio::time::timeout(Duration::from_secs(30), self.session.read_dir(path))
            .await
            .map_err(|_| anyhow!("listing {path} timed out"))?
            .map_err(|err| anyhow!("cannot list {path}: {err}"))?;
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
        tokio::time::timeout(Duration::from_secs(30), self.read_text_inner(path))
            .await
            .map_err(|_| anyhow!("reading text from {path} timed out"))?
    }

    async fn read_text_inner(&self, path: &str) -> anyhow::Result<TextFile> {
        // SFTP STAT follows symlinks, unlike LSTAT.
        let metadata = self
            .session
            .metadata(path)
            .await
            .map_err(|err| anyhow!("cannot stat {path}: {err}"))?;
        if metadata.is_dir() {
            bail!("cannot read {path}: path is a directory");
        }
        if metadata.size.is_some_and(|size| size > MAX_TEXT_SIZE) {
            bail!("cannot read {path}: file exceeds the maximum text size of 5 MiB");
        }

        let mut remote_file = self
            .session
            .open(path)
            .await
            .map_err(|err| anyhow!("cannot open {path} for reading: {err}"))?;
        let mut bytes = Vec::new();
        if let Some(size) = metadata.size {
            bytes.reserve(size.min(MAX_TEXT_SIZE) as usize);
        }
        let mut buffer = vec![0u8; CHUNK];
        loop {
            let read = remote_file
                .read(&mut buffer)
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

        let (text, bom, crlf) =
            decode_text(&bytes).with_context(|| format!("cannot decode {path}"))?;
        Ok(TextFile {
            text,
            stamp: FileStamp {
                size: bytes.len() as u64,
                modified: metadata.mtime.map(u64::from),
            },
            bom,
            crlf,
        })
    }

    /// Save text in place after checking that the remote file has not changed.
    pub async fn write_text(
        &self,
        path: &str,
        text: &str,
        expected: &FileStamp,
        bom: bool,
        crlf: bool,
    ) -> anyhow::Result<FileStamp> {
        tokio::time::timeout(
            Duration::from_secs(30),
            self.write_text_inner(path, text, expected, bom, crlf),
        )
        .await
        .map_err(|_| anyhow!("writing text to {path} timed out"))?
    }

    async fn write_text_inner(
        &self,
        path: &str,
        text: &str,
        expected: &FileStamp,
        bom: bool,
        crlf: bool,
    ) -> anyhow::Result<FileStamp> {
        let metadata = self
            .session
            .metadata(path)
            .await
            .map_err(|err| anyhow!("cannot stat {path} before saving: {err}"))?;
        anyhow::ensure!(
            stamp_matches(file_stamp(&metadata), expected),
            "{REMOTE_FILE_CHANGED}"
        );
        let bytes = encode_text(text, bom, crlf)?;

        // In-place save is not atomic; the metadata check and open can race another writer.
        let mut remote_file = self
            .session
            .open_with_flags(
                path,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
            .await
            .map_err(|err| anyhow!("cannot open {path} for writing: {err}"))?;
        remote_file
            .write_all(&bytes)
            .await
            .map_err(|err| anyhow!("cannot write {path}: {err}"))?;
        remote_file
            .flush()
            .await
            .map_err(|err| anyhow!("cannot flush {path}: {err}"))?;
        remote_file
            .close()
            .await
            .map_err(|err| anyhow!("cannot close {path} after writing: {err}"))?;

        let metadata = self
            .session
            .metadata(path)
            .await
            .map_err(|err| anyhow!("cannot stat {path} after saving: {err}"))?;
        file_stamp(&metadata)
            .with_context(|| format!("cannot obtain complete metadata for saved file {path}"))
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
            .map_err(|err| anyhow!("cannot create directory {path}: {err}"))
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
            Err(error) => Err(anyhow!("cannot inspect {path}: {error}")),
        }
    }

    /// Publish a staged upload at an unoccupied name.
    pub async fn publish_new_upload(&self, from: &str, to: &str) -> anyhow::Result<()> {
        if self.session.hardlink(from, to).await? {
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
        let channel = self.handle.channel_open_session().await?;
        channel.request_subsystem(true, "sftp").await?;
        let session = RawSftpSession::new(channel.into_stream());
        let result = async {
            let version = session.init().await?;
            anyhow::ensure!(
                version
                    .extensions
                    .get("posix-rename@openssh.com")
                    .is_some_and(|value| value == "1"),
                "the SFTP server does not support atomic replacement; choose another name"
            );
            let mut payload = Vec::new();
            for path in [from, to] {
                payload.extend_from_slice(&u32::try_from(path.len())?.to_be_bytes());
                payload.extend_from_slice(path.as_bytes());
            }
            if self.upload_target(to).await?.as_ref() != Some(expected) {
                return Ok(false);
            }
            match session
                .extended("posix-rename@openssh.com", payload)
                .await?
            {
                Packet::Status(status) if status.status_code == StatusCode::Ok => Ok(true),
                Packet::Status(status) => bail!("cannot replace {to}: {}", status.error_message),
                _ => bail!("unexpected response while replacing {to}"),
            }
        }
        .await;
        let _ = session.close_session();
        result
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
            .map_err(|err| anyhow!("cannot create {remote}: {err}"))?;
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
                .map_err(|err| anyhow!("write to {remote} failed: {err}"))?;
            transferred += read as u64;
            progress(transferred);
        }
        remote_file
            .flush()
            .await
            .map_err(|err| anyhow!("cannot flush {remote}: {err}"))?;
        remote_file
            .close()
            .await
            .map_err(|err| anyhow!("cannot close {remote}: {err}"))?;
        Ok(transferred)
    }

    pub fn is_closed(&self) -> bool {
        self.handle.is_closed()
    }

    /// Close the SFTP session and disconnect.
    pub async fn close(&self) {
        let _ = self.session.close().await;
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

fn extract_upload_command(archive: &str, directory: &str) -> String {
    fn quote(path: &str) -> String {
        format!("'{}'", path.replace('\'', "'\\''"))
    }

    format!(
        "unset TAR_OPTIONS; exec tar -xzof {} -C {}",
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
        let archive = temp.path().join("an 'archive'.tar.gz");
        let destination = temp.path().join("a 'directory'");
        std::fs::create_dir_all(input.join("config/empty"))?;
        std::fs::write(input.join("config/app.yaml"), b"enabled: true")?;
        std::fs::create_dir(&destination)?;
        assert!(
            std::process::Command::new("tar")
                .arg("-czf")
                .arg(&archive)
                .arg("-C")
                .arg(&input)
                .arg("config")
                .status()?
                .success()
        );
        let command =
            super::extract_upload_command(archive.to_str().unwrap(), destination.to_str().unwrap());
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
