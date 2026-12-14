use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use zeroize::Zeroizing;

pub fn client_id() -> Option<String> {
    std::env::var("WQSHELL_GITHUB_CLIENT_ID")
        .ok()
        .or_else(|| option_env!("WQSHELL_GITHUB_CLIENT_ID").map(str::to_owned))
        .filter(|value| !value.is_empty())
}

pub struct Device {
    code: Zeroizing<String>,
    pub user_code: String,
    pub expires_in: u64,
    pub interval: u64,
}

pub enum Poll {
    Pending,
    SlowDown,
    Authorized(Zeroizing<String>),
}

fn agent(proxy: &super::proxy::Settings) -> Result<ureq::Agent> {
    Ok(proxy
        .http()?
        .max_redirects(0)
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into())
}

pub fn begin(client_id: &str, proxy: &super::proxy::Settings) -> Result<Device> {
    #[derive(Deserialize)]
    struct Response {
        device_code: Option<String>,
        user_code: Option<String>,
        expires_in: Option<u64>,
        interval: Option<u64>,
        error: Option<String>,
    }
    let response: Response = agent(proxy)?
        .post("https://github.com/login/device/code")
        .header("Accept", "application/json")
        .send_form([("client_id", client_id), ("scope", "gist")])?
        .body_mut()
        .read_json()?;
    if let Some(error) = response.error {
        bail!("GitHub authorization could not start ({error})");
    }
    Ok(Device {
        code: Zeroizing::new(
            response
                .device_code
                .context("GitHub did not return a device code")?,
        ),
        user_code: response
            .user_code
            .context("GitHub did not return a verification code")?,
        expires_in: response.expires_in.unwrap_or(900).min(1800),
        interval: response.interval.unwrap_or(5).clamp(1, 60),
    })
}

pub fn poll(client_id: &str, device: &Device, proxy: &super::proxy::Settings) -> Result<Poll> {
    #[derive(Deserialize)]
    struct Response {
        access_token: Option<String>,
        scope: Option<String>,
        error: Option<String>,
    }
    let response: Response = agent(proxy)?
        .post("https://github.com/login/oauth/access_token")
        .header("Accept", "application/json")
        .send_form([
            ("client_id", client_id),
            ("device_code", device.code.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ])?
        .body_mut()
        .read_json()?;
    if let Some(token) = response.access_token {
        let token = Zeroizing::new(token);
        ensure!(
            response
                .scope
                .as_deref()
                .unwrap_or_default()
                .split([',', ' '])
                .any(|scope| scope == "gist"),
            "GitHub did not grant Gist access"
        );
        return Ok(Poll::Authorized(token));
    }
    match response.error.as_deref() {
        Some("authorization_pending") => Ok(Poll::Pending),
        Some("slow_down") => Ok(Poll::SlowDown),
        Some(error) => bail!("GitHub authorization failed ({error})"),
        None => bail!("GitHub did not return an authorization result"),
    }
}
