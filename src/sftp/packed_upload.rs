use std::{future::Future, path::PathBuf, sync::Arc};

use anyhow::Context as _;

use super::{DroppedUpload, TransferUpdate, join_posix, pack_paths, valid_remote_name, UploadMode};
use crate::i18n::t;

type Target = Option<wqshell_sftp::UploadTarget>;

pub(super) struct PackedItem {
    local: PathBuf,
    name: String,
    directory: bool,
    expected: Target,
    source: Option<(u64, std::time::SystemTime)>,
    children: Vec<PackedItem>,
}

#[derive(Default)]
struct Profile {
    files: usize,
    total: u128,
    compressed: u128,
    text: u128,
    large: bool,
}

impl Profile {
    fn visit(&mut self, item: &PackedItem) {
        if let Some((size, _)) = item.source {
            self.files += 1;
            self.large |= size >= 256 * 1024 * 1024;
            let weight = u128::from(size);
            self.total += weight;
            let ext = item.local.extension().and_then(|ext| ext.to_str()).unwrap_or_default();
            match ext.to_ascii_lowercase().as_str() {
                "jar" | "war" | "ear" | "zip" | "rar" | "7z" | "gz" | "tgz" | "xz"
                | "bz2" | "zst" | "br" | "jpg" | "jpeg" | "png" | "webp" | "avif"
                | "gif" | "mp4" | "mkv" | "mov" | "mp3" | "aac" | "flac" | "apk"
                | "deb" | "rpm" | "docx" | "xlsx" | "pptx" | "woff" | "woff2" => {
                    self.compressed += weight;
                }
                "html" | "htm" | "css" | "js" | "mjs" | "jsx" | "ts" | "tsx" | "json"
                | "map" | "svg" | "vue" | "xml" | "txt" | "md" | "yaml" | "yml" | "toml"
                | "sql" | "csv" | "log" | "py" | "rs" | "go" | "java" | "php" | "sh"
                | "conf" | "ini" | "scss" | "less" => self.text += weight,
                _ => {}
            }
        }
        for child in &item.children {
            self.visit(child);
        }
    }
}

pub(super) fn resolve_mode(mode: UploadMode, items: &[PackedItem]) -> UploadMode {
    if matches!(items, [only] if !only.directory) {
        return UploadMode::Direct;
    }
    if mode != UploadMode::Auto {
        return mode;
    }
    let mut profile = Profile::default();
    for item in items {
        profile.visit(item);
    }
    if profile.large || profile.total == 0 {
        UploadMode::Direct
    } else if profile.compressed * 100 >= profile.total * 80 {
        if profile.files >= 20 { UploadMode::Tar } else { UploadMode::Direct }
    } else if profile.files >= 20 || profile.text * 100 >= profile.total * 60 {
        UploadMode::Gzip
    } else {
        UploadMode::Direct
    }
}

impl PackedItem {
    pub(super) fn direct_transfer(
        &self,
        directory: &str,
        overwrite: bool,
        elevated: bool,
    ) -> Option<super::PendingFileTransfer> {
        use super::FileCheckpoint;
        let (total, checkpoint) = if let Some((size, _)) = self.source {
            if let Some(target) = &self.expected
                && !(overwrite && self.can_replace(target))
            {
                return None;
            }
            (size, FileCheckpoint::Upload {
                target: self.expected.clone(),
                state: Default::default(),
            })
        } else {
            let mut entries = Vec::new();
            self.collect(String::new(), overwrite, &mut entries);
            let state = super::directory::Upload::new(entries, Default::default())?;
            (state.total(), FileCheckpoint::Folder(state))
        };
        Some(super::PendingFileTransfer {
            job: super::journal::Journal::new(),
            remote: join_posix(directory, &self.name),
            name: self.name.clone(),
            local: self.local.clone(),
            total,
            upload: true,
            elevated,
            checkpoint: Arc::new(tokio::sync::Mutex::new(checkpoint)),
        })
    }


    pub(super) fn inspect<'a>(
        local: PathBuf,
        sftp: &'a wqshell_sftp::Sftp,
        parent: Option<String>,
    ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<Self>> + Send + 'a>> {
        Box::pin(async move {
            let name = local
                .file_name()
                .and_then(|name| name.to_str())
                .context("upload paths must have UTF-8 file names")?
                .to_owned();
            anyhow::ensure!(valid_remote_name(&name), "invalid upload name: {name}");
            let metadata = tokio::fs::symlink_metadata(&local).await?;
            let directory = metadata.is_dir();
            anyhow::ensure!(
                directory || metadata.is_file(),
                "unsupported upload item: {}",
                local.display()
            );
            let remote = parent.map(|parent| join_posix(&parent, &name));
            let expected = match &remote {
                Some(remote) => sftp.upload_target(remote).await?,
                None => None,
            };
            let mut children = Vec::new();
            if directory {
                let parent =
                    remote.filter(|_| expected.as_ref().is_some_and(|item| item.directory));
                let mut entries = tokio::fs::read_dir(&local).await?;
                while let Some(entry) = entries.next_entry().await? {
                    children.push(Self::inspect(entry.path(), sftp, parent.clone()).await?);
                }
                children.sort_by(|a, b| a.name.cmp(&b.name));
            }
            Ok(Self {
                local,
                name,
                directory,
                source: if directory {
                    None
                } else {
                    Some((metadata.len(), metadata.modified()?))
                },
                expected,
                children,
            })
        })
    }

    pub(super) fn collect(
        &self,
        path: String,
        overwrite: bool,
        items: &mut Vec<super::directory::Item>,
    ) {
        if let Some(target) = &self.expected
            && !(self.directory && target.directory || overwrite && self.can_replace(target))
        {
            return;
        }
        items.push(super::directory::Item {
            path: path.clone(),
            source: self.source,
            expected: self.expected.clone(),
        });
        for item in &self.children {
            let child = if path.is_empty() {
                item.name.clone()
            } else {
                join_posix(&path, &item.name)
            };
            item.collect(child, overwrite, items);
        }
    }

    fn can_replace(&self, target: &wqshell_sftp::UploadTarget) -> bool {
        !self.directory && target.regular && target.stamp.is_some()
    }

    pub(super) fn conflicts(&self, parent: &str, conflicts: &mut Vec<(String, bool)>) {
        let path = join_posix(parent, &self.name);
        if let Some(target) = &self.expected
            && !(self.directory && target.directory)
        {
            conflicts.push((path, self.can_replace(target)));
            return;
        }
        for child in &self.children {
            child.conflicts(&path, conflicts);
        }
    }

    fn send_uncompressed<'a>(
        &'a self,
        sftp: &'a wqshell_sftp::Sftp,
        parent: String,
        progress: &'a mut (dyn FnMut(u64) + Send),
    ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<u64>> + Send + 'a>> {
        Box::pin(async move {
            let target = join_posix(&parent, &self.name);
            let metadata = tokio::fs::symlink_metadata(&self.local).await?;
            anyhow::ensure!(
                if self.directory {
                    metadata.is_dir()
                } else {
                    metadata.is_file()
                },
                "upload source changed: {}",
                self.local.display()
            );
            if !self.directory {
                return sftp.upload_new(&self.local, &target, progress).await;
            }
            sftp.create_dir(&target).await?;
            let mut bytes = 0;
            for child in &self.children {
                bytes += child
                    .send_uncompressed(sftp, target.clone(), &mut |part| progress(bytes + part))
                    .await?;
            }
            Ok(bytes)
        })
    }

    fn publish<'a>(
        &'a self,
        sftp: &'a wqshell_sftp::Sftp,
        source: String,
        destination: String,
        overwrite: bool,
    ) -> std::pin::Pin<Box<dyn Future<Output = anyhow::Result<()>> + Send + 'a>> {
        Box::pin(async move {
            let source = join_posix(&source, &self.name);
            let destination = join_posix(&destination, &self.name);
            let merge = self.directory && self.expected.as_ref().is_some_and(|item| item.directory);
            if let Some(target) = &self.expected
                && !merge
                && !(overwrite && self.can_replace(target))
            {
                return Ok(());
            }
            let actual = sftp.upload_target(&destination).await?;
            anyhow::ensure!(
                if merge {
                    actual.is_some_and(|item| item.directory)
                } else {
                    actual == self.expected
                },
                t!("The upload destination changed.")
            );
            if merge {
                for child in &self.children {
                    child
                        .publish(sftp, source.clone(), destination.clone(), overwrite)
                        .await?;
                }
            } else if let Some(expected) = &self.expected {
                anyhow::ensure!(
                    sftp.replace_uploaded_file(&source, &destination, expected)
                        .await?,
                    t!("The upload destination changed.")
                );
            } else if self.directory {
                sftp.rename(&source, &destination).await?;
            } else {
                sftp.publish_new_upload(&source, &destination).await?;
            }
            Ok(())
        })
    }
}

#[derive(Debug)]
pub(super) struct RemoteExtractionFailed;
impl std::fmt::Display for RemoteExtractionFailed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&t!("Could not extract the upload on the server."))
    }
}
impl std::error::Error for RemoteExtractionFailed {}

struct Staging {
    sftp: Arc<wqshell_sftp::Sftp>,
    path: Option<String>,
}

impl Drop for Staging {
    fn drop(&mut self) {
        if let Some(path) = self.path.take()
            && let Ok(runtime) = tokio::runtime::Handle::try_current()
        {
            let sftp = self.sftp.clone();
            runtime.spawn(async move {
                let _ = remove_tree(&sftp, &path).await;
            });
        }
    }
}

async fn remove_tree(sftp: &wqshell_sftp::Sftp, path: &str) -> anyhow::Result<()> {
    sftp.restrict_directory(path).await?;
    for entry in sftp.list_dir(path).await? {
        anyhow::ensure!(
            valid_remote_name(&entry.name),
            "invalid staging entry: {}",
            entry.name
        );
        let child = join_posix(path, &entry.name);
        if entry.is_dir && !entry.is_symlink {
            Box::pin(remove_tree(sftp, &child)).await?;
        } else {
            sftp.remove_file(&child).await?;
        }
    }
    sftp.remove_dir(path).await
}

async fn validate_contents(
    sftp: &wqshell_sftp::Sftp,
    path: &str,
    items: &[PackedItem],
) -> anyhow::Result<()> {
    let mut entries = sftp.list_dir(path).await?;
    entries.sort_by(|a, b| a.name.cmp(&b.name));
    let mut items = items.iter().collect::<Vec<_>>();
    items.sort_by(|a, b| a.name.cmp(&b.name));
    anyhow::ensure!(
        entries.len() == items.len(),
        "upload sources changed while packing"
    );
    for (entry, item) in entries.into_iter().zip(items) {
        anyhow::ensure!(
            entry.name == item.name
                && if item.directory {
                    entry.is_dir && !entry.is_symlink
                } else {
                    entry
                        .permissions
                        .as_ref()
                        .is_some_and(|mode| mode.starts_with('-'))
                },
            "unexpected item in extracted upload: {}",
            entry.name
        );
        if item.directory {
            Box::pin(validate_contents(
                sftp,
                &join_posix(path, &item.name),
                &item.children,
            ))
            .await?;
        }
    }
    Ok(())
}

pub(super) async fn upload(
    sftp: &Arc<wqshell_sftp::Sftp>,
    plan: &DroppedUpload,
    items: &[PackedItem],
    overwrite: bool,
    mut progress: impl FnMut(TransferUpdate) + Send,
) -> anyhow::Result<u64> {
    let archive = if plan.mode == UploadMode::Direct {
        None
    } else {
        let compressed = plan.mode == UploadMode::Gzip;
        let phase = if compressed { t!("Compressing upload…") } else { t!("Packing upload…") };
        let mut profile = Profile::default();
        for item in items {
            profile.visit(item);
        }
        progress(TransferUpdate::Phase(t!(
            "{phase} {count} files · {size}",
            phase = phase, count = profile.files, size = super::format_size(profile.total as u64)
        ).into_owned()));
        let archive = tempfile::NamedTempFile::new()?;
        let result = if compressed {
            pack_paths(&plan.paths, archive.path()).await
        } else {
            super::pack_paths_with_options(&plan.paths, archive.path(), &[], false).await
        };
        match result {
            Ok(()) => Some(archive),
            Err(error) if error.downcast_ref::<std::io::Error>()
                .is_some_and(|e| e.kind() == std::io::ErrorKind::NotFound) => None,
            Err(error) => return Err(error),
        }
    };
    let path = join_posix(
        &plan.directory,
        &format!(".wqshell-{}.part", uuid::Uuid::new_v4()),
    );
    sftp.create_dir(&path).await?;
    let mut staging = Staging {
        sftp: sftp.clone(),
        path: Some(path.clone()),
    };
    sftp.restrict_directory(&path).await?;
    let content = join_posix(&path, "content");
    sftp.create_dir(&content).await?;
    let uploaded = if let Some(archive) = archive {
        let filename = if plan.mode == UploadMode::Tar { "upload.tar" } else { "upload.tar.gz" };
        let path = join_posix(&path, filename);
        progress(TransferUpdate::UploadSize(archive.as_file().metadata()?.len()));
        let bytes = sftp
            .upload_new(archive.path(), &path, |bytes| {
                progress(TransferUpdate::Bytes(bytes))
            })
            .await?;
        progress(TransferUpdate::Phase(
            t!("Extracting on server…").into_owned(),
        ));
        match sftp.extract_upload(&path, &content).await {
            Ok(()) => {
                validate_contents(sftp, &content, items).await?;
                Some(bytes)
            }
            Err(error) if error.is::<wqshell_sftp::TarUnavailable>() => {
                sftp.remove_file(&path).await?;
                None
            }
            Err(error) => return Err(error.context(RemoteExtractionFailed)),
        }
    } else {
        None
    };
    let bytes = if let Some(bytes) = uploaded {
        bytes
    } else {
        progress(TransferUpdate::Phase(
            t!("Uploading with SFTP…").into_owned(),
        ));
        let mut bytes = 0;
        for item in items {
            bytes += item
                .send_uncompressed(sftp, content.clone(), &mut |part| {
                    progress(TransferUpdate::Bytes(bytes + part))
                })
                .await?;
        }
        bytes
    };
    progress(TransferUpdate::Phase(
        t!("Moving files into destination…").into_owned(),
    ));
    for item in items {
        item.publish(sftp, content.clone(), plan.directory.clone(), overwrite)
            .await?;
    }
    remove_tree(sftp, &path).await?;
    staging.path = None;
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn smart_upload_uses_size_and_type_across_the_whole_tree() {
        use UploadMode::*;
        let file = |name: &str, size| PackedItem {
            local: name.into(), name: name.into(), directory: false, expected: None,
            source: Some((size, std::time::UNIX_EPOCH)), children: vec![],
        };
        let folder = |children| PackedItem {
            local: "dist".into(), name: "dist".into(), directory: true, expected: None,
            source: None, children,
        };
        assert_eq!(resolve_mode(Gzip, &[file("single.js", 100)]), Direct);
        assert_eq!(resolve_mode(Auto, &[folder(vec![])]), Direct);
        assert_eq!(resolve_mode(Auto, &[file("app.JAR", 50), file("app.war", 10)]), Direct);
        let dist = folder(vec![file("index.html", 10), folder(vec![file("app.js", 50)])]);
        assert_eq!(resolve_mode(Auto, std::slice::from_ref(&dist)), Gzip);
        assert_eq!(resolve_mode(Direct, &[dist]), Direct);
        assert_eq!(resolve_mode(Auto, &[folder(vec![file("db.sql", 256 << 20)])]), Direct);
        let images = (0..20).map(|_| file("picture.JPG", 100)).collect::<Vec<_>>();
        assert_eq!(resolve_mode(Auto, &images[..19]), Direct);
        assert_eq!(resolve_mode(Auto, &images), Tar);
        assert_eq!(resolve_mode(Gzip, &images), Gzip);
        let mixed = (0..20).map(|_| file("data.bin", 100)).collect::<Vec<_>>();
        assert_eq!(resolve_mode(Auto, &mixed), Gzip);
    }

    #[test]
    fn merging_directories_lists_only_conflicting_descendants() {
        let existing_directory = Some(wqshell_sftp::UploadTarget {
            directory: true,
            regular: false,
            stamp: None,
        });
        let existing_file = Some(wqshell_sftp::UploadTarget {
            directory: false,
            regular: true,
            stamp: Some(wqshell_sftp::FileStamp {
                size: 5,
                modified: Some(1),
            }),
        });
        let item = |name: &str, directory, expected, children| PackedItem {
            local: PathBuf::from(name),
            name: name.to_owned(),
            directory,
            source: (!directory).then_some((5, std::time::UNIX_EPOCH)),
            expected,
            children,
        };
        let tree = item(
            "config",
            true,
            existing_directory.clone(),
            vec![
                item("new.yaml", false, None, vec![]),
                item("old.yaml", false, existing_file.clone(), vec![]),
                item("blocked", true, existing_file, vec![]),
                item("other", false, existing_directory, vec![]),
            ],
        );
        let mut conflicts = Vec::new();
        tree.conflicts("/srv", &mut conflicts);
        for overwrite in [false, true] {
            let mut entries = vec![];
            tree.collect(String::new(), overwrite, &mut entries);
            let paths = entries.iter().map(|e| e.path.as_str()).collect::<Vec<_>>();
            if overwrite {
                assert_eq!(paths, ["", "new.yaml", "old.yaml"]);
                assert!(entries[2].expected.is_some());
            } else {
                assert_eq!(paths, ["", "new.yaml"]);
            }
            let state = super::super::directory::Upload::new(entries, Default::default()).unwrap();
            assert_eq!(state.total(), if overwrite { 10 } else { 5 });
        }
        assert_eq!(
            conflicts,
            vec![
                ("/srv/config/old.yaml".to_owned(), true),
                ("/srv/config/blocked".to_owned(), false),
                ("/srv/config/other".to_owned(), false),
            ]
        );
    }
}

#[cfg(test)]
#[tokio::test]
#[ignore = "requires an isolated OpenSSH server configured through WQSHELL_TEST_* variables"]
async fn packed_upload_extracts_merges_skips_and_overwrites() -> anyhow::Result<()> {
    let sftp = Arc::new(
        wqshell_sftp::connect(
            &std::env::var("WQSHELL_TEST_HOST")?,
            std::env::var("WQSHELL_TEST_PORT")?.parse()?,
            &std::env::var("WQSHELL_TEST_USER")?,
            wqshell_sftp::Auth::Key {
                path: PathBuf::from(std::env::var("WQSHELL_TEST_KEY")?),
                passphrase: None,
            },
        )
        .await?,
    );
    let root = PathBuf::from(std::env::var("WQSHELL_TEST_DIR")?);
    let local = tempfile::tempdir_in(&root)?;
    let destination = tempfile::tempdir_in(&root)?;
    let source = local.path().join("a folder's config");
    let target = destination.path().join(source.file_name().unwrap());
    std::fs::create_dir_all(source.join("empty"))?;
    std::fs::create_dir(&target)?;
    std::fs::write(source.join("config.yaml"), b"new configuration")?;
    std::fs::write(source.join("new.txt"), b"new")?;
    std::fs::write(target.join("config.yaml"), b"old")?;
    std::fs::write(target.join("keep.txt"), b"keep")?;

    let mut plan = DroppedUpload {
        paths: vec![source.clone()],
        directory: destination.path().to_str().unwrap().to_owned(),
        name: "test upload".to_owned(),
        mode: UploadMode::Gzip,
    };
    // Drop the in-flight upload after the first progress event. Publication
    // must not start, and the staging guard should remove the partial tree.
    {
        let item = PackedItem::inspect(source.clone(), &sftp, Some(plan.directory.clone())).await?;
        let pending = [item];
        let started = tokio::sync::Notify::new();
        tokio::select! {
            _ = started.notified() => {}
            result = upload(&sftp, &plan, &pending, true, |event| {
                if matches!(event, TransferUpdate::Bytes(_)) {
                    started.notify_one();
                }
            }) => anyhow::bail!("upload ended before cancellation: {result:?}"),
        }
    }
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while std::fs::read_dir(destination.path()).unwrap().count() != 1 {
            tokio::time::sleep(std::time::Duration::from_millis(25)).await;
        }
    }).await?;
    assert_eq!(std::fs::read(target.join("config.yaml"))?, b"old");
    assert!(!target.join("new.txt").exists());

    for (overwrite, mode) in [(false, UploadMode::Gzip), (true, UploadMode::Tar), (true, UploadMode::Direct)] {
        plan.mode = mode;
        let item = PackedItem::inspect(source.clone(), &sftp, Some(plan.directory.clone())).await?;
        upload(&sftp, &plan, &[item], overwrite, |_| {}).await?;
        assert_eq!(
            std::fs::read(target.join("config.yaml"))?,
            if overwrite {
                b"new configuration".as_slice()
            } else {
                b"old".as_slice()
            }
        );
        assert_eq!(std::fs::read(target.join("keep.txt"))?, b"keep");
        assert_eq!(std::fs::read(target.join("new.txt"))?, b"new");
        assert!(target.join("empty").is_dir());
        assert_eq!(std::fs::read_dir(destination.path())?.count(), 1);
    }
    Ok(())
}
