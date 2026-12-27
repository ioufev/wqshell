//! Manual smoke test against a real SSH server with the SFTP subsystem:
//! cargo run -p wqshell-sftp --example sftp_smoke -- 127.0.0.1 2222 $USER /tmp/wqshell-smoke/client_key

use wqshell_sftp::{Auth, connect};

#[tokio::main(flavor = "multi_thread", worker_threads = 2)]
async fn main() -> anyhow::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    anyhow::ensure!(args.len() == 5, "usage: smoke <host> <port> <user> <key>");
    let port: u16 = args[2].parse()?;

    let sftp = connect(
        &args[1],
        port,
        &args[3],
        Auth::Key {
            path: args[4].clone().into(),
            passphrase: None,
        },
    )
    .await?;
    eprintln!("connected and authenticated");

    let home = sftp.canonicalize(".").await?;
    println!("home: {home}");

    let dir = format!("{home}/wqshell-sftp-smoke");
    let _ = sftp.remove_dir(&dir).await;
    sftp.create_dir(&dir).await?;

    let local_src = std::env::temp_dir().join("wqshell-sftp-src.bin");
    let payload: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    tokio::fs::write(&local_src, &payload).await?;

    let remote = format!("{dir}/payload.bin");
    let mut last = 0;
    let uploaded = sftp
        .upload(&local_src, &remote, |bytes| last = bytes)
        .await?;
    anyhow::ensure!(uploaded == payload.len() as u64 && last == uploaded);
    println!("uploaded {uploaded} bytes");

    let entries = sftp.list_dir(&dir).await?;
    anyhow::ensure!(entries.len() == 1 && entries[0].name == "payload.bin");
    anyhow::ensure!(entries[0].size == payload.len() as u64);
    println!(
        "list_dir ok: {} entry, size {}",
        entries.len(),
        entries[0].size
    );

    let local_dst = std::env::temp_dir().join("wqshell-sftp-dst.bin");
    let downloaded = sftp.download(&remote, &local_dst, |_| {}).await?;
    let round_trip = tokio::fs::read(&local_dst).await?;
    anyhow::ensure!(downloaded == payload.len() as u64 && round_trip == payload);
    println!("downloaded {downloaded} bytes, content matches");

    let renamed = format!("{dir}/renamed.bin");
    sftp.rename(&remote, &renamed).await?;
    sftp.remove_file(&renamed).await?;
    sftp.remove_dir(&dir).await?;
    anyhow::ensure!(sftp.list_dir(&dir).await.is_err());
    println!("rename/delete ok");

    tokio::fs::remove_file(&local_src).await?;
    tokio::fs::remove_file(&local_dst).await?;
    sftp.close().await;
    println!("sftp smoke test passed");
    Ok(())
}
