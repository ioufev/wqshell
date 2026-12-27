use std::path::PathBuf;
use std::time::{SystemTime, UNIX_EPOCH};

use wqshell_sftp::{Auth, connect};

#[tokio::test]
#[ignore = "requires an isolated SSH server configured through WQSHELL_TEST_* variables"]
async fn remote_text_round_trip_and_conflict_detection() -> anyhow::Result<()> {
    let host = std::env::var("WQSHELL_TEST_HOST")?;
    let port = std::env::var("WQSHELL_TEST_PORT")?.parse::<u16>()?;
    let username = std::env::var("WQSHELL_TEST_USER")?;
    let key = PathBuf::from(std::env::var("WQSHELL_TEST_KEY")?);
    let directory = PathBuf::from(std::env::var("WQSHELL_TEST_DIR")?);
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let local = directory.join(format!("wqshell-text-{}-{unique}.txt", std::process::id()));
    let remote = local.to_string_lossy().into_owned();
    let empty_remote = format!("{remote}.new");
    let link = local.with_extension("link");
    let log = local.with_extension("log");
    let sftp = connect(
        &host,
        port,
        &username,
        Auth::Key {
            path: key,
            passphrase: None,
        },
    )
    .await?;

    let result = async {
        let original = b"\xef\xbb\xbffirst\r\nsecond\r\n";
        tokio::fs::write(&local, original).await?;
        let loaded = sftp.read_text(&remote).await?;
        assert_eq!(loaded.text, "first\nsecond\n");
        assert!(loaded.bom);
        assert!(loaded.crlf);
        assert_eq!(loaded.stamp.size, original.len() as u64);

        // Supply a current stamp but stale bytes to simulate a same-second edit.
        let other = b"\xef\xbb\xbffirst\r\nSECOND\r\n";
        tokio::fs::write(&local, other).await?;
        let fresh = sftp.read_text(&remote).await?;
        assert_eq!(fresh.stamp.size, loaded.stamp.size);
        let conflict = sftp
            .write_checked_edit(
                &remote,
                "stale",
                &fresh.stamp,
                loaded.encoding,
                true,
                Some(&loaded.original),
            )
            .await
            .unwrap_err();
        assert!(conflict.to_string().contains("remote file changed"));
        assert_eq!(tokio::fs::read(&local).await?, other);
        let (saved, written) = sftp
            .write_checked_edit(
                &remote,
                "first\nthird\r\n",
                &fresh.stamp,
                fresh.encoding,
                true,
                Some(&fresh.original),
            )
            .await?;
        assert_eq!(
            tokio::fs::read(&local).await?,
            b"\xef\xbb\xbffirst\r\nthird\r\n"
        );
        let reloaded = sftp.read_text(&remote).await?;
        assert_eq!(reloaded.text, "first\nthird\n");
        assert_eq!(reloaded.stamp, saved);
        assert_eq!(reloaded.original, written);

        tokio::fs::write(&local, b"external edit").await?;
        let conflict = sftp
            .write_text(&remote, "must not overwrite", &saved, true, true)
            .await
            .expect_err("a changed remote file must reject the stale save");
        assert!(conflict.to_string().contains("remote file changed"));
        assert_eq!(tokio::fs::read(&local).await?, b"external edit");

        let latest = sftp.read_text(&remote).await?;
        assert_eq!(latest.text, "external edit");
        sftp.write_text(&remote, "after reload", &latest.stamp, true, true)
            .await?;
        assert_eq!(tokio::fs::read(&local).await?, b"\xef\xbb\xbfafter reload");

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&local, std::fs::Permissions::from_mode(0o640))?;
            std::os::unix::fs::symlink(&local, &link)?;
            let link_path = link.to_str().unwrap();
            let loaded = sftp.read_text(link_path).await?;
            sftp.write_text(link_path, "via link", &loaded.stamp, false, false)
                .await?;
            assert!(std::fs::symlink_metadata(&link)?.is_symlink());
            assert_eq!(
                std::fs::metadata(&local)?.permissions().mode() & 0o777,
                0o640
            );
            assert_eq!(std::fs::read(&local)?, b"via link");
        }

        let mut bytes = "old line\n".repeat(600_000).into_bytes();
        bytes.extend_from_slice("最新一行\n".as_bytes());
        tokio::fs::write(&log, bytes).await?;
        let tail = sftp.open_editor_text(log.to_str().unwrap(), true).await?;
        assert!(tail.preview);
        assert!(tail.text.len() <= 256 * 1024);
        assert!(tail.text.ends_with("最新一行\n"));

        sftp.create_file(&empty_remote).await?;
        let empty = sftp.read_text(&empty_remote).await?;
        assert!(empty.text.is_empty());
        assert!(sftp.create_file(&empty_remote).await.is_err());
        Ok::<_, anyhow::Error>(())
    }
    .await;

    let _ = tokio::fs::remove_file(&local).await;
    let _ = tokio::fs::remove_file(&link).await;
    let _ = tokio::fs::remove_file(&log).await;
    let _ = sftp.remove_file(&empty_remote).await;
    sftp.close().await;
    result
}

#[tokio::test]
#[ignore = "requires an isolated OpenSSH SFTP server configured through WQSHELL_TEST_* variables"]
async fn staged_upload_preserves_existing_target_until_confirmed_replacement() -> anyhow::Result<()>
{
    let host = std::env::var("WQSHELL_TEST_HOST")?;
    let port = std::env::var("WQSHELL_TEST_PORT")?.parse()?;
    let user = std::env::var("WQSHELL_TEST_USER")?;
    let key = PathBuf::from(std::env::var("WQSHELL_TEST_KEY")?);
    let directory = std::env::var("WQSHELL_TEST_DIR")?;
    let unique = SystemTime::now().duration_since(UNIX_EPOCH)?.as_nanos();
    let target = format!("{directory}/wqshell-upload-{}-{unique}", std::process::id());
    let staged = format!("{target}.part");
    let local =
        std::env::temp_dir().join(format!("wqshell-upload-{}-{unique}", std::process::id()));
    let sftp = connect(
        &host,
        port,
        &user,
        Auth::Key {
            path: key,
            passphrase: None,
        },
    )
    .await?;
    let result = async {
        tokio::fs::write(&local, b"original").await?;
        sftp.upload_new(&local, &target, |_| {}).await?;
        let expected = sftp.upload_target(&target).await?.unwrap();
        tokio::fs::write(&local, b"replacement").await?;
        sftp.upload_new(&local, &staged, |_| {}).await?;

        assert!(sftp.publish_new_upload(&staged, &target).await.is_err());
        assert_eq!(sftp.read_text(&target).await?.text, "original");
        let mut stale = expected.clone();
        stale.stamp.as_mut().unwrap().size += 1;
        assert!(!sftp.replace_uploaded_file(&staged, &target, &stale).await?);
        assert!(
            sftp.replace_uploaded_file(&staged, &target, &expected)
                .await?
        );
        assert_eq!(sftp.read_text(&target).await?.text, "replacement");
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let _ = sftp.remove_file(&staged).await;
    let _ = sftp.remove_file(&target).await;
    let _ = tokio::fs::remove_file(&local).await;
    sftp.close().await;
    result
}
