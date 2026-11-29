//! SFTP file operations over an authenticated SSH connection.

use std::path::Path;
use std::time::Duration;

use anyhow::{Context as _, anyhow};
pub use rssh_ssh::Auth;
use rssh_ssh::{ClientHandler, open_handle, open_handle_through};
use russh::Disconnect;
use russh::client::Handle;
use russh_sftp::client::SftpSession;
use russh_sftp::protocol::{FileType, OpenFlags};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const CHUNK: usize = 64 * 1024;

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
    .map_err(|_| anyhow!("connection to {host}:{port} timed out"))?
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
    .map_err(|_| anyhow!("connection to {host}:{port} timed out"))?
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
                Entry {
                    name: entry.file_name(),
                    path: entry.path(),
                    is_dir: entry.file_type().is_dir(),
                    is_symlink: entry.file_type().is_symlink(),
                    size: metadata.len(),
                    modified: metadata.mtime.map(u64::from),
                    permissions: format_permissions(&metadata, entry.file_type()),
                    owner: display_id(metadata.user.as_deref(), metadata.uid),
                    group: display_id(metadata.group.as_deref(), metadata.gid),
                }
            })
            .collect();
        sort_entries(&mut entries);
        Ok(entries)
    }

    pub async fn create_dir(&self, path: &str) -> anyhow::Result<()> {
        self.session
            .create_dir(path)
            .await
            .map_err(|err| anyhow!("cannot create directory {path}: {err}"))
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
        mut progress: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        let mut local_file = tokio::fs::File::open(local)
            .await
            .with_context(|| format!("cannot open {}", local.display()))?;
        let mut remote_file = self
            .session
            .open_with_flags(
                remote,
                OpenFlags::CREATE | OpenFlags::TRUNCATE | OpenFlags::WRITE,
            )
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
        Ok(transferred)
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

fn display_id(name: Option<&str>, id: Option<u32>) -> Option<String> {
    name.filter(|name| !name.is_empty())
        .map(str::to_owned)
        .or_else(|| id.map(|id| id.to_string()))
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

#[cfg(test)]
mod tests {
    use super::*;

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
            display_id(Some("deploy"), Some(1000)).as_deref(),
            Some("deploy")
        );
        assert_eq!(display_id(None, Some(1000)).as_deref(), Some("1000"));
        assert_eq!(display_id(Some(""), Some(1000)).as_deref(), Some("1000"));
        assert_eq!(display_id(None, None), None);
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
