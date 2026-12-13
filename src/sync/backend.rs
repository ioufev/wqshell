use std::{
    fs,
    io::{Read, Write},
    path::PathBuf,
    time::Duration,
};

use anyhow::{Context, Result, anyhow, ensure};
use git2::{Cred, Direction, FetchOptions, PushOptions, RemoteCallbacks, Repository};
use serde::{Deserialize, Serialize};

use super::crypto::MAX_ENVELOPE;

const PAYLOAD: &str = "wqshell-sync-v1.bin";
const BRANCH: &str = "refs/heads/sync";
const MAX_FILES: usize = 800;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum Location {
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
    OneDrive,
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

pub struct Folder(pub PathBuf, pub String);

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

pub struct Gist<'a> {
    repo: Repository,
    _directory: tempfile::TempDir,
    url: String,
    token: &'a str,
    branch: Option<String>,
}

impl<'a> Gist<'a> {
    pub fn open(id: &str, token: &'a str) -> Result<Self> {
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
        Ok(Self {
            repo,
            _directory: directory,
            url: format!("https://gist.github.com/{id}.git"),
            token,
            branch: None,
        })
    }

    #[cfg(test)]
    pub fn test_remote(path: &std::path::Path) -> Self {
        let mut gist = Self::open("1234", "test").unwrap();
        gist.url = url::Url::from_file_path(path).unwrap().to_string();
        gist
    }

    pub fn find_or_create(token: &str) -> Result<String> {
        Self::find(token)?.map_or_else(|| Self::create(token), Ok)
    }

    pub fn find(token: &str) -> Result<Option<String>> {
        #[derive(Deserialize)]
        struct Listed {
            id: String,
            public: bool,
            files: std::collections::BTreeMap<String, serde::de::IgnoredAny>,
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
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
                if !item.public
                    && item.files.contains_key("wqshell-sync.txt")
                    && (item.files.len() == 1 || item.files.contains_key(PAYLOAD))
                {
                    ensure!(
                        found.is_none(),
                        "Multiple wqshell Gists found. Choose one under Advanced."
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
            .context("Gist list is too large. Enter the existing Gist under Advanced.")
    }

    pub fn create(token: &str) -> Result<String> {
        ensure!(
            !token.trim().is_empty(),
            "enter a GitHub token with Gist permission"
        );
        #[derive(Deserialize)]
        struct Created {
            id: String,
        }
        let agent: ureq::Agent = ureq::Agent::config_builder()
            .max_redirects(0)
            .timeout_global(Some(Duration::from_secs(20)))
            .build()
            .into();
        let result: Created = agent
            .post("https://api.github.com/gists")
            .header("User-Agent", "wqshell")
            .header("Accept", "application/vnd.github+json")
            .header("Authorization", format!("Bearer {token}"))
            .send_json(serde_json::json!({
                "description": "wqshell encrypted configuration",
                "public": false,
                "files": {"wqshell-sync.txt": {"content": "wqshell encrypted configuration history\n"}}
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

impl Backend for Gist<'_> {
    fn fetch(&mut self) -> Result<Vec<Vec<u8>>> {
        let mut remote = self.repo.remote_anonymous(&self.url)?;
        let connection =
            remote.connect_auth(Direction::Fetch, Some(credentials(self.token)), None)?;
        let branch = connection.default_branch()?;
        let branch = branch.as_str().context("invalid Gist branch")?.to_owned();
        ensure!(
            branch.starts_with("refs/heads/"),
            "invalid Gist default branch"
        );
        drop(connection);
        let mut options = FetchOptions::new();
        options.remote_callbacks(credentials(self.token));
        remote.fetch(&[format!("+{branch}:{BRANCH}")], Some(&mut options), None)?;
        self.branch = Some(branch);
        let commit = self.repo.find_reference(BRANCH)?.peel_to_commit()?;
        let tree = commit.tree()?;
        let Some(entry) = tree.get_name(PAYLOAD) else {
            ensure!(
                tree.len() == 1 && tree.get_name("wqshell-sync.txt").is_some(),
                "Gist is not a wqshell synchronization location"
            );
            return Ok(Vec::new());
        };
        let blob = self.repo.find_blob(entry.id())?;
        ensure!(
            blob.size() <= MAX_ENVELOPE,
            "encrypted Gist history is too large"
        );
        Ok(vec![blob.content().to_vec()])
    }

    fn publish(&mut self, _: git2::Oid, payload: &[u8]) -> Result<()> {
        let branch = self
            .branch
            .as_deref()
            .context("fetch the Gist before publishing")?;
        let parent = self.repo.find_reference(BRANCH)?.peel_to_commit()?;
        let mut builder = self.repo.treebuilder(Some(&parent.tree()?))?;
        builder.insert(PAYLOAD, self.repo.blob(payload)?, 0o100644)?;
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
        let mut remote = self.repo.remote_anonymous(&self.url)?;
        if let Err(error) = remote.push(&[format!("{BRANCH}:{branch}")], Some(&mut options)) {
            // No force refspec: a concurrent push keeps its history on GitHub.
            if rejected.get() || error.code() == git2::ErrorCode::NotFastForward {
                return Err(ConcurrentPublish.into());
            }
            return Err(error).context("could not push synchronization history to Gist");
        }
        Ok(())
    }
}
