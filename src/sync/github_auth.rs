use std::time::Duration;

use anyhow::{Context, Result, bail, ensure};
use serde::Deserialize;
use zeroize::Zeroizing;

use crate::i18n::t;

pub fn client_id() -> Option<String> {
    std::env::var("WQSHELL_GITHUB_CLIENT_ID")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .or_else(|| option_env!("WQSHELL_GITHUB_CLIENT_ID").map(str::to_owned))
        .map(|value| value.trim().to_owned())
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
        .http_status_as_error(false)
        .timeout_global(Some(Duration::from_secs(15)))
        .build()
        .into())
}

fn read_response<T: serde::de::DeserializeOwned>(
    mut response: ureq::http::Response<ureq::Body>,
) -> Result<(ureq::http::StatusCode, T)> {
    let status = response.status();
    match response.body_mut().read_json() {
        Ok(body) => Ok((status, body)),
        Err(_) if !status.is_success() => Err(oauth_error(status, None)),
        Err(error) => Err(error).context(t!("GitHub returned an invalid authorization response.")),
    }
}

fn oauth_error(status: ureq::http::StatusCode, code: Option<&str>) -> anyhow::Error {
    let message = match code {
        Some("device_flow_disabled") => {
            t!("Enable Device Flow in the GitHub OAuth App settings, then retry.")
        }
        Some("incorrect_client_credentials" | "invalid_client" | "client_id_not_found") => {
            t!("GitHub did not recognize the OAuth App Client ID.")
        }
        Some("access_denied") => t!("GitHub authorization was denied."),
        Some("expired_token") => t!("GitHub authorization expired."),
        _ => t!(
            "GitHub authorization failed (HTTP {status}).",
            status = status.as_u16()
        ),
    };
    anyhow::anyhow!("{}", message)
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
    let (status, response): (_, Response) = read_response(
        agent(proxy)?
            .post("https://github.com/login/device/code")
            .header("Accept", "application/json")
            .send_form([("client_id", client_id), ("scope", "gist")])?,
    )?;
    if response.error.is_some() || !status.is_success() {
        return Err(oauth_error(status, response.error.as_deref()));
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
    let (status, response): (_, Response) = read_response(
        agent(proxy)?
            .post("https://github.com/login/oauth/access_token")
            .header("Accept", "application/json")
            .send_form([
                ("client_id", client_id),
                ("device_code", device.code.as_str()),
                ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ])?,
    )?;
    if status.is_success()
        && let Some(token) = response.access_token
    {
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
        Some(error) => Err(oauth_error(status, Some(error))),
        None if !status.is_success() => Err(oauth_error(status, None)),
        None => bail!("GitHub did not return an authorization result"),
    }
}
