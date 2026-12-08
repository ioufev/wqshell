use std::{path::PathBuf, time::Duration};

use anyhow::Context as _;
use russh::{ChannelMsg, Disconnect, client::Handle};
use tokio::{fs::File, io::AsyncWriteExt, time::timeout};

use crate::{Auth, ClientHandler, JumpHop, open_handle, open_handle_through};

pub struct BatchTarget {
    pub host: String,
    pub port: u16,
    pub username: String,
    pub auth: Auth,
    pub jumps: Vec<JumpHop>,
}

#[derive(Clone)]
pub struct BatchCommands {
    pub before: String,
    pub command: String,
    pub after: String,
    pub timeout: Duration,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BatchStep {
    Before,
    Command,
    After,
}

#[derive(Debug)]
pub enum BatchOutcome {
    Success,
    NotStarted(String),
    Failed { step: BatchStep, exit: u32 },
    Unknown { step: BatchStep, reason: String },
}

pub async fn run_batch_host(
    target: BatchTarget,
    commands: BatchCommands,
    stdout: PathBuf,
    stderr: PathBuf,
) -> BatchOutcome {
    let (mut stdout, mut stderr) = match open_logs(stdout, stderr).await {
        Ok(logs) => logs,
        Err(error) => return BatchOutcome::NotStarted(format!("{error:#}")),
    };
    let mut handles = Vec::new();
    let result = match connect_target(target, &mut handles).await {
        Ok(()) => {
            let handle = handles.last().expect("authenticated batch host");
            run_steps(handle, commands, &mut stdout, &mut stderr).await
        }
        Err(error) => BatchOutcome::NotStarted(format!("{error:#}")),
    };
    for handle in handles.into_iter().rev() {
        let _ = timeout(
            Duration::from_secs(1),
            handle.disconnect(Disconnect::ByApplication, "batch operation complete", "en"),
        )
        .await;
    }
    result
}

async fn open_logs(stdout: PathBuf, stderr: PathBuf) -> anyhow::Result<(File, File)> {
    Ok((
        File::create_new(stdout)
            .await
            .context("cannot create standard output log")?,
        File::create_new(stderr)
            .await
            .context("cannot create standard error log")?,
    ))
}

async fn connect_target(
    target: BatchTarget,
    handles: &mut Vec<Handle<ClientHandler>>,
) -> anyhow::Result<()> {
    let mut chain = target.jumps;
    chain.push(JumpHop {
        host: target.host,
        port: target.port,
        username: target.username,
        auth: target.auth,
    });
    for hop in chain {
        let handle = if let Some(previous) = handles.last() {
            open_handle_through(previous, &hop.host, hop.port, &hop.username, hop.auth).await?
        } else {
            open_handle(&hop.host, hop.port, &hop.username, hop.auth).await?
        };
        handles.push(handle);
    }
    Ok(())
}

async fn run_steps<H: russh::client::Handler<Error = anyhow::Error>>(
    handle: &Handle<H>,
    commands: BatchCommands,
    stdout: &mut File,
    stderr: &mut File,
) -> BatchOutcome {
    for (step, command) in [
        (BatchStep::Before, commands.before),
        (BatchStep::Command, commands.command),
        (BatchStep::After, commands.after),
    ] {
        if command.trim().is_empty() {
            continue;
        }
        let heading = match step {
            BatchStep::Before => "pre-check",
            BatchStep::Command => "command",
            BatchStep::After => "post-check",
        };
        let heading = format!("\n--- {heading} ---\n");
        if let Err(error) = stdout.write_all(heading.as_bytes()).await {
            return BatchOutcome::NotStarted(format!("cannot write local log: {error}"));
        }
        if let Err(error) = stderr.write_all(heading.as_bytes()).await {
            return BatchOutcome::NotStarted(format!("cannot write local log: {error}"));
        }
        match run_step(handle, &command, commands.timeout, stdout, stderr).await {
            Ok(0) => {}
            Ok(exit) => return BatchOutcome::Failed { step, exit },
            Err(reason) => return BatchOutcome::Unknown { step, reason },
        }
    }
    BatchOutcome::Success
}

async fn run_step<H: russh::client::Handler<Error = anyhow::Error>>(
    handle: &Handle<H>,
    command: &str,
    limit: Duration,
    stdout: &mut File,
    stderr: &mut File,
) -> Result<u32, String> {
    let mut channel = timeout(Duration::from_secs(10), handle.channel_open_session())
        .await
        .map_err(|error| error.to_string())?
        .map_err(|error| error.to_string())?;
    let result = timeout(limit, async {
        channel.exec(true, command).await?;
        channel.eof().await?;
        let mut status = None;
        while let Some(message) = channel.wait().await {
            match message {
                ChannelMsg::Data { data } => stdout.write_all(&data).await?,
                ChannelMsg::ExtendedData { data, .. } => stderr.write_all(&data).await?,
                ChannelMsg::ExitStatus { exit_status } => status = Some(exit_status),
                ChannelMsg::ExitSignal { signal_name, .. } => {
                    anyhow::bail!("terminated by {signal_name:?}")
                }
                ChannelMsg::Close => break,
                _ => {}
            }
        }
        stdout.flush().await?;
        stderr.flush().await?;
        status.context("the server did not report an exit status")
    })
    .await;
    let _ = timeout(Duration::from_secs(1), channel.close()).await;
    result
        .map_err(|_| "time limit exceeded".to_owned())?
        .map_err(|error| format!("{error:#}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use russh::{
        Channel, ChannelId, client,
        keys::{PrivateKey, PublicKey, PublicKeyOrCertificate, ssh_key::private::Ed25519Keypair},
        server,
    };
    use std::sync::Arc;
    use tokio::net::TcpListener;

    struct Pinned(PublicKey);

    impl client::Handler for Pinned {
        type Error = anyhow::Error;
        async fn check_server_key(&mut self, key: &PublicKeyOrCertificate) -> anyhow::Result<bool> {
            Ok(self.0 == key.public_key())
        }
    }

    struct ScriptServer;
    impl server::Handler for ScriptServer {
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
            data: &[u8],
            session: &mut server::Session,
        ) -> Result<(), Self::Error> {
            session.channel_success(id)?;
            if data == b"no exit status" {
                return session.close(id);
            }
            session.data(id, data.to_vec())?;
            session.extended_data(id, 1, b"stderr detail".to_vec())?;
            session.exit_status_request(id, if data == b"broken precheck" { 17 } else { 0 })?;
            session.close(id)
        }
    }

    #[tokio::test]
    async fn separate_ssh_channels_keep_logs_and_respect_failed_checks() -> anyhow::Result<()> {
        timeout(Duration::from_secs(10), async {
            let key = PrivateKey::new(Ed25519Keypair::from_seed(&[51; 32]).into(), "")?;
            let public = key.public_key().clone();
            let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
            let address = listener.local_addr()?;
            let server = tokio::spawn(async move {
                let (connection, _) = listener.accept().await.unwrap();
                let config = Arc::new(server::Config {
                    keys: vec![key],
                    ..Default::default()
                });
                let _ = server::run_stream(config, connection, ScriptServer)
                    .await
                    .unwrap()
                    .await;
            });
            let mut handle =
                client::connect(crate::client_config(), address, Pinned(public)).await?;
            assert!(handle.authenticate_none("tester").await?.success());
            let logs = tempfile::tempdir()?;
            for (index, before, command) in [
                (0, "broken precheck", "must not run"),
                (1, "check starts", "run succeeds"),
                (2, "", "no exit status"),
            ] {
                let out = logs.path().join(format!("{index}-out"));
                let err = logs.path().join(format!("{index}-err"));
                let (mut stdout, mut stderr) = open_logs(out.clone(), err.clone()).await?;
                let result = run_steps(
                    &handle,
                    BatchCommands {
                        before: before.into(),
                        command: command.into(),
                        after: "postcheck completed".into(),
                        timeout: Duration::from_secs(2),
                    },
                    &mut stdout,
                    &mut stderr,
                )
                .await;
                let text = tokio::fs::read_to_string(out).await?;
                match index {
                    0 => {
                        assert!(matches!(
                            result,
                            BatchOutcome::Failed {
                                step: BatchStep::Before,
                                exit: 17
                            }
                        ));
                        assert!(text.contains("broken precheck"));
                        assert!(!text.contains("must not run"));
                    }
                    1 => {
                        assert!(matches!(result, BatchOutcome::Success));
                        assert!(
                            text.contains("run succeeds") && text.contains("postcheck completed")
                        );
                        assert!(
                            tokio::fs::read_to_string(err)
                                .await?
                                .contains("stderr detail")
                        );
                        assert!(!text.contains("stderr detail"));
                    }
                    _ => assert!(matches!(
                        result,
                        BatchOutcome::Unknown {
                            step: BatchStep::Command,
                            ..
                        }
                    )),
                }
            }
            server.abort();
            Ok::<_, anyhow::Error>(())
        })
        .await?
    }
}
