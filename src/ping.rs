use std::{net::SocketAddr, time::Duration};

use tokio::process::Command;

#[derive(Debug)]
pub(crate) enum Error {
    Resolve(String),
    Missing,
    Timeout,
    Run(String),
}

pub(crate) struct ResultOutput {
    pub address: String,
    pub output: String,
}

fn command(target: SocketAddr) -> Command {
    #[cfg(target_os = "windows")]
    let mut command = {
        let mut command = Command::new("ping.exe");
        command.creation_flags(0x08000000);
        command.args(["-n", "4", "-w", "1000"]);
        command
    };

    #[cfg(not(target_os = "windows"))]
    let mut command = {
        #[cfg(target_os = "macos")]
        let program = if target.is_ipv6() {
            "/sbin/ping6"
        } else {
            "/sbin/ping"
        };
        #[cfg(not(target_os = "macos"))]
        let program = "ping";
        let mut command = Command::new(program);
        command.args(["-n", "-c", "4"]);
        command
    };
    command.arg(target_address(target)).kill_on_drop(true);
    command
}

fn target_address(target: SocketAddr) -> String {
    match target {
        SocketAddr::V6(address) if address.scope_id() != 0 => {
            format!("{}%{}", address.ip(), address.scope_id())
        }
        _ => target.ip().to_string(),
    }
}

pub(crate) async fn run(host: &str) -> Result<ResultOutput, Error> {
    let host = host.trim();
    let host = host
        .strip_prefix('[')
        .and_then(|host| host.strip_suffix(']'))
        .unwrap_or(host);
    let target = tokio::time::timeout(Duration::from_secs(5), tokio::net::lookup_host((host, 0)))
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|error| Error::Resolve(error.to_string()))?
        .next()
        .ok_or_else(|| Error::Resolve("no addresses returned".into()))?;
    let result = tokio::time::timeout(Duration::from_secs(16), command(target).output())
        .await
        .map_err(|_| Error::Timeout)?
        .map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                Error::Missing
            } else {
                Error::Run(error.to_string())
            }
        })?;
    let stdout = decode_output(&result.stdout);
    let stderr = decode_output(&result.stderr);
    let output = [stdout.trim(), stderr.trim()]
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    if output.is_empty() {
        return Err(Error::Run(result.status.to_string()));
    }
    Ok(ResultOutput {
        address: target_address(target),
        output,
    })
}

#[cfg(not(target_os = "windows"))]
fn decode_output(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

#[cfg(target_os = "windows")]
fn decode_output(bytes: &[u8]) -> String {
    // Windows command-line tools may emit text in the OEM code page.
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MultiByteToWideChar(
            code_page: u32,
            flags: u32,
            source: *const u8,
            bytes: i32,
            output: *mut u16,
            capacity: i32,
        ) -> i32;
    }
    if let Ok(text) = std::str::from_utf8(bytes) {
        return text.to_owned();
    }
    if let Ok(length) = i32::try_from(bytes.len()) {
        let mut text = vec![0u16; bytes.len()];
        // The input and output buffers remain valid for the duration of the call.
        let written =
            unsafe { MultiByteToWideChar(1, 0, bytes.as_ptr(), length, text.as_mut_ptr(), length) };
        if written > 0 {
            return String::from_utf16_lossy(&text[..written as usize]);
        }
    }
    String::from_utf8_lossy(bytes).into_owned()
}
