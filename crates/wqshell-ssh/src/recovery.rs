//! Route changes are hints. Only a failed round trip on the authenticated
//! transport is a reason to replace a shell.
use russh::client::{self, Handle};
use std::{
    net::{IpAddr, SocketAddr, UdpSocket},
    time::{Duration, SystemTime},
};

const SAMPLE: Duration = Duration::from_secs(4);
const PROBE: Duration = Duration::from_secs(6);

pub(super) struct Route {
    peer: SocketAddr,
    source: Option<IpAddr>,
    sampled: SystemTime,
}

impl Route {
    pub fn new(peer: SocketAddr, local: IpAddr) -> Self {
        Self {
            peer,
            source: Some(local),
            sampled: SystemTime::now(),
        }
    }

    // Ask the OS for the route to the actual TCP peer (first hop for
    // ProxyJump). UDP connect selects an interface without sending data.
    fn source(&self) -> Option<IpAddr> {
        let socket = UdpSocket::bind(if self.peer.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })
        .ok()?;
        socket.connect(self.peer).ok()?;
        Some(socket.local_addr().ok()?.ip())
    }

    fn changed(&mut self, now: SystemTime, current: Option<IpAddr>) -> bool {
        // Wall time also advances while the monotonic timer is suspended.
        let wake = now
            .duration_since(self.sampled)
            .is_ok_and(|gap| gap >= SAMPLE * 3);
        self.sampled = now;
        let previous = std::mem::replace(&mut self.source, current);
        wake || previous != current
    }

    pub async fn lost<H: client::Handler>(mut self, handle: &Handle<H>) {
        loop {
            tokio::time::sleep(SAMPLE).await;
            if self.changed(SystemTime::now(), self.source())
                && !responsive(|| handle.send_ping(), PROBE).await
            {
                return;
            }
        }
    }
}

async fn responsive<F: Future<Output = Result<(), russh::Error>>>(
    mut ping: impl FnMut() -> F,
    timeout: Duration,
) -> bool {
    for _ in 0..2 {
        match tokio::time::timeout(timeout, ping()).await {
            Ok(Ok(())) => return true,
            Ok(Err(_)) => return false,
            Err(_) => continue,
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn address_loss_restoration_and_wake_are_edge_triggered() {
        let peer = "127.0.0.1:22".parse::<SocketAddr>().unwrap();
        let mut route = Route::new(peer, peer.ip());
        let now = route.sampled;
        assert!(!route.changed(now + SAMPLE, route.source()));
        assert!(route.changed(now + SAMPLE * 2, None));
        assert!(!route.changed(now + SAMPLE * 3, None));
        let next = Some("192.0.2.2".parse().unwrap());
        assert!(route.changed(now + SAMPLE * 4, next));
        assert!(route.changed(now + SAMPLE * 10, next));
        assert!(!route.changed(now + SAMPLE * 11, next));
    }

    #[tokio::test]
    async fn transient_loss_keeps_the_old_shell_and_blackhole_expires() {
        let mut tries = 0;
        let short = Duration::from_millis(5);
        assert!(
            responsive(
                || {
                    tries += 1;
                    let n = tries;
                    async move {
                        if n == 1 {
                            std::future::pending::<()>().await;
                        }
                        Ok(())
                    }
                },
                short
            )
            .await
        );
        assert_eq!(tries, 2);
        assert!(!responsive(std::future::pending, short).await);
    }
}
