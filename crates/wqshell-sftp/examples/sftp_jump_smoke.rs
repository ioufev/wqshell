//! Manual smoke test for SFTP through a jump host (ProxyJump):
//! cargo run -p wqshell-sftp --example sftp_jump_smoke -- 127.0.0.1 2222 127.0.0.1 2223 $USER /tmp/wqshell-smoke/client_key
//!
//! Uploads, lists and downloads a file on the target through the jump server.

use wqshell_sftp::{Auth, connect_jumps};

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

    let sftp = connect_jumps(
        &[wqshell_ssh::JumpHop {
            host: args[1].clone(),
            port: jump_port,
            username: args[5].clone(),
            auth: auth.clone(),
        }],
        &args[3],
        port,
        &args[5],
        auth,
    )
    .await?;
    eprintln!(
        "sftp connected to {}:{port} through {}:{}",
        args[3], args[1], jump_port
    );

    let home = sftp.canonicalize(".").await?;
    let dir = format!("{home}/wqshell-sftp-jump-smoke");
    let _ = sftp.remove_dir(&dir).await;
    sftp.create_dir(&dir).await?;

    let local_src = std::env::temp_dir().join("wqshell-sftp-jump-src.bin");
    let payload: Vec<u8> = (0..200_000u32).map(|i| (i % 251) as u8).collect();
    tokio::fs::write(&local_src, &payload).await?;

    let remote = format!("{dir}/payload.bin");
    let uploaded = sftp.upload(&local_src, &remote, |_| {}).await?;
    anyhow::ensure!(uploaded == payload.len() as u64);
    let entries = sftp.list_dir(&dir).await?;
    anyhow::ensure!(entries.len() == 1 && entries[0].size == payload.len() as u64);

    let local_dst = std::env::temp_dir().join("wqshell-sftp-jump-dst.bin");
    sftp.download(&remote, &local_dst, |_| {}).await?;
    anyhow::ensure!(tokio::fs::read(&local_dst).await? == payload);
    println!("upload/list/download through the jump host ok");

    sftp.remove_file(&remote).await?;
    sftp.remove_dir(&dir).await?;
    tokio::fs::remove_file(&local_src).await?;
    tokio::fs::remove_file(&local_dst).await?;
    sftp.close().await;
    println!("sftp jump smoke test passed");
    Ok(())
}
