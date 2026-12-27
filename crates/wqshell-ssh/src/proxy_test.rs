use super::*;
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, PublicKey, PublicKeyOrCertificate, ssh_key::private::Ed25519Keypair},
    server,
};

struct Pinned(PublicKey);
impl client::Handler for Pinned {
    type Error = anyhow::Error;
    async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> anyhow::Result<bool> {
        Ok(self.0 == key.public_key())
    }
}

struct Listener {
    requests: u32,
    cancelled: u32,
}
impl server::Handler for Listener {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn tcpip_forward(
        &mut self,
        address: &str,
        port: &mut u32,
        _: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        assert_eq!((address, *port), ("127.0.0.1", 0));
        assert_eq!(self.requests, self.cancelled);
        self.requests += 1;
        *port = 17890;
        Ok(true)
    }
    async fn cancel_tcpip_forward(
        &mut self,
        address: &str,
        port: u32,
        _: &mut server::Session,
    ) -> Result<bool, Self::Error> {
        assert_eq!((address, port), ("127.0.0.1", 17890));
        self.cancelled += 1;
        Ok(true)
    }
    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        data: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert!(String::from_utf8_lossy(data).contains("sport = :17890"));
        s.channel_success(id)?;
        s.data(
            id,
            if self.requests == 1 {
                "0.0.0.0:17890\n"
            } else {
                "127.0.0.1:17890\n"
            },
        )?;
        s.exit_status_request(id, 0)?;
        s.close(id)
    }
}

#[tokio::test]
async fn proxy_verifies_loopback_before_registration_and_revokes_streams() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(8), async {
        let key = PrivateKey::new(Ed25519Keypair::from_seed(&[19; 32]).into(), "")?;
        let public = key.public_key().clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let config = Arc::new({
                let mut config = server::Config::default();
                config.keys = vec![key];
                config
            });
            let _ = server::run_stream(
                config,
                stream,
                Listener {
                    requests: 0,
                    cancelled: 0,
                },
            )
            .await
            .unwrap()
            .await;
        });
        let mut handle = client::connect(client_config(), addr, Pinned(public)).await?;
        assert!(handle.authenticate_none("test").await?.success());
        let handle = Arc::new(handle);
        let targets: ForwardTargets = Default::default();
        let mut tasks = HashMap::new();
        let request = Forward::TerminalProxy("127.0.0.1:7890".parse()?);
        assert!(
            start_forward(&handle, &targets, 1, request.clone(), &mut tasks)
                .await
                .is_err()
        );
        assert!(targets.lock().unwrap().is_empty() && tasks.is_empty());
        assert_eq!(
            start_forward(&handle, &targets, 2, request, &mut tasks).await?,
            17890
        );
        let mut cancel = targets
            .lock()
            .unwrap()
            .values()
            .next()
            .unwrap()
            .cancel
            .as_ref()
            .unwrap()
            .subscribe();
        stop_forward(&handle, &targets, 2, &mut tasks).await?;
        assert!(cancel.changed().await.is_err());
        assert!(targets.lock().unwrap().is_empty() && tasks.is_empty());
        server.abort();
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

struct Burst(Option<oneshot::Sender<()>>);
const BURST: usize = OUTPUT_QUEUE_DEPTH + 8;

impl server::Handler for Burst {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        _: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }
    async fn exec_request(
        &mut self,
        id: ChannelId,
        _: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(id)?;
        for index in 0..BURST {
            session.data(id, vec![index as u8; OUTPUT_CHUNK_BYTES + 1])?;
        }
        Ok(())
    }
    async fn data(
        &mut self,
        id: ChannelId,
        data: &[u8],
        session: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(data, b"x");
        self.0.take().unwrap().send(()).unwrap();
        session.exit_status_request(id, 0)?;
        session.close(id)
    }
}

#[tokio::test]
async fn saturated_output_keeps_input_live_and_delivers_tail() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let key = PrivateKey::new(Ed25519Keypair::from_seed(&[21; 32]).into(), "")?;
        let public = key.public_key().clone();
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let addr = listener.local_addr()?;
        let (notify, input) = oneshot::channel();
        let server = tokio::spawn(async move {
            let (stream, _) = listener.accept().await.unwrap();
            let config = Arc::new({
                let mut config = server::Config::default();
                config.keys = vec![key];
                config
            });
            let _ = server::run_stream(config, stream, Burst(Some(notify)))
                .await
                .unwrap()
                .await;
        });
        let mut handle = client::connect(client_config(), addr, Pinned(public)).await?;
        assert!(handle.authenticate_none("test").await?.success());
        let channel = handle.channel_open_session().await?;
        channel.exec(true, "burst").await?;
        let (cmd, commands) = mpsc::unbounded_channel();
        let (tx, mut rx) = mpsc::channel(OUTPUT_QUEUE_DEPTH);
        let task = tokio::spawn(pump(
            Transport::new(handle, Vec::new(), Default::default()),
            channel,
            commands,
            tx,
            Default::default(),
            Route::new(addr, addr.ip()),
        ));
        while rx.len() < OUTPUT_QUEUE_DEPTH {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        cmd.send(Command::Write(vec![b'x'])).unwrap();
        input.await?;
        let mut offset = 0;
        loop {
            match rx.recv().await.unwrap() {
                SessionEvent::Output(bytes) => {
                    assert!(bytes.len() <= OUTPUT_CHUNK_BYTES);
                    assert!(
                        bytes
                            .iter()
                            .enumerate()
                            .all(|(i, b)| *b == ((offset + i) / (OUTPUT_CHUNK_BYTES + 1)) as u8)
                    );
                    offset += bytes.len();
                }
                SessionEvent::Disconnected {
                    reason,
                    transport_lost,
                } => {
                    assert!(reason.is_none() && !transport_lost);
                    break;
                }
            }
        }
        assert_eq!(offset, BURST * (OUTPUT_CHUNK_BYTES + 1));
        task.await?;
        server.abort();
        Ok::<_, anyhow::Error>(())
    })
    .await?
}

// Stop polling the relay without closing either endpoint. TCP-like streams
// remain open while the SSH peer can no longer acknowledge any requests.
#[tokio::test]
async fn route_probe_distinguishes_live_shell_from_silent_transport() -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(25), async {
        let key = PrivateKey::new(Ed25519Keypair::from_seed(&[25; 32]).into(), "")?;
        let public = key.public_key().clone();
        let (client_side, mut left) = tokio::io::duplex(65536);
        let (mut right, server_side) = tokio::io::duplex(65536);
        let (stop, stopped) = oneshot::channel();
        let relay = tokio::spawn(async move {
            tokio::select! {
                _ = copy_bidirectional(&mut left, &mut right) => return,
                _ = stopped => {}
            }
            std::future::pending::<()>().await;
        });
        let server = tokio::spawn(async move {
            let config = Arc::new({
                let mut config = server::Config::default();
                config.keys = vec![key];
                config
            });
            let _ = server::run_stream(config, server_side, Burst(None))
                .await
                .unwrap()
                .await;
        });
        let mut handle =
            client::connect_stream(client_config(), client_side, Pinned(public)).await?;
        assert!(handle.authenticate_none("test").await?.success());
        let channel = handle.channel_open_session().await?;
        handle.send_ping().await?;
        stop.send(()).unwrap();
        let (_cmd, commands) = mpsc::unbounded_channel();
        let (tx, mut rx) = mpsc::channel(OUTPUT_QUEUE_DEPTH);
        let route = Route::new("127.0.0.1:22".parse()?, "192.0.2.1".parse()?);
        let task = tokio::spawn(pump(
            Transport::new(handle, Vec::new(), Default::default()),
            channel,
            commands,
            tx,
            Default::default(),
            route,
        ));
        assert!(matches!(
            rx.recv().await,
            Some(SessionEvent::Disconnected {
                transport_lost: true,
                ..
            })
        ));
        task.await?;
        server.abort();
        relay.abort();
        Ok::<_, anyhow::Error>(())
    })
    .await?
}
