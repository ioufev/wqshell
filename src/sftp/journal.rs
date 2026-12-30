use super::{Arc, FileCheckpoint, Host, PathBuf, PendingFileTransfer};
use serde::{Deserialize, Serialize};
use wqshell_sftp::SavedProgress;

#[derive(Serialize, Deserialize)]
struct Entry<T> {
    scope: (String, String, u16, String, Option<String>),
    name: String,
    local: PathBuf,
    remote: String,
    total: u64,
    upload: bool,
    elevated: bool,
    progress: T,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum Progress {
    File(SavedProgress),
    Directory(super::directory::Cursor),
}

fn scope(host: &Host) -> (String, String, u16, String, Option<String>) {
    (
        host.id.clone(),
        host.address.clone(),
        host.port,
        host.username.clone(),
        host.jump_host_id.clone(),
    )
}

fn directory() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    dirs::data_dir().map(|p| p.join("wqshell/transfers"))
}

// One transfers pane owns each job, even with duplicate tabs for a host.
static CLAIMS: std::sync::LazyLock<std::sync::Mutex<std::collections::HashSet<PathBuf>>> =
    std::sync::LazyLock::new(Default::default);

impl Drop for Journal {
    fn drop(&mut self) {
        if let Some(path) = &self.path {
            CLAIMS.lock().unwrap().remove(path);
        }
    }
}
pub(super) struct Journal {
    // Display only. Resume always uses the verified checkpoint, never this counter.
    pub(super) observed: std::sync::atomic::AtomicU64,
    path: Option<PathBuf>,
    closed: std::sync::Mutex<bool>,
}
impl Journal {
    pub(super) fn new() -> Arc<Self> {
        let path = directory().map(|p| p.join(format!("{}.json", uuid::Uuid::new_v4())));
        Self::claim(path).unwrap()
    }
    fn claim(path: Option<PathBuf>) -> Option<Arc<Self>> {
        if let Some(p) = &path
            && !CLAIMS.lock().unwrap().insert(p.clone())
        {
            return None;
        }
        Some(Arc::new(Self {
            path,
            observed: Default::default(),
            closed: Default::default(),
        }))
    }
    pub(super) fn save_plan(&self, items: &[super::directory::Item]) -> anyhow::Result<()> {
        let Some(path) = &self.path else {
            return Ok(());
        };
        let closed = self.closed.lock().unwrap();
        anyhow::ensure!(!*closed, "cancelled");
        let plan = path.with_extension("plan");
        if plan.try_exists()? {
            return Ok(());
        }
        let dir = path.parent().unwrap();
        std::fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(&mut file, items)?;
        file.persist_noclobber(plan)?;
        Ok(())
    }

    #[cfg(test)]
    pub(super) fn clear(&self) {
        let _ = self.try_clear();
    }
    pub(super) fn try_clear(&self) -> std::io::Result<()> {
        let mut closed = self.closed.lock().unwrap();
        *closed = true;
        if let Some(path) = &self.path {
            for file in [path.clone(), path.with_extension("plan")] {
                if let Err(error) = std::fs::remove_file(file)
                    && error.kind() != std::io::ErrorKind::NotFound
                {
                    return Err(error);
                }
            }
        }
        Ok(())
    }
}
impl PendingFileTransfer {
    pub(super) fn recorder<T: Serialize + Clone>(
        &self,
        host: &Host,
    ) -> impl Fn(&T) -> anyhow::Result<()> + Send + Sync + use<T> {
        let scope = scope(host);
        let (name, local, remote, total, upload, elevated, job) = (
            self.name.clone(),
            self.local.clone(),
            self.remote.clone(),
            self.total,
            self.upload,
            self.elevated,
            self.job.clone(),
        );
        move |progress| {
            let Some(path) = &job.path else { return Ok(()) };
            let closed = job.closed.lock().unwrap();
            anyhow::ensure!(!*closed, "cancelled");
            let dir = path.parent().unwrap();
            std::fs::create_dir_all(dir)?;
            let mut file = tempfile::NamedTempFile::new_in(dir)?;
            serde_json::to_writer(
                &mut file,
                &Entry {
                    scope: scope.clone(),
                    name: name.clone(),
                    local: local.clone(),
                    remote: remote.clone(),
                    total,
                    upload,
                    elevated,
                    progress: progress.clone(),
                },
            )?;
            file.persist(path)?;
            Ok(())
        }
    }
}
pub(super) fn load(host: &Host) -> Vec<PendingFileTransfer> {
    let Some(dir) = directory().and_then(|p| std::fs::read_dir(p).ok()) else {
        return Vec::new();
    };
    load_from(host, dir)
}

fn load_from(host: &Host, dir: std::fs::ReadDir) -> Vec<PendingFileTransfer> {
    dir.flatten()
        .filter_map(|f| {
            let path = f.path();
            if path.extension()?.to_str()? != "json"
                || !f.file_type().ok()?.is_file()
                || f.metadata().ok()?.len() > 65536
            {
                return None;
            }
            uuid::Uuid::parse_str(path.file_stem()?.to_str()?).ok()?;
            let job = Journal::claim(Some(path.clone()))?;
            let e: Entry<Progress> = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            if e.scope != scope(host) || !e.local.is_absolute() || !e.remote.starts_with('/') {
                return None;
            }
            let checkpoint = match e.progress {
                Progress::File(progress) => FileCheckpoint::Saved(progress),
                Progress::Directory(cursor) if e.upload => {
                    let plan = path.with_extension("plan");
                    let meta = plan.symlink_metadata().ok()?;
                    if !meta.is_file() || meta.len() > 128 * 1024 * 1024 {
                        return None;
                    }
                    let items = serde_json::from_slice(&std::fs::read(plan).ok()?).ok()?;
                    FileCheckpoint::Folder(super::directory::Upload::new(items, cursor)?)
                }
                _ => return None,
            };
            Some(PendingFileTransfer {
                job,
                name: e.name,
                local: e.local,
                remote: e.remote,
                total: e.total,
                upload: e.upload,
                elevated: e.elevated,
                checkpoint: Arc::new(tokio::sync::Mutex::new(checkpoint)),
            })
        })
        .collect()
}

#[test]
fn jobs_are_exclusive_and_cancellation_removes_only_one() {
    let dir = tempfile::tempdir().unwrap();
    let a = dir.path().join("a");
    let b = dir.path().join("b");
    for p in [&a, &b] {
        std::fs::write(p, b"test").unwrap();
    }
    let first = Journal::claim(Some(a.clone())).unwrap();
    let second = Journal::claim(Some(b.clone())).unwrap();
    assert!(Journal::claim(Some(a.clone())).is_none());
    first.clear();
    assert!(!a.exists() && b.exists());
    drop(second);
    assert!(Journal::claim(Some(b)).is_some());
}

#[test]
fn restart_reloads_only_matching_jobs_and_discard_is_final() {
    let tmp = tempfile::tempdir().unwrap();
    let host = Host::new("test", "localhost", "alice");
    let load = |h: &Host| load_from(h, std::fs::read_dir(tmp.path()).unwrap());
    for n in 0..2 {
        let progress:SavedProgress=serde_json::from_value(serde_json::json!({
            "Download":[tmp.path().join(format!(".wqshell-{n}.part")),{"size":123,"modified":3},null]
        })).unwrap();
        let pending = PendingFileTransfer {
            name: n.to_string(),
            local: tmp.path().join(n.to_string()),
            remote: format!("/tmp/{n}"),
            total: 123,
            upload: false,
            elevated: false,
            job: Journal::claim(Some(
                tmp.path().join(format!("{}.json", uuid::Uuid::new_v4())),
            ))
            .unwrap(),
            checkpoint: Arc::new(tokio::sync::Mutex::new(FileCheckpoint::Saved(
                progress.clone(),
            ))),
        };
        pending.recorder(&host)(&progress).unwrap();
    }
    let mut other = host.clone();
    other.username = "bob".into();
    assert!(load(&other).is_empty());
    let jobs = load(&host);
    assert_eq!(jobs.len(), 2);
    assert!(load(&host).is_empty());
    jobs[0].job.clear();
    drop(jobs);
    assert_eq!(load(&host).len(), 1);
}

#[test]
fn directory_plan_reloads_with_its_cursor_and_is_removed_on_discard() {
    use super::directory::{Cursor, Item, Upload};
    let tmp = tempfile::tempdir().unwrap();
    let host = Host::new("test", "localhost", "alice");
    let path = tmp.path().join(format!("{}.json", uuid::Uuid::new_v4()));
    let items = vec![
        Item {
            path: String::new(),
            source: None,
            expected: None,
        },
        Item {
            path: "item".into(),
            source: Some((123, std::time::UNIX_EPOCH)),
            expected: None,
        },
    ];
    let job = Journal::claim(Some(path.clone())).unwrap();
    job.save_plan(&items).unwrap();
    let pending = PendingFileTransfer {
        name: "tree".into(),
        local: tmp.path().join("tree"),
        remote: "/tmp/tree".into(),
        total: 123,
        upload: true,
        elevated: false,
        job,
        checkpoint: Arc::new(tokio::sync::Mutex::new(FileCheckpoint::Folder(
            Upload::new(items, Default::default()).unwrap(),
        ))),
    };
    pending.recorder(&host)(&Cursor {
        next: 1,
        partial: None,
    })
    .unwrap();
    drop(pending);
    let jobs = load_from(&host, std::fs::read_dir(tmp.path()).unwrap());
    assert_eq!(jobs.len(), 1);
    assert!(
        matches!(&*jobs[0].checkpoint.blocking_lock(),FileCheckpoint::Folder(state) if state.total()==123)
    );
    jobs[0].job.clear();
    assert!(!path.exists() && !path.with_extension("plan").exists());
}

// Include jobs claimed by other tabs. Never infer ownership from a size match.
pub(super) fn protected_stages() -> anyhow::Result<std::collections::HashSet<String>> {
    let mut protected = std::collections::HashSet::new();
    let Some(dir) = directory() else {
        return Ok(protected);
    };
    if !dir.try_exists()? {
        return Ok(protected);
    }
    for file in std::fs::read_dir(dir)? {
        let file = file?;
        if file.path().extension().and_then(|s| s.to_str()) != Some("json") {
            continue;
        }
        anyhow::ensure!(
            file.file_type()?.is_file() && file.metadata()?.len() <= 65536,
            "Invalid transfer journal"
        );
        let entry: Entry<Progress> = serde_json::from_slice(&std::fs::read(file.path())?)?;
        let saved = match entry.progress {
            Progress::File(p) => Some(p),
            Progress::Directory(c) => c.partial,
        };
        if let Some(path) = saved.as_ref().and_then(SavedProgress::upload_stage) {
            protected.insert(path.rsplit('/').next().unwrap().to_owned());
        }
    }
    Ok(protected)
}
