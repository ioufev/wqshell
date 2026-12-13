//! Manual smoke test against a real SSH server:
//! cargo run -p wqshell-ssh --example smoke -- 127.0.0.1 2222 $USER /tmp/wqshell-smoke/client_key

use std::time::Duration;

use wqshell_ssh::{Auth, SessionEvent, connect};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(args.len() == 5, "usage: smoke <host> <port> <user> <key>");
    let port: u16 = args[2].parse()?;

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

    let (writer, mut events) = session.split();
    writer.write(b"printf 'interactive-marker-%s\\n' \"$((6*7))\"\r".to_vec())?;

    let exec_result = writer
        .exec("printf 'exec-marker-%s\\n' \"$((7*12))\"; exit 7".to_string())?
        .await?;
    let exec_error = exec_result
        .expect_err("a nonzero exec status must fail")
        .to_string();
    anyhow::ensure!(
        exec_error.contains("status 7"),
        "unexpected exec error: {exec_error}"
    );
    eprintln!("separate exec channel returned the expected exit status");

    writer.write(b"exit\r".to_vec())?;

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
        text.contains("interactive-marker-42") && !text.contains("exec-marker-84"),
        "interactive output was corrupted; disconnect reason: {reason:?}"
    );
    println!("smoke test passed (disconnect reason: {reason:?})");
    Ok(())
}
