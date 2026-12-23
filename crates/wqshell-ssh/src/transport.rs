//! A lease is scoped to one authenticated SSH generation. There is no
//! address-based cache and no key material in the lease.
use super::{ClientHandler, Disconnect, Handle, client};
use std::sync::Arc;
use tokio::sync::oneshot;

pub struct Transport<H: client::Handler = ClientHandler> {
    pub(super) handle: Arc<Handle<H>>,
    runtime: tokio::runtime::Handle,
    targets: super::ForwardTargets,
    _lifetime: oneshot::Sender<()>,
}

impl<H: client::Handler + 'static> Transport<H> {
    pub(super) fn new(
        handle: Handle<H>,
        jumps: Vec<Handle<ClientHandler>>,
        targets: super::ForwardTargets,
    ) -> Arc<Self> {
        let handle = Arc::new(handle);
        let (lifetime, released) = oneshot::channel();
        let target = handle.clone();
        // Run cleanup on the owning runtime even if GPUI drops the last
        // lease on another thread. Disconnect inside-out through the chain.
        tokio::spawn(async move {
            let _ = released.await;
            let _ = target
                .disconnect(Disconnect::ByApplication, "session closed", "en")
                .await;
            for jump in jumps.into_iter().rev() {
                let _ = jump
                    .disconnect(Disconnect::ByApplication, "session closed", "en")
                    .await;
            }
        });
        Arc::new(Self {
            handle,
            _lifetime: lifetime,
            runtime: tokio::runtime::Handle::current(),
            targets,
        })
    }
}

impl Transport {
    pub fn handle(&self) -> &Arc<Handle<ClientHandler>> {
        &self.handle
    }
}

/// A tab can keep explicit listeners after shell exit. An idle controller
/// holds no authenticated connection. Temporary shell proxies stay on the PTY.
pub struct ForwardLease(super::SessionWriter);

impl ForwardLease {
    pub fn start(
        &self,
        rule: super::Forward,
    ) -> anyhow::Result<(u64, oneshot::Receiver<anyhow::Result<u16>>)> {
        self.0.start_forward(rule)
    }
    pub fn stop(&self, id: u64) -> anyhow::Result<oneshot::Receiver<anyhow::Result<()>>> {
        self.0.stop_forward(id)
    }
}

impl Transport {
    pub fn forwarding(self: &Arc<Self>) -> ForwardLease {
        use super::Command;
        let (cmd_tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        let weak = Arc::downgrade(self);
        let writer = super::SessionWriter {
            transport: weak.clone(),
            cmd_tx,
            next_forward_id: Arc::new(1.into()),
        };
        self.runtime.spawn(async move {
            let mut tasks = std::collections::HashMap::new();
            let mut active: Option<Arc<Transport>> = None;
            loop {
                let command = tokio::select! {
                    command=rx.recv()=>command,
                    _=tokio::time::sleep(std::time::Duration::from_secs(1)), if active.is_some()=>{
                        if active.as_ref().is_some_and(|t|t.handle.is_closed()){break}
                        continue
                    }
                };
                let Some(t) = weak.upgrade() else { break };
                match command {
                    Some(Command::StartForward { id, forward, reply }) => {
                        let result =
                            super::start_forward(&t.handle, &t.targets, id, forward, &mut tasks)
                                .await;
                        let _ = reply.send(result);
                    }
                    Some(Command::StopForward { id, reply }) => {
                        let result =
                            super::stop_forward(&t.handle, &t.targets, id, &mut tasks).await;
                        let _ = reply.send(result);
                    }
                    _ => break,
                }
                active = (!tasks.is_empty()).then_some(t);
            }
            if let Some(t) = active {
                super::release_listeners(&t.handle, &t.targets, tasks).await;
            }
        });
        ForwardLease(writer)
    }
}

/// Authenticate a forwarding-only route without requesting a PTY or a shell.
pub async fn connect_forwarding(
    jumps: &[super::JumpHop],
    host: &str,
    port: u16,
    username: &str,
    auth: super::Auth,
) -> anyhow::Result<Arc<Transport>> {
    use anyhow::Context;
    tokio::time::timeout(
        std::time::Duration::from_secs(30 * (1 + jumps.len() as u64)),
        async {
            let mut handles = Vec::new();
            for hop in jumps {
                let next = match handles.last() {
                    None => {
                        super::open_handle(&hop.host, hop.port, &hop.username, hop.auth.clone())
                            .await?
                    }
                    Some(last) => {
                        super::open_handle_through(
                            last,
                            &hop.host,
                            hop.port,
                            &hop.username,
                            hop.auth.clone(),
                        )
                        .await?
                    }
                };
                handles.push(next);
            }
            let targets = super::ForwardTargets::default();
            let handle = match handles.last() {
                None => {
                    super::open_handle_shared(host, port, username, auth, targets.clone())
                        .await?
                        .0
                }
                Some(last) => {
                    super::open_handle_through_shared(
                        last,
                        host,
                        port,
                        username,
                        auth,
                        targets.clone(),
                    )
                    .await?
                }
            };
            Ok(Transport::new(handle, handles, targets))
        },
    )
    .await
    .context("SSH forwarding connection timed out")?
}
