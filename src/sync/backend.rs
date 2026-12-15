use std::time::Duration;

#[cfg(test)]
use std::{fs, io::{Read, Write}, path::PathBuf};

use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use git2::{Cred, Direction, FetchOptions, PushOptions, RemoteCallbacks, Repository};
use serde::{Deserialize, Serialize};

use super::crypto::MAX_ENVELOPE;

const GIST_FILE: &str = "wqshell-sync.json";
const SYNC_FORMAT: &str = "wqshell-sync";
const SYNC_VERSION: u32 = 1;
const MAX_BASE64_PAYLOAD: usize = MAX_ENVELOPE.div_ceil(3) * 4;
pub(super) const MAX_SYNC_DOCUMENT: usize = MAX_BASE64_PAYLOAD + 4096;
const BRANCH: &str = "refs/heads/sync";
#[cfg(test)]
const MAX_FILES: usize = 800;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Location {
    #[cfg(test)]
    Folder(PathBuf),
    Gist(String),
    WebDav {
        address: String,
        username: String,
    },
    S3 {
        address: String,
        region: String,
        access_key: String,
    },
    GoogleDrive,
}

#[derive(Debug)]
pub struct ConcurrentPublish;

impl std::fmt::Display for ConcurrentPublish {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("the remote Gist changed during synchronization")
    }
}

impl std::error::Error for ConcurrentPublish {}

pub trait Backend {
    fn fetch(&mut self) -> Result<Vec<Vec<u8>>>;
    fn publish(&mut self, head: git2::Oid, payload: &[u8]) -> Result<()>;
}

#[cfg(test)]
pub struct Folder(pub PathBuf, pub String);

#[cfg(test)]
impl Backend for Folder {
    fn fetch(&mut self) -> Result<Vec<Vec<u8>>> {
        fs::create_dir_all(&self.0)?;
        let mut paths = Vec::new();
        for entry in fs::read_dir(&self.0)? {
            let entry = entry?;
            let name = entry.file_name();
            if name
                .to_str()
                .and_then(|name| name.strip_suffix(".wqshell"))
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                && entry.file_type()?.is_file()
            {
                paths.push(entry.path());
            }
            ensure!(paths.len() <= MAX_FILES, "too many synchronization files");
        }
        paths.sort_unstable();
        let mut total = 0;
        paths
            .into_iter()
            .map(|path| {
                let file = fs::File::open(path)?;
                let mut bytes = Vec::new();
                file.take(MAX_ENVELOPE as u64 + 1).read_to_end(&mut bytes)?;
                total += bytes.len();
                ensure!(
                    bytes.len() <= MAX_ENVELOPE && total <= 64 * 1024 * 1024,
                    "synchronization directory is too large"
                );
                Ok(bytes)
            })
            .collect()
    }

    fn publish(&mut self, _: git2::Oid, payload: &[u8]) -> Result<()> {
        let path = self.0.join(format!("{}.wqshell", self.1));
        let mut temp = tempfile::NamedTempFile::new_in(&self.0)?;
        temp.write_all(payload)?;
        temp.as_file().sync_all()?;
        temp.persist(path)?;
        Ok(())
    }
}

#[derive(Deserialize, Serialize, PartialEq, Eq)]
struct EncryptionMetadata {
    kdf: String,
    cipher: String,
    encoding: String,
}

impl Default for EncryptionMetadata {
    fn default() -> Self {
        Self {
            kdf: "argon2id".into(),
            cipher: "aes-256-gcm".into(),
            encoding: "base64".into(),
        }
    }
}

#[derive(Deserialize, Serialize)]
struct GistDocument {
    format: String,
    version: u32,
    #[serde(default)]
    revision: u64,
    updated_at: Option<String>,
    #[serde(default)]
    encryption: EncryptionMetadata,
    payload: Option<String>,
}

impl GistDocument {
    fn new(revision: u64, bytes: Option<&[u8]>) -> Self {
        Self {
            format: SYNC_FORMAT.into(),
            version: SYNC_VERSION,
            revision,
            updated_at: bytes.map(|_| chrono::Utc::now().to_rfc3339()),
            encryption: EncryptionMetadata::default(),
            payload: bytes.map(|bytes| STANDARD.encode(bytes)),
        }
    }

    fn read(bytes: &[u8]) -> Result<(u64, Option<Vec<u8>>)> {
        ensure!(bytes.len() <= MAX_SYNC_DOCUMENT, "Gist sync document is too large");
        let document: Self = serde_json::from_slice(bytes).context("invalid wqshell Gist JSON")?;
        ensure!(
            document.format == SYNC_FORMAT
                && document.version == SYNC_VERSION
                && document.encryption == EncryptionMetadata::default(),
            "unsupported wqshell Gist format or encryption"
        );
        ensure!(
            (document.revision > 0) == document.payload.is_some(),
            "invalid Gist sync revision or missing encrypted payload"
        );
        let payload = document.payload.as_deref().map(decode_payload).transpose()?;
        Ok((document.revision, payload))
    }
}

fn decode_payload(encoded: &str) -> Result<Vec<u8>> {
    ensure!(
        !encoded.is_empty() && encoded.len() <= MAX_BASE64_PAYLOAD,
        "invalid encrypted sync payload size"
    );
    let bytes = STANDARD.decode(encoded).context("invalid sync Base64 payload")?;
    ensure!(bytes.len() <= MAX_ENVELOPE, "encrypted sync history is too large");
    Ok(bytes)
}

// The device ID routes uploads. Only the authenticated Git history determines merge order.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DeviceDocument {
    format: String,
    version: u32,
    device_id: String,
    updated_at: String,
    encrypted: bool,
    encryption: EncryptionMetadata,
    payload: String,
}

impl DeviceDocument {
    pub(super) fn encode(device: &str, payload: &[u8]) -> Result<Vec<u8>> {
        ensure!(!payload.is_empty() && payload.len() <= MAX_ENVELOPE, "invalid sync payload size");
        Ok(serde_json::to_vec_pretty(&Self {
            format: SYNC_FORMAT.into(),
            version: SYNC_VERSION,
            device_id: device.to_owned(),
            updated_at: chrono::Utc::now().to_rfc3339(),
            encrypted: true,
            encryption: EncryptionMetadata::default(),
            payload: STANDARD.encode(payload),
        })?)
    }

    pub(super) fn decode(device: &str, bytes: &[u8]) -> Result<Vec<u8>> {
        ensure!(bytes.len() <= MAX_SYNC_DOCUMENT, "sync document is too large");
        let doc: Self = serde_json::from_slice(bytes).context("invalid wqshell sync JSON")?;
        ensure!(doc.device_id == device, "sync device ID does not match file name");
        ensure!(
            doc.format == SYNC_FORMAT && doc.version == SYNC_VERSION && doc.encrypted
                && doc.encryption == EncryptionMetadata::default(),
            "unsupported wqshell sync format or encryption"
        );
        decode_payload(&doc.payload)
    }
}

pub struct Gist<'a> {
    repo: Repository,
    _directory: tempfile::TempDir,
    url: String,
    token: &'a str,
    proxy: super::proxy::Settings,
    branch: Option<String>,
    revision: u64,
}

impl<'a> Gist<'a> {
    pub fn with_proxy(id: &str, token: &'a str, proxy: super::proxy::Settings) -> Result<Self> {
        proxy.validate()?;
        ensure!(
            !id.is_empty() && id.len() <= 64 && id.bytes().all(|byte| byte.is_ascii_hexdigit()),
            "invalid GitHub Gist ID"
        );
        ensure!(
            !token.trim().is_empty(),
            "enter a GitHub token with Gist permission"
        );
        let directory = tempfile::tempdir()?;
        let repo = Repository::init_bare(directory.path())?;
        let url = format!("https://gist.github.com/{id}.git");
        #[cfg(windows)]
        if proxy.mode == super::proxy::Mode::Auto
            && !["https_proxy", "HTTPS_PROXY"]
                .iter()
                .any(|key| std::env::var_os(key).is_some())
            && let Some(detected) = ureq::Proxy::try_from_env()
            && detected.protocol() == ureq::ProxyProtocol::Http
            && !detected.is_no_proxy(&url.parse()?)
        {
            let mut config = repo.config()?;
            if config.get_entry("http.proxy").is_err() {
                // libgit2 checks URL-specific settings before this fallback.
                config.set_str("http.proxy", &detected.uri().to_string())?;
            }
        }
        Ok(Self {
            repo,
            _directory: directory,
            url,
            token,
            proxy,
            branch: None,
            revision: 0,
        })
    }

    #[cfg(test)]
    pub fn test_remote(path: &std::path::Path) -> Self {
        let mut gist = Self::with_proxy("1234", "test", Default::default()).unwrap();
        gist.url = url::Url::from_file_path(path).unwrap().to_string();
        gist
    }

    fn remote(&self, url: &str) -> Result<git2::Remote<'_>> {
        #[cfg(any(windows, test))]
        super::gist_direct::initialize()?;
        Ok(self.repo.remote_anonymous(url)?)
    }

    fn with_remote<T>(&self, operation: impl FnOnce(git2::Remote<'_>) -> Result<T>) -> Result<T> {
        #[cfg(any(windows, test))]
        if self.proxy.mode == super::proxy::Mode::Direct
            && self.url.starts_with("https://gist.github.com/")
        {
            return super::gist_direct::with(&self.url, self.token, |url| {
                operation(self.remote(url)?)
            });
        }
        operation(self.remote(&self.url)?)
    }

    pub fn test_connection(&self) -> Result<()> {
        self.with_remote(|mut remote| {
            let _connection = remote
                .connect_auth(
                    Direction::Fetch,
                    Some(credentials(self.token)),
                    Some(self.proxy.git()),
                )
                .map_err(|error| {
                    gist_transport_error(
                        &crate::i18n::t!("Could not connect to GitHub Gist"),
                        error,
                    )
                })?;
            Ok(())
        })
    }

    pub fn find_or_create(token: &str, proxy: &super::proxy::Settings) -> Result<String> {
        Self::find(token, proxy)?.map_or_else(|| Self::create(token, proxy), Ok)
    }

    pub fn find(token: &str, proxy: &super::proxy::Settings) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Listed {
            id: String,
            public: bool,
            files: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
        }
        let agent: ureq::Agent = proxy
            .http()?
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let mut found = None;
        for page in 1..=10 {
            let items: Vec<Listed> = agent
                .get(format!(
                    "https://api.github.com/gists?per_page=100&page={page}"
                ))
                .header("User-Agent", "wqshell")
                .header("Accept", "application/vnd.github+json")
                .header("Authorization", format!("Bearer {token}"))
                .call()?
                .body_mut()
                .read_json()?;
            let last = items.len() < 100;
            for item in items {
                if !item.public && item.files.contains_key(GIST_FILE) {
                    ensure!(
                        found.is_none(),
                        "{}",
                        crate::i18n::t!("Multiple wqshell sync Gists found. Keep only the one you want to use, then retry.")
                    );
                    found = Some(item.id);
                }
            }
            if last {
                return Ok(found);
            }
        }
        found
            .map(Some)
            .context("No matching wqshell Gist found within the discovery limit.")
    }

    pub fn create(token: &str, proxy: &super::proxy::Settings) -> Result<String> {
        ensure!(
            !token.trim().is_empty(),
            "enter a GitHub token with Gist permission"
        );
        #[derive(Deserialize)]
        struct Created {
            id: String,
        }
        let agent: ureq::Agent = proxy
            .http()?
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let content = serde_json::to_string_pretty(&GistDocument::new(0, None))?;
        let result: Created = agent
            .post("https://api.github.com/gists")
            .header("User-Agent", "wqshell")
            .header("Accept", "application/vnd.github+json")
            .header("Authorization", format!("Bearer {token}"))
            .send_json(serde_json::json!({
                "description": "wqshell encrypted configuration",
                "public": false,
                "files": {(GIST_FILE): {"content": content}}
            }))
            .map_err(|error| match error {
                ureq::Error::StatusCode(status) => {
                    anyhow!("GitHub rejected the Gist request (HTTP {status})")
                }
                _ => anyhow!("could not reach the GitHub Gist API"),
            })?
            .body_mut()
            .read_json()?;
        Ok(result.id)
    }
}

fn credentials(token: &str) -> RemoteCallbacks<'_> {
    let mut callbacks = RemoteCallbacks::new();
    let mut supplied = false;
    callbacks.credentials(move |url, _, allowed| {
        if supplied
            || !url.starts_with("https://gist.github.com/")
            || !allowed.contains(git2::CredentialType::USER_PASS_PLAINTEXT)
        {
            return Err(git2::Error::from_str("GitHub Gist authentication failed"));
        }
        supplied = true;
        Cred::userpass_plaintext("x-access-token", token)
    });
    callbacks
}

fn gist_transport_error(stage: &str, error: git2::Error) -> anyhow::Error {
    let advice = match error.class() {
        git2::ErrorClass::Os | git2::ErrorClass::Net => {
            crate::i18n::t!("Check access to gist.github.com and the local proxy in Sync settings.")
        }
        _ => std::borrow::Cow::Borrowed(""),
    };
    anyhow!(
        "{stage}: {}{advice}",
        error.message(),
        advice = if advice.is_empty() {
            String::new()
        } else {
            format!("\n{advice}")
        }
    )
}

impl Backend for Gist<'_> {
    fn fetch(&mut self) -> Result<Vec<Vec<u8>>> {
        self.branch = None;
        self.revision = 0;
        let branch = self.with_remote(|mut remote| {
            let mut connection = remote
                .connect_auth(
                    Direction::Fetch,
                    Some(credentials(self.token)),
                    Some(self.proxy.git()),
                )
                .map_err(|error| {
                    gist_transport_error(
                        &crate::i18n::t!("Could not connect to GitHub Gist"),
                        error,
                    )
                })?;
            let branch = connection.default_branch()?;
            let branch = branch.as_str().context("invalid Gist branch")?.to_owned();
            ensure!(
                branch.starts_with("refs/heads/"),
                "invalid Gist default branch"
            );
            let mut options = FetchOptions::new();
            options.remote_callbacks(credentials(self.token));
            options.proxy_options(self.proxy.git());
            connection
                .remote()
                .fetch(&[format!("+{branch}:{BRANCH}")], Some(&mut options), None)
                .map_err(|error| {
                    gist_transport_error(&crate::i18n::t!("Could not download GitHub Gist"), error)
                })?;
            Ok(branch)
        })?;
        let commit = self.repo.find_reference(BRANCH)?.peel_to_commit()?;
        let tree = commit.tree()?;
        let entry = tree.get_name(GIST_FILE).context("Gist is missing wqshell-sync.json")?;
        let blob = self.repo.find_blob(entry.id())?;
        let (revision, payload) = GistDocument::read(blob.content())?;
        self.branch = Some(branch);
        self.revision = revision;
        Ok(payload.into_iter().collect())
    }

    fn publish(&mut self, _: git2::Oid, payload: &[u8]) -> Result<()> {
        let branch = self
            .branch
            .as_deref()
            .context("fetch the Gist before publishing")?;
        let parent = self.repo.find_reference(BRANCH)?.peel_to_commit()?;
        ensure!(
            !payload.is_empty() && payload.len() <= MAX_ENVELOPE,
            "invalid encrypted Gist payload size"
        );
        let revision = self
            .revision
            .checked_add(1)
            .context("Gist sync revision is too large")?;
        let document = GistDocument::new(revision, Some(payload));
        let content = serde_json::to_vec_pretty(&document)?;
        let parent_tree = parent.tree()?;
        let mut builder = self.repo.treebuilder(Some(&parent_tree))?;
        builder.insert(GIST_FILE, self.repo.blob(&content)?, 0o100644)?;
        let tree = self.repo.find_tree(builder.write()?)?;
        let signature = git2::Signature::now("wqshell", "sync@wqshell.invalid")?;
        self.repo.commit(
            Some(BRANCH),
            &signature,
            &signature,
            "Update encrypted wqshell history",
            &tree,
            &[&parent],
        )?;
        let rejected = std::cell::Cell::new(false);
        let mut callbacks = credentials(self.token);
        callbacks.push_update_reference(|_, status| {
            if let Some(status) = status {
                let status = status.to_ascii_lowercase();
                rejected.set(
                    status.contains("non-fast-forward")
                        || status.contains("failed to update ref")
                        || status.contains("cannot lock ref")
                        || status.contains("stale"),
                );
                return Err(git2::Error::from_str("GitHub rejected the Gist update"));
            }
            Ok(())
        });
        let mut options = PushOptions::new();
        options.remote_callbacks(callbacks);
        options.proxy_options(self.proxy.git());
        let push = self.with_remote(|mut remote| {
            Ok(remote.push(&[format!("{BRANCH}:{branch}")], Some(&mut options)))
        })?;
        if let Err(error) = push {
            // No force refspec: a concurrent push keeps its history on GitHub.
            if rejected.get() || error.code() == git2::ErrorCode::NotFastForward {
                return Err(ConcurrentPublish.into());
            }
            return Err(gist_transport_error(
                &crate::i18n::t!("Could not upload GitHub Gist"),
                error,
            ));
        }
        self.revision = revision;
        Ok(())
    }
}

#[cfg(test)]
mod gist_document_tests {
    use super::*;

    #[test]
    fn gist_fetch_honors_an_http_proxy_in_git_config() {
        assert_gist_uses_proxy(super::super::proxy::Mode::Auto);
    }

    #[test]
    fn gist_fetch_honors_the_manual_proxy() {
        assert_gist_uses_proxy(super::super::proxy::Mode::Manual);
    }

    fn assert_gist_uses_proxy(mode: super::super::proxy::Mode) {
        use std::io::{BufRead, BufReader};
        use std::net::TcpListener;
        use std::time::Instant;

        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let proxy_url = format!("http://{}", listener.local_addr().unwrap());
        listener.set_nonblocking(true).unwrap();
        let proxy = std::thread::spawn(move || {
            let deadline = Instant::now() + Duration::from_secs(4);
            let mut stream = loop {
                match listener.accept() {
                    Ok((stream, _)) => break stream,
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        assert!(Instant::now() < deadline, "Gist did not contact the proxy");
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(error) => panic!("proxy listener failed: {error}"),
                }
            };
            stream
                .set_read_timeout(Some(Duration::from_secs(2)))
                .unwrap();
            let mut first_line = String::new();
            BufReader::new(&mut stream)
                .read_line(&mut first_line)
                .unwrap();
            stream
                .write_all(
                    b"HTTP/1.1 502 Bad Gateway\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                )
                .unwrap();
            first_line
        });

        let settings = super::super::proxy::Settings {
            mode,
            address: proxy_url.clone(),
        };
        let mut gist = Gist::with_proxy("1234", "test", settings).unwrap();
        // The test never contacts GitHub. With the proxy disabled this port refuses the connection.
        gist.url = "https://127.0.0.1:1/1234.git".into();
        let git_proxy = if mode == super::super::proxy::Mode::Auto {
            proxy_url.as_str()
        } else {
            "http://127.0.0.1:1"
        };
        gist.repo
            .config()
            .unwrap()
            .set_str("http.proxy", git_proxy)
            .unwrap();
        assert!(gist.fetch().is_err());
        let request = proxy.join().unwrap();
        assert!(
            request.starts_with("CONNECT 127.0.0.1:1 HTTP/"),
            "{request}"
        );
    }

    #[test]
    fn validates_the_gist_format_and_encrypted_payload() {
        let empty = br#"{"format":"wqshell-sync","version":1}"#;
        assert_eq!(GistDocument::read(empty).unwrap(), (0, None));

        let document = GistDocument::new(7, Some(b"ciphertext"));
        let json = serde_json::to_vec(&document).unwrap();
        assert_eq!(GistDocument::read(&json).unwrap(), (7, Some(b"ciphertext".to_vec())));

        for (key, value) in [
            ("version", serde_json::json!(2)),
            ("revision", serde_json::json!(0)),
            ("payload", serde_json::json!("bad*base64")),
            ("payload", serde_json::Value::Null),
        ] {
            let mut json: serde_json::Value = serde_json::from_slice(&json).unwrap();
            json[key] = value;
            assert!(GistDocument::read(&serde_json::to_vec(&json).unwrap()).is_err(), "{key}");
        }
    }
}
