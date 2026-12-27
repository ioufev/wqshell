//! Manual smoke test for port forwarding against a real SSH server:
//! cargo run -p wqshell-ssh --example forward_smoke -- 127.0.0.1 2222 $USER /tmp/wqshell-smoke/client_key
//!
//! Starts a local echo server, then verifies a -L and a -R round trip through
//! the SSH session. The server must allow TCP forwarding (the default).

use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use wqshell_ssh::{Auth, Forward, connect};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(
        args.len() == 5,
        "usage: forward_smoke <host> <port> <user> <key>"
    );
    let port: u16 = args[2].parse()?;

    let echo = TcpListener::bind("127.0.0.1:0").await?;
    let echo_port = echo.local_addr()?.port();
    tokio::spawn(async move {
        while let Ok((mut stream, _)) = echo.accept().await {
            tokio::spawn(async move {
                let mut buffer = vec![0u8; 4096];
                loop {
                    match stream.read(&mut buffer).await {
                        Ok(0) | Err(_) => break,
                        Ok(n) => {
                            if stream.write_all(&buffer[..n]).await.is_err() {
                                break;
                            }
                        }
                    }
                }
            });
        }
    });

    let session = connect(
        &args[1],
        port,
        &args[3],
        Auth::Key {
            path: args[4].clone().into(),
            passphrase: None,
        },
        80,
        24,
    )
    .await?;
    eprintln!("connected and authenticated");

    let local_port = session
        .start_forward(Forward::Local {
            listen_port: 0,
            target_host: "127.0.0.1".into(),
            target_port: echo_port,
        })
        .await?;
    round_trip(local_port, "wqshell-local-42").await?;
    println!("-L ok: 127.0.0.1:{local_port} -> server -> 127.0.0.1:{echo_port}");

    let remote_port = session
        .start_forward(Forward::Remote {
            listen_host: "127.0.0.1".into(),
            listen_port: 0,
            target_host: "127.0.0.1".into(),
            target_port: echo_port,
        })
        .await?;
    round_trip(remote_port, "wqshell-remote-42").await?;
    println!("-R ok: server 127.0.0.1:{remote_port} -> client -> 127.0.0.1:{echo_port}");

    session.close();
    println!("forward smoke test passed");
    Ok(())
}

async fn round_trip(port: u16, payload: &str) -> anyhow::Result<()> {
    tokio::time::timeout(Duration::from_secs(10), async {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).await?;
        stream.write_all(payload.as_bytes()).await?;
        let mut buffer = vec![0u8; payload.len()];
        stream.read_exact(&mut buffer).await?;
        anyhow::ensure!(buffer == payload.as_bytes(), "echo mismatch on port {port}");
        Ok::<_, anyhow::Error>(())
    })
    .await
    .map_err(|_| anyhow::anyhow!("forward round trip on port {port} timed out"))??;
    Ok(())
}
