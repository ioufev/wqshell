use std::{io::Read, time::Duration};

use anyhow::{Context, Result, anyhow, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use chrono::Utc;
use hmac::{Hmac, KeyInit, Mac};
use serde::Deserialize;
use sha2::{Digest, Sha256};
use ureq::{Body, http::Response};
use url::Url;

use super::backend::{Backend, DeviceDocument, MAX_SYNC_DOCUMENT};
use crate::i18n::t;

const MAX_LIST: usize = 1024 * 1024;
const MAX_DEVICES: usize = 128;
const MAX_DOWNLOAD: usize = 64 * 1024 * 1024;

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

struct Object {
    name: String,
    address: Url,
}

pub struct Cloud<'a> {
    service: Service<'a>,
    agent: ureq::Agent,
    device: String,
    filename: String,
    objects: Vec<Object>,
    create_dav_directory: bool,
}

impl<'a> Cloud<'a> {
    pub fn new(service: Service<'a>, device: &str, proxy: &super::proxy::Settings) -> Result<Self> {
        let device = uuid::Uuid::parse_str(device)?.to_string();
        Ok(Self {
            service,
            agent: proxy
                .http()?
                .allow_non_standard_methods(true)
                .max_redirects(0)
                .timeout_global(Some(Duration::from_secs(30)))
                .build()
                .into(),
            filename: format!("wqshell-{device}.json"),
            device,
            objects: Vec::new(),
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
                .header("Depth", "1")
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

    fn list(&self) -> Result<Vec<Object>> {
        match &self.service {
            Service::WebDav {
                root,
                username,
                password,
            } => {
                #[derive(Deserialize)]
                struct Listing {
                    #[serde(rename = "response", default)]
                    entries: Vec<DavEntry>,
                }
                #[derive(Deserialize)]
                struct DavEntry {
                    href: String,
                }
                let response = self.list_dav(root, username, password)?;
                let bytes = body(response, MAX_LIST)?;
                let listing: Listing = quick_xml::de::from_reader(bytes.as_slice())?;
                let mut objects = Vec::new();
                for entry in listing.entries {
                    let url = root.join(&entry.href)?;
                    // Use the configured origin and directory for authenticated requests.
                    if url.origin() != root.origin() {
                        continue;
                    }
                    let Some(filename) = url.path().strip_prefix(root.path()) else {
                        continue;
                    };
                    if device_id(filename).is_some() {
                        objects.push(Object {
                            name: filename.to_owned(),
                            address: url,
                        });
                    }
                }
                Ok(objects)
            }
            Service::S3 {
                root,
                region,
                key,
                secret,
            } => {
                #[derive(Deserialize)]
                #[serde(rename_all = "PascalCase")]
                struct Listing {
                    #[serde(default)]
                    is_truncated: bool,
                    #[serde(default)]
                    contents: Vec<S3Entry>,
                }
                #[derive(Deserialize)]
                #[serde(rename_all = "PascalCase")]
                struct S3Entry {
                    key: String,
                }
                let mut bucket = root.clone();
                let path = root.path().trim_start_matches('/');
                ensure!(
                    path.bytes().all(|byte| byte.is_ascii_alphanumeric()
                        || matches!(byte, b'/' | b'.' | b'_' | b'-' | b'~')),
                    "S3 bucket and prefix must contain only URL-safe characters"
                );
                let (bucket_name, prefix) = path
                    .split_once('/')
                    .context("S3 URL must include a bucket and prefix")?;
                bucket.set_path(&format!("/{bucket_name}"));
                let query = format!("list-type=2&max-keys=1000&prefix={}", encode(prefix));
                bucket.set_query(Some(&query));
                let bytes = body(
                    self.s3_request("GET", &bucket, region, key, secret, None)?,
                    MAX_LIST,
                )?;
                let listing: Listing = quick_xml::de::from_reader(bytes.as_slice())?;
                ensure!(
                    !listing.is_truncated,
                    "use a dedicated S3 prefix with fewer objects"
                );
                Ok(listing
                    .contents
                    .into_iter()
                    .filter_map(|entry| {
                        let filename = entry.key.strip_prefix(prefix)?;
                        device_id(filename).is_some()
                            .then(|| {
                                root.join(filename).ok().map(|address| Object {
                                    name: filename.to_owned(),
                                    address,
                                })
                            })
                            .flatten()
                    })
                    .collect())
            }
            Service::GoogleDrive(token) => {
                #[derive(Deserialize)]
                #[serde(rename_all = "camelCase")]
                struct Listing {
                    files: Vec<DriveEntry>,
                    next_page_token: Option<String>,
                }
                #[derive(Deserialize)]
                struct DriveEntry {
                    id: String,
                    name: String,
                }
                let mut uri = Url::parse("https://www.googleapis.com/drive/v3/files")?;
                uri.query_pairs_mut()
                    .append_pair("spaces", "appDataFolder")
                    .append_pair("q", "trashed = false and name contains 'wqshell-'")
                    .append_pair("fields", "nextPageToken,files(id,name)")
                    .append_pair("pageSize", "1000");
                let bytes = body(self.bearer_get(&uri, token)?, MAX_LIST)?;
                let listing: Listing = serde_json::from_slice(&bytes)?;
                ensure!(
                    listing.next_page_token.is_none(),
                    "too many Google Drive sync objects"
                );
                listing
                    .files
                    .into_iter()
                    .filter(|entry| device_id(&entry.name).is_some())
                    .map(|entry| {
                        let mut address = uri_without_query(
                            "https://www.googleapis.com/drive/v3/files/",
                            &entry.id,
                        )?;
                        address.set_query(Some("alt=media"));
                        Ok(Object {
                            name: entry.name,
                            address,
                        })
                    })
                    .collect()
            }
        }
    }

    fn bearer_get(&self, url: &Url, token: &str) -> Result<Response<Body>> {
        self.agent
            .get(url.as_str())
            .header("Authorization", format!("Bearer {token}"))
            .call()
            .map_err(http_error)
    }

    fn download(&self, object: &Object) -> Result<Vec<u8>> {
        let address = &object.address;
        let response = match &self.service {
            Service::WebDav {
                username, password, ..
            } => self
                .agent
                .get(address.as_str())
                .header("Authorization", basic(username, password))
                .call()
                .map_err(http_error)?,
            Service::S3 {
                region,
                key,
                secret,
                ..
            } => self.s3_request("GET", address, region, key, secret, None)?,
            Service::GoogleDrive(token) => self.bearer_get(address, token)?,
        };
        let id = device_id(&object.name).context("invalid sync file name")?;
        DeviceDocument::decode(id, &body(response, MAX_SYNC_DOCUMENT)?)
    }

    fn s3_request(
        &self,
        method: &str,
        url: &Url,
        region: &str,
        key: &str,
        secret: &str,
        payload: Option<&[u8]>,
    ) -> Result<Response<Body>> {
        let host = &url[url::Position::BeforeHost..url::Position::AfterPort];
        let now = Utc::now();
        let date = now.format("%Y%m%d").to_string();
        let time = now.format("%Y%m%dT%H%M%SZ").to_string();
        let hash = hex(&Sha256::digest(payload.unwrap_or_default()));
        let signed = "host;x-amz-content-sha256;x-amz-date";
        let request = format!(
            "{method}\n{}\n{}\nhost:{host}\nx-amz-content-sha256:{hash}\nx-amz-date:{time}\n\n{signed}\n{hash}",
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
        match payload {
            Some(payload) => self.agent.run(request.header("Content-Type", "application/json").body(payload)?),
            None => self.agent.run(request.body(())?),
        }
        .map_err(http_error)
    }
}

impl Backend for Cloud<'_> {
    fn fetch(&mut self) -> Result<Vec<Vec<u8>>> {
        self.objects = match &self.service {
            Service::WebDav { root, .. } => self.list().map_err(|error| anyhow!(
                "{}",
                t!("Could not list WebDAV folder {path}: {error}", path = root.path(), error = format!("{error:#}"))
            ))?,
            _ => self.list()?,
        };
        ensure!(
            self.objects.len() <= MAX_DEVICES,
            "too many synchronization devices"
        );
        let mut total = 0;
        self.objects
            .iter()
            .map(|object| {
                let data = self.download(object).map_err(|error| {
                    if matches!(self.service, Service::WebDav { .. }) {
                        anyhow!("{}", t!("Could not download WebDAV file {path}: {error}", path = object.address.path(), error = format!("{error:#}")))
                    } else {
                        error
                    }
                })?;
                total += data.len();
                ensure!(
                    total <= MAX_DOWNLOAD,
                    "synchronization history downloads are too large"
                );
                Ok(data)
            })
            .collect()
    }

    fn publish(&mut self, _: git2::Oid, payload: &[u8]) -> Result<()> {
        let document = DeviceDocument::encode(&self.device, payload)?;
        let payload = document.as_slice();
        let response = match &self.service {
            Service::WebDav {
                root,
                username,
                password,
            } => {
                let address = root.join(&self.filename)?;
                self.agent
                    .put(address.as_str())
                    .header("Content-Type", "application/json")
                    .header("Authorization", basic(username, password))
                    .send(payload)
                    .map_err(http_error)
                    .map_err(|error| anyhow!(
                        "{}",
                        t!("Could not upload WebDAV file {path}: {error}", path = address.path(), error = error)
                    ))?
            }
            Service::S3 {
                root,
                region,
                key,
                secret,
            } => self.s3_request(
                "PUT",
                &root.join(&self.filename)?,
                region,
                key,
                secret,
                Some(payload),
            )?,
            Service::GoogleDrive(token) => {
                if let Some(object) = self
                    .objects
                    .iter()
                    .find(|object| object.name == self.filename)
                {
                    let id = object
                        .address
                        .path_segments()
                        .and_then(|mut items| items.next_back())
                        .context("missing Drive file ID")?;
                    let mut url = Url::parse(&format!(
                        "https://www.googleapis.com/upload/v3/drive/files/{id}"
                    ))?;
                    url.set_query(Some("uploadType=media"));
                    self.agent
                        .patch(url.as_str())
                        .header("Authorization", format!("Bearer {token}"))
                        .header("Content-Type", "application/json")
                        .send(payload)
                        .map_err(http_error)?
                } else {
                    let boundary = format!("wqshell-{}", wqshell_hosts::new_id());
                    let metadata =
                        serde_json::json!({ "name": self.filename, "parents": ["appDataFolder"] });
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

fn device_id(filename: &str) -> Option<&str> {
    let id = filename.strip_prefix("wqshell-")?.strip_suffix(".json")?;
    (uuid::Uuid::parse_str(id).ok()?.to_string() == id).then_some(id)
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

fn encode(value: &str) -> String {
    let mut result = String::new();
    for byte in value.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            result.push(char::from(byte));
        } else {
            use std::fmt::Write as _;
            let _ = write!(result, "%{byte:02X}");
        }
    }
    result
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
    fn device_document_requires_matching_identity_and_encrypted_payload() {
        let id = wqshell_hosts::new_id();
        assert_eq!(device_id(&format!("wqshell-{id}.json")), Some(id.as_str()));
        assert!(device_id(&format!("wqshell-sync-v1-{id}.bin")).is_none());
        for name in ["wqshell-sync.json", "wqshell-other.json", "notes.json"] {
            assert_eq!(device_id(name), None);
        }
        let bytes = DeviceDocument::encode(&id, b"ciphertext").unwrap();
        let json: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
        assert_eq!(json["deviceId"], id);
        assert_eq!(json["encryption"]["encoding"], "base64");
        assert!(json["updatedAt"].is_string());
        assert!(DeviceDocument::decode(&wqshell_hosts::new_id(), &bytes).is_err());
        for (key, value) in [
            ("encrypted", serde_json::json!(false)),
            ("version", serde_json::json!(2)),
            ("payload", serde_json::json!("invalid!")),
            ("encryption", serde_json::Value::Null),
        ] {
            let mut bad = json.clone();
            bad[key] = value;
            assert!(DeviceDocument::decode(&id, &serde_json::to_vec(&bad).unwrap()).is_err());
        }
    }

    #[test]
    fn webdav_and_s3_use_the_same_device_file_contract() {
        for (s3, create_directory) in [(false, false), (true, false), (false, true)] {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let address = listener.local_addr().unwrap();
            let device = "12345678-1234-1234-1234-123456789abc";
            let name = format!("wqshell-{device}.json");
            let expected_name = name.clone();
            let server = std::thread::spawn(move || {
                let mut uploaded = String::from_utf8(DeviceDocument::encode(device, b"old ciphertext").unwrap()).unwrap();
                for request_id in 0..(if create_directory { 7 } else { 5 }) {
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
                    let mut length = 0;
                    loop {
                        line.clear();
                        request.read_line(&mut line).unwrap();
                        if line == "\r\n" || line.is_empty() {
                            break;
                        }
                        if let Some((header, value)) = line.split_once(':') {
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
                    let path = format!("/bucket/prefix/{expected_name}");
                    if s3 {
                        assert!(authorization.starts_with("AWS4-HMAC-SHA256 Credential=access/"));
                    } else {
                        assert_eq!(
                            authorization,
                            basic("user", "secret"),
                            "{request_id} {target}"
                        );
                    }
                    let step = request_id as i32 - if create_directory { 2 } else { 0 };
                    let (status, response) = match step {
                        -2 => {
                            assert_eq!(target, "PROPFIND /bucket/prefix/");
                            ("404 Not Found", String::new())
                        }
                        -1 => {
                            assert_eq!(target, "MKCOL /bucket/prefix/");
                            ("201 Created", String::new())
                        }
                        0 | 3 if s3 => {
                            assert_eq!(
                                target,
                                "GET /bucket?list-type=2&max-keys=1000&prefix=prefix%2F"
                            );
                            (
                                "200 OK",
                                format!(
                                    "<ListBucketResult><IsTruncated>false</IsTruncated><Contents><Key>prefix/{expected_name}</Key></Contents></ListBucketResult>"
                                ),
                            )
                        }
                        0 | 3 => {
                            assert_eq!(target, "PROPFIND /bucket/prefix/");
                            (
                                "207 Multi-Status",
                                format!(
                                    "<d:multistatus xmlns:d=\"DAV:\"><d:response><d:href>{path}</d:href></d:response></d:multistatus>"
                                ),
                            )
                        }
                        1 | 4 => {
                            assert_eq!(target, format!("GET {path}"));
                            ("200 OK", uploaded.clone())
                        }
                        _ => {
                            assert_eq!(target, format!("PUT /bucket/prefix/wqshell-{device}.json"));
                            assert_eq!(DeviceDocument::decode(device, &payload).unwrap(), b"new ciphertext");
                            uploaded = String::from_utf8(payload).unwrap();
                            ("201 Created", String::new())
                        }
                    };
                    write!(socket, "HTTP/1.1 {status}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{response}", response.len()).unwrap();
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
            let mut cloud = Cloud::new(service, device, &Default::default()).unwrap();
            if create_directory {
                cloud = cloud.create_missing_dav_directory();
            }
            assert_eq!(cloud.fetch().unwrap(), vec![b"old ciphertext".to_vec()]);
            cloud.publish(git2::Oid::zero(), b"new ciphertext").unwrap();
            assert_eq!(cloud.fetch().unwrap(), vec![b"new ciphertext".to_vec()]);
            server.join().unwrap();
        }
    }
}
