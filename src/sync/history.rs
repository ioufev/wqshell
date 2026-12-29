use std::{collections::BTreeMap, io::Write, path::Path};

use anyhow::{Context, Result, bail, ensure};
#[cfg(test)]
use git2::{Buf, Signature};
use git2::{ErrorCode, ObjectType, Oid, Repository};
#[cfg(test)]
use serde::{Deserialize, Serialize};
use wqshell_hosts::sync::Snapshot;

const HEAD: &str = "refs/heads/connections";
const MAX_RECORD: usize = 1024 * 1024;
pub const MAX_PACK: usize = 16 * 1024 * 1024;

pub struct History(Repository);

#[cfg(test)]
#[derive(Debug, Serialize, Deserialize)]
pub struct Revision {
    pub device: String,
    pub number: u64,
    pub action: String,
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

    #[cfg(test)]
    pub fn set_head(&self, head: Oid) -> Result<()> {
        self.0
            .reference(HEAD, head, true, "wqshell synchronization")?;
        Ok(())
    }

    #[cfg(test)]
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
            ("favorites", self.records(&snapshot.favorites)?),
            ("shared_keys", self.records(&snapshot.shared_keys)?),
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
            Signature::new(
                "wqshell",
                "sync@wqshell.invalid",
                &git2::Time::new(seconds, 0),
            )?
        } else {
            Signature::now("wqshell", "sync@wqshell.invalid")?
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

    #[cfg(test)]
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
                    .name()?
                    .strip_suffix(".json")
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
            favorites: if tree.get_name("favorites").is_some() {
                self.read_records(&tree, "favorites")?
            } else {
                BTreeMap::new()
            },
            shared_keys: if tree.get_name("shared_keys").is_some() {
                self.read_records(&tree, "shared_keys")?
            } else {
                BTreeMap::new()
            },
        };
        snapshot.validate()?;
        Ok(snapshot)
    }

    #[cfg(test)]
    fn revision(&self, id: Oid) -> Result<Revision> {
        Ok(serde_json::from_slice(
            self.0.find_commit(id)?.message_bytes(),
        )?)
    }

    #[cfg(test)]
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

    #[cfg(test)]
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

    pub fn common_snapshot(&self, id: Oid) -> Result<Option<Snapshot>> {
        let Some(local) = self.head()? else {
            return Ok(None);
        };
        if !self.0.odb()?.exists(id) {
            return Ok(None);
        }
        match self.0.merge_base(local, id) {
            Ok(base) => Ok(Some(self.snapshot(base)?)),
            Err(e) if e.code() == ErrorCode::NotFound => Ok(None),
            Err(e) => Err(e.into()),
        }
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

// Decode the old pack in a disposable repository. Never mutate the old local history.
pub fn migrate(path: &Path, bytes: &[u8]) -> Result<(Snapshot, Snapshot, Oid)> {
    let dir = tempfile::tempdir()?;
    let repo = History::open(dir.path())?;
    let head = repo.unpack(bytes)?;
    let mut base = Snapshot::default();
    if path.join("HEAD").is_file() {
        let old = History::open(path)?;
        if let Some(local) = old.head()? {
            repo.0.odb()?.add_disk_alternate(
                path.join("objects")
                    .to_str()
                    .context("invalid history path")?,
            )?;
            match repo.0.merge_base(local, head) {
                Ok(id) => base = repo.snapshot(id)?,
                Err(e) if e.code() == ErrorCode::NotFound => (),
                Err(e) => return Err(e.into()),
            }
        }
    }
    Ok((base, repo.snapshot(head)?, head))
}
