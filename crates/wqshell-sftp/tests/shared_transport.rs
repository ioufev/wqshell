#![cfg(unix)]
use russh::{
    Channel, ChannelId,
    keys::{PrivateKey, ssh_key::private::Ed25519Keypair},
    server,
};
use russh_sftp::protocol::{File, Name, StatusCode};
use std::{sync::Arc, time::Duration};
use wqshell_ssh::{Auth, SessionEvent};

struct Files;
impl russh_sftp::server::Handler for Files {
    type Error = StatusCode;
    fn unimplemented(&self) -> Self::Error {
        StatusCode::Failure
    }
    async fn realpath(&mut self, id: u32, _: String) -> Result<Name, StatusCode> {
        Ok(Name {
            id,
            files: vec![File::dummy("/srv/shared")],
        })
    }
}

#[derive(Default)]
struct Server(Option<Channel<server::Msg>>);
impl server::Handler for Server {
    type Error = russh::Error;
    async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
        Ok(server::Auth::Accept)
    }
    async fn channel_open_session(
        &mut self,
        channel: Channel<server::Msg>,
        reply: server::ChannelOpenHandle,
        _: &mut server::Session,
    ) -> Result<(), Self::Error> {
        self.0 = Some(channel);
        reply.accept().await;
        Ok(())
    }
    async fn pty_request(
        &mut self,
        id: ChannelId,
        _: &str,
        _: u32,
        _: u32,
        _: u32,
        _: u32,
        _: &[(russh::Pty, u32)],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        s.channel_success(id)
    }
    async fn shell_request(
        &mut self,
        id: ChannelId,
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        s.channel_success(id)
    }
    async fn subsystem_request(
        &mut self,
        id: ChannelId,
        name: &str,
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        assert_eq!(name, "sftp");
        let channel = self.0.take().unwrap();
        assert_eq!(channel.id(), id);
        s.channel_success(id)?;
        russh_sftp::server::run(channel.into_stream(), Files).await;
        Ok(())
    }
    async fn data(
        &mut self,
        id: ChannelId,
        data: &[u8],
        s: &mut server::Session,
    ) -> Result<(), Self::Error> {
        if data == b"ping" {
            s.data(id, "pong")?;
        }
        Ok(())
    }
}

#[test]
fn shared_transport_lifetime() -> anyhow::Result<()> {
    // Never write into a real known_hosts or change HOME in a multithreaded test.
    if std::env::var_os("WQSHELL_ISOLATED_TEST_HOME").is_none() {
        let dir = tempfile::tempdir()?;
        let child = std::process::Command::new(std::env::current_exe()?)
            .args(["--exact", "shared_transport_lifetime", "--nocapture"])
            .env("HOME", dir.path())
            .env("WQSHELL_ISOLATED_TEST_HOME", dir.path())
            .status()?;
        assert!(child.success());
        return Ok(());
    }
    assert_eq!(
        std::env::home_dir().unwrap(),
        std::path::PathBuf::from(std::env::var_os("WQSHELL_ISOLATED_TEST_HOME").unwrap())
    );
    tokio::runtime::Runtime::new()?
        .block_on(async { tokio::time::timeout(Duration::from_secs(12), check()).await? })
}

async fn check() -> anyhow::Result<()> {
    let key = PrivateKey::new(Ed25519Keypair::from_seed(&[39; 32]).into(), "")?;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let port = listener.local_addr()?.port();
    let path = std::env::home_dir().unwrap().join(".ssh/known_hosts");
    std::fs::create_dir_all(path.parent().unwrap())?;
    russh::keys::known_hosts::learn_known_hosts_path("127.0.0.1", port, key.public_key(), &path)?;
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        drop(listener);
        let cfg = Arc::new(server::Config {
            keys: vec![key],
            ..Default::default()
        });
        let _ = server::run_stream(cfg, stream, Server::default())
            .await
            .unwrap()
            .await;
    });
    let session = wqshell_ssh::connect("127.0.0.1", port, "test", Auth::Agent, 80, 24).await?;
    let (writer, mut events) = session.split();
    let (forward, listening) = writer.start_forward(wqshell_ssh::Forward::Local {
        listen_port: 0,
        target_host: "127.0.0.1".into(),
        target_port: 80,
    })?;
    let port = listening.await??;
    let files = wqshell_sftp::connect_shared(writer.transport().unwrap()).await?;
    assert_eq!(files.canonicalize(".").await?, "/srv/shared");
    files.close().await;
    drop(files);
    let addr = ("127.0.0.1", port);
    assert!(tokio::net::TcpListener::bind(addr).await.is_err());
    writer.stop_forward(forward)?.await??;
    writer.write(b"ping".to_vec())?;
    assert!(matches!(events.recv().await, Some(SessionEvent::Output(data)) if data==b"pong"));
    let files = wqshell_sftp::connect_shared(writer.transport().unwrap()).await?;
    let lease = writer.transport().unwrap().forwarding();
    let (id, started) = lease.start(wqshell_ssh::Forward::Dynamic { listen_port: 0 })?;
    let addr = ("127.0.0.1", started.await??);
    writer.close();
    assert!(matches!(
        events.recv().await,
        Some(SessionEvent::Disconnected { .. })
    ));
    assert!(writer.transport().is_none());
    assert_eq!(files.canonicalize(".").await?, "/srv/shared");
    files.close().await;
    drop(files);
    assert!(tokio::net::TcpListener::bind(addr).await.is_err());
    lease.stop(id)?.await??;
    // Even while the idle controller exists the transport must disconnect.
    server.await?;
    Ok(())
}
