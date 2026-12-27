use super::{archive_member, join_posix, valid_remote_name};
use anyhow::Context as _;
use serde::{Deserialize, Serialize};
use std::{path::Path, sync::Arc, time::SystemTime};
use wqshell_sftp::{
    DownloadCheckpoint, SavedProgress, Sftp, TransferChanged, UploadCheckpoint, UploadTarget,
};

#[derive(Serialize, Deserialize)]
pub(super) struct Item {
    pub path: String,
    pub source: Option<(u64, SystemTime)>,
    pub expected: Option<UploadTarget>,
}

#[derive(Clone, Default, Serialize, Deserialize)]
pub(super) struct Cursor {
    pub next: usize,
    pub partial: Option<SavedProgress>,
}

pub(super) struct Upload {
    items: Vec<Item>,
    next: usize,
    saved: Option<SavedProgress>,
    current: UploadCheckpoint,
}

impl Upload {
    pub fn new(items: Vec<Item>, cursor: Cursor) -> Option<Self> {
        if !items.first()?.path.is_empty() || items[0].source.is_some() || cursor.next > items.len()
        {
            return None;
        }
        if cursor.partial.is_some() && items.get(cursor.next)?.source.is_none() {
            return None;
        }
        let mut dirs = std::collections::HashSet::new();
        for (i, item) in items.iter().enumerate() {
            if i > 0 {
                let (parent, name) = item.path.rsplit_once('/').unwrap_or(("", &item.path));
                if item.path.starts_with('/')
                    || !dirs.contains(parent)
                    || !valid_remote_name(name)
                    || Path::new(name).components().count() != 1
                    || Path::new(name).file_name()? != name
                {
                    return None;
                }
            }
            if item.source.is_none() {
                dirs.insert(item.path.as_str());
            }
        }
        Some(Self {
            items,
            next: cursor.next,
            saved: cursor.partial,
            current: Default::default(),
        })
    }

    pub fn total(&self) -> u64 {
        self.items
            .iter()
            .filter_map(|i| i.source.map(|s| s.0))
            .sum()
    }

    pub async fn cancel(&mut self, sftp: &Arc<Sftp>, root: &str) -> anyhow::Result<()> {
        if let Some(saved) = &self.saved
            && let Some(item) = self.items.get(self.next)
        {
            let (mut state, _) = saved.upload(&join_posix(root, &item.path), sftp)?;
            state.cancel(sftp).await?;
            self.saved = None;
        }
        self.current.cancel(sftp).await
    }

    pub async fn run(
        &mut self,
        sftp: &Arc<Sftp>,
        local: &Path,
        remote: &str,
        job: &super::Job,
        record: impl Fn(&Cursor) -> anyhow::Result<()> + Send + Sync + 'static,
        mut report: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        job.save_plan(&self.items)?;
        let record = Arc::new(record);
        if self.next == 0 {
            record(&Cursor::default())?;
        }
        let mut done = 0;
        for (index, item) in self.items.iter().enumerate() {
            let path = if index == 0 {
                local.to_owned()
            } else {
                local.join(&item.path)
            };
            let target = if index == 0 {
                remote.to_owned()
            } else {
                join_posix(remote, &item.path)
            };
            if index < self.next
                && let Some((size, _)) = item.source
            {
                let existing = sftp.upload_target(&target).await?;
                anyhow::ensure!(
                    existing.is_some_and(
                        |t| t.regular && t.stamp.is_some_and(|stamp| stamp.size == size)
                    ),
                    TransferChanged
                );
                done += size;
                continue;
            }
            let meta = tokio::fs::symlink_metadata(&path).await?;
            if let Some((size, time)) = item.source {
                anyhow::ensure!(
                    meta.is_file() && (meta.len(), meta.modified()?) == (size, time),
                    TransferChanged
                );
                if let Some(saved) = &self.saved {
                    let (state, expected) = saved.upload(&target, sftp)?;
                    anyhow::ensure!(expected == item.expected, TransferChanged);
                    self.current = state;
                    self.saved = None;
                }
                let save = record.clone();
                self.current.record = Some(Box::new(move |progress| {
                    save(&Cursor {
                        next: index,
                        partial: Some(progress.clone()),
                    })
                }));
                sftp.upload_resumable(
                    &path,
                    &target,
                    item.expected.as_ref(),
                    &mut self.current,
                    |n| report(done + n),
                )
                .await
                .with_context(|| target.clone())?;
                self.current = Default::default();
                done += size;
            } else {
                anyhow::ensure!(meta.is_dir(), TransferChanged);
                let existing = sftp.upload_target(&target).await?;
                if index < self.next || item.expected.is_some() {
                    anyhow::ensure!(existing.is_some_and(|t| t.directory), TransferChanged);
                    if index < self.next {
                        continue;
                    }
                } else {
                    anyhow::ensure!(existing.is_none(), TransferChanged);
                    sftp.create_dir(&target).await?;
                }
            }
            self.next = index + 1;
            record(&Cursor {
                next: self.next,
                partial: None,
            })?;
            report(done);
        }
        Ok(done)
    }
}

// Keep archive staging private and alive across pauses within this session.
#[derive(Default)]
pub(super) struct Archive {
    staging: Option<tempfile::TempDir>,
    manifest: Option<Vec<(String, bool, u64, Option<u64>)>>,
    next: usize,
    current: DownloadCheckpoint,
}

impl Archive {
    #[cfg(test)]
    async fn run(
        &mut self,
        sftp: &Sftp,
        remote: &str,
        local: &Path,
        report: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        self.run_inner(sftp, remote, local, None, report).await
    }

    pub(super) async fn run_inner(
        &mut self,
        sftp: &Sftp,
        remote: &str,
        local: &Path,
        conflict: Option<super::download::Conflict>,
        mut report: impl FnMut(u64),
    ) -> anyhow::Result<u64> {
        anyhow::ensure!(
            conflict.is_some() || !local.try_exists()?,
            super::t!("The download destination already exists.")
        );
        let mut pending = vec![String::new()];
        let mut entries = Vec::new();
        while let Some(relative) = pending.pop() {
            let dir = if relative.is_empty() {
                remote.to_owned()
            } else {
                join_posix(remote, &relative)
            };
            let mut children = sftp.list_dir(&dir).await?;
            children.sort_by(|a, b| a.name.cmp(&b.name));
            for entry in children {
                let name = archive_member(&entry.name)?;
                anyhow::ensure!(
                    !entry.is_symlink
                        && !entry
                            .permissions
                            .as_ref()
                            .is_some_and(|p| p.starts_with('?')),
                    "unsupported archive member: {name}"
                );
                let child = if relative.is_empty() {
                    name.to_owned()
                } else {
                    join_posix(&relative, name)
                };
                if entry.is_dir {
                    pending.push(child.clone());
                }
                entries.push((child, entry.is_dir, entry.size, entry.modified));
            }
        }
        if let Some(before) = &self.manifest {
            anyhow::ensure!(before == &entries, TransferChanged);
        }
        if self.staging.is_none() {
            let staging =
                tempfile::tempdir_in(local.parent().context("missing download directory")?)?;
            let root = staging.path().join(archive_member(
                remote.rsplit('/').next().unwrap_or_default(),
            )?);
            std::fs::create_dir(root)?;
            self.staging = Some(staging);
        }
        let root = self
            .staging
            .as_ref()
            .unwrap()
            .path()
            .join(remote.rsplit('/').next().unwrap());
        let entries = self.manifest.get_or_insert(entries);
        let mut done = 0;
        for (index, (path, dir, size, _)) in entries.iter().enumerate() {
            let child = root.join(path);
            if index >= self.next {
                if *dir {
                    std::fs::create_dir(&child)?;
                } else {
                    anyhow::ensure!(!child.try_exists()?, TransferChanged);
                    let bytes = sftp
                        .download_resumable(
                            &join_posix(remote, path),
                            &child,
                            &mut self.current,
                            |n| report(done + n),
                        )
                        .await?;
                    anyhow::ensure!(bytes == *size, TransferChanged);
                    self.current = Default::default();
                }
                self.next = index + 1;
            }
            if !dir {
                done += size;
            }
        }
        if let Some(policy) = conflict {
            super::download::publish(&root, local, policy).await?;
            return Ok(done);
        }
        let archive = tempfile::NamedTempFile::new_in(local.parent().unwrap_or(Path::new(".")))?;
        super::pack_directory(&root, archive.path()).await?;
        let size = archive.as_file().metadata()?.len();
        archive
            .persist_noclobber(local)
            .map_err(|error| error.error)?;
        Ok(size)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_plan_rejects_escaping_paths_missing_parents_and_invalid_offsets() {
        let dir = |s: &str| Item {
            path: s.into(),
            source: None,
            expected: None,
        };
        for path in ["/file", "../file", "..", "a/b", "a//b"] {
            assert!(Upload::new(vec![dir(""), dir(path)], Default::default()).is_none());
        }
        assert!(
            Upload::new(
                vec![dir("")],
                Cursor {
                    next: 2,
                    partial: None
                }
            )
            .is_none()
        );
    }

    #[tokio::test]
    #[ignore = "requires isolated loopback OpenSSH SFTP and a shared temporary directory"]
    async fn directory_resume_round_trip() -> anyhow::Result<()> {
        use crate::sftp::{journal::Journal, packed_upload::PackedItem};
        let sftp = Arc::new(
            wqshell_sftp::connect(
                &std::env::var("WQSHELL_TEST_HOST")?,
                std::env::var("WQSHELL_TEST_PORT")?.parse()?,
                &std::env::var("WQSHELL_TEST_USER")?,
                wqshell_sftp::Auth::Key {
                    path: std::env::var("WQSHELL_TEST_KEY")?.into(),
                    passphrase: None,
                },
            )
            .await?,
        );
        let temp = tempfile::tempdir_in(std::env::var("WQSHELL_TEST_DIR")?)?;
        let source = temp.path().join("source/tree");
        let dest = temp.path().join("target/tree");
        std::fs::create_dir_all(source.join("empty"))?;
        std::fs::create_dir_all(&dest)?;
        std::fs::write(source.join("a"), b"first")?;
        std::fs::write(source.join("b"), vec![19; 6 * 1024 * 1024])?;
        std::fs::write(dest.join("a"), b"old")?;
        let remote = dest.to_str().unwrap();
        let inspect = || {
            PackedItem::inspect(
                source.clone(),
                &sftp,
                Some(dest.parent().unwrap().to_str().unwrap().to_string()),
            )
        };
        let mut items = vec![];
        inspect().await?.collect(String::new(), true, &mut items);
        let mut upload = Upload::new(items, Default::default()).unwrap();
        let pause = tokio::sync::Notify::new();
        let snapshot = serde_json::to_vec(&upload.items)?;
        let saved = Arc::new(std::sync::Mutex::new(Vec::new()));
        let progress = saved.clone();
        let job = Journal::new();
        tokio::select! {
            biased;
            _=pause.notified()=>{}
            result = upload.run(&sftp, &source, remote, &job, move |cursor| {
                *progress.lock().unwrap() = serde_json::to_vec(cursor)?;
                Ok(())
            }, |n| if n > 4*1024*1024+5 {pause.notify_one()}) => panic!("unexpected completion {result:?}"),
        }
        assert_eq!(std::fs::read(dest.join("a"))?, b"first");
        assert!(!dest.join("b").exists());
        drop(upload);
        let cursor = serde_json::from_slice(&saved.lock().unwrap())?;
        let mut upload = Upload::new(serde_json::from_slice(&snapshot)?, cursor).unwrap();
        let mut resumed = None;
        upload
            .run(
                &sftp,
                &source,
                remote,
                &job,
                |_| Ok(()),
                |n| {
                    resumed.get_or_insert(n);
                },
            )
            .await?;
        assert!(resumed.unwrap() >= 4 * 1024 * 1024 + 5);
        assert!(dest.join("empty").is_dir());
        assert!(
            !std::fs::read_dir(&dest)?
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".part"))
        );
        assert_eq!(
            std::fs::read(dest.join("b"))?,
            std::fs::read(source.join("b"))?
        );
        let mut archive = Archive::default();
        let out = temp.path().join("tree.tar.gz");
        tokio::select! {
            biased;
            _=pause.notified()=>{}
            result=archive.run(&sftp,remote,&out,|n|if n>128*1024{pause.notify_one()})=>panic!("unexpected completion {result:?}"),
        }
        assert!(!out.exists());
        std::fs::write(&out, b"another download")?;
        assert!(archive.run(&sftp, remote, &out, |_| {}).await.is_err());
        assert_eq!(std::fs::read(&out)?, b"another download");
        std::fs::remove_file(&out)?;
        let mut resumed = None;
        archive
            .run(&sftp, remote, &out, |n| {
                resumed.get_or_insert(n);
            })
            .await?;
        assert!(resumed.unwrap() > 5);
        let listing = std::process::Command::new("tar")
            .arg("-tzf")
            .arg(&out)
            .output()?;
        assert!(String::from_utf8(listing.stdout)?.contains("tree/empty/"));
        let contents = std::process::Command::new("tar")
            .arg("-xOzf")
            .arg(&out)
            .arg("tree/b")
            .output()?;
        assert_eq!(contents.stdout, std::fs::read(source.join("b"))?);
        let mut items = vec![];
        inspect().await?.collect(String::new(), true, &mut items);
        let mut upload = Upload::new(items, Default::default()).unwrap();
        std::fs::write(dest.join("a"), b"updated by someone else")?;
        assert!(
            upload
                .run(&sftp, &source, remote, &job, |_| Ok(()), |_| {})
                .await
                .unwrap_err()
                .is::<TransferChanged>()
        );
        assert_eq!(std::fs::read(dest.join("a"))?, b"updated by someone else");
        sftp.close().await;
        Ok(())
    }
}
