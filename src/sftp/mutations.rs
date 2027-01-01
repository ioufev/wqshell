use super::*;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::Relaxed};

#[derive(Default)]
pub(super) struct Deletion {
    pub cancel: AtomicBool,
    count: AtomicUsize,
}

fn inside(path: &str, root: &str) -> bool {
    path == root
        || path
            .strip_prefix(root)
            .is_some_and(|suffix| suffix.starts_with('/'))
}

fn safe_target(path: &str) -> bool {
    path.strip_prefix('/')
        .is_some_and(|tail| tail.split('/').all(valid_remote_name))
        && !path.contains('\u{fffd}')
}

// SFTP REMOVE unlinks a symlink. Only descend into an actual directory as
// reported by LSTAT. Never chmod a user's directory to make it removable.
async fn remove(
    sftp: &wqshell_sftp::Sftp,
    root: &str,
    directory: bool,
    job: &Deletion,
) -> anyhow::Result<()> {
    anyhow::ensure!(safe_target(root), "Invalid deletion target");
    let parent = parent_path(root).unwrap();
    anyhow::ensure!(
        sftp.canonicalize(&parent).await? == parent,
        "Directory changed: {parent}"
    );
    let mut stack = vec![(root.to_owned(), false)];
    while let Some((path, visited)) = stack.pop() {
        if job.cancel.load(Relaxed) {
            break;
        }
        let meta = sftp
            .upload_target(&path)
            .await?
            .with_context(|| format!("Missing: {path}"))?;
        if path == root && meta.directory != directory {
            anyhow::bail!("File type changed: {path}");
        }
        if meta.directory {
            anyhow::ensure!(
                sftp.canonicalize(&path).await? == path,
                "Directory changed: {path}"
            );
            if !visited {
                let entries = sftp.list_dir(&path).await?;
                stack.push((path.clone(), true));
                for entry in entries {
                    let child = join_posix(&path, &entry.name);
                    anyhow::ensure!(
                        valid_remote_name(&entry.name) && safe_target(&child),
                        "Unsafe directory entry in {path}"
                    );
                    stack.push((child, false));
                }
                continue;
            }
            if job.cancel.load(Relaxed) {
                break;
            }
            sftp.remove_dir(&path).await?;
        } else {
            anyhow::ensure!(!visited, "Directory changed: {path}");
            // The parent might have been replaced since READDIR.
            let parent = parent_path(&path).unwrap();
            anyhow::ensure!(
                sftp.canonicalize(&parent).await? == parent,
                "Directory changed: {parent}"
            );
            if job.cancel.load(Relaxed) {
                break;
            }
            sftp.remove_file(&path).await?;
        }
        job.count.fetch_add(1, Relaxed);
        if path == root {
            job.cancel.store(false, Relaxed);
        }
    }
    Ok(())
}

impl FileEntry {
    pub(super) fn created(path: String, is_dir: bool) -> Self {
        Self {
            name: path.rsplit('/').next().unwrap_or("").to_owned(),
            path,
            is_dir,
            is_symlink: false,
            size: 0,
            modified: None,
            permissions: None,
            owner: None,
            group: None,
        }
    }
}

impl SftpView {
    // Apply acknowledged changes immediately, while SFTP fetches metadata.
    pub(super) fn show_created(&mut self, entry: FileEntry) {
        self.browsing.marks.clear();
        let Some(parent) = parent_path(&entry.path) else {
            return;
        };
        if entry.is_dir
            && let Some(node) = self.tree.as_mut().and_then(|r| tree_node_mut(r, &parent))
            && !node.children.iter().any(|n| n.path == entry.path)
        {
            node.children
                .push(TreeNode::new(entry.name.clone(), entry.path.clone()));
            node.children.sort_by_cached_key(|n| n.name.to_lowercase());
        }
        if self.remote.path == parent && !self.remote.entries.iter().any(|e| e.path == entry.path) {
            let path = entry.path.clone();
            self.remote.entries.push(entry);
            sort_files(&mut self.remote.entries, self.file_order);
            self.remote.selected = self.remote.entries.iter().position(|e| e.path == path);
        }
    }

    pub(super) fn show_renamed(&mut self, old: &str, new: &str) {
        let mut entry = self
            .remote
            .entries
            .iter()
            .find(|e| e.path == old)
            .cloned()
            .unwrap_or_else(|| FileEntry::created(old.to_owned(), true));
        self.forget_path(old);
        entry.path = new.to_owned();
        entry.name = new.rsplit('/').next().unwrap_or("").to_owned();
        self.show_created(entry);
    }

    pub(super) fn confirm_remove(
        &mut self,
        path: String,
        is_dir: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !safe_target(&path) || self.deleting.is_some() {
            return;
        }
        let view = cx.entity();
        let identity = self.sftp.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let view = view.clone();
            let identity = identity.clone();
            let target = path.clone();
            let name = path.rsplit('/').next().unwrap();
            let message = if is_dir {
                t!("The folder and all its contents will be permanently deleted.")
            } else {
                t!("This cannot be undone.")
            };
            alert
                .title(t!("Delete {name}?", name = name))
                .description(format!("{path}\n{message}"))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            view.update(cx, |this, cx| {
                                if Arc::ptr_eq(&identity, &this.sftp) {
                                    this.delete_remote(target.clone(), is_dir, cx)
                                }
                            });
                            true
                        }),
                )
        });
    }

    fn delete_remote(&mut self, path: String, is_dir: bool, cx: &mut Context<Self>) {
        if self.closed || self.switching_identity || self.deleting.is_some() {
            return;
        }
        let transfers = self.transfers.read(cx);
        if transfers.active.is_some()
            || transfers
                .pending_files
                .iter()
                .any(|p| inside(&p.remote, &path) || inside(&path, &p.remote))
        {
            self.status =
                Some(t!("Finish or discard the related transfer before deleting.").into_owned());
            cx.notify();
            return;
        }
        let job = Arc::new(Deletion::default());
        self.deleting = Some(job.clone());
        let weak = Arc::downgrade(&job);
        cx.spawn(async move |this, cx| {
            loop {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(150))
                    .await;
                if weak.upgrade().is_none() || this.update(cx, |_, cx| cx.notify()).is_err() {
                    break;
                }
            }
        })
        .detach();
        let sftp = self.sftp.clone();
        let target = path.clone();
        self.spawn(
            async move { remove(&sftp, &target, is_dir, &job).await },
            move |this, result, cx| {
                let Some(job) = this.deleting.take() else {
                    return;
                };
                let count = job.count.load(Relaxed);
                let complete = result.is_ok() && !job.cancel.load(Relaxed);
                this.status = Some(match result {
                    Err(err) => format!("{} · {err:#}", t!("Deleted {count} items", count = count)),
                    Ok(()) if !complete => {
                        t!("Stopped. Deleted {count} items.", count = count).into_owned()
                    }
                    Ok(()) => t!("Deleted.").into_owned(),
                });
                let parent = parent_path(&path).unwrap();
                if complete {
                    this.forget_path(&path);
                    if inside(
                        this.listing_path.as_deref().unwrap_or(&this.remote.path),
                        &path,
                    ) {
                        this.tree_request = this.tree_request.wrapping_add(1);
                        this.remote.entries.clear();
                        this.remote.selected = None;
                        this.remote.loading = true;
                        this.load_remote(parent, cx);
                        cx.notify();
                        return;
                    }
                } else if let Some(node) = this.tree.as_mut().and_then(|r| tree_node_mut(r, &path))
                {
                    node.children.clear();
                    node.loaded = false;
                    node.expanded = false;
                }
                this.refresh_changed(&parent, cx);
            },
            cx,
        );
        cx.notify();
    }

    pub(super) fn deletion_status(&self, job: &Deletion, cx: &Context<Self>) -> AnyElement {
        let count = job.count.load(Relaxed);
        h_flex()
            .h(px(26.))
            .px_3()
            .gap_2()
            .text_xs()
            .bg(visual::chrome(cx))
            .child(Icon::new(IconName::LoaderCircle).small())
            .child(t!("Deleting… {count} removed", count = count))
            .child(div().flex_1())
            .child(
                Button::new("cancel-delete")
                    .xsmall()
                    .outline()
                    .label(t!("Cancel"))
                    .disabled(job.cancel.load(Relaxed))
                    .on_click(cx.listener(|this, _, _, cx| {
                        if let Some(job) = &this.deleting {
                            job.cancel.store(true, Relaxed);
                        }
                        cx.notify();
                    })),
            )
            .into_any_element()
    }

    pub(super) fn forget_path(&mut self, path: &str) {
        self.browsing.marks.remove(path);
        self.browsing
            .history
            .retain(|entry| !inside(&entry.path, path));
        if let Some(parent) = parent_path(path)
            && let Some(node) = self.tree.as_mut().and_then(|r| tree_node_mut(r, &parent))
        {
            node.children.retain(|n| n.path != path);
        }
        if let Some(index) = self.remote.entries.iter().position(|e| e.path == path) {
            self.remote.entries.remove(index);
            self.remote.selected = self.remote.selected.and_then(|i| {
                if i == index {
                    None
                } else {
                    Some(i - usize::from(i > index))
                }
            });
        }
    }

    // An operation may finish after navigation. Only refresh the visible
    // directory; never pull the user back to the transfer's original path.
    pub(super) fn refresh_changed(&mut self, parent: &str, cx: &mut Context<Self>) {
        self.tree_request = self.tree_request.wrapping_add(1);
        if self.closed {
            return;
        }
        if let Some(path) = self.listing_path.clone() {
            self.remote.loading = true;
            self.load_remote(path, cx);
        } else if self.remote.path == parent || inside(&self.remote.path, parent) || parent == "/" {
            self.refresh(cx);
        } else {
            self.rebuild_remote_tree(self.remote.path.clone(), self.remote.entries.clone(), cx);
        }
        cx.notify();
    }
}

pub(super) fn stage_name(name: &str) -> bool {
    name.strip_prefix(".wqshell-")
        .and_then(|n| n.strip_suffix(".part"))
        .is_some_and(|id| {
            uuid::Uuid::parse_str(id).is_ok_and(|v| v.get_version_num() == 4 && v.to_string() == id)
        })
}

// SFTP v3 has no inode number. Only offer cleanup of old published hard links;
// neither matching names nor equal sizes establish that the final file exists.
async fn clean_links(
    sftp: &wqshell_sftp::Sftp,
    parent: &str,
    names: Vec<String>,
) -> anyhow::Result<usize> {
    anyhow::ensure!(
        (parent == "/" || safe_target(parent)) && sftp.canonicalize(parent).await? == parent,
        "Invalid directory"
    );
    let protected = journal::protected_stages()?;
    let mut removed = 0;
    for name in names {
        if !stage_name(&name) || protected.contains(&name) {
            continue;
        }
        let path = join_posix(parent, &name);
        if !sftp.upload_target(&path).await?.is_some_and(|m| m.regular) {
            continue;
        }
        let command = format!(
            r#"cd {} || exit 2
p=./{}
[ -f "$p" ] && [ ! -L "$p" ] || exit 1
for f in ./* ./.[!.]* ./..?*; do
    case "$f" in ./.wqshell-*.part) continue;; esac
    if [ -f "$f" ] && [ ! -L "$f" ] && [ "$p" -ef "$f" ]; then exit 0; fi
done
exit 1"#,
            crate::workspace::shell_quote(parent),
            name
        );
        let command = format!("exec sh -c {}", crate::workspace::shell_quote(&command));
        match sftp.exec_with_output(&command, |_, _| {}).await? {
            0 => {
                sftp.remove_file(&path).await?;
                removed += 1;
            }
            1 => continue,
            _ => anyhow::bail!(
                "{}",
                t!("Cannot verify temporary files using the login account.")
            ),
        }
    }
    Ok(removed)
}

impl SftpView {
    pub(super) fn confirm_cleanup(&self, window: &mut Window, cx: &mut Context<Self>) {
        let owner = cx.entity();
        let parent = self.remote.path.clone();
        let names = self
            .remote
            .entries
            .iter()
            .filter(|e| !e.is_dir && !e.is_symlink && stage_name(&e.name))
            .map(|e| e.name.clone())
            .collect::<Vec<_>>();
        window.open_alert_dialog(cx,move|alert,_,_|{
            let alert = crate::overlay::alert(alert);
            let owner=owner.clone();
            let path=parent.clone();
            let names=names.clone();
            alert.title(t!("Clean up upload remnants")).description(format!("{parent}\n{}",t!("Only remove temporary hard links to completed files in this folder. Keep unverified and resumable files.")))
                .button_props(DialogButtonProps::default().ok_text(t!("Delete")).ok_variant(ButtonVariant::Danger)
                    .on_ok(move|_,_,cx|{
                        owner.update(cx,|view,cx|{
                            if view.remote.path!=path || view.remote.loading || view.deleting.is_some() || view.transfers.read(cx).active.is_some(){return}
                            let sftp=view.sftp.clone();
                            let dir=path.clone();
                            let target=dir.clone();
                            let names=names.clone();
                            view.remote.loading=true;
                            view.spawn(async move{clean_links(&sftp,&dir,names).await},move|this,result,cx|{
                                this.status=Some(match result {
                                    Ok(count)=>t!("Removed {count} temporary links.",count=count).into_owned(),
                                    Err(err)=>format!("{err:#}"),
                                });
                                this.remote.loading=false;
                                this.refresh_changed(&target,cx);
                            },cx);
                            cx.notify();
                        });
                        true
                    }))
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{inside, safe_target, stage_name};

    #[test]
    fn deletion_and_cleanup_are_scoped() {
        for path in [
            "/",
            "//",
            "/.",
            "/..",
            "/srv/../other",
            "/srv//nested",
            "relative",
            "/path/",
        ] {
            assert!(!safe_target(path), "{path}");
        }
        assert!(inside("/srv/site/test", "/srv/site"));
        assert!(!inside("/srv/site2", "/srv/site"));
        assert!(stage_name(
            ".wqshell-71ec5571-2b10-4ce6-b0df-61f382ddd398.part"
        ));
        assert!(!stage_name(
            ".wqshell-edit-71ec5571-2b10-4ce6-b0df-61f382ddd398.part"
        ));
        assert!(!stage_name(".wqshell-sample.part"));
    }

    #[cfg(unix)]
    #[tokio::test]
    #[ignore = "requires an isolated loopback OpenSSH server with shared scratch storage"]
    async fn remote_mutations() -> anyhow::Result<()> {
        use super::{Deletion, Relaxed, clean_links, remove};
        use std::{env, fs, sync::Arc};
        let sftp = Arc::new(
            wqshell_sftp::connect(
                &env::var("WQSHELL_TEST_HOST")?,
                env::var("WQSHELL_TEST_PORT")?.parse()?,
                &env::var("WQSHELL_TEST_USER")?,
                wqshell_sftp::Auth::Key {
                    path: env::var("WQSHELL_TEST_KEY")?.into(),
                    passphrase: None,
                },
            )
            .await?,
        );
        let temp = tempfile::tempdir_in(env::var("WQSHELL_TEST_DIR")?)?;
        let dir = temp.path().join("a folder's files");
        let path = dir.to_str().unwrap();
        fs::create_dir_all(dir.join("nested/deeper"))?;
        let outside = temp.path().join("keep");
        fs::create_dir(&outside)?;
        fs::write(outside.join("keep"), "original")?;
        std::os::unix::fs::symlink(&outside, dir.join("nested/link"))?;
        fs::write(dir.join("nested/deeper/.hidden"), "nested")?;
        let name = || format!(".wqshell-{}.part", uuid::Uuid::new_v4());
        let old = name();
        let unknown = name();
        let dest = dir.join("completed");
        fs::write(&dest, "hello")?;
        fs::hard_link(&dest, dir.join(&old))?;
        fs::write(dir.join(&unknown), "hello")?;
        assert_eq!(
            clean_links(&sftp, path, vec![old.clone(), unknown.clone()]).await?,
            1
        );
        assert!(!dir.join(&old).exists());
        assert!(dir.join(&unknown).exists());
        assert_eq!(fs::read_to_string(&dest)?, "hello");

        let large = temp.path().join("large");
        fs::write(&large, vec![42; 5 * 1024 * 1024])?;
        let mut checkpoint = wqshell_sftp::UploadCheckpoint::default();
        let signal = tokio::sync::Notify::new();
        let remote = dir.join("large");
        tokio::select! {
            biased;
            _=signal.notified()=>{},
            result=sftp.upload_resumable(&large,remote.to_str().unwrap(),None,&mut checkpoint,|n| if n>0 {signal.notify_one()})=>panic!("unexpected {result:?}"),
        }
        assert_eq!(fs::read_dir(&dir)?.count(), 4);
        checkpoint.cancel(&sftp).await?;
        assert_eq!(fs::read_dir(&dir)?.count(), 3);

        let job = Deletion::default();
        job.cancel.store(true, Relaxed);
        remove(&sftp, path, true, &job).await?;
        assert!(dir.exists());
        job.cancel.store(false, Relaxed);
        let partial = dir.join("partial");
        fs::create_dir(&partial)?;
        for n in 0..5 {
            fs::write(partial.join(n.to_string()), "test")?;
        }
        let stop = Deletion::default();
        let (result, ()) = tokio::join!(
            remove(&sftp, partial.to_str().unwrap(), true, &stop),
            async {
                let start = std::time::Instant::now();
                while stop.count.load(Relaxed) == 0 && start.elapsed().as_secs() < 5 {
                    tokio::task::yield_now().await;
                }
                stop.cancel.store(true, Relaxed);
            }
        );
        result?;
        assert!((1..5).contains(&stop.count.load(Relaxed)));
        remove(&sftp, partial.to_str().unwrap(), true, &Deletion::default()).await?;
        remove(&sftp, path, true, &job).await?;
        assert_eq!(job.count.load(Relaxed), 7);
        assert!(!dir.exists());
        assert_eq!(fs::read_to_string(outside.join("keep"))?, "original");
        Ok(())
    }
}
