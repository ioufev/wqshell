//! Portable connection objects and three-way merge rules shared by sync backends.
use std::collections::{BTreeMap, BTreeSet};

use anyhow::{Context, Result, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::{ForwardDirection, Group};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Connection {
    pub address: String,
    pub port: u16,
    pub username: String,
    pub jump_host_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_key_name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shared_key_id: Option<String>,
}

impl Connection {
    pub(crate) fn same_endpoint(&self, other: &Self) -> bool {
        self.address == other.address
            && self.port == other.port
            && self.username == other.username
            && self.jump_host_id == other.jump_host_id
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub http_alias: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_override: Option<String>,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    pub group_id: Option<String>,
    pub sort_order: i64,
    pub connection: Connection,
    pub bookmarks: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Forward {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub name: String,
    pub host_id: String,
    pub direction: ForwardDirection,
    pub listen_host: String,
    pub listen_port: u16,
    pub target_host: String,
    pub target_port: u16,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Favorite {
    pub name: String,
    pub command: String,
    pub host_id: Option<String>,
    pub sort_order: i64,
}
impl Favorite {
    pub fn validate(&self, id: &str) -> Result<()> {
        ensure!(
            !id.is_empty()
                && id.len() <= 128
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_')),
            "invalid command ID"
        );
        ensure!(
            self.name.len() <= 512
                && !self.name.chars().any(char::is_control)
                && !self.command.trim().is_empty()
                && self.command.len() <= 16384
                && !self
                    .command
                    .chars()
                    .any(|c| c.is_control() && !matches!(c, '\n' | '\t')),
            "invalid favorite command"
        );
        Ok(())
    }
}
pub type Favorites = BTreeMap<String, Favorite>;

#[derive(Debug, Default, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Snapshot {
    pub groups: BTreeMap<String, Group>,
    pub hosts: BTreeMap<String, Host>,
    pub forwards: BTreeMap<String, Forward>,
    #[serde(default)]
    pub shared_keys: BTreeMap<String, SharedKey>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub favorites: Favorites,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SharedKey {
    pub name: String,
}

pub(crate) fn valid_key_id(id: &str) -> bool {
    id.len() == 43
        && id
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

impl Snapshot {
    pub fn validate(&self) -> Result<()> {
        for (id, item) in &self.favorites {
            item.validate(id)?;
            ensure!(
                item.host_id
                    .as_ref()
                    .is_none_or(|h| self.hosts.contains_key(h)),
                "command references missing host"
            );
        }
        for (id, key) in &self.shared_keys {
            ensure!(
                valid_key_id(id) && !key.name.trim().is_empty(),
                "invalid shared key"
            );
        }
        for (id, group) in &self.groups {
            ensure!(!id.is_empty() && group.id == *id, "invalid group ID");
            ensure!(!group.name.trim().is_empty(), "empty group name");
            validate_chain(id, |id| self.groups.get(id).map(|g| g.parent_id.as_deref()))?;
        }
        for (id, host) in &self.hosts {
            ensure!(
                !id.is_empty() && !host.name.trim().is_empty(),
                "invalid host"
            );
            ensure!(
                !host.connection.address.trim().is_empty() && host.connection.port != 0,
                "invalid host endpoint"
            );
            ensure!(
                host.connection
                    .shared_key_name
                    .as_ref()
                    .is_none_or(|name| !name.trim().is_empty()),
                "empty shared key name for host {id}"
            );
            if let Some(key) = &host.connection.shared_key_id {
                ensure!(
                    self.shared_keys.contains_key(key),
                    "host {id} references missing shared key"
                );
            }
            if let Some(group) = &host.group_id {
                ensure!(
                    self.groups.contains_key(group),
                    "host {id} references missing group {group}"
                );
            }
            validate_chain(id, |id| {
                self.hosts
                    .get(id)
                    .map(|h| h.connection.jump_host_id.as_deref())
            })?;
            ensure!(
                host.bookmarks.len() <= crate::DIRECTORY_BOOKMARK_LIMIT,
                "too many bookmarks for host {id}"
            );
            ensure!(
                host.bookmarks
                    .iter()
                    .all(|path| !path.is_empty() && !path.contains('\0'))
                    && host.bookmarks.iter().collect::<BTreeSet<_>>().len() == host.bookmarks.len(),
                "invalid bookmarks for host {id}"
            );
        }
        for (id, rule) in &self.forwards {
            ensure!(
                !id.is_empty() && self.hosts.contains_key(&rule.host_id),
                "forward {id} references missing host"
            );
            ensure!(
                (rule.direction == ForwardDirection::Http || rule.listen_port != 0)
                    && (rule.direction == ForwardDirection::Dynamic
                        || (rule.target_port != 0 && !rule.target_host.trim().is_empty())),
                "invalid forward {id}"
            );
        }
        Ok(())
    }
}

fn validate_chain<'a>(id: &'a str, next: impl Fn(&str) -> Option<Option<&'a str>>) -> Result<()> {
    let mut seen = BTreeSet::new();
    let mut cursor = Some(id);
    while let Some(id) = cursor {
        ensure!(
            seen.insert(id),
            "cyclic connection or group reference at {id}"
        );
        cursor = next(id).with_context(|| format!("missing reference {id}"))?;
    }
    Ok(())
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Conflict {
    pub path: Vec<String>,
    pub object_name: Option<String>,
    pub base: Option<Value>,
    pub local: Option<Value>,
    pub remote: Option<Value>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Local,
    Remote,
}

#[derive(Debug)]
pub enum Merge {
    Clean(Snapshot),
    Conflicts(Vec<Conflict>),
    InvalidReferences(String),
}

/// Three-way merge from a common ancestor. A host's connection parameters and
/// a forwarding rule are atomic because combining their fields changes meaning.
pub fn merge(
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    resolutions: &BTreeMap<Vec<String>, Side>,
) -> Result<Merge> {
    // Keep empty wire snapshots readable by clients predating favorites.
    // Merging always needs an object so independent first additions combine.
    fn merge_input(snapshot: &Snapshot) -> Result<Value> {
        let mut value = serde_json::to_value(snapshot)?;
        if snapshot.favorites.is_empty() {
            value["favorites"] = serde_json::json!({});
        }
        Ok(value)
    }
    let base_value = merge_input(base)?;
    let local_value = merge_input(local)?;
    let remote_value = merge_input(remote)?;
    let mut conflicts = Vec::new();
    let result = merge_value(
        Some(&base_value),
        Some(&local_value),
        Some(&remote_value),
        &mut Vec::new(),
        resolutions,
        &mut conflicts,
    );
    if !conflicts.is_empty() {
        return Ok(Merge::Conflicts(conflicts));
    }
    let mut snapshot: Snapshot = serde_json::from_value(result.context("empty merged snapshot")?)?;
    resolve_missing_host_groups(
        &mut snapshot,
        base,
        local,
        remote,
        resolutions,
        &mut conflicts,
    )?;
    if !conflicts.is_empty() {
        return Ok(Merge::Conflicts(conflicts));
    }
    Ok(match snapshot.validate() {
        Ok(()) => Merge::Clean(snapshot),
        Err(error) => Merge::InvalidReferences(error.to_string()),
    })
}

// A host move can merge cleanly as JSON even when the other device deleted
// the destination group. Resolve the relationship before applying the result.
fn resolve_missing_host_groups(
    snapshot: &mut Snapshot,
    base: &Snapshot,
    local: &Snapshot,
    remote: &Snapshot,
    resolutions: &BTreeMap<Vec<String>, Side>,
    conflicts: &mut Vec<Conflict>,
) -> Result<()> {
    let missing: Vec<_> = snapshot
        .hosts
        .iter()
        .filter_map(|(id, host)| {
            let group = host.group_id.as_ref()?;
            (!snapshot.groups.contains_key(group)).then(|| id.clone())
        })
        .collect();
    for id in missing {
        let path = vec!["hosts".to_owned(), id.clone(), "group_id".to_owned()];
        let Some(side) = resolutions.get(&path) else {
            let group_option = |source: &Snapshot| {
                source.hosts.get(&id).map(|host| {
                    let group = host.group_id.as_ref().and_then(|id| source.groups.get(id));
                    serde_json::json!({ "host": host.name, "group": group.map(|group| &group.name) })
                })
            };
            conflicts.push(Conflict {
                object_name: snapshot.hosts.get(&id).map(|host| host.name.clone()),
                path,
                base: group_option(base),
                local: group_option(local),
                remote: group_option(remote),
            });
            continue;
        };
        let source = match side {
            Side::Local => local,
            Side::Remote => remote,
        };
        let host = source
            .hosts
            .get(&id)
            .context("selected host no longer exists")?;
        snapshot
            .hosts
            .get_mut(&id)
            .context("missing merged host")?
            .group_id = host.group_id.clone();
        let mut parent = host.group_id.as_deref();
        while let Some(id) = parent {
            if snapshot.groups.contains_key(id) {
                break;
            }
            let group = source
                .groups
                .get(id)
                .context("selected group no longer exists")?;
            snapshot.groups.insert(id.to_owned(), group.clone());
            parent = group.parent_id.as_deref();
        }
    }
    Ok(())
}

fn merge_value(
    base: Option<&Value>,
    local: Option<&Value>,
    remote: Option<&Value>,
    path: &mut Vec<String>,
    resolutions: &BTreeMap<Vec<String>, Side>,
    conflicts: &mut Vec<Conflict>,
) -> Option<Value> {
    if local == remote || remote == base {
        return local.cloned();
    }
    if local == base {
        return remote.cloned();
    }
    // Two devices can independently register the same key with different labels.
    // The remote label wins on first contact, while subsequent renames merge normally.
    if matches!(path.as_slice(), [kind, _] if kind == "shared_keys")
        && base.is_none()
        && local.is_some()
        && remote.is_some()
    {
        return remote.cloned();
    }
    let atomic = matches!(path.as_slice(), [kind, _] if kind == "forwards" || kind == "favorites")
        || matches!(path.as_slice(), [kind, _, field] if kind == "hosts" && field == "connection");
    if !atomic
        && let (Some(Value::Object(base)), Some(Value::Object(local)), Some(Value::Object(remote))) =
            (base, local, remote)
    {
        let keys: BTreeSet<_> = base
            .keys()
            .chain(local.keys())
            .chain(remote.keys())
            .collect();
        let mut merged = serde_json::Map::new();
        for key in keys {
            path.push(key.clone());
            let value = merge_value(
                base.get(key),
                local.get(key),
                remote.get(key),
                path,
                resolutions,
                conflicts,
            );
            path.pop();
            if let Some(value) = value {
                merged.insert(key.clone(), value);
            }
        }
        return Some(Value::Object(merged));
    }
    match resolutions.get(path) {
        Some(Side::Local) => local.cloned(),
        Some(Side::Remote) => remote.cloned(),
        None => {
            conflicts.push(Conflict {
                path: path.clone(),
                object_name: None,
                base: base.cloned(),
                local: local.cloned(),
                remote: remote.cloned(),
            });
            None
        }
    }
}
