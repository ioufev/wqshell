//! Async SSH sessions built on russh: connect, authenticate, open a PTY shell,
//! then exchange bytes and resize events through channels.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{
    Arc, Mutex,
    atomic::{AtomicU64, Ordering},
};
use std::time::Duration;

use anyhow::{Context as _, anyhow, bail};
use russh::client::{self, AuthResult, Handle, KeyboardInteractiveAuthResponse};
use russh::keys::agent::client::AgentClient;
pub mod generated_key;
mod host_key;
mod http_forward;
pub use http_forward::{
    DEFAULT_HTTP_FORWARD_PORT, http_forward_origin, valid_domain as valid_http_domain,
};
mod recovery;
mod socks;
mod transport;
use recovery::Route;
pub use transport::{ForwardLease, Transport, connect_forwarding};
#[cfg(test)]
mod proxy_test;
pub use host_key::{HostKeyChallenge, KnownHosts, KnownKey};
use russh::keys::{PrivateKeyWithHashAlg, load_secret_key};
use russh::{ChannelMsg, Disconnect};
use tokio::io::copy_bidirectional;
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

/// How to authenticate against the server.
#[derive(Clone, Debug)]
pub enum Auth {
    Password(String),
    Key {
        path: PathBuf,
        passphrase: Option<String>,
    },
    /// Try the SSH agent, then default key files in ~/.ssh.
    Agent,
}

/// One hop of a ProxyJump chain, ordered from the client outward: the first
/// hop is connected directly, each later hop through the previous one.
#[derive(Clone)]
pub struct JumpHop {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: Auth,
}

/// A port forwarding request attached to a live session.
#[derive(Clone, Debug)]
pub enum Forward {
    /// Temporary proxy. Only route after verifying the remote loopback bind.
    TerminalProxy(std::net::SocketAddr),
    Http {
        domain: String,
        listen_port: u16,
        target_host: String,
        target_port: u16,
    },
    /// Expose a SOCKS5 proxy on the local loopback interface (ssh -D).
    Dynamic { listen_port: u16 },
    /// Listen on 127.0.0.1:`listen_port` locally and tunnel to the target
    /// through the server (ssh -L). Port 0 picks a free port.
    Local {
        listen_port: u16,
        target_host: String,
        target_port: u16,
    },
    /// Ask the server to listen on `listen_host`:`listen_port` and tunnel
    /// incoming connections back to the target (ssh -R).
    Remote {
        listen_host: String,
        listen_port: u16,
        target_host: String,
        target_port: u16,
    },
}

/// Remote-forward listen endpoints mapped to their local targets, shared
/// between the session pump and the client handler.
pub(crate) struct Target {
    host: String,
    port: u16,
    cancel: Option<tokio::sync::watch::Sender<()>>,
}
pub(crate) type ForwardTargets = Arc<Mutex<HashMap<(String, u32), Target>>>;

/// Application queue payload limit per PTY: 32 × 16 KiB, plus the
/// current SSH packet. Transport buffers and scrollback are separate.
pub const OUTPUT_QUEUE_DEPTH: usize = 32;
pub const OUTPUT_CHUNK_BYTES: usize = 16 * 1024;

struct PendingOutput(bytes::Bytes);

impl PendingOutput {
    fn take_chunk(&mut self) -> SessionEvent {
        let len = self.0.len().min(OUTPUT_CHUNK_BYTES);
        SessionEvent::Output(self.0.split_to(len).to_vec())
    }
}

#[derive(Debug)]
pub enum SessionEvent {
    Output(Vec<u8>),
    /// The session ended. `reason` is set for errors and signals,
    /// `None` for a clean exit or local close.
    Disconnected {
        reason: Option<String>,
        transport_lost: bool,
    },
}

enum StreamMode {
    Combined,
    Stdout,
    Sudo(Option<zeroize::Zeroizing<String>>),
}

enum Command {
    Write(Vec<u8>),
    Resize {
        cols: u32,
        rows: u32,
    },
    StartForward {
        id: u64,
        forward: Forward,
        reply: oneshot::Sender<anyhow::Result<u16>>,
    },
    StopForward {
        id: u64,
        reply: oneshot::Sender<anyhow::Result<()>>,
    },
    Exec {
        command: String,
        separate_stderr: bool,
        reply: oneshot::Sender<anyhow::Result<String>>,
    },
    ExecSudo {
        command: String,
        password: Option<zeroize::Zeroizing<String>>,
        reply: oneshot::Sender<anyhow::Result<String>>,
    },
    Stream {
        command: String,
        mode: StreamMode,
        events: mpsc::Sender<anyhow::Result<Vec<u8>>>,
    },
    ExecPty {
        command: String,
        reply: oneshot::Sender<anyhow::Result<Session>>,
    },
    ProbeUpload(Arc<AtomicU64>, oneshot::Sender<anyhow::Result<()>>),
    ExecWithFile {
        command: String,
        input: PathBuf,
        reply: oneshot::Sender<anyhow::Result<()>>,
    },
    Close,
}

/// A live shell session. Use [`Session::split`] to drive it from a UI thread,
/// or keep it whole and poll [`Session::events`] directly.
#[derive(Debug)]
pub struct Session {
    transport: std::sync::Weak<Transport>,
    cmd_tx: mpsc::UnboundedSender<Command>,
    next_forward_id: Arc<AtomicU64>,
    pub events: mpsc::Receiver<SessionEvent>,
}

/// Cloneable write side of a split [`Session`]. Dropping every writer
/// disconnects the session.
#[derive(Clone, Debug)]
pub struct SessionWriter {
    transport: std::sync::Weak<Transport>,
    cmd_tx: mpsc::UnboundedSender<Command>,
    next_forward_id: Arc<AtomicU64>,
}

impl Session {
    pub fn split(self) -> (SessionWriter, mpsc::Receiver<SessionEvent>) {
        (
            SessionWriter {
                transport: self.transport,
                cmd_tx: self.cmd_tx,
                next_forward_id: self.next_forward_id,
            },
            self.events,
        )
    }

    pub fn write(&self, bytes: Vec<u8>) -> anyhow::Result<()> {
        self.cmd_tx
            .send(Command::Write(bytes))
            .map_err(|_| anyhow!("the session is closed"))
    }

    pub fn resize(&self, cols: u32, rows: u32) -> anyhow::Result<()> {
        self.cmd_tx
            .send(Command::Resize { cols, rows })
            .map_err(|_| anyhow!("the session is closed"))
    }

    pub fn close(&self) {
        let _ = self.cmd_tx.send(Command::Close);
    }

    /// Start a port forward on this session; returns the bound listen port
    /// (useful when port 0 was requested). The forward lives until the
    /// session closes.
    pub async fn start_forward(&self, forward: Forward) -> anyhow::Result<u16> {
        let id = self.next_forward_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::StartForward {
                id,
                forward,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        reply_rx
            .await
            .map_err(|_| anyhow!("the session is closed"))?
    }

    pub fn exec(
        &self,
        command: String,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<String>>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Exec {
                command,
                separate_stderr: false,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(reply_rx)
    }
}

impl SessionWriter {
    /// Borrow the exact authenticated route, never a similarly named host.
    pub fn transport(&self) -> Option<Arc<Transport>> {
        let lease = self.transport.upgrade()?;
        (!self.cmd_tx.is_closed() && !lease.handle().is_closed()).then_some(lease)
    }

    pub fn write(&self, bytes: Vec<u8>) -> anyhow::Result<()> {
        self.cmd_tx
            .send(Command::Write(bytes))
            .map_err(|_| anyhow!("the session is closed"))
    }

    pub fn resize(&self, cols: u32, rows: u32) -> anyhow::Result<()> {
        self.cmd_tx
            .send(Command::Resize { cols, rows })
            .map_err(|_| anyhow!("the session is closed"))
    }

    pub fn exec(
        &self,
        command: String,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<String>>> {
        self.exec_with_diagnostics(command, false)
    }

    /// Keep warnings out of structured stdout and report bounded diagnostics on failure.
    pub fn exec_with_diagnostics(
        &self,
        command: String,
        separate_stderr: bool,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<String>>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::Exec {
                command,
                separate_stderr,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(reply_rx)
    }

    /// Run a caller-supplied sudo command, supplying a password only after its prompt.
    pub fn exec_sudo(
        &self,
        command: String,
        password: Option<String>,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<String>>> {
        let (reply, receiver) = oneshot::channel();
        self.cmd_tx
            .send(Command::ExecSudo {
                command,
                password: password.map(zeroize::Zeroizing::new),
                reply,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(receiver)
    }

    pub fn stream(
        &self,
        command: String,
    ) -> anyhow::Result<mpsc::Receiver<anyhow::Result<Vec<u8>>>> {
        self.open_stream(command, StreamMode::Combined)
    }

    /// Stream binary stdout without mixing remote diagnostics into the payload.
    pub fn stream_stdout(
        &self,
        command: String,
    ) -> anyhow::Result<mpsc::Receiver<anyhow::Result<Vec<u8>>>> {
        self.open_stream(command, StreamMode::Stdout)
    }

    /// Stream binary output from a sudo command using SUDO_PROMPT on stderr.
    /// Never write a password to a non-interactive (NOPASSWD) command.
    pub fn stream_sudo_stdout(
        &self,
        command: String,
        password: Option<String>,
    ) -> anyhow::Result<mpsc::Receiver<anyhow::Result<Vec<u8>>>> {
        self.open_stream(
            command,
            StreamMode::Sudo(password.map(zeroize::Zeroizing::new)),
        )
    }

    fn open_stream(
        &self,
        command: String,
        mode: StreamMode,
    ) -> anyhow::Result<mpsc::Receiver<anyhow::Result<Vec<u8>>>> {
        let (events, receiver) = mpsc::channel(16);
        self.cmd_tx
            .send(Command::Stream {
                command,
                mode,
                events,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(receiver)
    }

    pub fn exec_pty(
        &self,
        command: String,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<Session>>> {
        let (reply, receiver) = oneshot::channel();
        self.cmd_tx
            .send(Command::ExecPty { command, reply })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(receiver)
    }

    /// Send one bounded, incompressible SSH test payload without writing a file.
    pub fn probe_upload(
        &self,
        progress: Arc<AtomicU64>,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<()>>> {
        let (reply, rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::ProbeUpload(progress, reply))
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(rx)
    }

    pub fn exec_with_file(
        &self,
        command: String,
        input: PathBuf,
    ) -> anyhow::Result<oneshot::Receiver<anyhow::Result<()>>> {
        let (reply, receiver) = oneshot::channel();
        self.cmd_tx
            .send(Command::ExecWithFile {
                command,
                input,
                reply,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(receiver)
    }

    pub fn start_forward(
        &self,
        forward: Forward,
    ) -> anyhow::Result<(u64, oneshot::Receiver<anyhow::Result<u16>>)> {
        let id = self.next_forward_id.fetch_add(1, Ordering::Relaxed);
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::StartForward {
                id,
                forward,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok((id, reply_rx))
    }

    pub fn stop_forward(&self, id: u64) -> anyhow::Result<oneshot::Receiver<anyhow::Result<()>>> {
        let (reply_tx, reply_rx) = oneshot::channel();
        self.cmd_tx
            .send(Command::StopForward {
                id,
                reply: reply_tx,
            })
            .map_err(|_| anyhow!("the session is closed"))?;
        Ok(reply_rx)
    }

    pub fn close(&self) {
        let _ = self.cmd_tx.send(Command::Close);
    }
}

/// Connect, authenticate and open an interactive shell.
/// Must run inside a tokio runtime; the returned session keeps a pump task
/// alive until it is closed or dropped.
pub async fn connect(
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    cols: u32,
    rows: u32,
) -> anyhow::Result<Session> {
    connect_inner(host, port, username, auth, cols, rows, None).await
}

/// The stage of an actual SSH connection attempt, independent of text diagnostics.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConnectionStage {
    Configuration,
    Credentials,
    PasswordMissing,
    Dns,
    Tcp,
    JumpChannel,
    Handshake,
    HostKeyUntrusted,
    HostKeyChanged,
    PrivateKey,
    Authentication,
    PasswordRejected,
    KeyRejected,
    AgentRejected,
    Shell,
}

#[derive(Clone, Debug)]
pub struct ConnectionFailure {
    pub stage: ConnectionStage,
    pub host: String,
    pub port: u16,
}

impl ConnectionFailure {
    pub fn new(stage: ConnectionStage, host: &str, port: u16) -> Self {
        Self {
            stage,
            host: host.to_owned(),
            port,
        }
    }

    pub fn from_error(error: &anyhow::Error) -> Option<Self> {
        if let Some(key) = error.downcast_ref::<HostKeyChallenge>() {
            let stage = if key.previous_fingerprints().is_empty() {
                ConnectionStage::HostKeyUntrusted
            } else {
                ConnectionStage::HostKeyChanged
            };
            return Some(Self::new(stage, key.host(), key.port()));
        }
        error.downcast_ref::<Self>().cloned()
    }
}

impl std::fmt::Display for ConnectionFailure {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:?} at {}:{}", self.stage, self.host, self.port)
    }
}

impl std::error::Error for ConnectionFailure {}

#[derive(Debug)]
struct PrivateKeyLoad;

impl std::fmt::Display for PrivateKeyLoad {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("loading the private key failed")
    }
}

async fn authenticate_at(
    handle: &mut Handle<ClientHandler>,
    host: &str,
    port: u16,
    username: &str,
    auth: &Auth,
) -> anyhow::Result<()> {
    let accepted = authenticate(handle, username, auth)
        .await
        .map_err(|error| {
            let stage = if error.downcast_ref::<PrivateKeyLoad>().is_some() {
                ConnectionStage::PrivateKey
            } else {
                ConnectionStage::Authentication
            };
            error.context(ConnectionFailure::new(stage, host, port))
        })?;
    if accepted {
        return Ok(());
    }
    let _ = handle
        .disconnect(Disconnect::ByApplication, "authentication failed", "en")
        .await;
    let stage = match auth {
        Auth::Password(_) => ConnectionStage::PasswordRejected,
        Auth::Key { .. } => ConnectionStage::KeyRejected,
        Auth::Agent => ConnectionStage::AgentRejected,
    };
    Err(anyhow!("authentication failed for {username}@{host}")
        .context(ConnectionFailure::new(stage, host, port)))
}

/// Result of a direct DNS lookup and TCP connect without SSH authentication.
pub enum TcpProbe {
    DnsFailed(String),
    TcpFailed {
        addresses: Vec<std::net::SocketAddr>,
        error: String,
    },
    Reachable {
        address: std::net::SocketAddr,
        elapsed: Duration,
    },
}

pub async fn probe_tcp(host: &str, port: u16) -> TcpProbe {
    let addresses = match tokio::time::timeout(
        Duration::from_secs(4),
        tokio::net::lookup_host((host, port)),
    )
    .await
    {
        Ok(Ok(addresses)) => addresses.collect::<Vec<_>>(),
        Ok(Err(error)) => return TcpProbe::DnsFailed(error.to_string()),
        Err(error) => return TcpProbe::DnsFailed(error.to_string()),
    };
    if addresses.is_empty() {
        return TcpProbe::DnsFailed("no addresses returned".into());
    }
    let started = std::time::Instant::now();
    match tokio::time::timeout(
        Duration::from_secs(5),
        TcpStream::connect(addresses.as_slice()),
    )
    .await
    {
        Ok(Ok(stream)) => match stream.peer_addr() {
            Ok(address) => TcpProbe::Reachable {
                address,
                elapsed: started.elapsed(),
            },
            Err(error) => TcpProbe::TcpFailed {
                addresses,
                error: error.to_string(),
            },
        },
        Ok(Err(error)) => TcpProbe::TcpFailed {
            addresses,
            error: error.to_string(),
        },
        Err(error) => TcpProbe::TcpFailed {
            addresses,
            error: error.to_string(),
        },
    }
}

/// Connect and authenticate, returning the live client handle.
/// Must run inside a tokio runtime; keep the handle alive for as long as
/// channels opened from it are in use.
pub async fn open_handle(
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
) -> anyhow::Result<Handle<ClientHandler>> {
    tokio::time::timeout(
        Duration::from_secs(30),
        open_handle_shared(
            host,
            port,
            username,
            auth,
            Arc::new(Mutex::new(HashMap::new())),
        ),
    )
    .await
    .with_context(|| format!("connection to {host}:{port} timed out"))?
    .map(|(handle, _)| handle)
}

async fn open_handle_shared(
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    forwards: ForwardTargets,
) -> anyhow::Result<(Handle<ClientHandler>, Route)> {
    let (mut handle, route) = direct_handshake(host, port, forwards).await?;
    authenticate_at(&mut handle, host, port, username, &auth).await?;
    Ok((handle, route))
}

/// Test direct SSH negotiation without sending credentials or accepting unknown keys.
pub async fn check_ssh_handshake(host: &str, port: u16) -> anyhow::Result<()> {
    tokio::time::timeout(
        Duration::from_secs(10),
        direct_handshake(host, port, Arc::new(Mutex::new(HashMap::new()))),
    )
    .await
    .context("SSH handshake timed out")??;
    Ok(())
}

async fn direct_handshake(
    host: &str,
    port: u16,
    forwards: ForwardTargets,
) -> anyhow::Result<(Handle<ClientHandler>, Route)> {
    retry_direct_handshake(|| {
        let handler = ClientHandler {
            host: host.to_string(),
            port,
            forwards: forwards.clone(),
        };
        async move {
            let addresses = tokio::net::lookup_host((host, port))
                .await
                .with_context(|| ConnectionFailure::new(ConnectionStage::Dns, host, port))?
                .collect::<Vec<_>>();
            let stream = TcpStream::connect(addresses.as_slice())
                .await
                .with_context(|| ConnectionFailure::new(ConnectionStage::Tcp, host, port))?;
            stream
                .set_nodelay(true)
                .with_context(|| ConnectionFailure::new(ConnectionStage::Tcp, host, port))?;
            let route = Route::new(stream.peer_addr()?, stream.local_addr()?.ip());
            client::connect_stream(client_config(), stream, handler)
                .await
                .map(|handle| (handle, route))
                .with_context(|| ConnectionFailure::new(ConnectionStage::Handshake, host, port))
        }
    })
    .await
    .with_context(|| format!("cannot connect to {host}:{port}"))
}

async fn retry_direct_handshake<T, F: Future<Output = anyhow::Result<T>>>(
    mut handshake: impl FnMut() -> F,
) -> anyhow::Result<T> {
    let result = handshake().await;
    if result.as_ref().is_err_and(|err| {
        err.chain().any(|cause| {
            let io = match cause.downcast_ref::<russh::Error>() {
                Some(russh::Error::IO(io)) => Some(io),
                _ => cause.downcast_ref::<std::io::Error>(),
            };
            io.is_some_and(|io| io.kind() == std::io::ErrorKind::ConnectionReset)
        })
    }) {
        tokio::time::sleep(Duration::from_millis(300)).await;
        return handshake().await;
    }
    result
}

/// Whether a failed recovery attempt may succeed after the network settles.
pub fn is_transient_connection_error(error: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    if let Some(failure) = ConnectionFailure::from_error(error) {
        match failure.stage {
            ConnectionStage::Dns => return true,
            ConnectionStage::Tcp
            | ConnectionStage::Handshake
            | ConnectionStage::Shell
            | ConnectionStage::JumpChannel => {}
            _ => return false,
        }
    }
    error.chain().any(|cause| {
        if cause.is::<tokio::time::error::Elapsed>() {
            return true;
        }
        let io = match cause.downcast_ref::<russh::Error>() {
            Some(russh::Error::ConnectionTimeout | russh::Error::KeepaliveTimeout) => return true,
            Some(russh::Error::IO(io)) => Some(io),
            _ => cause.downcast_ref::<std::io::Error>(),
        };
        io.is_some_and(|io| {
            matches!(
                io.kind(),
                ConnectionReset
                    | ConnectionAborted
                    | ConnectionRefused
                    | BrokenPipe
                    | TimedOut
                    | NotConnected
                    | AddrNotAvailable
                    | UnexpectedEof
                    | NetworkDown
                    | NetworkUnreachable
                    | HostUnreachable
            )
        })
    })
}

fn client_config() -> Arc<client::Config> {
    let mut cfg = client::Config::default();
    cfg.keepalive_interval = Some(Duration::from_secs(30));
    cfg.keepalive_max = 3;
    cfg.nodelay = true;
    Arc::new(cfg)
}

async fn connect_inner(
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    cols: u32,
    rows: u32,
    target: Option<TerminalStart>,
) -> anyhow::Result<Session> {
    let forwards: ForwardTargets = Arc::new(Mutex::new(HashMap::new()));
    let (handle, route) = open_handle_shared(host, port, username, auth, forwards.clone()).await?;
    open_shell_session(handle, cols, rows, forwards, Vec::new(), route, target)
        .await
        .with_context(|| ConnectionFailure::new(ConnectionStage::Shell, host, port))
}

/// Connect to `host` through a chain of jump hosts (ProxyJump). Each hop
/// rides a direct-tcpip channel on the previous one; the whole chain is kept
/// alive until the session closes. An empty chain connects directly.
pub async fn connect_jumps(
    jumps: &[JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    cols: u32,
    rows: u32,
) -> anyhow::Result<Session> {
    connect_terminal(jumps, host, port, username, auth, (cols, rows), None).await
}

/// Identify a particular tmux session without interpolating untrusted names into a shell.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TmuxTarget {
    pub server_pid: u32,
    pub session_id: u64,
    pub created: u64,
}
impl TmuxTarget {
    fn command(self) -> String {
        format!(
            r#"command -v tmux >/dev/null 2>&1 || {{ echo 'tmux unavailable' >&2; exit 127; }}
tmux list-sessions -F '#{{pid}} #{{session_id}} #{{session_created}}' | grep -Fxq '{} ${} {}' || {{ echo 'tmux session ended or server changed' >&2; exit 1; }}
exec tmux -u attach-session -t '${}'"#,
            self.server_pid, self.session_id, self.created, self.session_id
        )
    }
}

#[derive(Clone)]
pub enum TerminalStart {
    Tmux(TmuxTarget),
    Directory(String),
}

impl TerminalStart {
    fn command(&self) -> String {
        match self {
            Self::Tmux(t) => t.command(),
            Self::Directory(dir) => {
                let path = dir.replace('\'', "'\"'\"'");
                format!(r#"cd '{path}' 2>/dev/null || :; exec "${{SHELL:-/bin/sh}}" -l"#)
            }
        }
    }
}

/// Open a regular SSH shell or attach the PTY directly to a verified tmux session.
pub async fn connect_terminal(
    jumps: &[JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    (cols, rows): (u32, u32),
    target: Option<TmuxTarget>,
) -> anyhow::Result<Session> {
    connect_terminal_at(
        jumps,
        host,
        port,
        username,
        auth,
        (cols, rows),
        target.map(TerminalStart::Tmux),
    )
    .await
}

/// Open a login shell, optionally in a verified directory or attached to tmux.
pub async fn connect_terminal_at(
    jumps: &[JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    (cols, rows): (u32, u32),
    target: Option<TerminalStart>,
) -> anyhow::Result<Session> {
    tokio::time::timeout(
        Duration::from_secs(30) * (jumps.len() as u32 + 1),
        connect_jumps_inner(jumps, host, port, username, auth, cols, rows, target),
    )
    .await
    .with_context(|| format!("connection to {host}:{port} timed out"))?
}

async fn connect_jumps_inner(
    jumps: &[JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    cols: u32,
    rows: u32,
    target: Option<TerminalStart>,
) -> anyhow::Result<Session> {
    let Some((first, rest)) = jumps.split_first() else {
        return connect_inner(host, port, username, auth, cols, rows, target).await;
    };
    let (first, route) = tokio::time::timeout(
        Duration::from_secs(30),
        open_handle_shared(
            &first.host,
            first.port,
            &first.username,
            first.auth.clone(),
            Default::default(),
        ),
    )
    .await
    .context("jump connection timed out")??;
    let mut handles = vec![first];
    for hop in rest {
        let handle = open_handle_through(
            handles.last().unwrap(),
            &hop.host,
            hop.port,
            &hop.username,
            hop.auth.clone(),
        )
        .await?;
        handles.push(handle);
    }
    let forwards: ForwardTargets = Arc::new(Mutex::new(HashMap::new()));
    let handle = open_handle_through_shared(
        handles.last().unwrap(),
        host,
        port,
        username,
        auth,
        forwards.clone(),
    )
    .await?;
    open_shell_session(handle, cols, rows, forwards, handles, route, target)
        .await
        .with_context(|| ConnectionFailure::new(ConnectionStage::Shell, host, port))
}

/// Connect and authenticate through an already-authenticated jump handle,
/// returning the live client handle for the target. The caller must keep the
/// jump handle alive for as long as the returned handle is in use.
pub async fn open_handle_through(
    jump: &Handle<ClientHandler>,
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
) -> anyhow::Result<Handle<ClientHandler>> {
    tokio::time::timeout(
        Duration::from_secs(30),
        open_handle_through_shared(
            jump,
            host,
            port,
            username,
            auth,
            Arc::new(Mutex::new(HashMap::new())),
        ),
    )
    .await
    .with_context(|| format!("connection to {host}:{port} via the jump host timed out"))?
}

async fn open_handle_through_shared(
    jump: &Handle<ClientHandler>,
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    forwards: ForwardTargets,
) -> anyhow::Result<Handle<ClientHandler>> {
    let channel = jump
        .channel_open_direct_tcpip(host, u32::from(port), "127.0.0.1", 0)
        .await
        .with_context(|| ConnectionFailure::new(ConnectionStage::JumpChannel, host, port))?;
    let handler = ClientHandler {
        host: host.to_string(),
        port,
        forwards,
    };
    let mut handle = client::connect_stream(client_config(), channel.into_stream(), handler)
        .await
        .with_context(|| ConnectionFailure::new(ConnectionStage::Handshake, host, port))?;
    authenticate_at(&mut handle, host, port, username, &auth).await?;
    Ok(handle)
}

async fn open_shell_session(
    handle: Handle<ClientHandler>,
    cols: u32,
    rows: u32,
    forwards: ForwardTargets,
    keep_alive: Vec<Handle<ClientHandler>>,
    route: Route,
    target: Option<TerminalStart>,
) -> anyhow::Result<Session> {
    let channel = handle
        .channel_open_session()
        .await
        .context("cannot open a session channel")?;
    channel
        .request_pty(true, "xterm-256color", cols, rows, 0, 0, &[])
        .await
        .context("PTY request rejected")?;
    if let Some(target) = target {
        channel
            .exec(true, target.command())
            .await
            .context("terminal startup request rejected")?;
    } else {
        channel
            .request_shell(true)
            .await
            .context("shell request rejected")?;
    }

    let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
    let (event_tx, event_rx) = mpsc::channel(OUTPUT_QUEUE_DEPTH);
    let transport = Transport::new(handle, keep_alive, forwards.clone());
    let weak = Arc::downgrade(&transport);
    tokio::spawn(pump(transport, channel, cmd_rx, event_tx, forwards, route));
    Ok(Session {
        transport: weak,
        cmd_tx,
        next_forward_id: Arc::new(AtomicU64::new(1)),
        events: event_rx,
    })
}

/// Client handler requiring explicit trust for new host keys.
pub struct ClientHandler {
    host: String,
    port: u16,
    forwards: ForwardTargets,
}

impl client::Handler for ClientHandler {
    type Error = anyhow::Error;

    async fn check_server_key(
        &mut self,
        server_public_key: &russh::keys::PublicKeyOrCertificate,
    ) -> Result<bool, Self::Error> {
        host_key::verify_host_key(&self.host, self.port, &server_public_key.public_key())?;
        Ok(true)
    }

    async fn server_channel_open_forwarded_tcpip(
        &mut self,
        channel: russh::Channel<client::Msg>,
        connected_address: &str,
        connected_port: u32,
        _originator_address: &str,
        _originator_port: u32,
        reply: client::ChannelOpenHandle,
        _session: &mut client::Session,
    ) -> Result<(), Self::Error> {
        let target = {
            let forwards = self.forwards.lock().unwrap_or_else(|e| e.into_inner());
            forwards
                .get(&(connected_address.to_string(), connected_port))
                .or_else(|| {
                    // Only ordinary forwards accept alternate bind names.
                    let mut matches = forwards
                        .iter()
                        .filter(|((_, port), _)| *port == connected_port);
                    match (matches.next(), matches.next()) {
                        (Some((_, target)), None) if target.cancel.is_none() => Some(target),
                        _ => None,
                    }
                })
                .map(|t| {
                    (
                        t.host.clone(),
                        t.port,
                        t.cancel.as_ref().map(|tx| tx.subscribe()),
                    )
                })
        };
        let Some((target_host, target_port, mut cancel)) = target else {
            return Ok(());
        };
        reply.accept().await;
        tokio::spawn(async move {
            let mut stream = channel.into_stream();
            let transfer = async {
                if let Ok(mut tcp) = TcpStream::connect((target_host.as_str(), target_port)).await {
                    let _ = copy_bidirectional(&mut stream, &mut tcp).await;
                }
            };
            if let Some(rx) = cancel.as_mut() {
                tokio::select! { _ = rx.changed() => {}, _ = transfer => {} }
            } else {
                transfer.await;
            }
            // Dropping `stream` closes the SSH channel on failure or EOF.
        });
        Ok(())
    }
}

async fn authenticate<H: client::Handler<Error = anyhow::Error>>(
    handle: &mut Handle<H>,
    username: &str,
    auth: &Auth,
) -> anyhow::Result<bool> {
    if handle.authenticate_none(username).await?.success() {
        return Ok(true);
    }
    match auth {
        Auth::Password(password) => password_auth(handle, username, password).await,
        Auth::Key { path, passphrase } => {
            let path = expand_key_path(path);
            let key = load_secret_key(&path, passphrase.as_deref()).map_err(|err| {
                if matches!(err, russh::keys::Error::KeyIsEncrypted) {
                    anyhow!("the private key is encrypted; a passphrase is required")
                } else {
                    anyhow!(
                        "cannot load the private key; check the selected file and its passphrase"
                    )
                }
            }).context(PrivateKeyLoad)?;
            publickey_auth(handle, username, key).await
        }
        Auth::Agent => agent_auth(handle, username).await,
    }
}

async fn password_auth<H: client::Handler<Error = anyhow::Error>>(
    handle: &mut Handle<H>,
    username: &str,
    password: &str,
) -> anyhow::Result<bool> {
    let result = handle
        .authenticate_password(username, password)
        .await
        .context("password authentication failed")?;
    match result {
        AuthResult::Success => return Ok(true),
        AuthResult::Failure {
            remaining_methods, ..
        } if remaining_methods.contains(&russh::MethodKind::KeyboardInteractive) => {}
        AuthResult::Failure { .. } => return Ok(false),
    }
    // Some servers (e.g. OpenSSH with PAM) only accept the password through
    // keyboard-interactive.
    let mut response = handle
        .authenticate_keyboard_interactive_start(username, None)
        .await
        .context("keyboard-interactive authentication failed")?;
    let mut password_sent = false;
    for _ in 0..8 {
        match response {
            KeyboardInteractiveAuthResponse::Success => return Ok(true),
            KeyboardInteractiveAuthResponse::Failure { .. } => return Ok(false),
            KeyboardInteractiveAuthResponse::InfoRequest { prompts, .. } => {
                let answers = match prompts.as_slice() {
                    [] => Vec::new(),
                    [prompt] if !password_sent && is_password_prompt(prompt) => {
                        password_sent = true;
                        vec![password.to_string()]
                    }
                    _ => {
                        return Err(anyhow!(
                            "the server requested an interactive authentication challenge"
                        ));
                    }
                };
                response = handle
                    .authenticate_keyboard_interactive_respond(answers)
                    .await
                    .context("keyboard-interactive authentication failed")?;
            }
        }
    }
    Ok(false)
}

fn is_password_prompt(prompt: &client::Prompt) -> bool {
    let label = prompt.prompt.trim().to_ascii_lowercase();
    !prompt.echo
        && (label == "password:"
            || label.ends_with("'s password:")
            || matches!(label.as_str(), "密码：" | "密码:"))
}

async fn publickey_auth<H: client::Handler<Error = anyhow::Error>>(
    handle: &mut Handle<H>,
    username: &str,
    key: russh::keys::PrivateKey,
) -> anyhow::Result<bool> {
    let hash = handle.best_supported_rsa_hash().await?.flatten();
    let result = handle
        .authenticate_publickey(username, PrivateKeyWithHashAlg::new(Arc::new(key), hash))
        .await
        .context("public key authentication failed")?;
    Ok(result.success())
}

async fn agent_auth<H: client::Handler<Error = anyhow::Error>>(
    handle: &mut Handle<H>,
    username: &str,
) -> anyhow::Result<bool> {
    #[cfg(unix)]
    let agent = AgentClient::connect_env().await.ok();
    #[cfg(windows)]
    let agent = tokio::time::timeout(
        Duration::from_secs(2),
        AgentClient::connect_named_pipe(r"\\.\pipe\openssh-ssh-agent"),
    )
    .await
    .ok()
    .and_then(Result::ok);
    if let Some(agent) = agent {
        let mut agent = agent.dynamic();
        if let Ok(identities) = agent.request_identities().await {
            let hash = handle.best_supported_rsa_hash().await?.flatten();
            for identity in identities {
                let result = handle
                    .authenticate_publickey_with(
                        username,
                        identity.public_key().into_owned(),
                        hash,
                        &mut agent,
                    )
                    .await;
                if matches!(result, Ok(r) if r.success()) {
                    return Ok(true);
                }
            }
        }
    }
    // Fall back to the usual default key files.
    if let Some(home) = std::env::home_dir() {
        let ssh_dir = home.join(".ssh");
        for name in ["id_ed25519", "id_ecdsa", "id_rsa"] {
            let path = ssh_dir.join(name);
            if !path.exists() {
                continue;
            }
            let Ok(key) = load_secret_key(&path, None) else {
                continue;
            };
            if publickey_auth(handle, username, key).await? {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Output from a command channel without a terminal or interactive shell.
pub struct ExecOutput {
    pub stdout: String,
    pub stderr: String,
    pub exit_code: u32,
    pub truncated: bool,
}

pub async fn exec_once(
    jumps: &[JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: Auth,
    command: &str,
) -> anyhow::Result<ExecOutput> {
    let mut handles = Vec::with_capacity(jumps.len());
    for hop in jumps {
        let handle = match handles.last() {
            Some(previous) => {
                open_handle_through(
                    previous,
                    &hop.host,
                    hop.port,
                    &hop.username,
                    hop.auth.clone(),
                )
                .await?
            }
            None => open_handle(&hop.host, hop.port, &hop.username, hop.auth.clone()).await?,
        };
        handles.push(handle);
    }
    let handle = match handles.last() {
        Some(previous) => open_handle_through(previous, host, port, username, auth).await?,
        None => open_handle(host, port, username, auth).await?,
    };
    let mut channel = handle.channel_open_session().await?;
    channel.exec(true, command).await?;
    channel.eof().await?;

    const OUTPUT_LIMIT: usize = 32 * 1024;
    let mut stdout = Vec::new();
    let mut stderr = Vec::new();
    let mut exit_code = None;
    let mut truncated = false;
    while let Some(message) = channel.wait().await {
        let (output, data) = match message {
            ChannelMsg::Data { data } => (&mut stdout, data),
            ChannelMsg::ExtendedData { data, .. } => (&mut stderr, data),
            ChannelMsg::ExitStatus { exit_status } => {
                exit_code = Some(exit_status);
                continue;
            }
            ChannelMsg::ExitSignal { signal_name, .. } => {
                bail!("the diagnostic was terminated by signal {signal_name:?}");
            }
            ChannelMsg::Failure => bail!("the server rejected the diagnostic command"),
            ChannelMsg::Close => break,
            _ => continue,
        };
        let remaining = OUTPUT_LIMIT - output.len();
        output.extend_from_slice(&data[..data.len().min(remaining)]);
        truncated |= data.len() > remaining;
    }
    Ok(ExecOutput {
        stdout: String::from_utf8_lossy(&stdout).into_owned(),
        stderr: String::from_utf8_lossy(&stderr).into_owned(),
        exit_code: exit_code.context("the server did not report a command exit status")?,
        truncated,
    })
}

async fn exec_command<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: &Handle<H>,
    command: String,
    separate_stderr: bool,
) -> anyhow::Result<String> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut channel = handle
            .channel_open_session()
            .await
            .context("cannot open a monitoring channel")?;
        channel
            .exec(true, command.as_str())
            .await
            .context("the server rejected the monitoring command")?;
        let mut output = Vec::new();
        let mut stderr = Vec::new();
        let mut exit_status = None;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::ExtendedData { data, .. } if separate_stderr => {
                    let left = 4096usize.saturating_sub(stderr.len());
                    stderr.extend_from_slice(&data[..left.min(data.len())]);
                }
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    output.extend_from_slice(&data);
                }
                ChannelMsg::ExitStatus {
                    exit_status: status,
                } => exit_status = Some(status),
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    bail!("the monitoring command was terminated by signal {signal_name:?}")
                }
                ChannelMsg::Eof => {}
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        let _ = channel.eof().await;
        let _ = channel.close().await;
        if let Some(status) = exit_status.filter(|status| *status != 0) {
            if separate_stderr {
                let detail = String::from_utf8_lossy(&stderr);
                if let Some(line) = detail.lines().map(str::trim).find(|line| !line.is_empty()) {
                    bail!("{line} (exit {status})");
                }
                bail!("Remote command failed (exit {status})");
            }
            bail!("the monitoring command exited with status {status}");
        }
        Ok(String::from_utf8_lossy(&output).into_owned())
    })
    .await
    .map_err(|_| anyhow!("the monitoring command timed out"))?
}

#[derive(Debug)]
pub struct SudoPasswordRequired;

impl std::fmt::Display for SudoPasswordRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the remote sudo command requires a password")
    }
}

impl std::error::Error for SudoPasswordRequired {}

pub const SUDO_PROMPT: &str = "wqshell-sudo-network-password:";

fn sudo_response(
    stderr: &[u8],
    password: &mut Option<zeroize::Zeroizing<String>>,
    sent: bool,
) -> anyhow::Result<Option<zeroize::Zeroizing<String>>> {
    if !stderr
        .windows(SUDO_PROMPT.len())
        .any(|chunk| chunk == SUDO_PROMPT.as_bytes())
    {
        return Ok(None);
    }
    anyhow::ensure!(!sent, "sudo rejected the password");
    let mut password = password.take().ok_or(SudoPasswordRequired)?;
    anyhow::ensure!(
        !password.contains(['\r', '\n', '\0']),
        "invalid sudo password"
    );
    password.push('\n');
    Ok(Some(password))
}

async fn exec_sudo<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: &Handle<H>,
    command: String,
    mut password: Option<zeroize::Zeroizing<String>>,
) -> anyhow::Result<String> {
    let mut channel = tokio::time::timeout(Duration::from_secs(5), handle.channel_open_session())
        .await
        .context("opening the sudo channel timed out")??;
    let result = tokio::time::timeout(Duration::from_secs(6), async {
        channel.exec(true, command.as_str()).await?;
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        let mut sent = false;
        let mut status = None;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => {
                    anyhow::ensure!(
                        stdout.len() + data.len() <= 8 * 1024 * 1024,
                        "sudo command output is too large"
                    );
                    stdout.extend_from_slice(&data);
                }
                ChannelMsg::ExtendedData { data, ext: 1 } => {
                    anyhow::ensure!(
                        stderr.len() + data.len() <= 8192,
                        "sudo diagnostic output is too large"
                    );
                    stderr.extend_from_slice(&data);
                    if let Some(password) = sudo_response(&stderr, &mut password, sent)? {
                        channel.data(&mut password.as_bytes()).await?;
                        sent = true;
                        stderr.clear();
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        if status != Some(0) {
            let stderr = String::from_utf8_lossy(&stderr);
            let detail = stderr.trim();
            if !detail.is_empty() {
                bail!("sudo command failed: {detail}");
            }
            bail!("sudo command failed with exit status {status:?}");
        }
        Ok(String::from_utf8_lossy(&stdout).into_owned())
    })
    .await
    .context("the sudo command timed out")
    .and_then(|result| result);
    let _ = channel.close().await;
    result
}

async fn exec_with_file<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: &Handle<H>,
    command: String,
    input: PathBuf,
) -> anyhow::Result<()> {
    let file = tokio::fs::File::open(input).await?;
    let channel = tokio::time::timeout(Duration::from_secs(10), handle.channel_open_session())
        .await
        .context("SSH upload channel timed out")??;
    let (mut reader, writer) = channel.split();
    let transfer = async {
        writer.exec(true, command).await?;
        let send = async {
            writer.data(file).await?;
            writer.eof().await?;
            Ok::<_, anyhow::Error>(())
        };
        let receive = async {
            let mut status = None;
            let mut diagnostic = Vec::new();
            while let Some(message) = reader.wait().await {
                match message {
                    ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                    ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                        let limit = (8192usize - diagnostic.len()).min(data.len());
                        diagnostic.extend_from_slice(&data[..limit]);
                    }
                    ChannelMsg::Failure => bail!("the server rejected the SSH command"),
                    ChannelMsg::ExitSignal { signal_name, .. } => {
                        bail!("remote command terminated by {signal_name:?}")
                    }
                    ChannelMsg::Close => break,
                    _ => {}
                }
            }
            if status != Some(0) {
                bail!(
                    "remote command failed: {}",
                    String::from_utf8_lossy(&diagnostic).trim()
                );
            }
            Ok(())
        };
        tokio::try_join!(send, receive).map(|_| ())
    };
    let result = tokio::time::timeout(Duration::from_secs(15 * 60), transfer).await;
    let _ = tokio::time::timeout(Duration::from_secs(1), writer.close()).await;
    result.context("SSH upload timed out")?
}

async fn stream_command<H: client::Handler<Error = anyhow::Error>>(
    handle: &Handle<H>,
    command: String,
    mut mode: StreamMode,
    events: mpsc::Sender<anyhow::Result<Vec<u8>>>,
) -> anyhow::Result<()> {
    let mut channel = tokio::time::timeout(Duration::from_secs(10), handle.channel_open_session())
        .await
        .context("SSH channel timed out")??;
    let result = async {
        channel.exec(true, command).await?;
        if !matches!(mode, StreamMode::Sudo(_)) {
            channel.eof().await?;
        }
        let mut sent = false;
        let mut status = None;
        let mut stderr = Vec::new();
        while let Some(message) = tokio::select! {
            _ = events.closed() => return Ok(()),
            message = channel.wait() => message,
        } {
            match message {
                ChannelMsg::ExtendedData { data, .. } if !matches!(mode, StreamMode::Combined) => {
                    let available = (8 * 1024usize).saturating_sub(stderr.len());
                    stderr.extend_from_slice(&data[..data.len().min(available)]);
                    if let StreamMode::Sudo(password) = &mut mode {
                        if let Some(line) = sudo_response(&stderr, password, sent)? {
                            channel.data(&mut line.as_bytes()).await?;
                            sent = true;
                            stderr.clear();
                        } else if stderr.len() >= 8192 {
                            bail!("sudo diagnostic output is too large");
                        }
                    }
                }
                ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. } => {
                    // Once the payload starts, diagnostics can contain arbitrary filenames.
                    if matches!(mode, StreamMode::Sudo(_)) {
                        mode = StreamMode::Stdout;
                        channel.eof().await?;
                        stderr.clear();
                    }
                    if events.send(Ok(data.to_vec())).await.is_err() {
                        return Ok(());
                    }
                }
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::Failure => bail!("SSH command rejected"),
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    bail!("remote command terminated by {signal_name:?}")
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        match status {
            Some(0) => Ok(()),
            Some(_) if !stderr.is_empty() => bail!("{}", String::from_utf8_lossy(&stderr).trim()),
            Some(code) => bail!("remote command exited with status {code}"),
            None => bail!("SSH output stream interrupted"),
        }
    }
    .await;
    let _ = channel.close().await;
    result
}

async fn exec_pty<H: client::Handler<Error = anyhow::Error>>(
    handle: &Handle<H>,
    command: String,
) -> anyhow::Result<Session> {
    let mut channel = handle.channel_open_session().await?;
    channel
        .request_pty(true, "xterm-256color", 80, 24, 0, 0, &[])
        .await?;
    channel.exec(true, command).await?;
    let (cmd_tx, mut commands) = mpsc::unbounded_channel();
    let (events_tx, events) = mpsc::channel(OUTPUT_QUEUE_DEPTH);
    tokio::spawn(async move {
        let mut status = None;
        let mut reason = None;
        let mut pending = PendingOutput(bytes::Bytes::new());
        let mut transport_lost = false;
        loop {
            tokio::select! {
                command = commands.recv() => match command {
                    Some(Command::Write(bytes)) => if channel.data_bytes(bytes).await.is_err() { break; },
                    Some(Command::Resize { cols, rows }) => {
                        let _ = channel.window_change(cols, rows, 0, 0).await;
                    }
                    Some(Command::Close) | None => break,
                    _ => {}
                },
                // Keep input, resize and close selectable while the UI is behind.
                permit = events_tx.reserve(), if !pending.0.is_empty() => match permit {
                    Ok(slot) => slot.send(pending.take_chunk()),
                    Err(_) => break,
                },
                message = channel.wait(), if pending.0.is_empty() => match message {
                    Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                        pending.0 = data;
                    }
                    Some(ChannelMsg::ExitStatus { exit_status }) => status = Some(exit_status),
                    Some(ChannelMsg::Failure) => { reason = Some("SSH rejected the interactive shell".into()); break; }
                    Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                        reason = Some(format!("remote shell terminated by {signal_name:?}")); break;
                    }
                    Some(ChannelMsg::Close) => break,
                    None => { transport_lost = status.is_none(); break; }
                    _ => {}
                },
            }
        }
        let _ = channel.close().await;
        let reason = reason.or_else(|| {
            status
                .filter(|code| *code != 0)
                .map(|code| format!("remote shell exited with status {code}"))
        });
        let _ = events_tx
            .send(SessionEvent::Disconnected {
                reason,
                transport_lost,
            })
            .await;
    });
    Ok(Session {
        transport: Default::default(),
        cmd_tx,
        next_forward_id: Arc::new(AtomicU64::new(1)),
        events,
    })
}

enum RunningForward {
    Http(http_forward::Registration),
    Local(JoinHandle<()>),
    Remote { host: String, port: u32 },
}

async fn probe_upload<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: Arc<Handle<H>>,
    progress: Arc<AtomicU64>,
    mut reply: oneshot::Sender<anyhow::Result<()>>,
) {
    let work = async {
        let mut channel = handle.channel_open_session().await?;
        let send = async {
            channel.exec(true, "test \"$(wc -c)\" -eq 8388608").await?;
            let mut buf = vec![0u8; 65536];
            for _ in 0..128 {
                getrandom::fill(&mut buf).map_err(|_| anyhow!("Random data unavailable"))?;
                channel.data(&buf[..]).await?;
                progress.fetch_add(buf.len() as u64, Ordering::Relaxed);
            }
            channel.eof().await?;
            while let Some(msg) = channel.wait().await {
                match msg {
                    ChannelMsg::ExitStatus { exit_status: 0 } => return Ok(()),
                    ChannelMsg::ExitStatus { .. } | ChannelMsg::Failure | ChannelMsg::Close => {
                        break;
                    }
                    _ => {}
                }
            }
            bail!("Incomplete SSH upload probe")
        };
        let result = tokio::select! {
            _=reply.closed()=>Ok(()),
            r=tokio::time::timeout(Duration::from_secs(20),send)=>r.context("Upload timeout")?,
        };
        let _ = channel.close().await;
        result
    };
    let result = tokio::time::timeout(Duration::from_secs(25), work)
        .await
        .context("SSH timeout")
        .and_then(|v| v);
    let _ = reply.send(result);
}

async fn pump<H: client::Handler<Error = anyhow::Error> + 'static>(
    transport: Arc<Transport<H>>,
    mut channel: russh::Channel<client::Msg>,
    mut cmd_rx: mpsc::UnboundedReceiver<Command>,
    event_tx: mpsc::Sender<SessionEvent>,
    forwards: ForwardTargets,
    route: Route,
) {
    let handle = &transport.handle;
    let probe_handle = handle.clone();
    let lost = route.lost(&probe_handle);
    tokio::pin!(lost);
    let mut forward_tasks: HashMap<u64, RunningForward> = HashMap::new();
    let mut exit_status: Option<u32> = None;
    let mut reason: Option<String> = None;
    let mut pending = PendingOutput(bytes::Bytes::new());
    let mut transport_lost = false;
    loop {
        tokio::select! {
            _ = &mut lost, if exit_status.is_none() && reason.is_none() => {
                transport_lost = true;
                break;
            }
            cmd = cmd_rx.recv() => match cmd {
                Some(Command::Write(bytes)) => {
                    if channel.data_bytes(bytes).await.is_err() {
                        transport_lost = handle.is_closed();
                        if !transport_lost {
                            reason = Some("the remote shell channel closed".into());
                        }
                        break;
                    }
                }
                Some(Command::Resize { cols, rows }) => {
                    let _ = channel.window_change(cols, rows, 0, 0).await;
                }
                Some(Command::StartForward { id, forward, reply }) => {
                    let result = start_forward(
                        &handle,
                        &forwards,
                        id,
                        forward,
                        &mut forward_tasks,
                    )
                    .await;
                    let _ = reply.send(result);
                }
                Some(Command::StopForward { id, reply }) => {
                    let result = stop_forward(&handle, &forwards, id, &mut forward_tasks).await;
                    let _ = reply.send(result);
                }
                Some(Command::Exec { command, separate_stderr, reply }) => {
                    let handle = Arc::clone(&handle);
                    tokio::spawn(async move {
                        let _ = reply.send(exec_command(&handle, command, separate_stderr).await);
                    });
                }
                Some(Command::ExecSudo { command, password, reply }) => {
                    let handle = Arc::clone(&handle);
                    tokio::spawn(async move {
                        let _ = reply.send(exec_sudo(&handle, command, password).await);
                    });
                }
                Some(Command::Stream { command, mode, events }) => {
                    let handle = Arc::clone(&handle);
                    tokio::spawn(async move {
                        if let Err(error) = stream_command(&handle, command, mode, events.clone()).await {
                            let _ = events.send(Err(error)).await;
                        }
                    });
                }
                Some(Command::ExecPty { command, reply }) => {
                    let handle = Arc::clone(&handle);
                    tokio::spawn(async move {
                        let result = tokio::time::timeout(Duration::from_secs(10), exec_pty(&handle, command))
                            .await.context("SSH shell channel timed out").and_then(|result| result);
                        let _ = reply.send(result);
                    });
                }
                Some(Command::ProbeUpload(progress,reply)) => {
                    tokio::spawn(probe_upload(Arc::clone(&handle),progress,reply));
                }
                Some(Command::ExecWithFile { command, input, reply }) => {
                    let handle = Arc::clone(&handle);
                    tokio::spawn(async move {
                        let _ = reply.send(exec_with_file(&handle, command, input).await);
                    });
                }
                Some(Command::Close) | None => break,
            },
            // Keep input, resize and close selectable while the UI is behind.
            permit = event_tx.reserve(), if !pending.0.is_empty() => match permit {
                Ok(slot) => slot.send(pending.take_chunk()),
                Err(_) => break,
            },
            msg = channel.wait(), if pending.0.is_empty() => match msg {
                Some(ChannelMsg::Data { data }) | Some(ChannelMsg::ExtendedData { data, .. }) => {
                    pending.0 = data;
                }
                Some(ChannelMsg::ExitStatus { exit_status: status }) => {
                    exit_status = Some(status);
                }
                Some(ChannelMsg::ExitSignal { signal_name, .. }) => {
                    reason = Some(format!("terminated by signal {signal_name:?}"));
                }
                Some(ChannelMsg::Eof | ChannelMsg::Close) => break,
                None => {
                    transport_lost = exit_status.is_none() && reason.is_none();
                    break;
                }
                Some(_) => {}
            },
        }
    }
    if reason.is_none() {
        if let Some(status) = exit_status.filter(|s| *s != 0) {
            reason = Some(format!("the remote process exited with status {status}"));
        } else if transport_lost {
            reason = Some("the connection was lost".into());
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), async {
        let _ = channel.eof().await;
        let _ = channel.close().await;
    })
    .await;
    release_listeners(handle, &forwards, forward_tasks).await;
    drop(transport);
    let _ = event_tx
        .send(SessionEvent::Disconnected {
            reason,
            transport_lost,
        })
        .await;
}

// Abort only schedules cancellation. Wait for the listener to drop before
// acknowledging stop so the same port can be reused immediately.
async fn stop_listener(task: JoinHandle<()>) {
    task.abort();
    let _ = task.await;
}

async fn release_listeners<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: &Handle<H>,
    forwards: &ForwardTargets,
    mut forward_tasks: HashMap<u64, RunningForward>,
) {
    // The transport can outlive the PTY. Explicitly cancel listeners,
    // including reverse forwards which the server would otherwise retain.
    let mut remote = Vec::new();
    for (_, forward) in forward_tasks.drain() {
        match forward {
            RunningForward::Local(task) => stop_listener(task).await,
            RunningForward::Http(registration) => drop(registration),
            RunningForward::Remote { host, port } => remote.push((host, port)),
        }
    }
    {
        let mut targets = forwards.lock().unwrap_or_else(|e| e.into_inner());
        for key in &remote {
            targets.remove(key);
        }
    }
    if !handle.is_closed() && !remote.is_empty() {
        let _ = tokio::time::timeout(Duration::from_secs(2), async {
            for (host, port) in remote {
                let _ = handle.cancel_tcpip_forward(host, port).await;
            }
        })
        .await;
    }
}

/// Set up one forward on a live handle. Returns the bound listen port.
async fn start_forward<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: &Arc<Handle<H>>,
    forwards: &ForwardTargets,
    id: u64,
    forward: Forward,
    tasks: &mut HashMap<u64, RunningForward>,
) -> anyhow::Result<u16> {
    if tasks.contains_key(&id) {
        bail!("the forward is already running");
    }
    match forward {
        Forward::Http {
            domain,
            listen_port,
            target_host,
            target_port,
        } => {
            let registration = http_forward::register(
                handle.clone(),
                domain,
                listen_port,
                target_host,
                target_port,
            )
            .await?;
            let port = registration.port;
            tasks.insert(id, RunningForward::Http(registration));
            Ok(port)
        }
        Forward::Dynamic { listen_port } => {
            let listener = TcpListener::bind(("127.0.0.1", listen_port))
                .await
                .with_context(|| format!("cannot listen on 127.0.0.1:{listen_port}"))?;
            let bound = listener.local_addr()?.port();
            let task = tokio::spawn(socks::serve(listener, handle.clone()));
            tasks.insert(id, RunningForward::Local(task));
            Ok(bound)
        }
        Forward::Local {
            listen_port,
            target_host,
            target_port,
        } => {
            let listener = TcpListener::bind(("127.0.0.1", listen_port))
                .await
                .with_context(|| format!("cannot listen on 127.0.0.1:{listen_port}"))?;
            let bound = listener.local_addr()?.port();
            let handle = Arc::clone(handle);
            let task = tokio::spawn(async move {
                loop {
                    let Ok((mut tcp, peer)) = listener.accept().await else {
                        break;
                    };
                    let handle = Arc::clone(&handle);
                    let target_host = target_host.clone();
                    tokio::spawn(async move {
                        let channel = match handle
                            .channel_open_direct_tcpip(
                                target_host,
                                u32::from(target_port),
                                "127.0.0.1",
                                u32::from(peer.port()),
                            )
                            .await
                        {
                            Ok(channel) => channel,
                            Err(_) => return,
                        };
                        let mut stream = channel.into_stream();
                        let _ = copy_bidirectional(&mut tcp, &mut stream).await;
                    });
                }
            });
            tasks.insert(id, RunningForward::Local(task));
            Ok(bound)
        }
        Forward::TerminalProxy(target) => {
            anyhow::ensure!(
                target.ip().is_loopback() && target.port() != 0,
                "invalid local proxy"
            );
            let host = "127.0.0.1".to_owned();
            let port = handle.tcpip_forward(host.clone(), 0).await?;
            // GatewayPorts=yes can override a requested loopback address.
            // The listener has no local target until the check succeeds.
            let command = format!("LC_ALL=C ss -H -ltn 'sport = :{port}' | awk '{{print $4}}'");
            let check = exec_command(handle, command, true).await;
            if port == 0
                || port > 65535
                || !check.is_ok_and(|out| out.trim() == format!("127.0.0.1:{port}"))
            {
                let _ = handle.cancel_tcpip_forward(host, port).await;
                bail!("Cannot verify remote loopback listener. Check ss and GatewayPorts.");
            }
            forwards.lock().unwrap_or_else(|e| e.into_inner()).insert(
                (host.clone(), port),
                Target {
                    host: target.ip().to_string(),
                    port: target.port(),
                    cancel: Some(tokio::sync::watch::channel(()).0),
                },
            );
            tasks.insert(id, RunningForward::Remote { host, port });
            Ok(port as u16)
        }
        Forward::Remote {
            listen_host,
            listen_port,
            target_host,
            target_port,
        } => {
            let bound = handle
                .tcpip_forward(listen_host.clone(), u32::from(listen_port))
                .await
                .with_context(|| {
                    format!("the server refused to listen on {listen_host}:{listen_port}")
                })?;
            forwards.lock().unwrap_or_else(|e| e.into_inner()).insert(
                (listen_host.clone(), bound),
                Target {
                    host: target_host,
                    port: target_port,
                    cancel: None,
                },
            );
            let port = u16::try_from(bound).context("the server bound an out-of-range port")?;
            tasks.insert(
                id,
                RunningForward::Remote {
                    host: listen_host,
                    port: u32::from(port),
                },
            );
            Ok(port)
        }
    }
}

async fn stop_forward<H: client::Handler<Error = anyhow::Error> + 'static>(
    handle: &Arc<Handle<H>>,
    forwards: &ForwardTargets,
    id: u64,
    tasks: &mut HashMap<u64, RunningForward>,
) -> anyhow::Result<()> {
    let Some(forward) = tasks.remove(&id) else {
        bail!("the forward is not running");
    };
    match forward {
        RunningForward::Http(registration) => {
            drop(registration);
            Ok(())
        }
        RunningForward::Local(task) => {
            stop_listener(task).await;
            Ok(())
        }
        RunningForward::Remote { host, port } => {
            forwards
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&(host.clone(), port));
            handle
                .cancel_tcpip_forward(host, port)
                .await
                .context("the server could not cancel the remote forward")
        }
    }
}

fn expand_key_path(path: &Path) -> PathBuf {
    if path == Path::new("~") {
        return std::env::home_dir().unwrap_or_else(|| path.to_path_buf());
    }
    if let Ok(relative) = path.strip_prefix("~/")
        && let Some(home) = std::env::home_dir()
    {
        return home.join(relative);
    }
    path.to_path_buf()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn split_login_starts_in_literal_directory_or_falls_back() {
        use std::{fs, os::unix::fs::PermissionsExt, process::Command};
        let temp = tempfile::tempdir().unwrap();
        let home = temp.path().canonicalize().unwrap();
        let shell = home.join("test shell");
        fs::write(&shell, "#!/bin/sh\n[ \"$1\" = -l ] && pwd -P\n").unwrap();
        fs::set_permissions(&shell, fs::Permissions::from_mode(0o700)).unwrap();
        let dir = home.join("It's a $(pwd) test");
        fs::create_dir(&dir).unwrap();
        let cmd = TerminalStart::Directory(dir.to_str().unwrap().into()).command();
        for expected in [&dir, &home] {
            let result = Command::new("/bin/sh")
                .args(["-c", &cmd])
                .env("SHELL", &shell)
                .current_dir(&home)
                .output()
                .unwrap();
            assert!(result.status.success());
            assert_eq!(
                String::from_utf8(result.stdout).unwrap().trim(),
                expected.to_str().unwrap()
            );
            if dir.exists() {
                fs::remove_dir(&dir).unwrap();
            }
        }
    }

    #[tokio::test]
    async fn tcp_probe_distinguishes_open_and_closed_loopback_ports() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let address = listener.local_addr().unwrap();
        assert!(matches!(
            probe_tcp("127.0.0.1", address.port()).await,
            TcpProbe::Reachable { address: actual, .. } if actual == address
        ));
        drop(listener);
        assert!(matches!(
            probe_tcp("127.0.0.1", address.port()).await,
            TcpProbe::TcpFailed { addresses, .. } if addresses == [address]
        ));
    }

    #[tokio::test]
    async fn failed_connection_preserves_the_stage_and_endpoint() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = tokio::spawn(async move {
            use tokio::io::AsyncWriteExt;
            while let Ok((mut stream, _)) = listener.accept().await {
                stream
                    .write_all(b"SSH-1.0-not-supported\r\n")
                    .await
                    .unwrap();
            }
        });
        let error = connect("127.0.0.1", port, "user", Auth::Agent, 80, 24)
            .await
            .unwrap_err();
        let failure = ConnectionFailure::from_error(&error).unwrap();
        assert_eq!(failure.stage, ConnectionStage::Handshake);
        assert_eq!((&*failure.host, failure.port), ("127.0.0.1", port));
        server.abort();
        let _ = server.await;
        let error = connect("127.0.0.1", port, "user", Auth::Agent, 80, 24)
            .await
            .unwrap_err();
        assert_eq!(
            ConnectionFailure::from_error(&error).unwrap().stage,
            ConnectionStage::Tcp
        );
    }

    #[test]
    fn sudo_input_only_after_complete_prompt() {
        let prompt = super::SUDO_PROMPT.as_bytes();
        let mut input = Some(zeroize::Zeroizing::new(String::from("test")));
        assert!(
            super::sudo_response(&prompt[..prompt.len() - 1], &mut input, false)
                .unwrap()
                .is_none()
        );
        assert!(
            super::sudo_response(prompt, &mut None, false)
                .unwrap_err()
                .is::<super::SudoPasswordRequired>()
        );
        assert_eq!(
            super::sudo_response(prompt, &mut input, false)
                .unwrap()
                .unwrap()
                .as_str(),
            "test\n"
        );
        assert!(input.is_none());
        assert!(super::sudo_response(prompt, &mut input, true).is_err());
        let mut multiline = Some(zeroize::Zeroizing::new(String::from("bad\ninput")));
        assert!(super::sudo_response(prompt, &mut multiline, false).is_err());
    }

    #[test]
    fn saved_password_is_only_used_for_hidden_password_prompts() {
        for (label, echo, expected) in [
            ("Password: ", false, true),
            ("user@host's password:", false, true),
            ("密码：", false, true),
            ("Password:", true, false),
            ("Verification code:", false, false),
            ("New password:", false, false),
        ] {
            assert_eq!(
                is_password_prompt(&client::Prompt {
                    prompt: label.into(),
                    echo
                }),
                expected
            );
        }
    }

    #[tokio::test]
    async fn direct_handshake_retries_a_reset_only_once() {
        use std::io::{Error, ErrorKind};

        for (kind, failures, attempts, succeeds) in [
            (ErrorKind::ConnectionReset, 1, 2, true),
            (ErrorKind::ConnectionReset, 2, 2, false),
            (ErrorKind::ConnectionRefused, 1, 1, false),
        ] {
            let mut calls = 0;
            let result = retry_direct_handshake(|| {
                calls += 1;
                std::future::ready(if calls <= failures {
                    Err(russh::Error::from(Error::from(kind)).into())
                } else {
                    Ok(())
                })
            })
            .await;
            assert_eq!(calls, attempts);
            assert_eq!(result.is_ok(), succeeds);
        }
    }

    #[test]
    fn recovery_retries_network_errors_but_not_authentication_failures() {
        let refused = std::io::Error::from(std::io::ErrorKind::ConnectionRefused);
        let network = anyhow::Error::new(refused).context("cannot connect");
        assert!(is_transient_connection_error(&network));
        for (stage, expected) in [
            (ConnectionStage::Dns, true),
            (ConnectionStage::Tcp, true),
            (ConnectionStage::HostKeyChanged, false),
            (ConnectionStage::PrivateKey, false),
            (ConnectionStage::PasswordRejected, false),
        ] {
            let failure = anyhow::Error::new(std::io::Error::from(std::io::ErrorKind::TimedOut))
                .context(ConnectionFailure::new(stage, "example.test", 22));
            assert_eq!(is_transient_connection_error(&failure), expected);
        }
        assert!(!is_transient_connection_error(&anyhow!(
            "authentication failed"
        )));
    }

    #[test]
    fn private_key_paths_expand_the_home_directory() {
        let Some(home) = std::env::home_dir() else {
            return;
        };
        assert_eq!(
            expand_key_path(Path::new("~/.ssh/id_ed25519")),
            home.join(".ssh/id_ed25519")
        );
        assert_eq!(
            expand_key_path(Path::new("/tmp/key")),
            PathBuf::from("/tmp/key")
        );
    }

    #[tokio::test]
    async fn connection_to_a_closed_port_fails() {
        // Port 1 on loopback has no SSH listener in test environments.
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        drop(listener);
        let err = connect("127.0.0.1", port, "nobody", Auth::Agent, 80, 24)
            .await
            .expect_err("a closed port must fail");
        assert!(
            err.to_string().contains("cannot connect"),
            "unexpected error: {err:#}"
        );
    }

    #[tokio::test]
    async fn session_commands_fail_after_close() {
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel::<Command>();
        let (event_tx, events) = mpsc::channel(OUTPUT_QUEUE_DEPTH);
        drop(cmd_rx);
        drop(event_tx);
        let session = Session {
            transport: Default::default(),
            cmd_tx,
            next_forward_id: Arc::new(AtomicU64::new(1)),
            events,
        };
        assert!(session.write(b"x".to_vec()).is_err());
        assert!(session.resize(80, 24).is_err());
        assert!(session.exec("true".into()).is_err());
        let (writer, _) = session.split();
        assert!(writer.exec("true".into()).is_err());
        assert!(
            writer
                .start_forward(Forward::Local {
                    listen_port: 0,
                    target_host: "127.0.0.1".into(),
                    target_port: 22,
                })
                .is_err()
        );
        assert!(writer.stop_forward(1).is_err());
    }
}

#[cfg(test)]
mod tmux_tests {
    #[test]
    fn attach_checks_identity_and_never_creates_or_detaches_others() {
        let command = super::TmuxTarget {
            server_pid: 321,
            session_id: 42,
            created: 123456,
        }
        .command();
        assert!(command.contains("grep -Fxq '321 $42 123456'"));
        assert!(command.ends_with("attach-session -t '$42'"));
        assert!(!command.contains("new-session"));
        assert!(!command.contains(" -d "));
    }
}
