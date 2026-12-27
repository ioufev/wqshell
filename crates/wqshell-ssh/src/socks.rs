use std::{
    net::{Ipv4Addr, Ipv6Addr, SocketAddr},
    sync::Arc,
    time::Duration,
};

use anyhow::bail;
use russh::client::{Handle, Handler};
use tokio::{
    io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional},
    net::{TcpListener, TcpStream},
    task::JoinSet,
};

const MAX_CLIENTS: usize = 128;

pub(crate) async fn serve<H: Handler<Error = anyhow::Error> + 'static>(
    listener: TcpListener,
    handle: Arc<Handle<H>>,
) {
    let mut clients = JoinSet::new();
    loop {
        tokio::select! {
            result = listener.accept(), if clients.len() < MAX_CLIENTS => {
                let Ok((stream, peer)) = result else { break; };
                let handle = handle.clone();
                clients.spawn(async move { let _ = relay(stream, peer, handle).await; });
            }
            _ = clients.join_next(), if !clients.is_empty() => {}
        }
    }
}

async fn relay<H: Handler<Error = anyhow::Error> + 'static>(
    mut stream: TcpStream,
    peer: SocketAddr,
    handle: Arc<Handle<H>>,
) -> anyhow::Result<()> {
    let (host, port) =
        tokio::time::timeout(Duration::from_secs(10), request(&mut stream)).await??;
    let channel = tokio::time::timeout(
        Duration::from_secs(12),
        handle.channel_open_direct_tcpip(
            host,
            u32::from(port),
            peer.ip().to_string(),
            u32::from(peer.port()),
        ),
    )
    .await;
    let Ok(Ok(channel)) = channel else {
        reply(&mut stream, 5).await?;
        bail!("SSH server could not open the SOCKS destination");
    };
    reply(&mut stream, 0).await?;
    copy_bidirectional(&mut stream, &mut channel.into_stream()).await?;
    Ok(())
}

async fn request(
    stream: &mut (impl AsyncReadExt + AsyncWriteExt + Unpin),
) -> anyhow::Result<(String, u16)> {
    let version = stream.read_u8().await?;
    anyhow::ensure!(version == 5, "unsupported SOCKS version");
    let count = stream.read_u8().await?;
    let mut methods = vec![0; usize::from(count)];
    stream.read_exact(&mut methods).await?;
    if !methods.contains(&0) {
        stream.write_all(&[5, 255]).await?;
        bail!("client does not offer unauthenticated SOCKS5");
    }
    stream.write_all(&[5, 0]).await?;
    let mut header = [0; 4];
    stream.read_exact(&mut header).await?;
    if header[..3] != [5, 1, 0] {
        reply(stream, 7).await?;
        bail!("only SOCKS5 CONNECT is supported");
    }
    let host = match header[3] {
        1 => {
            let mut bytes = [0; 4];
            stream.read_exact(&mut bytes).await?;
            Ipv4Addr::from(bytes).to_string()
        }
        4 => {
            let mut bytes = [0; 16];
            stream.read_exact(&mut bytes).await?;
            Ipv6Addr::from(bytes).to_string()
        }
        3 => {
            let count = stream.read_u8().await?;
            let mut bytes = vec![0; usize::from(count)];
            stream.read_exact(&mut bytes).await?;
            let host = String::from_utf8(bytes)?;
            anyhow::ensure!(
                !host.is_empty()
                    && host.is_ascii()
                    && !host
                        .bytes()
                        .any(|b| b.is_ascii_control() || b.is_ascii_whitespace()),
                "invalid SOCKS host"
            );
            host
        }
        _ => {
            reply(stream, 8).await?;
            bail!("unsupported SOCKS address type");
        }
    };
    let port = stream.read_u16().await?;
    anyhow::ensure!(port != 0, "invalid SOCKS port");
    Ok((host, port))
}

async fn reply(stream: &mut (impl AsyncWriteExt + Unpin), code: u8) -> std::io::Result<()> {
    stream.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    async fn socks_connect_relays_bytes_over_ssh() -> anyhow::Result<()> {
        use russh::{
            Channel, client,
            keys::{
                PrivateKey, PublicKey, PublicKeyOrCertificate, ssh_key::private::Ed25519Keypair,
            },
            server,
        };
        struct Pinned(PublicKey);
        impl client::Handler for Pinned {
            type Error = anyhow::Error;
            async fn check_server_key(
                &mut self,
                key: &PublicKeyOrCertificate,
            ) -> anyhow::Result<bool> {
                Ok(self.0 == key.public_key())
            }
        }
        struct Echo;
        impl server::Handler for Echo {
            type Error = russh::Error;
            async fn auth_none(&mut self, _: &str) -> Result<server::Auth, Self::Error> {
                Ok(server::Auth::Accept)
            }
            async fn channel_open_direct_tcpip(
                &mut self,
                channel: Channel<server::Msg>,
                host: &str,
                port: u32,
                _: &str,
                _: u32,
                reply: server::ChannelOpenHandle,
                _: &mut server::Session,
            ) -> Result<(), Self::Error> {
                assert_eq!((host, port), ("example.test", 443));
                reply.accept().await;
                tokio::spawn(async move {
                    let mut stream = channel.into_stream();
                    let mut bytes = [0; 4];
                    stream.read_exact(&mut bytes).await.unwrap();
                    stream.write_all(&bytes).await.unwrap();
                });
                Ok(())
            }
        }
        tokio::time::timeout(Duration::from_secs(5), async {
            let key = PrivateKey::new(Ed25519Keypair::from_seed(&[13; 32]).into(), "")?;
            let public = key.public_key().clone();
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let addr = listener.local_addr()?;
            let server = tokio::spawn(async move {
                let (connection, _) = listener.accept().await.unwrap();
                let config = Arc::new({
                    let mut config = server::Config::default();
                    config.keys = vec![key];
                    config
                });
                let _ = server::run_stream(config, connection, Echo)
                    .await
                    .unwrap()
                    .await;
            });
            let mut handle = client::connect(crate::client_config(), addr, Pinned(public)).await?;
            assert!(handle.authenticate_none("test").await?.success());
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let addr = listener.local_addr()?;
            let proxy = tokio::spawn(serve(listener, Arc::new(handle)));
            let result = async {
                let mut client = TcpStream::connect(addr).await?;
                client.write_all(b"\x05\x01\x00").await?;
                assert_eq!(client.read_u16().await?, 0x0500);
                client
                    .write_all(b"\x05\x01\x00\x03\x0cexample.test\x01\xbb")
                    .await?;
                let mut status = [0; 10];
                client.read_exact(&mut status).await?;
                assert_eq!(status[..2], [5, 0]);
                client.write_all(b"ping").await?;
                let mut response = [0; 4];
                client.read_exact(&mut response).await?;
                assert_eq!(&response, b"ping");
                Ok::<_, anyhow::Error>(())
            }
            .await;
            proxy.abort();
            let _ = proxy.await;
            assert!(TcpStream::connect(addr).await.is_err());
            server.abort();
            result
        })
        .await?
    }

    #[tokio::test]
    async fn connect_request_preserves_domain_for_remote_resolution() {
        let (mut client, mut proxy) = tokio::io::duplex(128);
        let read = tokio::spawn(async move { request(&mut proxy).await.unwrap() });
        client.write_all(&[5, 1, 0]).await.unwrap();
        assert_eq!(client.read_u16().await.unwrap(), 0x0500);
        client
            .write_all(b"\x05\x01\x00\x03\x0bexample.com\x01\xbb")
            .await
            .unwrap();
        assert_eq!(read.await.unwrap(), ("example.com".into(), 443));
    }

    #[tokio::test]
    async fn rejects_udp_association_with_socks_reply() {
        let (mut client, mut proxy) = tokio::io::duplex(128);
        let read = tokio::spawn(async move { request(&mut proxy).await });
        client.write_all(&[5, 1, 0]).await.unwrap();
        assert_eq!(client.read_u16().await.unwrap(), 0x0500);
        client.write_all(&[5, 3, 0, 1]).await.unwrap();
        let mut result = [0; 10];
        client.read_exact(&mut result).await.unwrap();
        assert_eq!(result[..2], [5, 7]);
        assert!(read.await.unwrap().is_err());
    }
}
