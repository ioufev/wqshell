use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use crate::{i18n::t, visual};
use chrono::{DateTime, Local, Utc};
use gpui_kit::PathPromptOptions;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::StyledExt as _;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, PopupMenuItem},
    progress::Progress,
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::Host;

#[derive(Clone, Copy)]
enum TransferSource {
    Download,
    File,
    Folder,
}

impl TransferSource {
    fn is_upload(self) -> bool {
        !matches!(self, Self::Download)
    }
}

#[derive(Clone)]
struct FileEntry {
    name: String,
    path: String,
    is_dir: bool,
    size: u64,
    modified: Option<u64>,
    permissions: Option<String>,
    owner: Option<String>,
    group: Option<String>,
}

struct Pane {
    path: String,
    entries: Vec<FileEntry>,
    selected: Option<usize>,
    loading: bool,
    error: Option<String>,
}

impl Pane {
    fn new(path: String) -> Self {
        Self {
            path,
            entries: Vec::new(),
            selected: None,
            loading: true,
            error: None,
        }
    }
}

#[derive(Clone)]
struct TreeNode {
    name: String,
    path: String,
    expanded: bool,
    loaded: bool,
    loading: bool,
    children: Vec<TreeNode>,
}

impl TreeNode {
    fn new(name: String, path: String) -> Self {
        Self {
            name,
            path,
            expanded: false,
            loaded: false,
            loading: false,
            children: Vec::new(),
        }
    }
}

struct TreeRow {
    name: String,
    path: String,
    depth: usize,
    expanded: bool,
    loading: bool,
    has_children: bool,
}

#[derive(Clone)]
struct TransferProgress {
    id: u64,
    name: String,
    host: String,
    upload: bool,
    transferred: u64,
    total: u64,
}

#[derive(Clone)]
struct TransferRecord {
    name: String,
    host: String,
    upload: bool,
    bytes: u64,
    finished: DateTime<Local>,
    error: Option<String>,
}

#[derive(Default)]
pub struct TransferLog {
    next_id: u64,
    active: Option<TransferProgress>,
    history: Vec<TransferRecord>,
}

impl TransferLog {
    fn begin(&mut self, name: String, host: String, upload: bool, total: u64) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.active = Some(TransferProgress {
            id,
            name,
            host,
            upload,
            transferred: 0,
            total,
        });
        id
    }

    fn progress(&mut self, id: u64, transferred: u64) {
        if let Some(active) = &mut self.active
            && active.id == id
        {
            active.transferred = transferred;
        }
    }

    fn finish(&mut self, id: u64, bytes: Option<u64>, error: Option<String>) {
        let Some(active) = self.active.take() else {
            return;
        };
        if active.id != id {
            self.active = Some(active);
            return;
        }
        self.history.insert(
            0,
            TransferRecord {
                name: active.name,
                host: active.host,
                upload: active.upload,
                bytes: bytes.unwrap_or(0),
                finished: Local::now(),
                error,
            },
        );
        self.history.truncate(50);
    }
}

pub type FollowTerminal = Arc<dyn Fn(&mut Window, &mut App) -> Option<String> + Send + Sync>;
pub type ShowTransfers = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;

pub struct SftpView {
    host: Host,
    sftp: Arc<rssh_sftp::Sftp>,
    runtime: Arc<tokio::runtime::Runtime>,
    transfers: Entity<TransferLog>,
    transfer_id: Option<u64>,
    path_input: Option<Entity<InputState>>,
    path_input_path: String,
    _path_subscription: Option<Subscription>,
    remote: Pane,
    tree: Option<TreeNode>,
    home_path: Option<String>,
    status: Option<String>,
    listing_request: u64,
    tree_request: u64,
    follow_terminal: Option<FollowTerminal>,
    show_transfers: Option<ShowTransfers>,
}

impl SftpView {
    pub fn new(
        host: Host,
        sftp: rssh_sftp::Sftp,
        runtime: Arc<tokio::runtime::Runtime>,
        transfers: Entity<TransferLog>,
        cx: &mut Context<Self>,
    ) -> Self {
        let sftp = Arc::new(sftp);
        let view = Self {
            host,
            sftp: sftp.clone(),
            runtime,
            transfers,
            transfer_id: None,
            path_input: None,
            path_input_path: String::new(),
            _path_subscription: None,
            remote: Pane::new(String::new()),
            tree: None,
            home_path: None,
            status: None,
            listing_request: 0,
            tree_request: 0,
            follow_terminal: None,
            show_transfers: None,
        };
        crate::logging::info(
            "sftp",
            format!(
                "opened session for {}@{}:{}; loading initial directory",
                view.host.username, view.host.address, view.host.port
            ),
        );
        view.spawn(
            async move {
                let home = sftp.canonicalize(".").await?;
                let entries = list_remote(&sftp, &home).await?;
                Ok((home, entries))
            },
            Self::set_initial_listing,
            cx,
        );
        view
    }

    /// Gracefully close the SFTP connection in the background.
    pub fn close(&mut self, cx: &mut App) {
        if let Some(id) = self.transfer_id.take() {
            self.transfers.update(cx, |log, cx| {
                log.finish(
                    id,
                    None,
                    Some(t!("the transfer was cancelled").into_owned()),
                );
                cx.notify();
            });
        }
        let sftp = self.sftp.clone();
        cx.spawn(async move |_| {
            sftp.close().await;
        })
        .detach();
    }

    fn spawn<T, F, A>(&self, op: F, apply: A, cx: &mut Context<Self>)
    where
        T: Send + 'static,
        F: Future<Output = anyhow::Result<T>> + Send + 'static,
        A: FnOnce(&mut Self, anyhow::Result<T>, &mut Context<Self>) + Send + 'static,
    {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(op.await);
        });
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| apply(this, result, cx));
        })
        .detach();
    }

    fn set_initial_listing(
        &mut self,
        result: anyhow::Result<(String, Vec<FileEntry>)>,
        cx: &mut Context<Self>,
    ) {
        self.remote.loading = false;
        match result {
            Ok((path, entries)) => {
                crate::logging::info(
                    "sftp",
                    format!(
                        "{} initial listing ready: path={path:?} entries={}",
                        self.log_target(),
                        entries.len()
                    ),
                );
                self.remote.path = path.clone();
                self.remote.entries = entries.clone();
                self.remote.selected = None;
                self.remote.error = None;
                self.tree = Some(fallback_tree(&path, &entries));
                self.home_path = Some(path.clone());
                self.rebuild_remote_tree(path, entries, cx);
            }
            Err(err) => {
                crate::logging::error(
                    "sftp",
                    format!("{} initial listing failed: {err:#}", self.log_target()),
                );
                self.remote.error = Some(format!("{err:#}"));
            }
        }
        cx.notify();
    }

    fn log_target(&self) -> String {
        format!(
            "{}@{}:{}",
            self.host.username, self.host.address, self.host.port
        )
    }

    fn rebuild_remote_tree(
        &mut self,
        path: String,
        entries: Vec<FileEntry>,
        cx: &mut Context<Self>,
    ) {
        let request = self.tree_request.wrapping_add(1);
        self.tree_request = request;
        let sftp = self.sftp.clone();
        let error_path = path.clone();
        crate::logging::debug(
            "sftp",
            format!("{} tree request={request} path={path:?}", self.log_target()),
        );
        self.spawn(
            async move { build_remote_tree(&sftp, &path, &entries).await },
            move |this, result, cx| {
                if request != this.tree_request {
                    crate::logging::debug(
                        "sftp",
                        format!(
                            "{} stale tree response={request} current={} path={error_path:?}",
                            this.log_target(),
                            this.tree_request
                        ),
                    );
                    return;
                }
                match result {
                    Ok(mut tree) => {
                        if let Some(previous) = this.tree.take() {
                            merge_tree_state(&previous, &mut tree, &error_path);
                        }
                        this.tree = Some(tree);
                        crate::logging::debug(
                            "sftp",
                            format!(
                                "{} tree ready: request={request} path={error_path:?}",
                                this.log_target()
                            ),
                        );
                    }
                    Err(err) => crate::logging::warn(
                        "sftp",
                        format!(
                            "{} tree fallback retained: request={request} path={error_path:?} error={err:#}",
                            this.log_target()
                        ),
                    ),
                }
                cx.notify();
            },
            cx,
        );
    }

    fn ensure_path_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_input.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Remote path")));
        let subscription = cx.subscribe(&input, move |this, input, event, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                let path = input.read(cx).value().to_string();
                this.submit_path(path, cx);
            }
        });
        self.path_input = Some(input);
        self._path_subscription = Some(subscription);
        crate::logging::debug(
            "sftp",
            format!("{} path input initialized", self.log_target()),
        );
    }

    fn sync_path_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_input_path == self.remote.path {
            return;
        }
        let path = self.remote.path.clone();
        if let Some(input) = &self.path_input {
            input.update(cx, |input, cx| input.set_value(path.clone(), window, cx));
        }
        self.path_input_path = path;
    }

    fn submit_path(&mut self, path: String, cx: &mut Context<Self>) {
        let path = path.trim().to_string();
        crate::logging::info(
            "sftp",
            format!("{} path submitted: {path:?}", self.log_target()),
        );
        if path.is_empty() {
            crate::logging::warn("sftp", format!("{} empty path ignored", self.log_target()));
            return;
        }
        if self.remote.loading || self.transfers.read(cx).active.is_some() {
            crate::logging::debug(
                "sftp",
                format!("{} path submission ignored while busy", self.log_target()),
            );
            return;
        }
        self.remote.loading = true;
        self.remote.error = None;
        self.open_remote(path, cx);
    }

    pub fn set_toolbar_callbacks(
        &mut self,
        follow_terminal: FollowTerminal,
        show_transfers: ShowTransfers,
        cx: &mut Context<Self>,
    ) {
        self.follow_terminal = Some(follow_terminal);
        self.show_transfers = Some(show_transfers);
        cx.notify();
    }

    pub fn follow_terminal_directory(&mut self, path: Option<String>, cx: &mut Context<Self>) {
        let Some(path) = path else {
            crate::logging::warn(
                "sftp",
                format!(
                    "{} terminal follow has no working directory",
                    self.log_target()
                ),
            );
            self.status =
                Some(t!("The terminal did not report its working directory.").into_owned());
            cx.notify();
            return;
        };
        crate::logging::info(
            "sftp",
            format!(
                "{} following terminal directory: {path:?}",
                self.log_target()
            ),
        );
        if self.remote.loading || self.transfers.read(cx).active.is_some() {
            crate::logging::debug(
                "sftp",
                format!("{} terminal follow ignored while busy", self.log_target()),
            );
            return;
        }
        self.remote.loading = true;
        self.remote.error = None;
        self.open_remote(path, cx);
    }

    fn next_listing_request(&mut self) -> u64 {
        self.listing_request = self.listing_request.wrapping_add(1);
        self.listing_request
    }

    fn load_remote(&mut self, path: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let request = self.next_listing_request();
        let error_path = path.clone();
        crate::logging::debug(
            "sftp",
            format!(
                "{} listing request={request} path={path:?}",
                self.log_target()
            ),
        );
        self.spawn(
            async move {
                let entries = list_remote(&sftp, &path).await?;
                Ok((request, path, entries))
            },
            move |this, result, cx| this.set_remote_listing(request, error_path, result, cx),
            cx,
        );
    }

    fn open_remote(&mut self, path: String, cx: &mut Context<Self>) {
        self.load_remote(path, cx);
    }

    fn set_remote_listing(
        &mut self,
        request: u64,
        error_path: String,
        result: anyhow::Result<(u64, String, Vec<FileEntry>)>,
        cx: &mut Context<Self>,
    ) {
        match result {
            Ok((response, path, entries)) => {
                if response != self.listing_request {
                    crate::logging::debug(
                        "sftp",
                        format!(
                            "{} stale listing response={response} current={} path={path:?}",
                            self.log_target(),
                            self.listing_request
                        ),
                    );
                    return;
                }
                crate::logging::info(
                    "sftp",
                    format!(
                        "{} listing ready: request={response} path={path:?} entries={}",
                        self.log_target(),
                        entries.len()
                    ),
                );
                self.remote.loading = false;
                if let Some(node) = self
                    .tree
                    .as_mut()
                    .and_then(|root| tree_node_mut(root, &path))
                    && node.loading
                {
                    node.children = directory_nodes(&entries);
                    node.loaded = true;
                    node.loading = false;
                    node.expanded = true;
                }
                self.remote.path = path.clone();
                let tree_path = path.clone();
                let tree_entries = entries.clone();
                self.remote.entries = entries;
                self.remote.selected = None;
                self.remote.error = None;
                reveal_tree_path(&mut self.tree, &path);
                self.rebuild_remote_tree(tree_path, tree_entries, cx);
            }
            Err(err) => {
                if request != self.listing_request {
                    crate::logging::debug(
                        "sftp",
                        format!(
                            "{} stale listing error request={request} current={} path={error_path:?}",
                            self.log_target(),
                            self.listing_request
                        ),
                    );
                    return;
                }
                crate::logging::error(
                    "sftp",
                    format!(
                        "{} listing failed: request={request} path={error_path:?} error={err:#}",
                        self.log_target()
                    ),
                );
                self.remote.loading = false;
                self.remote.error = Some(format!("{err:#}"));
                if let Some(node) = self
                    .tree
                    .as_mut()
                    .and_then(|root| tree_node_mut(root, &error_path))
                {
                    node.loading = false;
                }
            }
        }
        cx.notify();
    }

    fn copy_path(&mut self, path: String, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(path));
        self.status = Some(t!("Path copied.").into_owned());
        cx.notify();
    }

    fn refresh(&mut self, cx: &mut Context<Self>) {
        if self.remote.path.is_empty() {
            return;
        }
        self.remote.loading = true;
        self.load_remote(self.remote.path.clone(), cx);
    }

    fn open_entry(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.remote.loading = true;
            self.open_remote(entry.path, cx);
        } else {
            self.choose_download_entry(entry, cx);
        }
    }

    fn enter_row(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(entry) = self.remote.entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.remote.loading = true;
            self.open_remote(join_posix(&self.remote.path, &entry.name), cx);
        } else {
            self.choose_download(cx);
        }
    }

    fn go_up(&mut self, cx: &mut Context<Self>) {
        let Some(parent) = parent_path(&self.remote.path) else {
            return;
        };
        if parent == self.remote.path {
            return;
        }
        self.remote.loading = true;
        self.open_remote(parent, cx);
    }

    fn go_home(&mut self, cx: &mut Context<Self>) {
        let Some(home) = self.home_path.clone() else {
            return;
        };
        if home == self.remote.path {
            self.refresh(cx);
            return;
        }
        self.remote.loading = true;
        self.open_remote(home, cx);
    }

    fn navigate_tree(&mut self, path: String, toggle: bool, cx: &mut Context<Self>) {
        crate::logging::debug(
            "sftp",
            format!(
                "{} tree click: current={:?} target={path:?} toggle={toggle}",
                self.log_target(),
                self.remote.path
            ),
        );
        if self.remote.loading {
            crate::logging::debug(
                "sftp",
                format!("{} tree click ignored while loading", self.log_target()),
            );
            return;
        }
        if prepare_tree_navigation(&mut self.tree, &self.remote.path, &path, toggle) {
            self.remote.loading = true;
            self.load_remote(path, cx);
        }
        cx.notify();
    }

    fn select_upload(&mut self, cx: &mut Context<Self>) {
        if self.transfers.read(cx).active.is_some()
            || self.remote.loading
            || self.remote.path.is_empty()
        {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("Select a local file to upload").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(paths)) => {
                    if let Some(local) = paths.into_iter().next() {
                        this.upload_local_file(local, cx);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select_upload_folder(&mut self, cx: &mut Context<Self>) {
        if self.transfers.read(cx).active.is_some()
            || self.remote.loading
            || self.remote.path.is_empty()
        {
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Select a local folder to upload").into()),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(paths)) => {
                    if let Some(local) = paths.into_iter().next() {
                        let Some(name) = local
                            .file_name()
                            .map(|name| name.to_string_lossy().into_owned())
                        else {
                            return;
                        };
                        let remote = join_posix(&this.remote.path, &name);
                        this.prepare_folder_upload(local, remote, cx);
                    }
                }
                Ok(None) => {}
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn upload_local_file(&self, local: PathBuf, cx: &mut Context<Self>) {
        let remote_dir = self.remote.path.clone();
        self.spawn(
            async move {
                let metadata = tokio::fs::metadata(&local).await?;
                anyhow::ensure!(metadata.is_file(), "only files can be uploaded");
                Ok((local, metadata.len()))
            },
            move |this, result, cx| match result {
                Ok((local, size)) => {
                    let Some(name) = local
                        .file_name()
                        .map(|name| name.to_string_lossy().into_owned())
                    else {
                        return;
                    };
                    let remote = join_posix(&remote_dir, &name);
                    this.begin_transfer(name, true, size, local, remote, cx);
                }
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn choose_download(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self
            .remote
            .selected
            .and_then(|index| self.remote.entries.get(index))
            .cloned()
        else {
            return;
        };
        self.choose_download_entry(entry, cx);
    }

    fn choose_download_entry(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if self.transfers.read(cx).active.is_some() {
            return;
        }
        if entry.is_dir {
            self.status =
                Some(t!("Only files can be transferred; open the folder first.").into_owned());
            cx.notify();
            return;
        }
        let remote = join_posix(&self.remote.path, &entry.name);
        let directory = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let name = entry.name.clone();
        let receiver = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(local)) => {
                    this.begin_transfer(name, false, entry.size, local, remote, cx);
                }
                Ok(None) => {}
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn prepare_folder_upload(&self, local: PathBuf, remote: String, cx: &mut Context<Self>) {
        let name = local
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let local_for_size = local.clone();
        self.spawn(
            async move {
                let metadata = tokio::fs::symlink_metadata(&local_for_size).await?;
                anyhow::ensure!(metadata.is_dir(), "only folders can be uploaded");
                let size = local_folder_size(&local_for_size).await?;
                Ok((size,))
            },
            move |this, result, cx| match result {
                Ok((size,)) => this.begin_folder_transfer(name, local, remote, size, cx),
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn begin_folder_transfer(
        &mut self,
        name: String,
        local: PathBuf,
        remote: String,
        total: u64,
        cx: &mut Context<Self>,
    ) {
        self.begin_transfer_task(name, TransferSource::Folder, total, local, remote, cx);
    }

    fn begin_transfer(
        &mut self,
        name: String,
        upload: bool,
        total: u64,
        local: PathBuf,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        let source = if upload {
            TransferSource::File
        } else {
            TransferSource::Download
        };
        self.begin_transfer_task(name, source, total, local, remote, cx);
    }

    fn begin_transfer_task(
        &mut self,
        name: String,
        source: TransferSource,
        total: u64,
        local: PathBuf,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        if self.transfers.read(cx).active.is_some() {
            return;
        }
        let upload = source.is_upload();
        let host = self.host.name.clone();
        let transfers = self.transfers.clone();
        let id = transfers.update(cx, |log, cx| {
            let id = log.begin(name.clone(), host, upload, total);
            cx.notify();
            id
        });
        self.transfer_id = Some(id);
        self.status = None;
        let sftp = self.sftp.clone();
        let (progress_tx, mut progress_rx) = tokio::sync::mpsc::unbounded_channel::<u64>();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = match source {
                TransferSource::Folder => {
                    upload_folder(&sftp, &local, &remote, &mut |bytes| {
                        let _ = progress_tx.send(bytes);
                    })
                    .await
                }
                TransferSource::File => {
                    sftp.upload(&local, &remote, |bytes| {
                        let _ = progress_tx.send(bytes);
                    })
                    .await
                }
                TransferSource::Download => {
                    sftp.download(&remote, &local, |bytes| {
                        let _ = progress_tx.send(bytes);
                    })
                    .await
                }
            };
            let _ = tx.send(result);
        });
        cx.spawn(async move |this, cx| {
            while let Some(bytes) = progress_rx.recv().await {
                let updated = this.update(cx, |this, cx| {
                    let transfers = this.transfers.clone();
                    if let Some(id) = this.transfer_id {
                        transfers.update(cx, |log, cx| {
                            log.progress(id, bytes);
                            cx.notify();
                        });
                    }
                    cx.notify();
                });
                if updated.is_err() {
                    break;
                }
            }
        })
        .detach();
        let refresh_path = self.remote.path.clone();
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("the transfer was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                this.finish_transfer(result, upload, refresh_path, cx)
            });
        })
        .detach();
        cx.notify();
    }

    fn finish_transfer(
        &mut self,
        result: anyhow::Result<u64>,
        upload: bool,
        refresh_path: String,
        cx: &mut Context<Self>,
    ) {
        let transfer_id = self.transfer_id.take();
        let name = transfer_id.and_then(|id| {
            self.transfers
                .read(cx)
                .active
                .as_ref()
                .filter(|transfer| transfer.id == id)
                .map(|transfer| transfer.name.clone())
        });
        let error = result.as_ref().err().map(|err| format!("{err:#}"));
        let bytes = result.as_ref().ok().copied();
        if let Some(id) = transfer_id {
            self.transfers.update(cx, |log, cx| {
                log.finish(id, bytes, error);
                cx.notify();
            });
        }
        match result {
            Ok(bytes) => {
                if let Some(name) = name {
                    self.status = Some(if upload {
                        t!(
                            "Uploaded {name} ({size}).",
                            name = name,
                            size = format_size(bytes)
                        )
                        .into_owned()
                    } else {
                        t!(
                            "Downloaded {name} ({size}).",
                            name = name,
                            size = format_size(bytes)
                        )
                        .into_owned()
                    });
                }
                if upload {
                    self.remote.loading = true;
                    self.load_remote(refresh_path, cx);
                } else {
                    cx.notify();
                }
            }
            Err(err) => {
                self.status = Some(format!("{err:#}"));
                cx.notify();
            }
        }
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Folder name")));
        let view = cx.entity().clone();
        let base = self.remote.path.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let view = view.clone();
            let base = base.clone();
            let input_for_content = input.clone();
            dialog
                .title(t!("New folder"))
                .width(px(360.))
                .content(move |content, _, _| {
                    content.child(Input::new(&input_for_content).id("folder-name"))
                })
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").label(t!("Cancel")).outline()),
                        )
                        .child(
                            DialogAction::new()
                                .child(Button::new("ok").label(t!("Create")).primary()),
                        ),
                )
                .button_props(DialogButtonProps::default().ok_text(t!("Create")).on_ok(
                    move |_, window, cx| {
                        let value = input.read(cx).value().trim().to_string();
                        if !valid_remote_name(&value) {
                            window.push_notification(
                                t!("Enter a valid name without “/”, “.” or “..”."),
                                cx,
                            );
                            return false;
                        }
                        let path = join_posix(&base, &value);
                        view.update(cx, |view, cx| view.create_folder(path, cx));
                        true
                    },
                ))
        });
    }

    fn rename_entry(&mut self, entry: FileEntry, window: &mut Window, cx: &mut Context<Self>) {
        let old_name = entry.name.clone();
        let from = entry.path.clone();
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder(t!("New name"))
                .default_value(old_name.clone())
        });
        let view = cx.entity().clone();
        let base = self.remote.path.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let input = input.clone();
            let view = view.clone();
            let base = base.clone();
            let old_name = old_name.clone();
            let from = from.clone();
            let input_for_content = input.clone();
            dialog
                .title(t!("Rename {name}", name = &old_name))
                .width(px(360.))
                .content(move |content, _, _| {
                    content.child(Input::new(&input_for_content).id("rename-name"))
                })
                .footer(
                    DialogFooter::new()
                        .gap_2()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").label(t!("Cancel")).outline()),
                        )
                        .child(
                            DialogAction::new()
                                .child(Button::new("ok").label(t!("Rename")).primary()),
                        ),
                )
                .button_props(DialogButtonProps::default().ok_text(t!("Rename")).on_ok(
                    move |_, window, cx| {
                        let value = input.read(cx).value().trim().to_string();
                        if !valid_remote_name(&value) {
                            window.push_notification(
                                t!("Enter a valid name without “/”, “.” or “..”."),
                                cx,
                            );
                            return false;
                        }
                        if value == old_name {
                            return true;
                        }
                        let to = join_posix(&base, &value);
                        view.update(cx, |view, cx| view.rename_remote(from.clone(), to, cx));
                        true
                    },
                ))
        });
    }

    fn rename_remote(&mut self, from: String, to: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let refresh = self.remote.path.clone();
        self.remote.loading = true;
        cx.notify();
        self.spawn(
            async move { sftp.rename(&from, &to).await },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Renamed.").into_owned());
                    this.remote.loading = true;
                    this.load_remote(refresh.clone(), cx);
                    if let Some(node) = this
                        .tree
                        .as_mut()
                        .and_then(|root| tree_node_mut(root, &refresh))
                    {
                        node.loaded = false;
                        node.children.clear();
                        node.expanded = true;
                    }
                }
                Err(err) => {
                    this.remote.loading = false;
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn create_folder(&mut self, path: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let refresh = self.remote.path.clone();
        self.spawn(
            async move { sftp.create_dir(&path).await },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Folder created.").into_owned());
                    this.remote.loading = true;
                    this.load_remote(refresh.clone(), cx);
                    if let Some(node) = this
                        .tree
                        .as_mut()
                        .and_then(|root| tree_node_mut(root, &refresh))
                    {
                        node.loaded = false;
                        node.children.clear();
                        node.expanded = true;
                    }
                }
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn confirm_delete_entry(
        &mut self,
        entry: FileEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let path = entry.path.clone();
        let view = cx.entity().clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let view = view.clone();
            let path = path.clone();
            let name = entry.name.clone();
            let is_dir = entry.is_dir;
            alert
                .title(t!("Delete {name}?", name = name))
                .description(if is_dir {
                    t!("Only empty folders can be deleted.")
                } else {
                    t!("This cannot be undone.")
                })
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            let path = path.clone();
                            view.update(cx, |view, cx| view.delete_remote(path, is_dir, cx));
                            true
                        }),
                )
        });
    }

    fn delete_remote(&mut self, path: String, is_dir: bool, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let refresh = self.remote.path.clone();
        self.spawn(
            async move {
                if is_dir {
                    sftp.remove_dir(&path).await
                } else {
                    sftp.remove_file(&path).await
                }
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Deleted.").into_owned());
                    this.remote.loading = true;
                    this.load_remote(refresh.clone(), cx);
                    if let Some(node) = this
                        .tree
                        .as_mut()
                        .and_then(|root| tree_node_mut(root, &refresh))
                    {
                        node.loaded = false;
                        node.children.clear();
                        node.expanded = true;
                    }
                }
                Err(err) => {
                    this.status = Some(format!("{err:#}"));
                    cx.notify();
                }
            },
            cx,
        );
    }

    fn render_path_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let transferring = self.transfers.read(cx).active.is_some();
        let idle = !transferring && !self.remote.loading && self.remote.error.is_none();
        let can_upload = idle && !self.remote.path.is_empty();
        let can_download = idle
            && self
                .remote
                .selected
                .and_then(|index| self.remote.entries.get(index))
                .is_some_and(|entry| !entry.is_dir);

        h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .h(px(44.))
            .flex_none()
            .px_2()
            .bg(visual::chrome(cx))
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .child(
                Input::new(self.path_input.as_ref().expect("path input is initialized"))
                    .id("sftp-path-input")
                    .appearance(false)
                    .flex_1()
                    .min_w(px(0.))
                    .h(px(32.))
                    .items_center()
                    .px_3()
                    .rounded_md()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .bg(visual::surface(cx))
                    .overflow_hidden()
                    .text_sm()
                    .text_color(cx.theme().foreground),
            )
            .child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .child(
                        Button::new("sftp-up")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::ArrowUp).text_color(visual::icon(cx)))
                            .tooltip(t!("Parent directory"))
                            .disabled(self.remote.loading || self.remote.path == "/")
                            .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
                    )
                    .child(
                        Button::new("sftp-refresh")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::RefreshCw).text_color(visual::icon(cx)))
                            .tooltip(t!("Refresh"))
                            .disabled(self.remote.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    )
                    .child(
                        Button::new("sftp-home")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::House).text_color(visual::icon(cx)))
                            .tooltip(t!("Home directory"))
                            .disabled(self.remote.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.go_home(cx))),
                    )
                    .child(
                        Button::new("sftp-follow-terminal")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Crosshair).text_color(visual::icon(cx)))
                            .tooltip(t!("Follow terminal directory"))
                            .disabled(!idle || self.follow_terminal.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(callback) = this.follow_terminal.clone() {
                                    crate::logging::debug(
                                        "sftp",
                                        format!("{} follow button clicked", this.log_target()),
                                    );
                                    let path = callback(window, cx);
                                    this.follow_terminal_directory(path, cx);
                                }
                            })),
                    )
                    .when(self.remote.loading, |bar| {
                        bar.child(
                            Icon::new(IconName::LoaderCircle)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .child(div().w(px(1.)).h(px(16.)).mx_1().bg(visual::divider(cx)))
                    .child(
                        Button::new("sftp-upload")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::FileUp).text_color(visual::success_icon(cx)))
                            .tooltip(t!("Upload"))
                            .disabled(!can_upload)
                            .on_click(cx.listener(|this, _, _, cx| this.select_upload(cx))),
                    )
                    .child(
                        Button::new("sftp-upload-folder")
                            .ghost()
                            .xsmall()
                            .icon(
                                Icon::new(IconName::FolderInput)
                                    .text_color(visual::success_icon(cx)),
                            )
                            .tooltip(t!("Upload folder"))
                            .disabled(!can_upload)
                            .on_click(cx.listener(|this, _, _, cx| this.select_upload_folder(cx))),
                    )
                    .child(
                        Button::new("sftp-download")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::Download).text_color(visual::icon(cx)))
                            .tooltip(t!("Download"))
                            .disabled(!can_download)
                            .on_click(cx.listener(|this, _, _, cx| this.choose_download(cx))),
                    )
                    .child(
                        Button::new("sftp-download-list")
                            .ghost()
                            .xsmall()
                            .icon(Icon::new(IconName::List).text_color(visual::icon(cx)))
                            .tooltip(t!("Download list"))
                            .disabled(self.show_transfers.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(callback) = this.show_transfers.clone() {
                                    cx.defer_in(window, move |_, window, cx| {
                                        callback(window, cx);
                                    });
                                }
                            })),
                    ),
            )
            .into_any_element()
    }

    fn render_tree_row(&self, index: usize, row: TreeRow, cx: &mut Context<Self>) -> AnyElement {
        let selected = row.path == self.remote.path;
        let view = cx.entity().clone();
        let toggle_path = row.path.clone();
        let open_path = row.path.clone();
        let menu_open_path = row.path.clone();
        let copy_path = row.path.clone();
        let menu_loading = row.loading;
        h_flex()
            .id(ElementId::Name(format!("remote-tree-row-{index}").into()))
            .test_support()
            .flex_none()
            .items_center()
            .h(px(28.))
            .px_1()
            .cursor_pointer()
            .when(selected, |this| this.bg(visual::selected(cx)))
            .hover(|this| this.bg(visual::hover(cx)))
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.standard_click() {
                    this.navigate_tree(open_path.clone(), false, cx);
                }
            }))
            .context_menu(move |menu, _, _cx| {
                let open_view = view.clone();
                let open_path = menu_open_path.clone();
                let copy_view = view.clone();
                let copy_path = copy_path.clone();
                menu.item(
                    PopupMenuItem::new(t!("Open"))
                        .icon(Icon::new(IconName::FolderOpen))
                        .disabled(menu_loading)
                        .on_click(move |_, _, cx| {
                            open_view.update(cx, |view, cx| {
                                view.navigate_tree(open_path.clone(), false, cx)
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Copy path"))
                        .icon(Icon::new(IconName::Copy))
                        .on_click(move |_, _, cx| {
                            copy_view.update(cx, |view, cx| view.copy_path(copy_path.clone(), cx));
                        }),
                )
            })
            .child(if row.has_children {
                Button::new(ElementId::Name(
                    format!("remote-tree-toggle-{index}").into(),
                ))
                .ghost()
                .xsmall()
                .disabled(row.loading)
                .icon(if row.expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .on_click(cx.listener(move |this, _, _, cx| {
                    this.navigate_tree(toggle_path.clone(), true, cx);
                    cx.stop_propagation();
                }))
                .into_any_element()
            } else {
                div().w(px(16.)).into_any_element()
            })
            .child(
                h_flex()
                    .id(ElementId::Name(format!("remote-tree-open-{index}").into()))
                    .test_support()
                    .flex_1()
                    .min_w(px(0.))
                    .items_center()
                    .gap_1()
                    .ml(px(12. * row.depth as f32))
                    .child(
                        Icon::new(if row.expanded {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        })
                        .xsmall()
                        .text_color(cx.theme().muted_foreground),
                    )
                    .child(
                        div()
                            .flex_1()
                            .overflow_hidden()
                            .text_xs()
                            .child(row.name.clone()),
                    )
                    .into_any_element(),
            )
            .into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = Vec::new();
        if let Some(root) = &self.tree {
            flatten_tree(root, 0, &mut rows);
        }
        let content: Vec<AnyElement> = if rows.is_empty() {
            vec![
                div()
                    .p_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("(empty)"))
                    .into_any_element(),
            ]
        } else {
            rows.into_iter()
                .enumerate()
                .map(|(index, row)| self.render_tree_row(index, row, cx))
                .collect()
        };

        v_flex()
            .w(px(220.))
            .h_full()
            .min_h(px(0.))
            .flex_none()
            .overflow_hidden()
            .bg(visual::sidebar(cx))
            .child(
                div()
                    .id("remote-tree")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .id("remote-tree-scroll")
                    .child(v_flex().w_full().children(content)),
            )
            .into_any_element()
    }

    fn render_remote_row(
        &self,
        index: usize,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.remote.selected == Some(index);
        let view = cx.entity().clone();
        let menu_entry = entry.clone();
        let transferring = self.transfers.read(cx).active.is_some();
        let loading = self.remote.loading;
        h_flex()
            .id(ElementId::Name(format!("remote-row-{index}").into()))
            .test_support()
            .w_full()
            .flex_none()
            .items_center()
            .h(px(28.))
            .gap_2()
            .px_2()
            .cursor_pointer()
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .when(selected, |this| this.bg(visual::selected(cx)))
            .hover(|this| this.bg(visual::hover(cx)))
            .child(
                Icon::new(if entry.is_dir {
                    IconName::Folder
                } else {
                    IconName::File
                })
                .small()
                .text_color(if entry.is_dir {
                    visual::folder_icon(cx)
                } else {
                    visual::icon(cx)
                }),
            )
            .child(
                div()
                    .flex_1()
                    .min_w(px(0.))
                    .overflow_hidden()
                    .text_sm()
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .w(px(72.))
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(if entry.is_dir {
                        String::new()
                    } else {
                        format_size(entry.size)
                    }),
            )
            .child(
                div()
                    .w(px(56.))
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(if entry.is_dir {
                        t!("Folder")
                    } else {
                        t!("File")
                    }),
            )
            .child(
                div()
                    .w(px(132.))
                    .flex_none()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(
                        entry
                            .modified
                            .map(format_modified)
                            .unwrap_or_else(|| "—".into()),
                    ),
            )
            .child(
                div()
                    .w(px(100.))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .font_family("monospace")
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(entry.permissions.clone().unwrap_or_else(|| "—".into())),
            )
            .child(
                div()
                    .w(px(120.))
                    .flex_none()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format_owner_group(
                        entry.owner.as_deref(),
                        entry.group.as_deref(),
                    )),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, _, cx| {
                if event.standard_click() {
                    this.activate_remote_row(index, event, cx);
                }
            }))
            .context_menu(move |menu, _, cx| {
                view.update(cx, |this, cx| {
                    this.remote.selected = Some(index);
                    cx.notify();
                });
                let open_view = view.clone();
                let open_entry = menu_entry.clone();
                let copy_view = view.clone();
                let copy_path = menu_entry.path.clone();
                let rename_view = view.clone();
                let rename_entry = menu_entry.clone();
                let folder_view = view.clone();
                let upload_view = view.clone();
                let upload_folder_view = view.clone();
                let refresh_view = view.clone();
                let delete_view = view.clone();
                let delete_entry = menu_entry.clone();
                menu.item(
                    PopupMenuItem::new(if menu_entry.is_dir {
                        t!("Open")
                    } else {
                        t!("Download")
                    })
                    .icon(Icon::new(if menu_entry.is_dir {
                        IconName::FolderOpen
                    } else {
                        IconName::Download
                    }))
                    .disabled(transferring || loading)
                    .on_click(move |_, _, cx| {
                        open_view.update(cx, |view, cx| view.open_entry(open_entry.clone(), cx));
                    }),
                )
                .item(
                    PopupMenuItem::new(t!("Copy path"))
                        .icon(Icon::new(IconName::Copy))
                        .on_click(move |_, _, cx| {
                            copy_view.update(cx, |view, cx| view.copy_path(copy_path.clone(), cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Rename"))
                        .icon(Icon::new(IconName::Pencil))
                        .disabled(transferring || loading)
                        .on_click(move |_, window, cx| {
                            rename_view.update(cx, |view, cx| {
                                view.rename_entry(rename_entry.clone(), window, cx)
                            });
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t!("New folder"))
                        .icon(Icon::new(IconName::FolderPlus))
                        .disabled(transferring || loading)
                        .on_click(move |_, window, cx| {
                            folder_view.update(cx, |view, cx| view.new_folder(window, cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Upload…"))
                        .icon(Icon::new(IconName::FolderInput))
                        .disabled(transferring || loading)
                        .on_click(move |_, _, cx| {
                            upload_view.update(cx, |view, cx| view.select_upload(cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Upload folder…"))
                        .icon(Icon::new(IconName::FolderInput))
                        .disabled(transferring || loading)
                        .on_click(move |_, _, cx| {
                            upload_folder_view.update(cx, |view, cx| view.select_upload_folder(cx));
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Refresh"))
                        .icon(Icon::new(IconName::RefreshCw))
                        .disabled(transferring || loading)
                        .on_click(move |_, _, cx| {
                            refresh_view.update(cx, |view, cx| view.refresh(cx));
                        }),
                )
                .separator()
                .item(
                    PopupMenuItem::new(t!("Delete…"))
                        .icon(Icon::new(IconName::Trash))
                        .disabled(transferring || loading)
                        .on_click(move |_, window, cx| {
                            delete_view.update(cx, |view, cx| {
                                view.confirm_delete_entry(delete_entry.clone(), window, cx)
                            });
                        }),
                )
            })
            .into_any_element()
    }

    fn activate_remote_row(&mut self, index: usize, event: &ClickEvent, cx: &mut Context<Self>) {
        self.remote.selected = Some(index);
        if event.click_count() >= 2 {
            self.enter_row(index, cx);
        }
        cx.notify();
    }

    fn render_remote_list(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut rows = Vec::new();
        if let Some(error) = &self.remote.error {
            rows.push(
                div()
                    .p_3()
                    .text_sm()
                    .text_color(cx.theme().danger)
                    .child(error.clone())
                    .into_any_element(),
            );
        }
        if self.remote.entries.is_empty() {
            if self.remote.error.is_none() {
                rows.push(if self.remote.loading {
                    h_flex()
                        .justify_center()
                        .py_6()
                        .child(
                            Icon::new(IconName::LoaderCircle)
                                .text_color(cx.theme().muted_foreground),
                        )
                        .into_any_element()
                } else {
                    div()
                        .p_3()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("(empty)"))
                        .into_any_element()
                });
            }
        } else {
            rows.extend(
                self.remote
                    .entries
                    .iter()
                    .enumerate()
                    .map(|(index, entry)| self.render_remote_row(index, entry, cx)),
            );
            if self.remote.loading {
                rows.push(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(Icon::new(IconName::LoaderCircle).xsmall())
                        .into_any_element(),
                );
            }
        }
        let view = cx.entity().clone();
        let current_path = self.remote.path.clone();
        let transferring = self.transfers.read(cx).active.is_some();
        let loading =
            self.remote.loading || !self.remote.error.is_none() || self.remote.path.is_empty();
        v_flex()
            .flex_1()
            .w_full()
            .h_full()
            .min_w(px(0.))
            .min_h(px(0.))
            .overflow_hidden()
            .child(
                h_flex()
                    .id("remote-files-header")
                    .test_support()
                    .w_full()
                    .h(px(32.))
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .text_xs()
                    .font_semibold()
                    .text_color(cx.theme().foreground)
                    .child(Icon::new(IconName::File).xsmall())
                    .child(div().flex_1().child(t!("Name")))
                    .child(div().w(px(72.)).flex_none().child(t!("Size")))
                    .child(div().w(px(56.)).flex_none().child(t!("Type")))
                    .child(div().w(px(132.)).flex_none().child(t!("Modified")))
                    .child(
                        div()
                            .w(px(100.))
                            .flex_none()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(t!("Permissions")),
                    )
                    .child(
                        div()
                            .w(px(120.))
                            .flex_none()
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .text_ellipsis()
                            .child(t!("Owner/group")),
                    ),
            )
            .child(
                div()
                    .test_support()
                    .id(("remote-files", self.listing_request))
                    .w_full()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scrollbar()
                    .child(
                        v_flex().w_full().children(rows).child(
                            div()
                                .id("remote-files-blank")
                                .w_full()
                                .flex_1()
                                .min_h(px(120.))
                                .context_menu(move |menu, _, cx| {
                                    view.update(cx, |this, cx| {
                                        this.remote.selected = None;
                                        cx.notify();
                                    });
                                    let folder_view = view.clone();
                                    let upload_view = view.clone();
                                    let refresh_view = view.clone();
                                    let copy_view = view.clone();
                                    let copy_path = current_path.clone();
                                    menu.item(
                                        PopupMenuItem::new(t!("Copy path"))
                                            .icon(Icon::new(IconName::Copy))
                                            .disabled(current_path.is_empty())
                                            .on_click(move |_, _, cx| {
                                                copy_view.update(cx, |view, cx| {
                                                    view.copy_path(copy_path.clone(), cx)
                                                });
                                            }),
                                    )
                                    .separator()
                                    .item(
                                        PopupMenuItem::new(t!("New folder"))
                                            .icon(Icon::new(IconName::FolderPlus))
                                            .disabled(transferring || loading)
                                            .on_click(move |_, window, cx| {
                                                folder_view.update(cx, |view, cx| {
                                                    view.new_folder(window, cx)
                                                });
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("Upload…"))
                                            .icon(Icon::new(IconName::FolderInput))
                                            .disabled(transferring || loading)
                                            .on_click(move |_, _, cx| {
                                                upload_view
                                                    .update(cx, |view, cx| view.select_upload(cx));
                                            }),
                                    )
                                    .item(
                                        PopupMenuItem::new(t!("Refresh"))
                                            .icon(Icon::new(IconName::RefreshCw))
                                            .disabled(transferring || loading)
                                            .on_click(move |_, _, cx| {
                                                refresh_view
                                                    .update(cx, |view, cx| view.refresh(cx));
                                            }),
                                    )
                                }),
                        ),
                    ),
            )
            .into_any_element()
    }

    fn render_status(&self, cx: &mut Context<Self>) -> AnyElement {
        let active = self.transfers.read(cx).active.clone();
        let text = match &active {
            Some(transfer) => {
                let transferred = format_size(transfer.transferred);
                let total = format_size(transfer.total);
                if transfer.upload {
                    t!(
                        "Uploading {name} — {transferred} / {total}",
                        name = &transfer.name,
                        transferred = transferred,
                        total = total,
                    )
                    .into_owned()
                } else {
                    t!(
                        "Downloading {name} — {transferred} / {total}",
                        name = &transfer.name,
                        transferred = transferred,
                        total = total,
                    )
                    .into_owned()
                }
            }
            None => self.status.clone().unwrap_or_default(),
        };
        h_flex()
            .id("sftp-status")
            .test_support()
            .h(px(24.))
            .flex_none()
            .items_center()
            .px_3()
            .bg(visual::chrome(cx))
            .border_t_1()
            .border_color(visual::divider(cx))
            .child(
                div()
                    .flex_1()
                    .overflow_hidden()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(text),
            )
            .into_any_element()
    }
}

impl Render for SftpView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_path_input(window, cx);
        self.sync_path_input(window, cx);
        v_flex()
            .size_full()
            .bg(visual::surface(cx))
            .child(self.render_path_bar(cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(self.render_tree(cx))
                    .child(div().w(px(1.)).h_full().bg(visual::divider(cx)))
                    .child(self.render_remote_list(cx)),
            )
            .child(self.render_status(cx))
    }
}

impl Render for TransferLog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let active = self.active.clone();
        let history = self.history.clone();
        let content = v_flex()
            .id("transfer-log")
            .test_support()
            .size_full()
            .min_h(px(0.))
            .bg(visual::surface(cx))
            .child(
                h_flex()
                    .h(px(40.))
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(
                        Icon::new(IconName::ArrowDownUp)
                            .small()
                            .text_color(cx.theme().primary),
                    )
                    .child(div().text_sm().child(t!("Transfers"))),
            )
            .map(|this| {
                if let Some(transfer) = active {
                    let percent = if transfer.total == 0 {
                        0.
                    } else {
                        transfer.transferred as f32 / transfer.total as f32 * 100.
                    };
                    let status = if transfer.upload {
                        t!(
                            "Uploading {name} — {transferred} / {total}",
                            name = &transfer.name,
                            transferred = format_size(transfer.transferred),
                            total = format_size(transfer.total),
                        )
                        .into_owned()
                    } else {
                        t!(
                            "Downloading {name} — {transferred} / {total}",
                            name = &transfer.name,
                            transferred = format_size(transfer.transferred),
                            total = format_size(transfer.total),
                        )
                        .into_owned()
                    };
                    this.child(
                        v_flex()
                            .p_3()
                            .gap_2()
                            .border_b_1()
                            .border_color(visual::subtle_divider(cx))
                            .child(
                                h_flex()
                                    .text_xs()
                                    .child(div().flex_1().child(status))
                                    .child(
                                        div()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(transfer.host),
                                    ),
                            )
                            .child(
                                Progress::new("active-transfer")
                                    .small()
                                    .value(percent.clamp(0., 100.)),
                            ),
                    )
                } else {
                    this
                }
            })
            .child(if history.is_empty() {
                div()
                    .p_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("No transfers yet."))
                    .into_any_element()
            } else {
                v_flex()
                    .id("transfer-history")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .children(history.into_iter().enumerate().map(|(index, record)| {
                        let direction = if record.upload {
                            t!("Upload")
                        } else {
                            t!("Download")
                        };
                        let detail = match &record.error {
                            Some(error) => error.clone(),
                            None => format_size(record.bytes),
                        };
                        h_flex()
                            .id(ElementId::Name(format!("transfer-row-{index}").into()))
                            .test_support()
                            .items_center()
                            .gap_2()
                            .px_3()
                            .py_2()
                            .border_b_1()
                            .border_color(visual::subtle_divider(cx))
                            .child(
                                Icon::new(if record.upload {
                                    IconName::Upload
                                } else {
                                    IconName::Download
                                })
                                .xsmall()
                                .text_color(
                                    if record.error.is_some() {
                                        cx.theme().danger
                                    } else {
                                        cx.theme().success
                                    },
                                ),
                            )
                            .child(
                                v_flex()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .gap_0p5()
                                    .child(
                                        div()
                                            .text_xs()
                                            .overflow_hidden()
                                            .child(format!("{direction} · {}", record.name)),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(format!(
                                                "{} · {} · {}",
                                                record.host,
                                                detail,
                                                record.finished.format("%H:%M:%S")
                                            )),
                                    ),
                            )
                            .into_any_element()
                    }))
                    .into_any_element()
            });
        content.into_any_element()
    }
}

async fn local_folder_size(path: &std::path::Path) -> anyhow::Result<u64> {
    let mut entries = tokio::fs::read_dir(path).await?;
    let mut total = 0;
    while let Some(entry) = entries.next_entry().await? {
        let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
        if metadata.is_dir() {
            total += Box::pin(local_folder_size(&entry.path())).await?;
        } else if metadata.is_file() {
            total += metadata.len();
        }
    }
    Ok(total)
}

async fn upload_folder(
    sftp: &rssh_sftp::Sftp,
    local: &std::path::Path,
    remote: &str,
    mut progress: impl FnMut(u64),
) -> anyhow::Result<u64> {
    ensure_remote_dir(sftp, remote).await?;
    upload_folder_contents(sftp, local, remote, &mut progress).await
}

async fn ensure_remote_dir(sftp: &rssh_sftp::Sftp, path: &str) -> anyhow::Result<()> {
    if let Err(error) = sftp.create_dir(path).await {
        sftp.list_dir(path)
            .await
            .map_err(|_| anyhow::anyhow!("{error:#}"))?;
    }
    Ok(())
}

async fn upload_folder_contents(
    sftp: &rssh_sftp::Sftp,
    local: &std::path::Path,
    remote: &str,
    progress: &mut impl FnMut(u64),
) -> anyhow::Result<u64> {
    let mut entries = tokio::fs::read_dir(local).await?;
    let mut children = Vec::new();
    while let Some(entry) = entries.next_entry().await? {
        children.push(entry);
    }
    children.sort_by_key(|entry| entry.file_name());
    let mut transferred = 0;
    for entry in children {
        let metadata = tokio::fs::symlink_metadata(entry.path()).await?;
        let name = entry.file_name().to_string_lossy().into_owned();
        let remote_path = join_posix(remote, &name);
        if metadata.is_dir() {
            ensure_remote_dir(sftp, &remote_path).await?;
            transferred += Box::pin(upload_folder_contents(
                sftp,
                &entry.path(),
                &remote_path,
                progress,
            ))
            .await?;
        } else if metadata.is_file() {
            let before = transferred;
            transferred += sftp
                .upload(&entry.path(), &remote_path, |bytes| {
                    progress(before + bytes);
                })
                .await?;
        }
    }
    Ok(transferred)
}

async fn list_remote(sftp: &rssh_sftp::Sftp, path: &str) -> anyhow::Result<Vec<FileEntry>> {
    let entries = sftp.list_dir(path).await?;
    Ok(entries
        .into_iter()
        .map(|entry| FileEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            size: entry.size,
            modified: entry.modified,
            permissions: entry.permissions,
            owner: entry.owner,
            group: entry.group,
        })
        .collect())
}

async fn build_remote_tree(
    sftp: &rssh_sftp::Sftp,
    path: &str,
    entries: &[FileEntry],
) -> anyhow::Result<TreeNode> {
    let mut root = TreeNode::new("/".into(), "/".into());
    root.expanded = true;
    root.loaded = true;
    for ancestor in ancestor_paths(path) {
        let listing = if ancestor == path {
            entries.to_vec()
        } else {
            list_remote(sftp, &ancestor).await?
        };
        if let Some(node) = tree_node_mut(&mut root, &ancestor) {
            node.children = directory_nodes(&listing);
            node.loaded = true;
            node.loading = false;
            node.expanded = true;
        }
    }
    Ok(root)
}

fn fallback_tree(path: &str, entries: &[FileEntry]) -> TreeNode {
    let mut root = TreeNode::new("/".into(), "/".into());
    root.expanded = true;
    root.loaded = true;
    if path == "/" {
        root.children = directory_nodes(entries);
        return root;
    }
    let mut parent = "/".to_string();
    for component in path
        .trim_start_matches('/')
        .split('/')
        .filter(|part| !part.is_empty())
    {
        let current = join_posix(&parent, component);
        let mut node = TreeNode::new(component.to_string(), current.clone());
        node.expanded = true;
        if current == path {
            node.children = directory_nodes(entries);
            node.loaded = true;
            node.expanded = true;
        }
        if let Some(parent_node) = tree_node_mut(&mut root, &parent) {
            parent_node.children.push(node);
        }
        parent = current;
    }
    root
}

fn directory_nodes(entries: &[FileEntry]) -> Vec<TreeNode> {
    entries
        .iter()
        .filter(|entry| entry.is_dir)
        .map(|entry| TreeNode::new(entry.name.clone(), entry.path.clone()))
        .collect()
}

fn reveal_tree_path(tree: &mut Option<TreeNode>, path: &str) {
    let Some(root) = tree.as_mut() else {
        return;
    };
    for ancestor in ancestor_paths(path) {
        if let Some(node) = tree_node_mut(root, &ancestor) {
            node.expanded = true;
        }
    }
}

fn merge_tree_state(previous: &TreeNode, current: &mut TreeNode, fresh_path: &str) {
    if previous.path != current.path {
        return;
    }
    if current.path != fresh_path {
        current.expanded = previous.expanded;
        current.loaded = previous.loaded;
        current.loading = previous.loading;
    }
    for old_child in &previous.children {
        if let Some(child) = current
            .children
            .iter_mut()
            .find(|child| child.path == old_child.path)
        {
            merge_tree_state(old_child, child, fresh_path);
        } else if old_child.expanded {
            current.children.push(old_child.clone());
        }
    }
}

fn prepare_tree_navigation(
    tree: &mut Option<TreeNode>,
    current_path: &str,
    path: &str,
    toggle: bool,
) -> bool {
    let Some(node) = tree.as_mut().and_then(|root| tree_node_mut(root, path)) else {
        return false;
    };
    if node.loading {
        return false;
    }
    if node.loaded {
        if toggle {
            node.expanded = !node.expanded;
        } else {
            node.expanded = true;
        }
        return path != current_path;
    }
    node.loading = true;
    node.expanded = true;
    true
}

fn tree_node_mut<'a>(node: &'a mut TreeNode, path: &str) -> Option<&'a mut TreeNode> {
    if node.path == path {
        return Some(node);
    }
    node.children
        .iter_mut()
        .find_map(|child| tree_node_mut(child, path))
}

fn flatten_tree(node: &TreeNode, depth: usize, rows: &mut Vec<TreeRow>) {
    rows.push(TreeRow {
        name: node.name.clone(),
        path: node.path.clone(),
        depth,
        expanded: node.expanded,
        loading: node.loading,
        has_children: !node.loaded || !node.children.is_empty(),
    });
    if node.expanded {
        for child in &node.children {
            flatten_tree(child, depth + 1, rows);
        }
    }
}

fn ancestor_paths(path: &str) -> Vec<String> {
    let mut paths = vec!["/".to_string()];
    let mut current = String::new();
    for component in path
        .trim_start_matches('/')
        .split('/')
        .filter(|part| !part.is_empty())
    {
        current.push('/');
        current.push_str(component);
        paths.push(current.clone());
    }
    paths
}

fn parent_path(path: &str) -> Option<String> {
    let trimmed = path.trim_end_matches('/');
    if trimmed.is_empty() {
        return None;
    }
    let separator = trimmed.rfind('/')?;
    Some(match separator {
        0 => "/".into(),
        _ => trimmed[..separator].to_string(),
    })
}

fn join_posix(base: &str, name: &str) -> String {
    if base.is_empty() {
        format!("/{name}")
    } else if base.ends_with('/') {
        format!("{base}{name}")
    } else {
        format!("{base}/{name}")
    }
}

fn valid_remote_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

fn format_modified(seconds: u64) -> String {
    DateTime::<Utc>::from_timestamp(seconds as i64, 0)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

fn format_owner_group(owner: Option<&str>, group: Option<&str>) -> String {
    match (owner, group) {
        (Some(owner), Some(group)) => format!("{owner}/{group}"),
        (Some(owner), None) => owner.into(),
        (None, Some(group)) => format!("/{group}"),
        (None, None) => "—".into(),
    }
}

fn format_size(bytes: u64) -> String {
    const UNITS: [&str; 4] = ["B", "KiB", "MiB", "GiB"];
    let mut value = bytes as f64;
    let mut unit = 0;
    while value >= 1024. && unit < UNITS.len() - 1 {
        value /= 1024.;
        unit += 1;
    }
    if unit == 0 {
        format!("{bytes} B")
    } else {
        format!("{value:.1} {}", UNITS[unit])
    }
}

#[cfg(test)]
#[path = "sftp_tests.rs"]
mod tests;
