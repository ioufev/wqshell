//! A lease is scoped to one authenticated SSH generation. There is no
//! address-based cache and no key material in the lease.
use super::{ClientHandler, Disconnect, Handle, client};
use std::sync::Arc;
use tokio::sync::oneshot;

pub struct Transport<H: client::Handler = ClientHandler> {
    pub(super) handle: Arc<Handle<H>>,
    _lifetime: oneshot::Sender<()>,
}

impl<H: client::Handler + 'static> Transport<H> {
    pub(super) fn new(handle: Handle<H>, jumps: Vec<Handle<ClientHandler>>) -> Arc<Self> {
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
        })
    }
}

impl Transport {
    pub fn handle(&self) -> &Arc<Handle<ClientHandler>> {
        &self.handle
    }
}
