mod backend;
mod cloud;
mod cloud_auth;
mod config;
mod crypto;
pub mod dialog;
#[cfg(any(windows, test))]
mod gist_direct;
mod github_auth;
mod history;
mod proxy;

use std::{
    collections::{BTreeMap, BTreeSet},
    fs,
    path::Path,
};

use anyhow::{Context, Result, ensure};
use backend::Backend;
use crypto::Encryption;
use history::{History, Reconcile};
use wqshell_hosts::{
    Store,
    sync::{Merge, Side},
};
use zeroize::Zeroizing;

pub use backend::Location;
#[cfg(test)]
use history::Entry;

pub struct ConnectionsChanged;
impl gpui_kit::Global for ConnectionsChanged {}

pub enum Outcome {
    Updated {
        #[cfg(test)]
        entries: Vec<Entry>,
        changed: bool,
    },
    Conflict(Merge),
    LocalChanged,
    JoinPreview {
        hosts: usize,
        groups: usize,
    },
}

pub struct Resolution {
    pub versions: BTreeSet<git2::Oid>,
    pub choices: BTreeMap<Vec<String>, Side>,
}

pub struct Report {
    pub outcome: Outcome,
    pub versions: BTreeSet<git2::Oid>,
}

fn open_history(path: &Path) -> Result<(fs::File, History, String)> {
    fs::create_dir_all(path)?;
    let lock = fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(path.join("sync.lock"))?;
    lock.try_lock()
        .map_err(|_| anyhow::anyhow!("another synchronization is running"))?;
    let device_path = path.join("device");
    let device = match fs::read_to_string(&device_path) {
        Ok(device) => device,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let device = wqshell_hosts::new_id();
            let temp = tempfile::NamedTempFile::new_in(path)?;
            fs::write(temp.path(), &device)?;
            temp.persist(device_path)?;
            device
        }
        Err(error) => return Err(error.into()),
    };
    let history = History::open(&path.join("history.git"))?;
    Ok((lock, history, device))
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
    run_authorized(
        store, path, location, &password, &mut token, None, resolution,
    )
}

pub fn run_authorized(
    store: &Store,
    path: &Path,
    location: &Location,
    password: &str,
    stored_token: &mut Zeroizing<String>,
    vault: Option<&dyn wqshell_hosts::SecretStore>,
    resolution: Option<Resolution>,
) -> Result<Report> {
    run_for_setup(
        store,
        path,
        location,
        password,
        stored_token,
        vault,
        resolution,
        None,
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
    join: Option<&BTreeSet<git2::Oid>>,
) -> Result<Report> {
    let (_lock, history, device) = open_history(path)?;
    let saved_token = vault
        .and_then(|vault| config::secrets(vault, location).ok())
        .map(|(_, token)| token);
    let previously_saved = saved_token.as_ref() == Some(stored_token);
    let proxy = if matches!(location, Location::Folder(_)) {
        proxy::Settings::default()
    } else {
        proxy::Settings::load(path)?
    };
    let token = cloud_auth::access(location, stored_token, &proxy)?;
    if previously_saved
        && saved_token.as_ref() != Some(stored_token)
        && let Some(vault) = vault
    {
        // Persist a rotated refresh token even if the storage request later fails.
        config::save_credentials(vault, location, password, stored_token)?;
    }
    for credential in store.credentials()? {
        let wqshell_hosts::CredentialKind::Key { path } = &credential.kind else { continue };
        if path.is_empty() || store.credential_sync_key_id(&credential.id)?.is_some() {
            continue;
        }
        let passphrase = Zeroizing::new(vault.and_then(|vault| {
            wqshell_hosts::saved_key_passphrase(
                vault, path, Some(&wqshell_hosts::credential_passphrase_key(&credential.id)),
            ).ok().flatten()
        }));
        if let Ok(key_id) = wqshell_ssh::generated_key::shared_key_id(Path::new(path), passphrase.as_deref()) {
            store.register_credential_key_id(&credential, &key_id)?;
        }
    }
    let (current, local) = capture_pending(store, &history, &device)?;
    let mut backend: Box<dyn Backend> = match location {
        Location::Folder(path) => Box::new(backend::Folder(
            path.join("wqshell-sync-v1"),
            device.clone(),
        )),
        Location::Gist(id) => Box::new(backend::Gist::with_proxy(id, &token, proxy.clone())?),
        Location::WebDav { address, username } => Box::new(cloud::Cloud::new(
            cloud::Service::WebDav {
                root: cloud::root(address)?,
                username,
                password: &token,
            },
            &device,
            &proxy,
        )?),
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
            &device,
            &proxy,
        )?),
        Location::GoogleDrive => Box::new(cloud::Cloud::new(
            cloud::Service::GoogleDrive(&token),
            &device,
            &proxy,
        )?),
        Location::OneDrive => Box::new(cloud::Cloud::new(
            cloud::Service::OneDrive(&token),
            &device,
            &proxy,
        )?),
    };
    let report = synchronize(
        store,
        &history,
        &device,
        &mut *backend,
        password,
        resolution,
        current,
        local,
        join,
    )?;
    if matches!(report.outcome, Outcome::Updated { .. }) {
        let _ = config::record_success(path);
    }
    Ok(report)
}

fn synchronize(
    store: &Store,
    history: &History,
    device: &str,
    backend: &mut dyn Backend,
    password: &str,
    resolution: Option<Resolution>,
    current: wqshell_hosts::sync::Snapshot,
    local: git2::Oid,
    join: Option<&BTreeSet<git2::Oid>>,
) -> Result<Report> {
    for attempt in 0..3 {
        let envelopes = backend.fetch()?;
        if join.is_some() && envelopes.is_empty() {
            anyhow::bail!(
                "{}",
                crate::i18n::t!("No existing sync data was found at this location.")
            );
        }
        let mut heads = BTreeSet::new();
        let mut ciphers = BTreeMap::new();
        for envelope in &envelopes {
            let salt = envelope
                .get(8..24)
                .context("truncated synchronization file")?;
            if !ciphers.contains_key(salt) {
                ensure!(
                    ciphers.len() < 16,
                    "too many synchronization encryption keys"
                );
                ciphers.insert(salt.to_vec(), Encryption::new(password, Some(envelope))?);
            }
            heads.insert(history.unpack(&ciphers[salt].open(envelope)?)?);
        }
        let mut versions = heads.clone();
        versions.insert(local);
        let empty = BTreeMap::new();
        let choices = resolution
            .as_ref()
            .filter(|resolution| resolution.versions == versions)
            .map_or(&empty, |resolution| &resolution.choices);
        let mut head = local;
        let mut snapshot = current.clone();
        for remote in &heads {
            let mut obsolete = false;
            for candidate in &versions {
                if history.descends_from(*candidate, *remote)? {
                    obsolete = true;
                    break;
                }
            }
            if obsolete {
                continue;
            }
            let remote_id = remote.to_string();
            let branch_choices = choices
                .iter()
                .filter(|(path, _)| path.first() == Some(&remote_id))
                .map(|(path, side)| (path[1..].to_vec(), *side))
                .collect();
            match history.reconcile(head, *remote, device, &branch_choices)? {
                Reconcile::Ready {
                    head: merged,
                    snapshot: next,
                } => {
                    head = merged;
                    snapshot = next;
                }
                Reconcile::Conflict(mut conflict) => {
                    if let Merge::Conflicts(conflicts) = &mut conflict {
                        let remote_snapshot = history.snapshot(*remote)?;
                        for conflict in conflicts {
                            if conflict.object_name.is_none() {
                                conflict.object_name = object_name(&snapshot, &conflict.path)
                                    .or_else(|| object_name(&remote_snapshot, &conflict.path));
                            }
                            conflict.path.insert(0, remote_id.clone());
                        }
                    }
                    return Ok(Report {
                        outcome: Outcome::Conflict(conflict),
                        versions,
                    });
                }
            }
        }
        if join.is_some_and(|confirmed| *confirmed != versions) {
            return Ok(Report {
                outcome: Outcome::JoinPreview {
                    hosts: snapshot.hosts.len(),
                    groups: snapshot.groups.len(),
                },
                versions,
            });
        }
        if !heads.contains(&head) {
            let new_cipher;
            let cipher = if let Some(cipher) = ciphers.values().next() {
                cipher
            } else {
                new_cipher = Encryption::new(password, None)?;
                &new_cipher
            };
            let pack = Zeroizing::new(history.pack(head)?);
            match backend.publish(head, &cipher.seal(&pack)?) {
                Ok(()) => {}
                Err(error) if error.is::<backend::ConcurrentPublish>() && attempt < 2 => continue,
                Err(error) => return Err(error),
            }
        }
        if !store.apply_sync_snapshot(&current, &snapshot)? {
            return Ok(Report {
                outcome: Outcome::LocalChanged,
                versions,
            });
        }
        history.set_head(head)?;
        return Ok(Report {
            outcome: Outcome::Updated {
                #[cfg(test)]
                entries: history.entries()?,
                changed: current != snapshot,
            },
            versions,
        });
    }
    unreachable!("the last synchronization attempt returns its result")
}

fn object_name(snapshot: &wqshell_hosts::sync::Snapshot, path: &[String]) -> Option<String> {
    let id = path.get(1)?;
    match path.first()?.as_str() {
        "hosts" => snapshot.hosts.get(id).map(|host| host.name.clone()),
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

fn disconnect(path: &Path) -> Result<()> {
    let (_lock, _, _) = open_history(path)?;
    fs::remove_file(path.join("location.json"))?;
    Ok(())
}

#[cfg(test)]
pub fn entries(path: &Path) -> Result<Vec<Entry>> {
    let (_lock, history, _) = open_history(path)?;
    history.entries()
}

#[cfg(test)]
pub fn restore(store: &Store, path: &Path, id: git2::Oid) -> Result<Vec<Entry>> {
    let (_lock, history, device) = open_history(path)?;
    let (current, _) = capture_pending(store, &history, &device)?;
    let restored = history.snapshot(id)?;
    ensure!(
        store.apply_sync_snapshot(&current, &restored)?,
        "configuration changed during restore"
    );
    history.capture(&restored, &device, "restore", None)?;
    history.entries()
}

fn capture_pending(
    store: &Store,
    history: &History,
    device: &str,
) -> Result<(wqshell_hosts::sync::Snapshot, git2::Oid)> {
    store.enable_sync_recording()?;
    loop {
        let (snapshot, changes) = store.read_sync_changes()?;
        if changes.is_empty() {
            let head = history.capture(&snapshot, device, "save", None)?;
            return Ok((snapshot, head));
        }
        for (id, time, snapshot) in changes {
            history.capture(&snapshot, device, "save", Some(time))?;
            store.acknowledge_sync_change(id)?;
        }
    }
}

#[cfg(test)]
mod tests;

pub fn background(store: &Store, secrets: &dyn wqshell_hosts::SecretStore) -> Result<bool> {
    let Some(root) = config::root() else {
        return Ok(false);
    };
    if !root
        .parent()
        .is_some_and(|data| store.uses_database(&data.join("hosts.db")))
    {
        return Ok(false);
    }
    let Some(settings) = config::load(&root)?.filter(|settings| settings.automatic) else {
        return Ok(false);
    };
    let (password, mut token) = config::secrets(secrets, &settings.location)?;
    let report = run_authorized(
        store,
        &root,
        &settings.location,
        &password,
        &mut token,
        Some(secrets),
        None,
    )?;
    Ok(matches!(
        report.outcome,
        Outcome::Updated { changed: true, .. }
    ))
}
