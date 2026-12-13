//! Manual smoke test for a shell through a jump host (ProxyJump):
//! cargo run -p wqshell-ssh --example jump_smoke -- 127.0.0.1 2222 127.0.0.1 2223 $USER /tmp/wqshell-smoke/client_key
//!
//! Both SSH servers run on this machine; the session to the target rides a
//! direct-tcpip channel on the jump server.

use std::time::Duration;

use wqshell_ssh::{Auth, JumpHop, SessionEvent, connect_jumps};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(
        args.len() == 7,
        "usage: jump_smoke <jump-host> <jump-port> <host> <port> <user> <key>"
    );
    let jump_port: u16 = args[2].parse()?;
    let port: u16 = args[4].parse()?;
    let auth = Auth::Key {
        path: args[6].clone().into(),
        passphrase: None,
    };

    let session = connect_jumps(
        &[JumpHop {
            host: args[1].clone(),
            port: jump_port,
            username: args[5].clone(),
            auth: auth.clone(),
        }],
        &args[3],
        port,
        &args[5],
        auth,
        80,
        24,
    )
    .await?;
    eprintln!(
        "connected to {}:{port} through {}:{}",
        args[3], args[1], jump_port
    );

    let (writer, mut events) = session.split();
    writer.write(b"echo wqshell-jump-$((6*7))\rexit\r".to_vec())?;

    let mut output = Vec::new();
    let mut reason = None;
    let deadline = tokio::time::sleep(Duration::from_secs(15));
    tokio::pin!(deadline);
    loop {
        tokio::select! {
            event = events.recv() => match event {
                Some(SessionEvent::Output(bytes)) => output.extend_from_slice(&bytes),
                Some(SessionEvent::Disconnected { reason: r, .. }) => { reason = r; break; }
                None => break,
            },
            _ = &mut deadline => anyhow::bail!("timed out waiting for the shell to exit"),
        }
    }
    writer.close();

    let text = String::from_utf8_lossy(&output);
    println!("--- session output ---\n{text}\n----------------------");
    anyhow::ensure!(
        text.contains("wqshell-jump-42"),
        "command output missing; disconnect reason: {reason:?}"
    );
    println!("jump smoke test passed (disconnect reason: {reason:?})");
    Ok(())
}
