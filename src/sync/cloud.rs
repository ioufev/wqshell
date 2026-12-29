use std::{io::Read, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::{Body, http::Response};
use url::Url;

use super::backend::{Backend, ConcurrentPublish, MAX_SYNC_DOCUMENT, SYNC_FILE, SyncDocument};
use crate::i18n::t;

const MAX_LIST: usize = 1024 * 1024;
pub enum Service<'a> {
    WebDav {
        root: Url,
        username: &'a str,
        password: &'a str,
    },
    S3 {
        root: Url,
        region: &'a str,
        key: &'a str,
        secret: &'a str,
    },
    GoogleDrive(&'a str),
}

#[derive(Deserialize, PartialEq, Eq)]
struct DriveFile {
    id: String,
    version: String,
}

#[derive(Default)]
enum Remote {
    #[default]
    Unread,
    Missing,
    Present(Option<String>),
}

pub struct Cloud<'a> {
    service: Service<'a>,
    agent: ureq::Agent,
    remote: Remote,
    revision: u64,
    dav_digest: Option<[u8; 32]>,
    drive: Option<DriveFile>,
    create_dav_directory: bool,
}

impl<'a> Cloud<'a> {
    pub fn new(service: Service<'a>, proxy: &super::proxy::Settings) -> Result<Self> {
        Ok(Self {
            service,
            agent: proxy
                .http()?
                .allow_non_standard_methods(true)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(30)))
                .build()
                .into(),
            remote: Remote::Unread,
            revision: 0,
            dav_digest: None,
            drive: None,
            create_dav_directory: false,
        })
    }

    pub fn create_missing_dav_directory(mut self) -> Self {
        self.create_dav_directory = true;
        self
    }

    fn list_dav(&self, root: &Url, username: &str, password: &str) -> Result<Response<Body>> {
        let authorization = basic(username, password);
        let list = || {
            let request = ureq::http::Request::builder()
                .method("PROPFIND")
                .uri(root.as_str())
                .header("Depth", "0")
                .header("Authorization", &authorization)
                .body(())?;
            Ok::<_, anyhow::Error>(self.agent.run(request))
        };
        let response = list()?;
        if !self.create_dav_directory || !matches!(response, Err(ureq::Error::StatusCode(404))) {
            return response.map_err(http_error);
        }

        let request = ureq::http::Request::builder()
            .method("MKCOL")
            .uri(root.as_str())
            .header("Authorization", &authorization)
            .body(())?;
        match self.agent.run(request) {
            Ok(_) | Err(ureq::Error::StatusCode(405)) => {}
            Err(error) => return Err(http_error(error)).context(
                t!("Could not create the WebDAV folder {path}. Verify that its parent exists and is writable.", path = root.path()).into_owned(),
            ),
        }
        list()?.map_err(http_error)
    }

    pub(super) fn has_drive_snapshot(&self, token: &str) -> Result<bool> {
        Ok(self.drive_file(token)?.is_some())
    }
    fn drive_file(&self, token: &str) -> Result<Option<DriveFile>> {
        let mut uri = Url::parse("https://www.googleapis.com/drive/v3/files")?;
        uri.query_pairs_mut()
            .append_pair("spaces", "appDataFolder")
            .append_pair("q", &format!("trashed = false and name = '{SYNC_FILE}'"))
            .append_pair("fields", "nextPageToken,files(id,version)")
            .append_pair("pageSize", "1000");
        Self::parse_drive_files(&body(self.bearer_get(&uri, token)?, MAX_LIST)?)
    }

    fn parse_drive_files(bytes: &[u8]) -> Result<Option<DriveFile>> {
        #[derive(Deserialize)]
        #[serde(rename_all = "camelCase")]
        struct Listing {
            files: Vec<DriveFile>,
            next_page_token: Option<String>,
        }
        let mut listing: Listing = serde_json::from_slice(bytes)?;
        ensure!(
            listing.next_page_token.is_none() && listing.files.len() <= 1,
            "{}",
            t!("Multiple wqshell-sync.json files found on Google Drive. Synchronization stopped.")
        );
        Ok(listing.files.pop())
    }

    // Nutstore uses a bare validator; only allow a single opaque token, never a wildcard.
    fn nutstore_tag(url: &Url, raw: &str) -> Option<String> {
        if url.scheme() != "https"
            || url.host_str() != Some("dav.jianguoyun.com")
            || url.port().is_some()
        {
            return None;
        }
        let token = raw
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(raw);
        (!token.is_empty()
            && token
                .bytes()
                .all(|c| c.is_ascii_alphanumeric() || b"._-:".contains(&c)))
        .then(|| token.to_owned())
    }

    // Some DAV servers omit strong validators. Recheck the encrypted bytes on
    // both sides of PUT. Without server-side conditions this is not atomic.
    fn check_dav(
        &self,
        url: &Url,
        username: &str,
        password: &str,
        expected: [u8; 32],
    ) -> Result<Option<String>> {
        let response = self
            .agent
            .get(url.as_str())
            .header("Authorization", basic(username, password))
            .header("Cache-Control", "no-cache")
            .call()
            .map_err(|e| {
                anyhow!(
                    "{}",
                    t!(
                        "Could not download WebDAV file {path}: {error}",
                        path = url.path(),
                        error = http_error(e)
                    )
                )
            })?;
        let modified = response
            .headers()
            .get("last-modified")
            .and_then(|v| v.to_str().ok())
            .filter(|v| chrono::DateTime::parse_from_rfc2822(v).is_ok())
            .map(str::to_owned);
        let actual: [u8; 32] = Sha256::digest(body(response, MAX_SYNC_DOCUMENT)?).into();
        if actual != expected {
            return Err(anyhow::Error::new(ConcurrentPublish)
                .context(t!("WebDAV file changed before upload. Please retry.").into_owned()));
        }
        Ok(modified)
    }

    fn condition(&self) -> Result<(&'static str, &str)> {
        match &self.remote {
            Remote::Missing => Ok(("if-none-match", "*")),
            Remote::Present(Some(tag)) => Ok(("if-match", tag)),
            Remote::Present(None) => anyhow::bail!(
                "{}",
                t!(
                    "No strong ETag was returned. Upload stopped to avoid overwriting remote changes."
                )
            ),
            Remote::Unread => anyhow::bail!("fetch before publishing"),
        }
    }

    fn bearer_get(&self, url: &Url, token: &str) -> Result<Response<Body>> {
        self.agent
            .get(url.as_str())
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(http_error)
    }

    fn s3_request(
        &self,
        method: &str,
        url: &Url,
        region: &str,
        key: &str,
        secret: &str,
        payload: Option<&[u8]>,
    ) -> Result<Option<Response<Body>>> {
        let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
        let now = Utc::now();
        let date = now.format("%Y%m%d").to_string();
        let time = now.format("%Y%m%dT%H%M%SZ").to_string();
        let hash = hex(&Sha256::digest(payload.unwrap_or_default()));
        let condition = payload.map(|_| self.condition()).transpose()?;
        let (extra, headers) = condition
            .map(|(k, v)| (format!("{k}:{v}\n"), format!("{k};")))
            .unwrap_or_default();
        let signed = format!("host;{headers}x-amz-content-sha256;x-amz-date");
        let request = format!(
            "{method}\n{}\n{}\nhost:{host}\n{extra}x-amz-content-sha256:{hash}\nx-amz-date:{time}\n\n{signed}\n{hash}",
            url.path(),
            url.query().unwrap_or_default()
        );
        let scope = format!("{date}/{region}/s3/aws4_request");
        let to_sign = format!(
            "AWS4-HMAC-SHA256\n{time}\n{scope}\n{}",
            hex(&Sha256::digest(request))
        );
        let root_key = zeroize::Zeroizing::new(format!("AWS4{secret}"));
        let date_key = mac(root_key.as_bytes(), date.as_bytes());
        let region_key = mac(&date_key, region.as_bytes());
        let service_key = mac(&region_key, b"s3");
        let request_key = mac(&service_key, b"aws4_request");
        let signature = hex(&mac(&request_key, to_sign.as_bytes()));
        let authorization = format!(
            "AWS4-HMAC-SHA256 Credential={key}/{scope}, SignedHeaders={signed}, Signature={signature}"
        );
        let request = ureq::http::Request::builder()
            .method(method)
            .uri(url.as_str())
            .header("x-amz-date", &time)
            .header("x-amz-content-sha256", &hash)
            .header("Authorization", authorization);
        if let (Some((name, value)), Some(data)) = (condition, payload) {
            self.agent
                .run(
                    request
                        .header(name, value)
                        .header("Content-Type", "application/json")
                        .body(data)?,
                )
                .map(Some)
                .map_err(write_error)
        } else {
            match self.agent.run(request.body(())?) {
                Ok(response) => Ok(Some(response)),
                Err(ureq::Error::StatusCode(404)) => Ok(None),
                Err(e) => Err(http_error(e)),
            }
        }
    }
}

fn write_error(error: ureq::Error) -> anyhow::Error {
    match error {
        ureq::Error::StatusCode(412 | 409) => ConcurrentPublish.into(),
        e => http_error(e),
    }
}

impl Backend for Cloud<'_> {
    fn fetch(&mut self) -> Result<Vec<Vec<u8>>> {
        self.remote = Remote::Unread;
        self.revision = 0;
        self.dav_digest = None;
        let response = match &self.service {
            Service::WebDav {
                root,
                username,
                password,
            } => {
                let url = root.join(SYNC_FILE)?;
                match self
                    .agent
                    .get(url.as_str())
                    .header("Cache-Control", "no-cache")
                    .header("Authorization", basic(username, password))
                    .call()
                {
                    Ok(response) => response,
                    Err(ureq::Error::StatusCode(404)) => {
                        let folder = self.list_dav(root, username, password).map_err(|error| {
                            anyhow!(
                                "{}",
                                t!(
                                    "Could not list WebDAV folder {path}: {error}",
                                    path = root.path(),
                                    error = format!("{error:#}")
                                )
                            )
                        })?;
                        ensure!(
                            folder.status().is_success(),
                            "WebDAV HTTP {}",
                            folder.status()
                        );
                        self.remote = Remote::Missing;
                        return Ok(vec![]);
                    }
                    Err(e) => {
                        return Err(anyhow!(
                            "{}",
                            t!(
                                "Could not download WebDAV file {path}: {error}",
                                path = url.path(),
                                error = http_error(e)
                            )
                        ));
                    }
                }
            }
            Service::S3 {
                root,
                region,
                key,
                secret,
            } => match self.s3_request("GET", &root.join(SYNC_FILE)?, region, key, secret, None)? {
                Some(response) => response,
                None => {
                    self.remote = Remote::Missing;
                    return Ok(vec![]);
                }
            },
            Service::GoogleDrive(token) => {
                self.drive = self.drive_file(token)?;
                let Some(file) = &self.drive else {
                    self.remote = Remote::Missing;
                    return Ok(vec![]);
                };
                let mut url =
                    uri_without_query("https://www.googleapis.com/drive/v3/files/", &file.id)?;
                url.set_query(Some("alt=media"));
                self.bearer_get(&url, token)?
            }
        };
        let raw_tag = response.headers().get("etag").and_then(|v| v.to_str().ok());
        let nutstore_tag = match &self.service {
            Service::WebDav { root, .. } => raw_tag.and_then(|v| Self::nutstore_tag(root, v)),
            _ => None,
        };
        let tag = raw_tag
            .filter(|v| {
                v.len() >= 2
                    && v.starts_with('"')
                    && v.ends_with('"')
                    && !v[1..v.len() - 1].contains('"')
            })
            .map(str::to_owned);
        let bytes = body(response, MAX_SYNC_DOCUMENT)?;
        let (revision, payload) = SyncDocument::read(&bytes)?;
        if matches!(self.service, Service::WebDav { .. })
            && (tag.is_none() || nutstore_tag.is_some())
        {
            self.dav_digest = Some(Sha256::digest(&bytes).into());
        }
        self.remote = Remote::Present(nutstore_tag.or(tag));
        self.revision = revision;
        Ok(payload.into_iter().collect())
    }

    fn publish(&mut self, payload: &[u8]) -> Result<()> {
        ensure!(
            !matches!(self.remote, Remote::Unread),
            "fetch before publishing"
        );
        let document = SyncDocument::encode(self.revision, payload)?;
        let payload = document.as_slice();
        let response = match &self.service {
            Service::WebDav {
                root,
                username,
                password,
            } => {
                let address = root.join(SYNC_FILE)?;
                let mut request = self
                    .agent
                    .put(address.as_str())
                    .header("Content-Type", "application/json")
                    .header("Authorization", basic(username, password));
                if let Some(expected) = self.dav_digest {
                    let date = self.check_dav(&address, username, password, expected)?;
                    if let Remote::Present(Some(tag)) = &self.remote {
                        request = request.header("If-Match", tag.as_str());
                    } else if let Some(date) = date {
                        request = request.header("If-Unmodified-Since", date);
                    } else {
                        request = request.header("If-Match", "*");
                    }
                } else {
                    let (name, value) = self.condition()?;
                    request = request.header(name, value);
                }
                request.send(payload).map_err(|e| match e {
                    ureq::Error::StatusCode(412) => anyhow::Error::new(ConcurrentPublish).context(t!("WebDAV rejected the upload condition (HTTP 412). Check server version support.").into_owned()),
                    e => anyhow!(
                        "{}",
                        t!(
                            "Could not upload WebDAV file {path}: {error}",
                            path = address.path(),
                            error = http_error(e)
                        )
                    ),
                })?
            }
            Service::S3 {
                root,
                region,
                key,
                secret,
            } => self
                .s3_request(
                    "PUT",
                    &root.join(SYNC_FILE)?,
                    region,
                    key,
                    secret,
                    Some(payload),
                )?
                .context("missing S3 upload response")?,
            Service::GoogleDrive(token) => {
                if self.drive_file(token)? != self.drive {
                    return Err(ConcurrentPublish.into());
                }
                if let Some(file) = &self.drive {
                    let id = &file.id;
                    let mut url = Url::parse(&format!(
                        "https://www.googleapis.com/upload/v3/drive/files/{id}"
                    ))?;
                    url.set_query(Some("uploadType=media"));
                    let mut update = self.agent.patch(url.as_str());
                    if let Remote::Present(Some(tag)) = &self.remote {
                        update = update.header("If-Match", tag.as_str());
                    }
                    update
                        .header("Authorization", format!("Bearer {token}"))
                        .header("Content-Type", "application/json")
                        .send(payload)
                        .map_err(write_error)?
                } else {
                    let boundary = format!("wqshell-{}", wqshell_hosts::new_id());
                    let metadata =
                        serde_json::json!({ "name": SYNC_FILE, "parents": ["appDataFolder"] });
                    let mut multipart = format!("--{boundary}\r\nContent-Type: application/json; charset=UTF-8\r\n\r\n{metadata}\r\n--{boundary}\r\nContent-Type: application/json\r\n\r\n").into_bytes();
                    multipart.extend_from_slice(payload);
                    multipart.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
                    self.agent
                        .post(
                            "https://www.googleapis.com/upload/v3/drive/files?uploadType=multipart",
                        )
                        .header("Authorization", format!("Bearer {token}"))
                        .header(
                            "Content-Type",
                            format!("multipart/related; boundary={boundary}"),
                        )
                        .send(&multipart[..])
                        .map_err(http_error)?
                }
            }
        };
        ensure!(
            response.status().is_success(),
            "sync provider returned HTTP {}",
            response.status()
        );
        self.remote = Remote::Unread;
        drop(response);
        if self.dav_digest.take().is_some()
            && let Service::WebDav {
                root,
                username,
                password,
            } = &self.service
        {
            // A stale read after successful PUT must not cause another write.
            let expected = Sha256::digest(payload).into();
            for delay in [0, 350, 1000] {
                if delay > 0 {
                    std::thread::sleep(Duration::from_millis(delay));
                }
                match self.check_dav(&root.join(SYNC_FILE)?, username, password, expected) {
                    Ok(_) => break,
                    Err(e) if e.is::<ConcurrentPublish>() && delay < 1000 => continue,
                    Err(e) if e.is::<ConcurrentPublish>() => anyhow::bail!(
                        "{}",
                        t!(
                            "WebDAV accepted the upload but the downloaded content differs. Retry later. Do not delete the file."
                        )
                    ),
                    Err(e) => return Err(e),
                }
            }
        }
        if let Service::GoogleDrive(token) = &self.service {
            ensure!(
                self.drive_file(token)?.is_some(),
                "Google Drive could not verify the sync file"
            );
        }
        Ok(())
    }
}

pub fn root(address: &str) -> Result<Url> {
    let mut url = Url::parse(address)?;
    validate_https(&url)?;
    ensure!(
        url.query().is_none(),
        "sync URL must not contain query parameters"
    );
    if !url.path().ends_with('/') {
        url.path_segments_mut()
            .map_err(|_| anyhow!("invalid sync directory URL"))?
            .push("");
    }
    Ok(url)
}

fn validate_https(url: &Url) -> Result<()> {
    ensure!(
        url.scheme() == "https"
            && url.host_str().is_some()
            && url.username().is_empty()
            && url.password().is_none()
            && url.fragment().is_none(),
        "sync requires an HTTPS URL without embedded credentials"
    );
    Ok(())
}

fn uri_without_query(base: &str, id: &str) -> Result<Url> {
    let mut uri = Url::parse(base)?;
    uri.path_segments_mut()
        .map_err(|_| anyhow!("invalid cloud file URL"))?
        .pop_if_empty()
        .push(id);
    Ok(uri)
}

fn body(response: Response<Body>, limit: usize) -> Result<Vec<u8>> {
    ensure!(
        response.status().is_success(),
        "sync provider returned HTTP {}",
        response.status()
    );
    let mut bytes = Vec::new();
    response
        .into_body()
        .into_reader()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    ensure!(bytes.len() <= limit, "sync provider response is too large");
    Ok(bytes)
}

fn basic(username: &str, password: &str) -> String {
    let pair = zeroize::Zeroizing::new(format!("{username}:{password}"));
    format!("Basic {}", STANDARD.encode(pair.as_bytes()))
}

fn mac(key: &[u8], input: &[u8]) -> hmac::digest::Output<Hmac<Sha256>> {
    let mut mac = Hmac::<Sha256>::new_from_slice(key).expect("HMAC accepts keys of any size");
    mac.update(input);
    mac.finalize().into_bytes()
}

fn http_error(error: ureq::Error) -> anyhow::Error {
    match error {
        ureq::Error::StatusCode(status) => anyhow!("sync provider returned HTTP {status}"),
        _ => anyhow!("could not contact the sync provider"),
    }
}

fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    let mut output = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        let _ = write!(output, "{byte:02x}");
    }
    output
}

#[cfg(test)]
mod tests {
    use std::{
        io::{BufRead, BufReader, Read, Write},
        net::TcpListener,
    };

    use super::*;

    #[test]
    fn drive_requires_unique_file() {
        assert!(
            Cloud::parse_drive_files(br#"{"files":[]}"#)
                .unwrap()
                .is_none()
        );
        let file = Cloud::parse_drive_files(br#"{"files":[{"id":"a","version":"42"}]}"#)
            .unwrap()
            .unwrap();
        assert_eq!(file.version, "42");
        assert!(
            Cloud::parse_drive_files(
                br#"{"files":[{"id":"a","version":"42"},{"id":"b","version":"7"}]}"#
            )
            .is_err()
        );
    }

    #[test]
    fn cannot_overwrite_without_version() {
        let mut cloud = Cloud::new(
            Service::WebDav {
                root: Url::parse("https://example.test/").unwrap(),
                username: "test",
                password: "test",
            },
            &Default::default(),
        )
        .unwrap();
        assert!(cloud.condition().is_err());
        cloud.remote = Remote::Present(None);
        assert!(cloud.condition().is_err());
    }

    #[test]
    fn nutstore_preserves_bare_version_only_on_its_origin() {
        let root = Url::parse("https://dav.jianguoyun.com/dav/wqshell/").unwrap();
        for tag in ["abc-123", r#""abc-123""#] {
            assert_eq!(Cloud::nutstore_tag(&root, tag).as_deref(), Some("abc-123"));
        }
        for tag in ["*", "", "a,b", r#"W/"abc""#] {
            assert!(Cloud::nutstore_tag(&root, tag).is_none());
        }
        assert!(Cloud::nutstore_tag(&Url::parse("https://example.org/").unwrap(), "abc").is_none());
    }

    #[test]
    fn dav_without_strong_etag_checks_remote_bytes() {
        for (changed, modified) in [(false, true), (false, false), (true, false)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let root = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
            let server = std::thread::spawn(move || {
                let mut data = SyncDocument::encode(0, b"windows").unwrap();
                for i in 0..if changed {
                    2
                } else if modified {
                    5
                } else {
                    4
                } {
                    let (mut socket, _) = listener.accept().unwrap();
                    let mut reader = BufReader::new(&mut socket);
                    let mut headers = String::new();
                    while !headers.ends_with("\r\n\r\n") {
                        assert!(reader.read_line(&mut headers).unwrap() > 0);
                    }
                    let headers = headers.to_lowercase();
                    if i == 2 {
                        assert!(headers.starts_with("put /wqshell-sync.json "));
                        assert!(headers.contains(if modified {
                            "if-unmodified-since: sun, 06 nov 1994 08:49:37 gmt"
                        } else {
                            "if-match: *"
                        }));
                        let n = headers
                            .lines()
                            .find_map(|l| l.strip_prefix("content-length: "))
                            .unwrap()
                            .parse()
                            .unwrap();
                        data.resize(n, 0);
                        reader.read_exact(&mut data).unwrap();
                        assert_eq!(
                            SyncDocument::read(&data).unwrap(),
                            (2, Some(b"mac".to_vec()))
                        );
                        write!(
                            socket,
                            "HTTP/1.1 204 No Content\r\nConnection: close\r\n\r\n"
                        )
                        .unwrap();
                    } else {
                        assert!(headers.starts_with("get /wqshell-sync.json "));
                        if changed && i == 1 {
                            data = SyncDocument::encode(0, b"other").unwrap();
                        }
                        // Simulate one stale read after a successful write.
                        let data = if i == 3 && modified {
                            SyncDocument::encode(0, b"windows").unwrap()
                        } else {
                            data.clone()
                        };
                        let extra = if modified {
                            "ETag: W/\"1\"\r\nLast-Modified: Sun, 06 Nov 1994 08:49:37 GMT\r\n"
                        } else {
                            ""
                        };
                        write!(socket,"HTTP/1.1 200 OK\r\n{extra}Connection: close\r\nContent-Length: {}\r\n\r\n",data.len()).unwrap();
                        socket.write_all(&data).unwrap();
                    }
                }
            });
            let mut cloud = Cloud::new(
                Service::WebDav {
                    root,
                    username: "u",
                    password: "p",
                },
                &Default::default(),
            )
            .unwrap();
            assert_eq!(cloud.fetch().unwrap(), vec![b"windows".to_vec()]);
            let result = cloud.publish(b"mac");
            if changed {
                assert!(result.unwrap_err().is::<ConcurrentPublish>());
            } else {
                result.unwrap();
            }
            server.join().unwrap();
        }
    }

    #[test]
    fn webdav_and_s3_share_one_conditional_document() {
        for (s3, create_directory) in [(false, false), (true, false), (false, true)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let server = std::thread::spawn(move || {
                let mut uploaded = String::new();
                let preflight = if s3 {
                    0
                } else if create_directory {
                    3
                } else {
                    1
                };
                for request_id in 0..(4 + preflight) {
                    let (mut socket, _) = listener.accept().unwrap();
                    socket
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let mut request = BufReader::new(&mut socket);
                    let mut line = String::new();
                    request.read_line(&mut line).unwrap();
                    let target = line
                        .split_whitespace()
                        .take(2)
                        .collect::<Vec<_>>()
                        .join(" ");
                    let mut authorization = String::new();
                    let mut condition = String::new();
                    let mut length = 0;
                    loop {
                        line.clear();
                        request.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                        if let Some((header, value)) = line.split_once(':') {
                            if header.to_lowercase().starts_with("if-") {
                                condition = format!("{}: {}", header.to_lowercase(), value.trim());
                            }
                            if header.eq_ignore_ascii_case("authorization") {
                                authorization = value.trim().to_owned();
                            }
                            if header.eq_ignore_ascii_case("content-length") {
                                length = value.trim().parse().unwrap();
                            }
                        }
                    }
                    let mut payload = vec![0; length];
                    request.read_exact(&mut payload).unwrap();
                    let path = "/bucket/prefix/wqshell-sync.json";
                    if s3 {
                        assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=access/"));
                    } else {
                        assert_eq!(
                            authorization,
                            basic("user", "secret"),
                            "{request_id} {target}"
                        );
                    }
                    let (status, response) = match request_id {
                        0 => {
                            assert_eq!(target, format!("GET {path}"));
                            ("404 Not Found", String::new())
                        }
                        1 if create_directory => {
                            assert_eq!(target, "PROPFIND /bucket/prefix/");
                            ("404 Not Found", String::new())
                        }
                        2 if create_directory => {
                            assert_eq!(target, "MKCOL /bucket/prefix/");
                            ("201 Created", String::new())
                        }
                        i if i <= preflight => {
                            assert_eq!(target, "PROPFIND /bucket/prefix/");
                            ("207 Multi-Status", String::new())
                        }
                        i if i == preflight + 1 => {
                            assert_eq!(target, format!("PUT {path}"));
                            assert_eq!(condition, "if-none-match: *");
                            assert_eq!(
                                SyncDocument::read(&payload).unwrap(),
                                (1, Some(b"new ciphertext".to_vec()))
                            );
                            uploaded = String::from_utf8(payload).unwrap();
                            ("201 Created", String::new())
                        }
                        i if i == preflight + 2 => {
                            assert_eq!(target, format!("GET {path}"));
                            ("200 OK", uploaded.clone())
                        }
                        _ => {
                            assert_eq!(target, format!("PUT {path}"));
                            assert_eq!(condition, "if-match: \"v1\"");
                            assert_eq!(SyncDocument::read(&payload).unwrap().0, 2);
                            ("412 Precondition Failed", String::new())
                        }
                    };
                    write!(socket,"HTTP/1.1 {status}\r\nETag: \"v1\"\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}",response.len()).unwrap();
                }
            });
            let root = Url::parse(&format!("http://{address}/bucket/prefix/")).unwrap();
            let service = if s3 {
                Service::S3 {
                    root,
                    region: "us-east-1",
                    key: "access",
                    secret: "secret",
                }
            } else {
                Service::WebDav {
                    root,
                    username: "user",
                    password: "secret",
                }
            };
            let mut cloud = Cloud::new(service, &Default::default()).unwrap();
            if create_directory {
                cloud = cloud.create_missing_dav_directory();
            }
            assert!(cloud.fetch().unwrap().is_empty());
            cloud.publish(b"new ciphertext").unwrap();
            assert_eq!(cloud.fetch().unwrap(), vec![b"new ciphertext".to_vec()]);
            assert!(
                cloud
                    .publish(b"next")
                    .unwrap_err()
                    .is::<ConcurrentPublish>()
            );
            server.join().unwrap();
        }
    }
}
