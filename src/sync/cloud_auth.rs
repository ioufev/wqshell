use std::{
    io::{BufRead, BufReader, Write},
    net::{TcpListener, TcpStream},
    sync::atomic::{AtomicBool, Ordering},
    time::{Duration, Instant},
};

use anyhow::{Context, Result, anyhow, bail, ensure};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use url::Url;
use zeroize::{Zeroize, Zeroizing};

use super::Location;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CloudAuth {
    Google,
    Microsoft,
}

impl CloudAuth {
    pub fn for_location(location: &Location) -> Option<Self> {
        match location {
            Location::GoogleDrive => Some(Self::Google),
            Location::OneDrive => Some(Self::Microsoft),
            _ => None,
        }
    }

    fn client_id(self) -> Result<String> {
        let id = match self {
            Self::Google => setting(
                "WQSHELL_GOOGLE_CLIENT_ID",
                option_env!("WQSHELL_GOOGLE_CLIENT_ID"),
            ),
            Self::Microsoft => setting(
                "WQSHELL_ONEDRIVE_CLIENT_ID",
                option_env!("WQSHELL_ONEDRIVE_CLIENT_ID"),
            ),
        };
        id.context("This build has no OAuth client ID for this storage provider.")
    }

    fn authorize_url(self) -> &'static str {
        match self {
            Self::Google => "https://accounts.google.com/o/oauth2/v2/auth",
            Self::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/authorize",
        }
    }

    fn token_url(self) -> &'static str {
        match self {
            Self::Google => "https://oauth2.googleapis.com/token",
            Self::Microsoft => "https://login.microsoftonline.com/common/oauth2/v2.0/token",
        }
    }

    fn scope(self) -> &'static str {
        match self {
            Self::Google => "https://www.googleapis.com/auth/drive.appdata",
            Self::Microsoft => {
                "https://graph.microsoft.com/Files.ReadWrite.AppFolder offline_access"
            }
        }
    }

    fn exchange(
        self,
        proxy: &super::proxy::Settings,
        fields: Vec<(&str, &str)>,
    ) -> Result<TokenResponse> {
        let client_id = self.client_id()?;
        let google_desktop_secret = Zeroizing::new(match self {
            Self::Google => setting(
                "WQSHELL_GOOGLE_DESKTOP_CLIENT_SECRET",
                option_env!("WQSHELL_GOOGLE_DESKTOP_CLIENT_SECRET"),
            )
            .unwrap_or_default(),
            Self::Microsoft => String::new(),
        });
        let fields = fields
            .into_iter()
            .chain([("client_id", client_id.as_str())])
            .chain(
                (!google_desktop_secret.is_empty())
                    .then_some(("client_secret", google_desktop_secret.as_str())),
            );
        let agent: ureq::Agent = proxy
            .http()?
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let response: TokenResponse = agent
            .post(self.token_url())
            .header("Accept", "application/json")
            .send_form(fields)
            .map_err(|_| anyhow!("OAuth authorization failed. Reconnect the storage account."))?
            .body_mut()
            .read_json()
            .map_err(|_| anyhow!("OAuth provider returned an invalid token response."))?;
        ensure!(
            !response.access_token.is_empty(),
            "OAuth provider did not grant storage access."
        );
        Ok(response)
    }
}

fn setting(name: &str, compiled: Option<&str>) -> Option<String> {
    std::env::var(name)
        .ok()
        .or_else(|| compiled.map(str::to_owned))
        .filter(|value| !value.trim().is_empty())
}

pub struct BrowserFlow {
    provider: CloudAuth,
    listener: TcpListener,
    state: Zeroizing<String>,
    verifier: Zeroizing<String>,
    redirect: String,
    pub url: Url,
}

impl BrowserFlow {
    pub fn begin(provider: CloudAuth) -> Result<Self> {
        let client_id = provider.client_id()?;
        let listener = TcpListener::bind(("127.0.0.1", 0))?;
        listener.set_nonblocking(true)?;
        let port = listener.local_addr()?.port();
        let host = if provider == CloudAuth::Microsoft {
            "localhost"
        } else {
            "127.0.0.1"
        };
        let redirect = format!("http://{host}:{port}/");
        let state = random_parameter()?;
        let verifier = random_parameter()?;
        let challenge = URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()));
        let mut url = Url::parse(provider.authorize_url())?;
        url.query_pairs_mut().extend_pairs([
            ("client_id", client_id.as_str()),
            ("redirect_uri", redirect.as_str()),
            ("response_type", "code"),
            ("scope", provider.scope()),
            ("state", state.as_str()),
            ("code_challenge", challenge.as_str()),
            ("code_challenge_method", "S256"),
        ]);
        if provider == CloudAuth::Google {
            url.query_pairs_mut()
                .append_pair("access_type", "offline")
                .append_pair("prompt", "consent");
        }
        Ok(Self {
            provider,
            listener,
            state,
            verifier,
            redirect,
            url,
        })
    }

    pub fn finish(
        self,
        cancelled: &AtomicBool,
        proxy: &super::proxy::Settings,
    ) -> Result<Zeroizing<String>> {
        let deadline = Instant::now() + Duration::from_secs(180);
        while Instant::now() < deadline && !cancelled.load(Ordering::Relaxed) {
            match self.listener.accept() {
                Ok((mut socket, _)) => {
                    socket.set_read_timeout(Some(Duration::from_secs(2)))?;
                    socket.set_write_timeout(Some(Duration::from_secs(2)))?;
                    let Ok(target) = request_target(&socket) else {
                        continue;
                    };
                    let target = Zeroizing::new(target);
                    let Some(code) = callback(&target, &self.state) else {
                        reply(&mut socket, false);
                        continue;
                    };
                    let code = match code {
                        Ok(code) => code,
                        Err(error) => {
                            reply(&mut socket, false);
                            return Err(error);
                        }
                    };
                    let response = self.provider.exchange(
                        proxy,
                        vec![
                            ("grant_type", "authorization_code"),
                            ("code", &code),
                            ("redirect_uri", &self.redirect),
                            ("code_verifier", &self.verifier),
                        ],
                    );
                    reply(&mut socket, response.is_ok());
                    return response?.into_credentials(None)?.encode();
                }
                Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                    std::thread::sleep(Duration::from_millis(100));
                }
                Err(error) => return Err(error.into()),
            }
        }
        bail!("Browser authorization expired or was cancelled.")
    }
}

fn request_target(socket: &TcpStream) -> Result<String> {
    use std::io::Read;
    let mut line = Zeroizing::new(String::new());
    BufReader::new(socket).take(8192).read_line(&mut line)?;
    ensure!(line.ends_with('\n'), "invalid callback request");
    let mut parts = line.split_ascii_whitespace();
    ensure!(parts.next() == Some("GET"), "invalid callback method");
    let target = parts
        .next()
        .filter(|path| path.starts_with("/?"))
        .context("invalid callback path")?;
    Ok(target.to_owned())
}

fn callback(target: &str, expected_state: &str) -> Option<Result<Zeroizing<String>>> {
    let query = target.strip_prefix("/?")?;
    let mut state = None;
    let mut code = None;
    let mut denied = false;
    for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
        match key.as_ref() {
            "state" if state.is_none() => state = Some(value),
            "code" if code.is_none() => code = Some(Zeroizing::new(value.into_owned())),
            "error" => denied = true,
            "state" | "code" => return None,
            _ => {}
        }
    }
    if state.as_deref() != Some(expected_state) {
        return None;
    }
    Some(if denied {
        Err(anyhow!("Storage authorization was declined."))
    } else {
        code.filter(|code| !code.is_empty())
            .context("OAuth callback did not contain a code.")
    })
}

fn reply(socket: &mut TcpStream, success: bool) {
    let (status, text) = if success {
        (
            "200 OK",
            "Authorization complete. Return to wqshell. / 授权完成，请返回 wqshell。",
        )
    } else {
        (
            "400 Bad Request",
            "Authorization could not complete. Return to wqshell. / 授权未完成，请返回 wqshell。",
        )
    };
    let _ = write!(
        socket,
        "HTTP/1.1 {status}\r\nContent-Type: text/plain; charset=utf-8\r\nCache-Control: no-store\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    );
}

fn random_parameter() -> Result<Zeroizing<String>> {
    let mut bytes = Zeroizing::new([0u8; 32]);
    getrandom::getrandom(&mut *bytes).map_err(|_| anyhow!("cannot generate OAuth randomness"))?;
    Ok(Zeroizing::new(URL_SAFE_NO_PAD.encode(&*bytes)))
}

#[derive(Deserialize)]
struct TokenResponse {
    access_token: String,
    refresh_token: Option<String>,
    expires_in: u64,
}

impl TokenResponse {
    fn into_credentials(mut self, previous_refresh: Option<String>) -> Result<Credentials> {
        let refresh_token = self.refresh_token.take().or(previous_refresh).context(
            "OAuth provider did not grant offline access. Reconnect the storage account.",
        )?;
        Ok(Credentials {
            access_token: std::mem::take(&mut self.access_token),
            refresh_token,
            expires_at: chrono::Utc::now()
                .timestamp()
                .saturating_add(self.expires_in.min(86400) as i64),
        })
    }
}

impl Drop for TokenResponse {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

#[derive(Serialize, Deserialize)]
struct Credentials {
    access_token: String,
    refresh_token: String,
    expires_at: i64,
}

impl Credentials {
    fn encode(&self) -> Result<Zeroizing<String>> {
        Ok(Zeroizing::new(serde_json::to_string(self)?))
    }
}

impl Drop for Credentials {
    fn drop(&mut self) {
        self.access_token.zeroize();
        self.refresh_token.zeroize();
    }
}

/// Legacy bearer tokens remain usable until the user reconnects the account.
pub fn access(
    location: &Location,
    stored: &mut Zeroizing<String>,
    proxy: &super::proxy::Settings,
) -> Result<Zeroizing<String>> {
    let Some(provider) = CloudAuth::for_location(location) else {
        return Ok(stored.clone());
    };
    if !stored.starts_with('{') {
        return Ok(stored.clone());
    }
    let mut credentials: Credentials = serde_json::from_str(stored)?;
    if credentials.expires_at <= chrono::Utc::now().timestamp() + 120 {
        let response = provider.exchange(
            proxy,
            vec![
                ("grant_type", "refresh_token"),
                ("refresh_token", &credentials.refresh_token),
            ],
        )?;
        credentials =
            response.into_credentials(Some(std::mem::take(&mut credentials.refresh_token)))?;
        *stored = credentials.encode()?;
    }
    Ok(Zeroizing::new(std::mem::take(
        &mut credentials.access_token,
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn oauth_callback_rejects_missing_mismatched_or_ambiguous_state() {
        assert!(callback("/?code=abc", "expected").is_none());
        assert!(callback("/?state=other&code=abc", "expected").is_none());
        assert!(callback("/?state=expected&state=other&code=abc", "expected").is_none());
        assert!(
            callback("/?state=expected&error=access_denied", "expected")
                .unwrap()
                .is_err()
        );
        assert_eq!(
            callback("/?state=expected&code=abc%2Bdef", "expected")
                .unwrap()
                .unwrap()
                .as_str(),
            "abc+def"
        );
    }
}
