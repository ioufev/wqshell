use std::{collections::BTreeMap, io::Write, path::Path};

use anyhow::{Context, Result, bail, ensure};
use git2::{Buf, ErrorCode, ObjectType, Oid, Repository, Signature, Sort};
use rssh_hosts::sync::{self, Merge, Side, Snapshot};
use serde::{Deserialize, Serialize};

const HEAD: &str = "refs/heads/connections";
const MAX_RECORD: usize = 1024 * 1024;
pub const MAX_PACK: usize = 16 * 1024 * 1024;

pub struct History(Repository);

#[derive(Debug, Serialize, Deserialize)]
pub struct Revision {
    pub device: String,
    pub number: u64,
    pub action: String,
}

pub struct Entry {
    pub id: Oid,
    pub time: i64,
    pub revision: Revision,
    pub changed_objects: Vec<String>,
}

pub enum Reconcile {
    Ready { head: Oid, snapshot: Snapshot },
    Conflict(Merge),
}

impl History {
    pub fn open(path: &Path) -> Result<Self> {
        Ok(Self(if path.join("HEAD").is_file() {
            Repository::open_bare(path)?
        } else {
            Repository::init_bare(path)?
        }))
    }

    pub fn head(&self) -> Result<Option<Oid>> {
        match self.0.refname_to_id(HEAD) {
            Ok(id) => Ok(Some(id)),
            Err(error) if error.code() == ErrorCode::NotFound => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    pub fn set_head(&self, head: Oid) -> Result<()> {
        self.0.reference(HEAD, head, true, "rssh synchronization")?;
        Ok(())
    }

    pub fn commit(
        &self,
        snapshot: &Snapshot,
        parents: &[Oid],
        device: &str,
        action: &str,
        recorded_at: Option<i64>,
    ) -> Result<Oid> {
        snapshot.validate()?;
        let mut root = self.0.treebuilder(None)?;
        for (name, tree) in [
            ("groups", self.records(&snapshot.groups)?),
            ("hosts", self.records(&snapshot.hosts)?),
            ("forwards", self.records(&snapshot.forwards)?),
        ] {
            root.insert(name, tree, 0o040000)?;
        }
        let tree = self.0.find_tree(root.write()?)?;
        let parents = parents
            .iter()
            .map(|id| self.0.find_commit(*id))
            .collect::<Result<Vec<_>, _>>()?;
        let mut number = 0;
        for parent in &parents {
            let mut walk = self.0.revwalk()?;
            walk.push(parent.id())?;
            for id in walk {
                let revision = self.revision(id?)?;
                if revision.device == device {
                    number = number.max(revision.number);
                }
            }
        }
        let message = serde_json::to_string(&Revision {
            device: device.to_owned(),
            number: number.checked_add(1).context("invalid revision number")?,
            action: action.to_owned(),
        })?;
        let signature = if let Some(seconds) = recorded_at {
            Signature::new("rssh", "sync@rssh.invalid", &git2::Time::new(seconds, 0))?
        } else {
            Signature::now("rssh", "sync@rssh.invalid")?
        };
        Ok(self.0.commit(
            None,
            &signature,
            &signature,
            &message,
            &tree,
            &parents.iter().collect::<Vec<_>>(),
        )?)
    }

    fn records<T: Serialize>(&self, records: &BTreeMap<String, T>) -> Result<Oid> {
        let mut tree = self.0.treebuilder(None)?;
        for (id, value) in records {
            ensure!(
                id.len() <= 128
                    && id
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_'),
                "invalid configuration object identifier"
            );
            let json = serde_json::to_vec_pretty(value)?;
            ensure!(
                json.len() <= MAX_RECORD,
                "configuration object is too large"
            );
            tree.insert(format!("{id}.json"), self.0.blob(&json)?, 0o100644)?;
        }
        Ok(tree.write()?)
    }

    fn read_records<T: serde::de::DeserializeOwned>(
        &self,
        tree: &git2::Tree<'_>,
        directory: &str,
    ) -> Result<BTreeMap<String, T>> {
        let entry = tree
            .get_name(directory)
            .context("missing configuration directory")?;
        let tree = self.0.find_tree(entry.id())?;
        tree.iter()
            .map(|entry| {
                ensure!(
                    entry.kind() == Some(ObjectType::Blob),
                    "invalid configuration entry"
                );
                let id = entry
                    .name()
                    .and_then(|name| name.strip_suffix(".json"))
                    .context("invalid configuration object name")?;
                let blob = self.0.find_blob(entry.id())?;
                ensure!(
                    blob.size() <= MAX_RECORD,
                    "configuration object is too large"
                );
                Ok((id.to_owned(), serde_json::from_slice(blob.content())?))
            })
            .collect()
    }

    pub fn snapshot(&self, id: Oid) -> Result<Snapshot> {
        let tree = self.0.find_commit(id)?.tree()?;
        let snapshot = Snapshot {
            groups: self.read_records(&tree, "groups")?,
            hosts: self.read_records(&tree, "hosts")?,
            forwards: self.read_records(&tree, "forwards")?,
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    fn revision(&self, id: Oid) -> Result<Revision> {
        Ok(serde_json::from_slice(
            self.0.find_commit(id)?.message_bytes(),
        )?)
    }

    fn entry(&self, id: Oid) -> Result<Entry> {
        let commit = self.0.find_commit(id)?;
        let current = self.snapshot(id)?;
        let previous = if commit.parent_count() > 0 {
            self.snapshot(commit.parent_id(0)?)?
        } else {
            Snapshot::default()
        };
        let mut changed_objects = Vec::new();
        changed_names(
            &previous.hosts,
            &current.hosts,
            |host| host.name.clone(),
            &mut changed_objects,
        );
        changed_names(
            &previous.groups,
            &current.groups,
            |group| group.name.clone(),
            &mut changed_objects,
        );
        changed_names(
            &previous.forwards,
            &current.forwards,
            |rule| {
                let host = current
                    .hosts
                    .get(&rule.host_id)
                    .or_else(|| previous.hosts.get(&rule.host_id));
                format!(
                    "{} :{}",
                    host.map_or(rule.host_id.as_str(), |host| host.name.as_str()),
                    rule.listen_port
                )
            },
            &mut changed_objects,
        );
        Ok(Entry {
            id,
            time: commit.time().seconds(),
            revision: self.revision(id)?,
            changed_objects,
        })
    }

    pub fn entries(&self) -> Result<Vec<Entry>> {
        let Some(head) = self.head()? else {
            return Ok(Vec::new());
        };
        let mut walk = self.0.revwalk()?;
        walk.set_sorting(Sort::TOPOLOGICAL | Sort::TIME)?;
        walk.push(head)?;
        walk.take(100).map(|id| self.entry(id?)).collect()
    }

    pub fn capture(
        &self,
        snapshot: &Snapshot,
        device: &str,
        action: &str,
        recorded_at: Option<i64>,
    ) -> Result<Oid> {
        let current = self.head()?;
        if let Some(current) = current
            && self.snapshot(current)? == *snapshot
        {
            return Ok(current);
        }
        let head = self.commit(
            snapshot,
            &current.into_iter().collect::<Vec<_>>(),
            device,
            action,
            recorded_at,
        )?;
        self.set_head(head)?;
        Ok(head)
    }

    pub fn descends_from(&self, child: Oid, ancestor: Oid) -> Result<bool> {
        Ok(child != ancestor && self.0.graph_descendant_of(child, ancestor)?)
    }

    pub fn reconcile(
        &self,
        local: Oid,
        remote: Oid,
        device: &str,
        resolutions: &BTreeMap<Vec<String>, Side>,
    ) -> Result<Reconcile> {
        let base = match self.0.merge_base(local, remote) {
            Ok(base) if base == local => {
                return Ok(Reconcile::Ready {
                    head: remote,
                    snapshot: self.snapshot(remote)?,
                });
            }
            Ok(base) if base == remote => {
                return Ok(Reconcile::Ready {
                    head: local,
                    snapshot: self.snapshot(local)?,
                });
            }
            Ok(base) => self.snapshot(base)?,
            Err(error) if error.code() == ErrorCode::NotFound => Snapshot::default(),
            Err(error) => return Err(error.into()),
        };
        match sync::merge(
            &base,
            &self.snapshot(local)?,
            &self.snapshot(remote)?,
            resolutions,
        )? {
            Merge::Clean(snapshot) => {
                let head = self.commit(&snapshot, &[local, remote], device, "merge", None)?;
                Ok(Reconcile::Ready { head, snapshot })
            }
            conflict => Ok(Reconcile::Conflict(conflict)),
        }
    }

    pub fn pack(&self, head: Oid) -> Result<Vec<u8>> {
        let mut walk = self.0.revwalk()?;
        walk.push(head)?;
        let mut builder = self.0.packbuilder()?;
        builder.insert_walk(&mut walk)?;
        let mut buffer = Buf::new();
        builder.write_buf(&mut buffer)?;
        ensure!(
            buffer.len() <= MAX_PACK,
            "configuration history is too large to sync"
        );
        let mut result = Vec::with_capacity(buffer.len() + 20);
        result.extend_from_slice(head.as_bytes());
        result.extend_from_slice(&buffer);
        Ok(result)
    }

    pub fn unpack(&self, bytes: &[u8]) -> Result<Oid> {
        if bytes.len() < 32 || bytes.len() > MAX_PACK + 20 {
            bail!("invalid configuration history size");
        }
        let (head, pack) = bytes.split_at(20);
        let head = Oid::from_bytes(head)?;
        if !self.0.odb()?.exists(head) {
            let odb = self.0.odb()?;
            let mut writer = odb.packwriter()?;
            writer.write_all(pack)?;
            writer.commit()?;
        }
        self.snapshot(head)?;
        Ok(head)
    }
}

fn changed_names<T: Eq>(
    previous: &BTreeMap<String, T>,
    current: &BTreeMap<String, T>,
    name: impl Fn(&T) -> String,
    changes: &mut Vec<String>,
) {
    let ids: std::collections::BTreeSet<_> = previous.keys().chain(current.keys()).collect();
    for id in ids {
        let before = previous.get(id);
        let after = current.get(id);
        if before != after
            && let Some(record) = after.or(before)
        {
            changes.push(name(record));
        }
    }
}
