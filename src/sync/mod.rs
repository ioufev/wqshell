mod backend;
mod cloud;
mod cloud_auth;
mod config;
mod crypto;
pub mod dialog;
mod gist_direct;
mod github_auth;
mod history;
pub(crate) mod proxy;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use backend::Backend;
use crypto::Encryption;
use wqshell_hosts::sync::Snapshot;
use wqshell_hosts::{
    Store,
    sync::{Merge, Side},
};
use zeroize::Zeroizing;

pub use backend::Location;

pub struct ConnectionsChanged;
impl gpui_kit::Global for ConnectionsChanged {}

pub enum Outcome {
    Updated {},
    Conflict(Merge),
    LocalChanged,
    JoinPreview { hosts: usize, groups: usize },
}

pub struct Resolution {
    pub versions: BTreeSet<[u8; 32]>,
    pub choices: BTreeMap<Vec<String>, Side>,
}

pub struct Report {
    pub outcome: Outcome,
    pub versions: BTreeSet<[u8; 32]>,
}

fn sync_lock(path: &Path) -> Result<fs::File> {
    fs::create_dir_all(path)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.join("sync.lock"))?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("another synchronization is running"))?;
    Ok(lock)
}

#[cfg(test)]
pub fn run(
    store: &Store,
    path: &Path,
    location: &Location,
    password: Zeroizing<String>,
    mut token: Zeroizing<String>,
    resolution: Option<Resolution>,
) -> Result<Report> {
    run_for_setup(
        store, path, location, &password, &mut token, None, resolution, None,
    )
}

// A joining device reviews the merge before publishing or applying it. The
// confirmed versions must still match when the user clicks Apply.
pub(super) fn run_for_setup(
    store: &Store,
    path: &Path,
    location: &Location,
    password: &str,
    stored_token: &mut Zeroizing<String>,
    vault: Option<&dyn wqshell_hosts::SecretStore>,
    resolution: Option<Resolution>,
    join: Option<&BTreeSet<[u8; 32]>>,
) -> Result<Report> {
    let _lock = sync_lock(path)?;
    let saved_token = vault
        .and_then(|vault| config::secrets(vault, location).ok())
        .map(|(_, token)| token);
    let previously_saved = saved_token.as_ref() == Some(stored_token);
    let proxy = proxy::Settings::load(path)?;
    let token = cloud_auth::access(location, stored_token, &proxy)?;
    if previously_saved
        && saved_token.as_ref() != Some(stored_token)
        && let Some(vault) = vault
    {
        // Persist a rotated refresh token even if the storage request later fails.
        config::save_credentials(vault, location, password, stored_token)?;
    }
    for credential in store.credentials()? {
        let wqshell_hosts::CredentialKind::Key { path } = &credential.kind else {
            continue;
        };
        if path.is_empty() || store.credential_sync_key_id(&credential.id)?.is_some() {
            continue;
        }
        let passphrase = Zeroizing::new(vault.and_then(|vault| {
            wqshell_hosts::saved_key_passphrase(
                vault,
                path,
                Some(&wqshell_hosts::credential_passphrase_key(&credential.id)),
            )
            .ok()
            .flatten()
        }));
        if let Ok(key_id) =
            wqshell_ssh::generated_key::shared_key_id(Path::new(path), passphrase.as_deref())
        {
            store.register_credential_key_id(&credential, &key_id)?;
        }
    }

    // An OAuth retry must not create another dataset under a different account.
    if !previously_saved
        && saved_token.is_some()
        && config::load(path)?.is_some_and(|s| &s.location == location)
    {
        let exists = match location {
            Location::Gist(id) => backend::Gist::find_owned(&token, &proxy, Some(id))?.is_some(),
            Location::GoogleDrive => {
                cloud::Cloud::new(cloud::Service::GoogleDrive(&token), &proxy)?
                    .has_drive_snapshot(&token)?
            }
            _ => true,
        };
        ensure!(
            exists,
            "{}",
            crate::i18n::t!(
                "The original sync file was not found. Reauthorize the original account."
            )
        );
    }
    let mut backend: Box<dyn Backend> = match location {
        #[cfg(test)]
        Location::Folder(path) => Box::new(backend::Folder(path.to_owned(), 0)),
        Location::Gist(id) => Box::new(backend::Gist::with_proxy(id, &token, proxy.clone())?),
        Location::WebDav { address, username } => {
            let root = cloud::root(address)?;
            let create_directory = join.is_none()
                && root.host_str() == Some("dav.jianguoyun.com")
                && root.port().is_none()
                && root.path().starts_with("/dav/")
                && root.path() != "/dav/"
                && !config::load(path)?.is_some_and(|saved| match saved.location {
                    Location::WebDav { address, .. } => {
                        cloud::root(&address).is_ok_and(|saved_root| saved_root == root)
                    }
                    _ => false,
                });
            let backend = cloud::Cloud::new(
                cloud::Service::WebDav {
                    root,
                    username,
                    password: &token,
                },
                &proxy,
            )?;
            Box::new(if create_directory {
                backend.create_missing_dav_directory()
            } else {
                backend
            })
        }
        Location::S3 {
            address,
            region,
            access_key,
        } => Box::new(cloud::Cloud::new(
            cloud::Service::S3 {
                root: cloud::root(address)?,
                region,
                key: access_key,
                secret: &token,
            },
            &proxy,
        )?),
        Location::GoogleDrive => Box::new(cloud::Cloud::new(
            cloud::Service::GoogleDrive(&token),
            &proxy,
        )?),
    };
    let report = synchronize(
        store,
        &config::history_path(path, location)?,
        &config::key(location)?,
        &mut *backend,
        password,
        resolution,
        join,
    )?;
    if matches!(report.outcome, Outcome::Updated { .. }) {
        if let Some(vault) = vault {
            config::save(
                path,
                vault,
                &config::Saved {
                    location: location.clone(),
                },
                password,
                stored_token,
            )?;
        }
    }
    Ok(report)
}

#[derive(serde::Serialize, serde::Deserialize)]
#[serde(deny_unknown_fields)]
struct Latest {
    dataset: String,
    snapshot: Snapshot,
}
const PREFIX: &[u8] = b"WQS2\n";

impl Latest {
    fn decode(bytes: &[u8]) -> Result<Self> {
        let value: Self = serde_json::from_slice(
            bytes
                .strip_prefix(PREFIX)
                .context("invalid sync snapshot")?,
        ).map_err(|_|anyhow::anyhow!("{}",crate::i18n::t!("Unsupported or damaged sync data. Update WqShell on all devices and retry. No data was overwritten.")))?;
        ensure!(!value.dataset.is_empty(), "missing sync dataset");
        value.snapshot.validate()?;
        Ok(value)
    }
    fn seal(&self, cipher: &Encryption) -> Result<Vec<u8>> {
        let mut buf = Zeroizing::new(PREFIX.to_vec());
        serde_json::to_writer(&mut *buf, self)?;
        cipher.seal(&buf)
    }
}

fn synchronize(
    store: &Store,
    legacy_path: &Path,
    source: &str,
    backend: &mut dyn Backend,
    password: &str,
    resolution: Option<Resolution>,
    join: Option<&BTreeSet<[u8; 32]>>,
) -> Result<Report> {
    use sha2::{Digest, Sha256};
    let current = store.sync_snapshot()?;
    let saved = store.sync_baseline(source)?;
    for attempt in 0..3 {
        let envelopes = backend.fetch()?;
        ensure!(envelopes.len() <= 1, "expected one sync snapshot");
        let raw = envelopes.first();
        if join.is_some() && raw.is_none() {
            anyhow::bail!(
                "{}",
                crate::i18n::t!("No existing sync data was found at this location.")
            );
        }
        let cipher = Encryption::new(password, raw.map(Vec::as_slice))?;
        let mut base = Snapshot::default();
        let mut rewrite = raw.is_none();
        let remote = if let Some(raw) = raw {
            let bytes = cipher.open(raw)?;
            if bytes.starts_with(PREFIX) {
                let latest = Latest::decode(&bytes)?;
                if let Some(old) = &saved {
                    if old == raw {
                        base = latest.snapshot.clone();
                    } else if old.get(8..24) == raw.get(8..24) {
                        let previous = Latest::decode(&cipher.open(old)?)?;
                        if previous.dataset == latest.dataset {
                            base = previous.snapshot;
                        }
                    }
                } else if legacy_path.join("HEAD").is_file()
                    && let Ok(id) = git2::Oid::from_str(&latest.dataset)
                {
                    // A peer has already converted the shared v1 head.
                    let old = history::History::open(legacy_path)?;
                    if let Some(ancestor) = old.common_snapshot(id)? {
                        base = ancestor;
                    }
                }
                latest
            } else {
                rewrite = true;
                let (ancestor, snapshot, id) = history::migrate(legacy_path, &bytes)?;
                base = ancestor;
                Latest {
                    dataset: id.to_string(),
                    snapshot,
                }
            }
        } else {
            Latest {
                dataset: wqshell_hosts::new_id(),
                snapshot: Snapshot::default(),
            }
        };
        // Bind user choices to the exact inputs, including which side each came from.
        let versions = BTreeSet::from([
            Sha256::new()
                .chain_update(b"local")
                .chain_update(serde_json::to_vec(&current)?)
                .finalize()
                .into(),
            Sha256::new()
                .chain_update(b"base")
                .chain_update(serde_json::to_vec(&base)?)
                .finalize()
                .into(),
            Sha256::new()
                .chain_update(b"remote")
                .chain_update(raw.map_or(&[][..], Vec::as_slice))
                .finalize()
                .into(),
        ]);
        let choices = resolution
            .as_ref()
            .filter(|r| r.versions == versions)
            .into_iter()
            .flat_map(|r| &r.choices)
            .filter_map(|(path, side)| Some((path.get(1..)?.to_vec(), *side)))
            .collect();
        let snapshot =
            match wqshell_hosts::sync::merge(&base, &current, &remote.snapshot, &choices)? {
                Merge::Clean(next) => next,
                mut conflict => {
                    if let Merge::Conflicts(items) = &mut conflict {
                        for c in items {
                            if c.object_name.is_none() {
                                c.object_name = object_name(&current, &c.path)
                                    .or_else(|| object_name(&remote.snapshot, &c.path));
                            }
                            c.path.insert(0, "remote".into());
                        }
                    }
                    return Ok(Report {
                        outcome: Outcome::Conflict(conflict),
                        versions,
                    });
                }
            };
        if join.is_some_and(|confirmed| *confirmed != versions) {
            return Ok(Report {
                outcome: Outcome::JoinPreview {
                    hosts: snapshot.hosts.len(),
                    groups: snapshot.groups.len(),
                },
                versions,
            });
        }
        let envelope = if rewrite || snapshot != remote.snapshot {
            let bytes = Latest {
                dataset: remote.dataset,
                snapshot: snapshot.clone(),
            }
            .seal(&cipher)?;
            if store.sync_snapshot()? != current || store.sync_baseline(source)? != saved {
                return Ok(Report {
                    outcome: Outcome::LocalChanged,
                    versions,
                });
            }
            match backend.publish(&bytes) {
                Ok(()) => bytes,
                Err(error) if error.is::<backend::ConcurrentPublish>() && attempt < 2 => continue,
                Err(error) => return Err(error),
            }
        } else {
            envelopes
                .into_iter()
                .next()
                .context("missing remote snapshot")?
        };
        let applied = store.apply_sync(
            &current,
            &snapshot,
            Some((source, saved.as_deref(), &envelope)),
        )?;
        return Ok(Report {
            outcome: if applied {
                Outcome::Updated {}
            } else {
                Outcome::LocalChanged
            },
            versions,
        });
    }
    unreachable!()
}

fn object_name(snapshot: &wqshell_hosts::sync::Snapshot, path: &[String]) -> Option<String> {
    let id = path.get(1)?;
    match path.first()?.as_str() {
        "hosts" => snapshot.hosts.get(id).map(|host| host.name.clone()),
        "favorites" => snapshot.favorites.get(id).map(|v| {
            if v.name.is_empty() {
                v.command
                    .lines()
                    .next()
                    .unwrap_or_default()
                    .chars()
                    .take(48)
                    .collect()
            } else {
                v.name.clone()
            }
        }),
        "shared_keys" => snapshot.shared_keys.get(id).map(|key| key.name.clone()),
        "groups" => snapshot.groups.get(id).map(|group| group.name.clone()),
        "forwards" => {
            let rule = snapshot.forwards.get(id)?;
            let host = snapshot.hosts.get(&rule.host_id)?;
            Some(format!("{} :{}", host.name, rule.listen_port))
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;

static ACTIVE_SYNCS: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
pub(crate) fn busy() -> bool {
    ACTIVE_SYNCS.load(std::sync::atomic::Ordering::SeqCst) > 0
}
struct SyncGuard;
impl SyncGuard {
    fn begin() -> Self {
        ACTIVE_SYNCS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        Self
    }
}
impl Drop for SyncGuard {
    fn drop(&mut self) {
        ACTIVE_SYNCS.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
