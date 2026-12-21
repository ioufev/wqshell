use std::{
    cell::RefCell,
    io::{self, Read, Write},
    sync::OnceLock,
    time::Duration,
};

use anyhow::Result;
use base64::{Engine as _, engine::general_purpose::STANDARD};
use git2::transport::{Service, SmartSubtransport, SmartSubtransportStream, Transport};
use zeroize::Zeroizing;

const SCHEME: &str = "wqshell-gist-direct";
const MAX_REQUEST: usize = 2 * super::backend::MAX_SYNC_DOCUMENT;

thread_local! {
    static PROXY: RefCell<Option<ureq::Proxy>> = const { RefCell::new(None) };
    static TOKEN: RefCell<Option<Zeroizing<String>>> = const { RefCell::new(None) };
}

pub(super) fn initialize() -> Result<()> {
    static REGISTRATION: OnceLock<Result<(), git2::Error>> = OnceLock::new();
    REGISTRATION
        .get_or_init(|| {
            // Every remote in the application is opened through Gist::remote,
            // which waits for this one-time registration before libgit2 can connect.
            unsafe {
                git2::transport::register(SCHEME, |remote| {
                    let token = TOKEN
                        .with_borrow(|token| token.clone())
                        .ok_or_else(|| git2::Error::from_str("missing direct Gist credentials"))?;
                    let agent = ureq::Agent::config_builder()
                        .proxy(PROXY.with_borrow(Clone::clone))
                        .max_redirects(0)
                        .timeout_global(Some(Duration::from_secs(30)))
                        .build()
                        .into();
                    Transport::smart(remote, true, Direct { agent, token })
                })
            }
        })
        .as_ref()
        .map_err(|error| anyhow::anyhow!("{error}"))
        .copied()
}

pub(super) fn with<T>(
    url: &str,
    token: &str,
    proxy: Option<ureq::Proxy>,
    operation: impl FnOnce(&str) -> T,
) -> T {
    struct Restore(Option<Zeroizing<String>>, Option<ureq::Proxy>);
    impl Drop for Restore {
        fn drop(&mut self) {
            TOKEN.set(self.0.take());
            PROXY.set(self.1.take());
        }
    }
    let _restore = Restore(
        TOKEN.replace(Some(Zeroizing::new(token.to_owned()))),
        PROXY.replace(proxy),
    );
    let url = url.replacen("https://", &format!("{SCHEME}://"), 1);
    operation(&url)
}

struct Direct {
    agent: ureq::Agent,
    token: Zeroizing<String>,
}

impl SmartSubtransport for Direct {
    fn action(
        &self,
        url: &str,
        action: Service,
    ) -> Result<Box<dyn SmartSubtransportStream>, git2::Error> {
        let prefix = format!("{SCHEME}://gist.github.com/");
        let repo = url
            .strip_prefix(&prefix)
            .and_then(|path| path.strip_suffix(".git"))
            .filter(|id| !id.is_empty() && id.bytes().all(|byte| byte.is_ascii_hexdigit()))
            .ok_or_else(|| git2::Error::from_str("invalid direct Gist URL"))?;
        let (service, discovery) = match action {
            Service::UploadPackLs => ("git-upload-pack", true),
            Service::UploadPack => ("git-upload-pack", false),
            Service::ReceivePackLs => ("git-receive-pack", true),
            Service::ReceivePack => ("git-receive-pack", false),
        };
        let auth = Zeroizing::new(format!("x-access-token:{}", &*self.token));
        Ok(Box::new(Stream {
            agent: self.agent.clone(),
            url: format!("https://gist.github.com/{repo}.git"),
            auth: Zeroizing::new(format!("Basic {}", STANDARD.encode(auth.as_bytes()))),
            service,
            discovery,
            request: Vec::new(),
            response: None,
        }))
    }

    fn close(&self) -> Result<(), git2::Error> {
        Ok(())
    }
}

struct Stream {
    agent: ureq::Agent,
    url: String,
    auth: Zeroizing<String>,
    service: &'static str,
    discovery: bool,
    request: Vec<u8>,
    response: Option<ureq::BodyReader<'static>>,
}

impl Read for Stream {
    fn read(&mut self, output: &mut [u8]) -> io::Result<usize> {
        if self.response.is_none() {
            let response = if self.discovery {
                self.agent
                    .get(format!("{}/info/refs?service={}", self.url, self.service))
                    .header("Authorization", self.auth.as_str())
                    .header(
                        "Accept",
                        format!("application/x-{}-advertisement", self.service),
                    )
                    .call()
            } else {
                self.agent
                    .post(format!("{}/{}", self.url, self.service))
                    .header("Authorization", self.auth.as_str())
                    .header(
                        "Content-Type",
                        format!("application/x-{}-request", self.service),
                    )
                    .header("Accept", format!("application/x-{}-result", self.service))
                    .send(self.request.as_slice())
            }
            .map_err(io::Error::other)?;
            self.request = Vec::new();
            self.response = Some(response.into_body().into_reader());
        }
        self.response.as_mut().unwrap().read(output)
    }
}

impl Write for Stream {
    fn write(&mut self, input: &[u8]) -> io::Result<usize> {
        if self.discovery
            || self.response.is_some()
            || input.len() > MAX_REQUEST.saturating_sub(self.request.len())
        {
            return Err(io::Error::other("invalid or oversized Gist Git request"));
        }
        self.request.write(input)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registered_direct_transport_checks_the_endpoint_before_sending_credentials() {
        initialize().unwrap();
        let temp = tempfile::tempdir().unwrap();
        let repo = git2::Repository::init_bare(temp.path()).unwrap();
        let error = with(
            "https://gist.github.com/invalid.git",
            "token",
            None,
            |url| {
                repo.remote_anonymous(url)
                    .unwrap()
                    .connect(git2::Direction::Fetch)
                    .unwrap_err()
            },
        );
        assert!(
            error.message().contains("invalid direct Gist URL"),
            "{error}"
        );
    }
}
