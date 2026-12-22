use super::{Host, PendingFileTransfer, FileCheckpoint, PathBuf, Arc};
use serde::{Deserialize, Serialize};
use wqshell_sftp::SavedProgress;

#[derive(Serialize, Deserialize)]
struct Entry {
    scope: (String, String, u16, String, Option<String>),
    name: String,
    local: PathBuf,
    remote: String,
    total: u64,
    upload: bool,
    elevated: bool,
    progress: SavedProgress,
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
            closed: Default::default(),
        }))
    }
    pub(super) fn clear(&self) {
        let mut closed = self.closed.lock().unwrap();
        *closed = true;
        if let Some(path) = &self.path {
            let _ = std::fs::remove_file(path);
        }
    }
}
impl PendingFileTransfer {
    pub(super) fn recorder(
        &self,
        host: &Host,
    ) -> impl Fn(&SavedProgress) -> anyhow::Result<()> + Send + Sync + use<> {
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
            let e: Entry = serde_json::from_slice(&std::fs::read(&path).ok()?).ok()?;
            if e.scope != scope(host) || !e.local.is_absolute() || !e.remote.starts_with('/') {
                return None;
            }
            Some(PendingFileTransfer {
                job,
                name: e.name,
                local: e.local,
                remote: e.remote,
                total: e.total,
                upload: e.upload,
                elevated: e.elevated,
                checkpoint: Arc::new(tokio::sync::Mutex::new(FileCheckpoint::Saved(e.progress))),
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
