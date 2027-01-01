mod browsing;
mod directory;
mod download;
mod journal;
mod mutations;
mod packed_upload;
mod profile;
mod terminal_drop;
use crate::settings::TransferMode;

use crate::visual::ToolbarButton as _;
use std::future::Future;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use anyhow::Context as _;
use std::sync::Arc;
use std::time::Instant;

use crate::{
    dialog_input::{field_input, focus_name, focus_name_on_open, form_input},
    i18n::t,
    logging,
    remote_editor::{RemoteEditorWindow, TextFileTarget, editor_error},
    visual,
};
use chrono::{DateTime, Local, Utc};
use gpui_kit::PathPromptOptions;
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::base::{InteractiveElementExt as _, StyledExt as _};
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    popover::Popover,
    progress::Progress,
    scroll::ScrollableElement as _,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wqshell_hosts::{DIRECTORY_BOOKMARK_LIMIT, Host, Store};

#[derive(Clone, Copy)]
enum TransferSource {
    Download,
    PackedDownload,
    Folder(download::Conflict),
}

#[derive(Clone)]
struct FileEntry {
    name: String,
    path: String,
    is_dir: bool,
    is_symlink: bool,
    size: u64,
    modified: Option<u64>,
    permissions: Option<String>,
    owner: Option<String>,
    group: Option<String>,
}

#[derive(Clone)]
struct RemoteDrag {
    view: EntityId,
    request: u64,
    source: String,
    name: String,
}

impl Render for RemoteDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(visual::selected(cx))
            .max_w(px(300.))
            .truncate()
            .text_sm()
            .child(self.name.clone())
    }
}

fn move_destination(source: &str, name: &str, directory: &str) -> Option<String> {
    if !valid_remote_name(name)
        || directory.is_empty()
        || source == directory
        || directory
            .strip_prefix(source)
            .is_some_and(|suffix| suffix.starts_with('/'))
    {
        return None;
    }
    let target = join_posix(directory, name);
    (target != source).then_some(target)
}

fn remote_move_target(
    target: Stateful<Div>,
    directory: String,
    cx: &mut Context<SftpView>,
) -> Stateful<Div> {
    let id = cx.entity_id();
    let hover = directory.clone();
    target
        .drag_over::<RemoteDrag>(move |style, drag, _, cx| {
            if drag.view == id && move_destination(&drag.source, &drag.name, &hover).is_some() {
                style.bg(visual::selected(cx))
            } else {
                style
            }
        })
        .on_drop(cx.listener(move |view, drag: &RemoteDrag, _, cx| {
            cx.stop_propagation();
            if drag.view != id || drag.request != view.listing_request || !view.can_move_remote(cx)
            {
                return;
            }
            if let Some(to) = move_destination(&drag.source, &drag.name, &directory) {
                view.move_remote(drag.source.clone(), to, cx);
            }
        }))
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

enum TransferUpdate {
    UploadSize(u64),
    Offset(u64),
    Bytes(u64),
    Phase(String),
}

// One latest snapshot per task. A fast SSH stream never queues a UI message per chunk.
struct ProgressSender(tokio::sync::watch::Sender<TransferProgress>);
impl ProgressSender {
    fn send(&self, event: TransferUpdate) {
        self.0
            .send_modify(|state| state.apply(event, Instant::now()));
    }
}

#[derive(Clone)]
struct TransferProgress {
    id: u64,
    name: String,
    host: String,
    upload: bool,
    transferred: u64,
    total: u64,
    started: Instant,
    sample_at: Instant,
    sample_bytes: u64,
    offset: u64,
    speed: f64,
    phase: Option<String>,
    download_path: Option<PathBuf>,
}

impl TransferProgress {
    fn apply(&mut self, event: TransferUpdate, now: Instant) {
        match event {
            TransferUpdate::Offset(n) => {
                self.offset = n;
                self.baseline(n, now);
            }
            TransferUpdate::UploadSize(total) => {
                self.total = total;
                self.offset = 0;
                self.phase = None;
                self.baseline(0, now);
            }
            TransferUpdate::Phase(phase) => {
                self.phase = Some(phase);
                self.baseline(self.transferred, now);
            }
            TransferUpdate::Bytes(n) => self.sample(n, now),
        }
    }

    fn baseline(&mut self, bytes: u64, now: Instant) {
        self.transferred = bytes;
        self.sample_bytes = bytes;
        self.sample_at = now;
        self.speed = 0.;
    }

    fn sample(&mut self, bytes: u64, now: Instant) {
        if bytes < self.transferred {
            self.offset = 0;
            self.baseline(bytes, now);
            return;
        }
        self.transferred = bytes;
        let seconds = now.duration_since(self.sample_at).as_secs_f64();
        if seconds < 0.25 {
            return;
        }
        let delta = bytes - self.sample_bytes;
        if delta == 0 {
            if seconds >= 3. {
                self.baseline(bytes, now);
            }
            return;
        }
        // Time-based smoothing keeps the estimate independent of SFTP chunk size.
        let rate = delta as f64 / seconds;
        self.speed = if self.speed == 0. || seconds >= 3. {
            rate
        } else {
            self.speed + (rate - self.speed) * (1. - (-seconds / 1.5).exp())
        };
        self.sample_at = now;
        self.sample_bytes = bytes;
    }

    fn display_sample(&mut self, now: Instant) {
        if now.duration_since(self.sample_at).as_secs_f64() >= 3. {
            self.speed = 0.;
        } else if self.speed == 0. {
            self.sample(self.transferred, now);
        }
    }

    fn rate_label(&self) -> String {
        if self.total > 0 && self.transferred >= self.total {
            return t!("Finishing transfer…").into_owned();
        }
        if self.speed < 1. {
            return t!("Calculating…").into_owned();
        }
        let mut label = format!("{}/s", format_size(self.speed.round() as u64));
        if let Some(seconds) = transfer_eta(self) {
            label.push_str(" · ");
            label.push_str(&t!(
                "{value} remaining",
                value = format_transfer_duration(seconds)
            ));
        }
        label
    }

    fn phase_label(&self) -> Option<String> {
        let phase = self.phase.as_ref()?;
        Some(if self.upload || self.transferred == 0 {
            phase.clone()
        } else {
            format!("{phase}  {}", format_size(self.transferred))
        })
    }
}

#[derive(Clone)]
struct TransferRecord {
    uploaded_path: Option<String>,
    id: u64,
    name: String,
    host: String,
    upload: bool,
    bytes: u64,
    finished: DateTime<Local>,
    elapsed: u64,
    offset: u64,
    download_path: Option<PathBuf>,
    error: Option<String>,
    offer_sudo: bool,
}

#[derive(Clone)]
struct PendingFileTransfer {
    job: Arc<journal::Journal>,
    name: String,
    local: PathBuf,
    remote: String,
    total: u64,
    checkpoint: Arc<tokio::sync::Mutex<FileCheckpoint>>,
    upload: bool,
    elevated: bool,
}

enum FileCheckpoint {
    Folder(directory::Upload),
    Archive(download::Folder),
    Saved(wqshell_sftp::SavedProgress),
    Download(wqshell_sftp::DownloadCheckpoint),
    Upload {
        target: Option<wqshell_sftp::UploadTarget>,
        state: wqshell_sftp::UploadCheckpoint,
    },
}

type Job = Arc<journal::Journal>;
type StartTask = Box<dyn FnOnce(&mut SftpView, &mut Context<SftpView>)>;

struct WaitingTask {
    id: u64,
    name: String,
    upload: bool,
    job: Option<Job>,
    start: StartTask,
}

#[derive(Default)]
pub struct TransferLog {
    next_id: u64,
    active: Option<TransferProgress>,
    history: Vec<TransferRecord>,
    cancel: Option<tokio::task::AbortHandle>,
    pending_files: Vec<PendingFileTransfer>,
    waiting: std::collections::VecDeque<WaitingTask>,
    failed: Vec<Job>,
    cleaning: Vec<Job>,
    cleanup_errors: Vec<(Job, String)>,
    reconnect_jobs: Vec<Job>,
    pausing: bool,
    loaded_jobs: bool,
    active_job: Option<Arc<journal::Journal>>,
    file_view: Option<WeakEntity<SftpView>>,
    file_view_elevated: bool,
}

impl TransferLog {
    pub(crate) fn tab_progress(&self) -> Option<(f32, String)> {
        self.active.as_ref().map(|t| {
            (
                transfer_percent(t) as f32,
                format!("{} · {}", t.name, t.rate_label()),
            )
        })
    }
    pub(crate) fn tab_suffix(&self) -> String {
        let mut suffix = String::new();
        if let Some(t) = &self.active {
            suffix.push_str(if t.upload { " ↑" } else { " ↓" });
            if t.total > 0 {
                suffix.push_str(&format!("{}%", transfer_percent(t).floor() as u32));
            }
        }
        let (_, waiting) = self.interrupt_counts();
        if waiting > 0 {
            suffix.push_str(&format!(" +{waiting}"));
        }
        if !self.failed.is_empty()
            || !self.cleanup_errors.is_empty()
            || self.history.first().is_some_and(|r| r.error.is_some())
        {
            suffix.push_str(" !");
        }
        suffix
    }

    pub(crate) fn interrupt_counts(&self) -> (usize, usize) {
        (
            usize::from(self.active.is_some()),
            self.waiting.len() + self.reconnect_jobs.len(),
        )
    }

    pub(crate) fn reconnect_failed(&mut self, cx: &mut Context<Self>) {
        self.failed.append(&mut self.reconnect_jobs);
        cx.notify();
    }

    fn enqueue(&mut self, name: String, upload: bool, job: Option<Job>, start: StartTask) {
        self.next_id += 1;
        self.waiting.push_back(WaitingTask {
            id: self.next_id,
            name,
            upload,
            job,
            start,
        });
    }

    fn scheduled(&self, job: &Job) -> bool {
        self.active_job
            .iter()
            .chain(self.cleaning.iter())
            .chain(self.reconnect_jobs.iter())
            .chain(self.waiting.iter().filter_map(|w| w.job.as_ref()))
            .any(|other| Arc::ptr_eq(other, job))
    }

    fn retryable(&self) -> Vec<PendingFileTransfer> {
        self.pending_files
            .iter()
            .filter(|p| {
                !self.scheduled(&p.job)
                    && p.elevated == self.file_view_elevated
                    && self.failed.iter().any(|j| Arc::ptr_eq(j, &p.job))
            })
            .cloned()
            .collect()
    }

    fn pause(&mut self, id: u64) {
        if self.active_job.is_some()
            && self.active.as_ref().is_some_and(|a| a.id == id)
            && self.cancel.is_some()
        {
            self.pausing = true;
            self.cancel_active();
        }
    }

    fn complete_pause(&mut self, id: u64) -> bool {
        if !self.pausing || self.active.as_ref().map(|a| a.id) != Some(id) {
            return false;
        }
        self.active = None;
        self.active_job = None;
        self.pausing = false;
        true
    }

    fn activity_label(&self) -> Option<String> {
        let active = self.active.as_ref()?;
        let uploading =
            self.waiting.iter().filter(|task| task.upload).count() + usize::from(active.upload);
        let downloading = self.waiting.len() + 1 - uploading;
        Some(match (uploading, downloading) {
            (0, _) => format!("↓{downloading}"),
            (_, 0) => format!("↑{uploading}"),
            _ if active.upload => format!("↑{uploading} ↓{downloading}"),
            _ => format!("↓{downloading} ↑{uploading}"),
        })
    }

    fn cleanup_failed(&mut self, job: &Job, error: String) {
        self.cleanup_errors.retain(|(j, _)| !Arc::ptr_eq(j, job));
        self.cleanup_errors.push((
            job.clone(),
            t!(
                "Cleanup failed. Retry Discard progress. {error}",
                error = error
            )
            .into_owned(),
        ));
    }

    fn begin(
        &mut self,
        name: String,
        host: String,
        upload: bool,
        total: u64,
        download_path: Option<PathBuf>,
    ) -> u64 {
        self.next_id += 1;
        let id = self.next_id;
        self.cancel = None;
        self.active = Some(TransferProgress {
            id,
            name,
            host,
            upload,
            transferred: 0,
            total,
            started: Instant::now(),
            sample_at: Instant::now(),
            sample_bytes: 0,
            offset: 0,
            speed: 0.,
            phase: None,
            download_path,
        });
        id
    }

    fn set_cancel(&mut self, cancel: tokio::task::AbortHandle) {
        self.cancel = Some(cancel);
    }

    fn cancel_job(&mut self, job: &Job, cx: &mut Context<Self>) {
        let Some(pending) = self
            .pending_files
            .iter()
            .find(|p| Arc::ptr_eq(&p.job, job))
            .cloned()
        else {
            return;
        };
        if self.cleaning.iter().any(|j| Arc::ptr_eq(j, job)) {
            return;
        }
        if !pending.upload {
            self.cleaning.push(job.clone());
            let job = job.clone();
            cx.spawn(async move |log, cx| {
                let result = cx
                    .background_executor()
                    .spawn(async move {
                        let mut checkpoint = pending.checkpoint.lock().await;
                        match &mut *checkpoint {
                            FileCheckpoint::Saved(s) => s.discard_download(&pending.local),
                            FileCheckpoint::Download(s) => s.discard_download(&pending.local),
                            FileCheckpoint::Archive(_) => Ok(()),
                            _ => Err(anyhow::anyhow!("Unexpected download checkpoint")),
                        }
                    })
                    .await;
                let _ = log.update(cx, |log, cx| {
                    log.cleaning.retain(|j| !Arc::ptr_eq(j, &job));
                    match result {
                        Ok(()) => log.discard(&job),
                        Err(e) => log.cleanup_failed(&job, format!("{e:#}")),
                    }
                    cx.notify();
                });
            })
            .detach();
            return;
        }
        let Some(view) = self.file_view.as_ref().and_then(WeakEntity::upgrade) else {
            self.cleanup_failed(job, t!("Reconnect to discard this transfer.").into_owned());
            return;
        };
        let files = view.read(cx);
        let sftp = files.sftp.clone();
        if pending.upload && pending.elevated != sftp.is_elevated() {
            self.cleanup_failed(
                job,
                t!("Switch to the original file identity to resume this transfer.").into_owned(),
            );
            return;
        }
        self.cleaning.push(job.clone());

        let job = job.clone();
        let parent = parent_path(&pending.remote).filter(|_| pending.upload);
        let task = files.runtime.spawn(async move {
            let mut checkpoint = pending.checkpoint.lock().await;
            match &mut *checkpoint {
                FileCheckpoint::Saved(saved) => {
                    let (mut state, _) = saved.upload(&pending.remote, &sftp)?;
                    state.cancel(&sftp).await?;
                }

                FileCheckpoint::Folder(state) => state.cancel(&sftp, &pending.remote).await?,
                FileCheckpoint::Download(_) => anyhow::bail!("Unexpected upload checkpoint"),
                FileCheckpoint::Upload { state, .. } => state.cancel(&sftp).await?,
                FileCheckpoint::Archive(_) => {}
            }
            Ok::<_, anyhow::Error>(())
        });
        cx.spawn(async move |log, cx| {
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = log.update(cx, |log, cx| {
                log.cleaning.retain(|j| !Arc::ptr_eq(j, &job));
                match result {
                    Ok(()) => log.discard(&job),
                    Err(e) => {
                        log.cleanup_failed(&job, format!("{e:#}"));
                    }
                }
                cx.notify();
            });
            if let Some(parent) = parent {
                let _ = view.downgrade().update(cx, |view, cx| {
                    if !view.closed {
                        view.refresh_changed(&parent, cx)
                    }
                });
            }
        })
        .detach();
    }

    fn discard(&mut self, job: &Arc<journal::Journal>) {
        if let Err(e) = job.try_clear() {
            self.cleanup_failed(job, e.to_string());
            return;
        }
        self.cleanup_errors.retain(|(j, _)| !Arc::ptr_eq(j, job));
        self.failed.retain(|j| !Arc::ptr_eq(j, job));
        self.waiting
            .retain(|w| !w.job.as_ref().is_some_and(|j| Arc::ptr_eq(j, job)));
        self.reconnect_jobs.retain(|j| !Arc::ptr_eq(j, job));
        self.pending_files
            .retain(|pending| !Arc::ptr_eq(&pending.job, job));
    }

    fn remember(&mut self, transfer: PendingFileTransfer) {
        self.cleanup_errors
            .retain(|(j, _)| !Arc::ptr_eq(j, &transfer.job));
        self.failed.retain(|j| !Arc::ptr_eq(j, &transfer.job));
        self.pending_files
            .retain(|pending| !Arc::ptr_eq(&pending.job, &transfer.job));
        self.pending_files.push(transfer);
    }

    fn cancel_active(&mut self) {
        if let Some(cancel) = self.cancel.take() {
            cancel.abort();
        }
    }

    fn publish(&mut self, snapshot: TransferProgress) -> bool {
        if self.active.as_ref().map(|a| a.id) != Some(snapshot.id) {
            return false;
        }
        if let Some(job) = &self.active_job {
            job.observed
                .store(snapshot.transferred, std::sync::atomic::Ordering::Relaxed);
        }
        self.active = Some(snapshot);
        true
    }

    fn clear_history(&mut self) {
        self.history.clear();
    }

    fn finish(&mut self, id: u64, bytes: Option<u64>, error: Option<String>, offer_sudo: bool) {
        if self.active.as_ref().is_some_and(|a| a.id == id) {
            self.pausing = false;
            if let Some(job) = self.active_job.take()
                && error.is_some()
            {
                self.failed.push(job);
            }
        }
        let Some(active) = self.active.take() else {
            return;
        };
        if active.id != id {
            self.active = Some(active);
            return;
        }
        self.cancel = None;
        self.history.insert(
            0,
            TransferRecord {
                uploaded_path: None,
                id,
                name: active.name,
                host: active.host,
                upload: active.upload,
                bytes: bytes.unwrap_or(active.transferred),
                finished: Local::now(),
                elapsed: active.started.elapsed().as_secs(),
                offset: active.offset,
                download_path: active.download_path.filter(|_| error.is_none()),
                error,
                offer_sudo,
            },
        );
        self.history.truncate(50);
    }
}

pub type ShowTransfers = Arc<dyn Fn(&mut Window, &mut App) + Send + Sync>;
pub type ChangeDownloadDirectory = Arc<dyn Fn(PathBuf, &mut Window, &mut App) + Send + Sync>;
type DirectoryQuery = Rc<
    dyn Fn(
        &App,
    ) -> Option<(
        Entity<crate::terminal::Terminal>,
        u64,
        String,
        Entity<crate::terminal::Terminal>,
    )>,
>;
pub type OpenFolderInTerminal = Arc<dyn Fn(&str, &mut Window, &mut App) + Send + Sync>;

pub(crate) const FILE_WIDTHS: [f32; 6] = [0., 72., 56., 132., 100., 120.];
const FILE_MIN: [f32; 6] = [100., 52., 44., 80., 72., 72.];

const TREE_DEFAULT: f32 = 220.;
const TREE_MIN: f32 = 140.;
const TREE_MAX: f32 = 520.;

#[derive(Clone)]
struct TreeDivider(EntityId);

fn tree_drag_width(pointer: f32, available: f32) -> f32 {
    // The layout also caps the visible width to half the pane after a window resize.
    pointer
        .round()
        .clamp(TREE_MIN, (available * 0.5).clamp(TREE_MIN, TREE_MAX))
}

#[derive(Clone)]
struct FileDivider(usize);

pub(crate) fn saved_tree_width(key: &str) -> f32 {
    crate::columns::load(key, [TREE_DEFAULT])[0].clamp(TREE_MIN, TREE_MAX)
}

/// Keep the full name for hover and accessibility. The layout engine measures
/// the remaining width after indentation, the disclosure control and the icon.
pub(crate) fn file_name_label(
    id: impl Into<ElementId>,
    name: &str,
    directory: bool,
) -> impl IntoElement {
    let end = rename_selection(name, directory).end;
    let (stem, suffix) = if name.len() - end <= 12 {
        name.split_at(end)
    } else {
        (name, "")
    };
    let full = name.to_owned();
    h_flex()
        .id(id.into())
        .aria_label(full.clone())
        .min_w_0()
        .overflow_hidden()
        .text_sm()
        .child(div().min_w_0().truncate().child(stem.to_owned()))
        .when(!suffix.is_empty(), |row| {
            row.child(div().flex_none().child(suffix.to_owned()))
        })
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(full.clone())).into())
}

pub(crate) fn directory_label(id: impl Into<ElementId>, name: &str) -> impl IntoElement + Styled {
    let full_name = name.to_owned();
    div()
        .id(id.into())
        .test_support()
        .aria_label(full_name.clone())
        .flex_1()
        .min_w_0()
        .truncate()
        .child(full_name.clone())
        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(full_name.clone())).into())
}

pub(crate) fn file_tree_split<V: 'static>(
    key: &'static str,
    divider_id: &'static str,
    tree: impl IntoElement,
    width: fn(&mut V) -> &mut f32,
    cx: &mut Context<V>,
) -> Div {
    let owner = cx.entity().entity_id();
    h_flex()
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .on_drag_move(
            cx.listener(move |view, event: &DragMoveEvent<TreeDivider>, _, cx| {
                if event.drag(cx).0 != owner {
                    return;
                }
                let next = tree_drag_width(
                    (event.event.position.x - event.bounds.left()).as_f32(),
                    event.bounds.size.width.as_f32(),
                );
                let current = width(view);
                if *current != next {
                    *current = next;
                    crate::columns::save(key, vec![next]);
                    cx.notify();
                }
            }),
        )
        .child(tree)
        .child(
            div()
                .id(divider_id)
                .test_support()
                .group("file-tree-resize")
                .w(px(7.))
                .mx(px(-3.))
                .h_full()
                .flex_none()
                .cursor(CursorStyle::ResizeLeftRight)
                .on_drag(TreeDivider(owner), |_, _, _, cx| cx.new(|_| Empty))
                .on_click(cx.listener(move |view, event: &ClickEvent, _, cx| {
                    if event.click_count() == 2 {
                        *width(view) = TREE_DEFAULT;
                        crate::columns::save(key, vec![TREE_DEFAULT]);
                        cx.notify();
                    }
                }))
                .child(
                    div()
                        .ml(px(3.))
                        .w(px(1.))
                        .h_full()
                        .bg(visual::divider(cx))
                        .group_hover("file-tree-resize", |line| line.bg(cx.theme().primary)),
                ),
        )
}

// Two outer paddings plus five gaps. Freeze the flexible name column on
// the first resize so it cannot absorb the movement of a later divider.
const FILE_SPACING: f32 = 8.;
const FILE_GUTTERS: f32 = 7. * FILE_SPACING;

fn resize_file_column(widths: &mut [f32; 6], i: usize, table_width: f32, x: f32) {
    if i != 0 && widths[0] == 0. {
        widths[0] = (table_width - FILE_GUTTERS - widths[1..].iter().sum::<f32>())
            .clamp(FILE_MIN[0], 2000.);
    }
    let left = widths[..i].iter().sum::<f32>() + (i + 1) as f32 * FILE_SPACING;
    widths[i] = (x - left - FILE_SPACING / 2.).clamp(FILE_MIN[i], 2000.);
}

pub(crate) fn file_table_width(widths: &[f32; 6]) -> f32 {
    FILE_GUTTERS
        + widths
            .iter()
            .zip(FILE_MIN)
            .map(|(&width, min)| width.max(min))
            .sum::<f32>()
}

pub(crate) fn file_cell(cell: Div, widths: &[f32; 6], i: usize) -> Div {
    if i == 0 && widths[0] == 0. {
        cell.flex_1().min_w(px(FILE_MIN[0]))
    } else {
        cell.flex_none().w(px(widths[i].max(FILE_MIN[i])))
    }
}

#[derive(Default)]
struct DirectoryHistory {
    paths: Vec<String>,
    current: usize,
}

impl DirectoryHistory {
    fn target(&self, delta: isize) -> Option<(usize, &str)> {
        let index = self.current.checked_add_signed(delta)?;
        Some((index, self.paths.get(index)?.as_str()))
    }

    // Commit only after the latest listing succeeds. A refresh keeps forward history.
    fn visit(&mut self, path: &str, target: Option<usize>) {
        if let Some(index) = target.filter(|&i| self.paths.get(i).is_some_and(|p| p == path)) {
            self.current = index;
            return;
        }
        if self.paths.get(self.current).is_some_and(|p| p == path) {
            return;
        }
        self.paths.truncate(self.current + 1);
        if self.paths.len() == 100 {
            self.paths.remove(0);
        }
        self.current = self.paths.len();
        self.paths.push(path.to_owned());
    }
}

pub struct SftpView {
    bookmarked: bool,
    navigation: DirectoryHistory,
    host: Host,
    store: Store,
    sftp: Arc<wqshell_sftp::Sftp>,
    login_sftp: Arc<wqshell_sftp::Sftp>,
    switching_identity: bool,
    closed: bool,
    reconnect_files: Option<Rc<dyn Fn(&mut App)>>,
    runtime: Arc<tokio::runtime::Runtime>,
    transfers: Entity<TransferLog>,
    transfer_id: Option<u64>,
    editor_window: Option<RemoteEditorWindow>,
    path_input: Option<Entity<InputState>>,
    path_input_path: Option<String>,
    completion: Completion,
    _path_subscription: Option<Subscription>,
    remote: Pane,
    browsing: browsing::Browsing,
    remote_scroll: ScrollHandle,
    file_order: FileOrder,
    file_widths: [f32; 6],
    tree: Option<TreeNode>,
    tree_scroll: ScrollHandle,
    tree_width: f32,
    home_path: Option<String>,
    status: Option<String>,
    listing_request: u64,
    listing_path: Option<String>,
    deleting: Option<Arc<mutations::Deletion>>,
    pending_reveal: Option<String>,
    initial_action: Option<(bool, AnyWindowHandle)>,
    tree_request: u64,
    change_download_directory: Option<ChangeDownloadDirectory>,
    pub(crate) log_terminal: Option<Rc<dyn Fn(&App) -> Option<Entity<crate::terminal::Terminal>>>>,
    pub(crate) directory_query: Option<DirectoryQuery>,
    pub(crate) locate_upload: Option<Rc<dyn Fn(String, &mut Window, &mut App)>>,
    pub(crate) show_transfers: Option<ShowTransfers>,
    open_folder_in_terminal: Option<OpenFolderInTerminal>,
    download_directory: std::path::PathBuf,
    ask_download_destination: bool,
    transfer_mode: TransferMode,
    file_icon_theme: crate::file_icons::FileIconTheme,
    uploaded: Option<(String, Instant)>,
    upload_drop_hint: Option<(Bounds<Pixels>, String)>,
}

impl SftpView {
    pub fn new(
        host: Host,
        store: Store,
        sftp: wqshell_sftp::Sftp,
        runtime: Arc<tokio::runtime::Runtime>,
        transfers: Entity<TransferLog>,
        previous_path: Option<String>,
        cx: &mut Context<Self>,
    ) -> Self {
        cx.observe(&transfers, |_, _, cx| cx.notify()).detach();
        let cx_view = cx.entity().downgrade();
        transfers.update(cx, |log, cx| {
            if !log.loaded_jobs {
                log.pending_files = journal::load(&host);
                log.loaded_jobs = true;
            }
            log.file_view = Some(cx_view.clone());
            log.file_view_elevated = false;
            cx.notify();
        });
        let sftp = Arc::new(sftp);
        let view = Self {
            host,
            store,
            sftp: sftp.clone(),
            login_sftp: sftp.clone(),
            switching_identity: false,
            closed: false,
            reconnect_files: None,
            runtime,
            transfers,
            transfer_id: None,
            editor_window: None,
            path_input: None,
            path_input_path: None,
            completion: Completion::default(),
            _path_subscription: None,
            remote: Pane::new(String::new()),
            browsing: Default::default(),
            remote_scroll: ScrollHandle::new(),
            file_order: Default::default(),
            file_widths: crate::columns::load("files", FILE_WIDTHS),
            tree: None,
            tree_scroll: ScrollHandle::new(),
            tree_width: saved_tree_width("file-tree"),
            bookmarked: false,
            navigation: DirectoryHistory::default(),
            home_path: None,
            status: None,
            listing_request: 0,
            listing_path: None,
            deleting: None,
            pending_reveal: None,
            initial_action: None,
            tree_request: 0,
            change_download_directory: None,
            log_terminal: None,
            directory_query: None,
            locate_upload: None,
            show_transfers: None,
            open_folder_in_terminal: None,
            download_directory: crate::settings::Settings::default().download_directory,
            ask_download_destination: false,
            transfer_mode: TransferMode::Auto,
            file_icon_theme: Default::default(),
            uploaded: None,
            upload_drop_hint: None,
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
                if let Some(path) = previous_path.filter(|path| path != &home)
                    && let Ok(entries) = list_remote(&sftp, &path).await
                {
                    return Ok((home, path, entries));
                }
                let entries = list_remote(&sftp, &home).await?;
                Ok((home.clone(), home, entries))
            },
            Self::set_initial_listing,
            cx,
        );
        view
    }

    pub(crate) fn current_directory(&self) -> Option<&str> {
        (!self.remote.path.is_empty()).then_some(self.remote.path.as_str())
    }

    /// Gracefully close the SFTP connection in the background.
    pub fn close(&mut self, cx: &mut App) {
        self.closed = true;
        if let Some(job) = &self.deleting {
            job.cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
        if let Some(id) = self.transfer_id.take() {
            self.transfers.update(cx, |log, cx| {
                log.cancel_active();
                log.active_job = None;
                log.finish(
                    id,
                    None,
                    Some(t!("the transfer was cancelled").into_owned()),
                    false,
                );
                cx.notify();
            });
        }
        self.transfers.update(cx, |log, cx| {
            // Drop closures bound to the old channel. Single files stay manually resumable.
            log.waiting.clear();
            log.file_view = None;
            cx.notify();
        });
        let login = self.login_sftp.clone();
        let sftp = self.sftp.clone();
        cx.spawn(async move |_| {
            if sftp.is_elevated() {
                sftp.close().await;
            }
            login.close().await;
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
        result: anyhow::Result<(String, String, Vec<FileEntry>)>,
        cx: &mut Context<Self>,
    ) {
        self.remote.loading = false;
        match result {
            Ok((home, path, entries)) => {
                crate::logging::info(
                    "sftp",
                    format!(
                        "{} initial listing ready: path={path:?} entries={}",
                        self.log_target(),
                        entries.len()
                    ),
                );
                self.browsing = Default::default();
                self.navigation = DirectoryHistory::default();
                self.navigation.visit(&path, None);
                self.remote.path = path.clone();
                self.update_bookmark_state();
                self.remote.entries = entries.clone();
                sort_files(&mut self.remote.entries, self.file_order);
                self.remote.selected = None;
                self.remote.error = None;
                self.tree = Some(fallback_tree(&path, &entries));
                self.home_path = Some(home);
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
        if let Some(path) = self.pending_reveal.take() {
            let action = self.initial_action.take();
            self.reveal_path(path, action, cx);
        }
        cx.notify();
    }

    fn switch_file_identity(
        &mut self,
        password: Option<String>,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.closed
            || self.deleting.is_some()
            || self.remote.loading
            || self.transfers.read(cx).active.is_some()
        {
            return;
        }
        if self
            .editor_window
            .as_ref()
            .is_some_and(|editor| editor.is_open(cx))
        {
            self.status =
                Some(t!("Close the file editor before changing file permissions.").into_owned());
            cx.notify();
            return;
        }
        self.completion.reset();
        self.completion.cache = None;
        let to_root = !self.sftp.is_elevated();
        if !to_root
            && self
                .transfers
                .read(cx)
                .pending_files
                .iter()
                .any(|transfer| transfer.elevated)
        {
            self.status =
                Some(t!("Resume or discard the root transfer before switching back.").into_owned());
            cx.notify();
            return;
        }
        self.remote.loading = true;
        self.switching_identity = true;
        self.status = Some(t!("Switching file identity…").into_owned());
        self.tree_request = self.tree_request.wrapping_add(1);
        cx.notify();
        let login = self.login_sftp.clone();
        let path = self.remote.path.clone();
        self.spawn(
            async move {
                let next = if to_root {
                    Arc::new(login.elevate(password).await?)
                } else {
                    login
                };
                let home = if to_root {
                    next.canonicalize("/root")
                        .await
                        .unwrap_or_else(|_| "/".to_owned())
                } else {
                    next.canonicalize(".").await?
                };
                let listing = if path.is_empty() {
                    list_remote(&next, &home)
                        .await
                        .map(|entries| (home.clone(), entries))
                } else {
                    match list_remote(&next, &path).await {
                        Ok(entries) => Ok((path, entries)),
                        Err(_) if !to_root => list_remote(&next, &home)
                            .await
                            .map(|entries| (home.clone(), entries)),
                        Err(error) => Err(error),
                    }
                };
                match listing {
                    Ok((path, entries)) => Ok((next, home, path, entries)),
                    Err(error) => {
                        if to_root {
                            next.close().await;
                        }
                        Err(error)
                    }
                }
            },
            move |this, result, cx| {
                if this.closed {
                    return;
                }
                this.switching_identity = false;
                this.remote.loading = false;
                match result {
                    Ok((next, home, path, entries)) => {
                        let previous = std::mem::replace(&mut this.sftp, next);
                        if previous.is_elevated() {
                            this.runtime.spawn(async move {
                                previous.close().await;
                            });
                        }
                        this.status = Some(if to_root {
                            t!("Managing files as root.").into_owned()
                        } else {
                            t!("Managing files as {user}.", user = this.host.username).into_owned()
                        });
                        this.transfers.update(cx, |log, cx| {
                            log.file_view_elevated = to_root;
                            cx.notify();
                        });
                        this.set_initial_listing(Ok((home, path, entries)), cx);
                    }
                    Err(error) if error.is::<wqshell_sftp::SudoPasswordRequired>() => {
                        this.status = None;
                        let view = cx.entity().downgrade();
                        let _ = cx.update_window(window, |_, window, cx| {
                            show_sudo_password_prompt(view, window, cx);
                        });
                    }
                    Err(error) => {
                        this.status = Some(
                            t!(
                                "Could not switch file identity: {error}",
                                error = format!("{error:#}")
                            )
                            .into_owned(),
                        );
                    }
                }
                cx.notify();
            },
            cx,
        );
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

    fn path_field(&self, window: &Window, cx: &mut Context<Self>) -> Div {
        let input = self.path_input.as_ref().expect("path input is initialized");
        let focus = input.read(cx).focus_handle(cx);
        let bookmarks = self.directory_bookmark_button(cx).into_any_element();
        let mut field = field_input(
            input,
            cx,
            Input::new(input)
                .id("sftp-path-input")
                .suffix(bookmarks)
                .w_full()
                .h(px(32.))
                .text_sm(),
        )
        .flex_1()
        .min_w_0()
        .relative();
        if !focus.is_focused(window) && self.remote.path.starts_with('/') {
            field = field.child(path_segments(
                &self.remote.path,
                input.clone(),
                36.,
                cx.listener(|this, path: &String, _, cx| this.load_remote(path.clone(), cx)),
                cx,
            ));
        }
        if !self.completion.items.is_empty() {
            let menu = self.path_choices(cx);
            field = field.child(deferred(menu).with_priority(2));
        }
        field.capture_key_down(cx.listener(move |this, event: &KeyDownEvent, window, cx| {
            if focus.is_focused(window) && this.path_key(&event.keystroke.key, window, cx) {
                window.prevent_default();
                cx.stop_propagation();
                cx.notify();
            }
        }))
    }
    fn path_choices(&self, cx: &mut Context<Self>) -> Div {
        let mut menu = div()
            .absolute()
            .left_0()
            .top(px(33.))
            .w_full()
            .occlude()
            .bg(cx.theme().background)
            .border_1()
            .border_color(cx.theme().border)
            .rounded_md()
            .shadow_md()
            .p_1();
        for (i, path) in self.completion.items.iter().cloned().enumerate() {
            let row = div()
                .id(("path-choice", i))
                .px_2()
                .py_1()
                .truncate()
                .cursor_pointer()
                .when(Some(i) == self.completion.index, |r| {
                    r.bg(cx.theme().accent)
                })
                .hover(|r| r.bg(cx.theme().accent))
                .child(path.clone())
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, _, w, cx| {
                        w.prevent_default();
                        cx.stop_propagation();
                        this.completion.reset();
                        this.submit_path(path.clone(), cx);
                        cx.notify();
                    }),
                );
            menu = menu.child(row);
        }
        menu
    }

    fn path_key(&mut self, key: &str, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let n = self.completion.items.len();
        let index = self.completion.index;
        match key {
            "escape" => {
                self.completion.reset();
                self.path_input_path = None;
                window.blur(cx);
            }

            _ if n == 0 => return false,
            "down" => self.completion.index = Some(index.map_or(0, |i| (i + 1) % n)),
            "up" => self.completion.index = Some(index.map_or(n - 1, |i| (i + n - 1) % n)),
            "enter" if index.is_none() => return false,
            "enter" | "tab" => {
                let path = self.completion.items[index.unwrap_or(0)].clone();
                self.completion.reset();
                if key == "enter" {
                    self.submit_path(path, cx)
                } else if let Some(input) = &self.path_input {
                    input.update(cx, |s, cx| s.set_value(format!("{path}/"), window, cx));
                }
            }
            _ => return false,
        }
        true
    }
    fn suggest_path(&mut self, raw: String, cx: &mut Context<Self>) {
        self.completion.reset();
        cx.notify();
        if self.switching_identity
            || raw.is_empty()
            || raw == self.remote.path
            || self.path_input_path.is_none()
            || self.remote.loading
        {
            return;
        }
        let mut prefix = resolve_input_path(&raw, &self.remote.path, self.home_path.as_deref());
        if !prefix.starts_with('/') {
            prefix = join_posix(&self.remote.path, &prefix)
        }
        if raw.ends_with('/') && !prefix.ends_with('/') {
            prefix.push('/')
        }
        let parent = prefix
            .rsplit_once('/')
            .map(|(p, _)| if p.is_empty() { "/" } else { p })
            .unwrap_or("/")
            .to_string();
        let marks = self
            .store
            .directory_bookmarks(&self.host.id)
            .unwrap_or_default();
        if parent == self.remote.path {
            self.completion.cache = Some((
                parent.clone(),
                self.remote
                    .entries
                    .iter()
                    .filter(|e| e.is_dir)
                    .map(|e| e.path.clone())
                    .collect(),
            ));
        }
        if let Some((dir, paths)) = &self.completion.cache
            && dir == &parent
        {
            let mut choices = Completion::default();
            choices.fill(&prefix, paths, &marks);
            self.completion.items = choices.items;
            return;
        }
        self.completion.fill(&prefix, &[], &marks);
        let serial = self.completion.serial;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(160))
                .await;
            let _ = this.update(cx, |this, cx| {
                if this.completion.serial != serial {
                    return;
                }
                let sftp = this.sftp.clone();
                this.spawn(
                    async move {
                        list_remote(&sftp, &parent)
                            .await
                            .map(|entries| (parent, entries))
                    },
                    move |this, result, cx| {
                        if this.completion.serial == serial
                            && let Ok((dir, entries)) = result
                        {
                            let paths: Vec<_> = entries
                                .into_iter()
                                .filter(|e| e.is_dir)
                                .map(|e| e.path)
                                .collect();
                            this.completion.fill(&prefix, &paths, &marks);
                            this.completion.cache = Some((dir, paths));
                            cx.notify();
                        }
                    },
                    cx,
                )
            });
        })
        .detach();
    }
    fn ensure_path_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_input.is_some() {
            return;
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Enter directory path")));
        let subscription = cx.subscribe(&input, |this, input, event, cx| match event {
            InputEvent::Change => this.suggest_path(input.read(cx).value().to_string(), cx),
            InputEvent::PressEnter { .. } => {
                this.submit_path(input.read(cx).value().to_string(), cx);
                cx.notify();
            }
            InputEvent::Blur => {
                this.completion.reset();
                this.completion.cache = None;
                this.path_input_path = None;
                cx.notify();
            }
            _ => {}
        });
        self.path_input = Some(input);
        self._path_subscription = Some(subscription);
        crate::logging::debug(
            "sftp",
            format!("{} path input initialized", self.log_target()),
        );
    }

    fn sync_path_input(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.path_input_path.as_deref() == Some(self.remote.path.as_str()) {
            return;
        }
        let path = self.remote.path.clone();
        if let Some(input) = &self.path_input
            && input.read(cx).value().as_str() != path
        {
            input.update(cx, |input, cx| input.set_value(path.clone(), window, cx));
        }
        self.path_input_path = Some(path);
    }

    pub(crate) fn reveal_path(
        &mut self,
        path: String,
        action: Option<(bool, AnyWindowHandle)>,
        cx: &mut Context<Self>,
    ) {
        if self.switching_identity
            || self.deleting.is_some()
            || self.transfers.read(cx).active.is_some()
        {
            self.status = Some(
                t!("Files are busy. Try opening the path again when the operation finishes.")
                    .into_owned(),
            );
            cx.notify();
            return;
        }
        // Initial connection owns the view until set_initial_listing completes.
        if self.home_path.is_none() && self.remote.loading {
            self.initial_action = action;
            self.pending_reveal = Some(path);
            return;
        }
        self.pending_reveal = None;
        self.remote.loading = true;
        let request = self.next_listing_request();
        self.listing_path = Some(path.clone());
        let sftp = self.sftp.clone();
        let error_path = path.clone();
        self.spawn(
            async move {
                let directory = sftp.is_directory(&path).await?;
                let dir = if directory {
                    path.clone()
                } else {
                    parent_path(&path).ok_or_else(|| anyhow::anyhow!("Invalid file path"))?
                };
                let entries = list_remote(&sftp, &dir).await?;
                anyhow::ensure!(
                    directory || entries.iter().any(|entry| entry.path == path),
                    "{}",
                    t!("The mount path is missing or inaccessible.")
                );
                Ok((dir, entries, (!directory).then_some(path)))
            },
            move |this, result, cx| {
                if this.listing_request != request {
                    return;
                }
                this.listing_path = None;
                let result = result.map(|(dir, entries, file)| {
                    this.pending_reveal = file;
                    (request, dir, entries)
                });
                let target = error_path.clone();
                let ok = result.is_ok();
                this.set_remote_listing(request, error_path, result, None, cx);
                if ok
                    && let Some((download, handle)) = action
                    && let Some(entry) = this
                        .remote
                        .entries
                        .iter()
                        .find(|e| e.path == target && !e.is_dir && !e.is_symlink)
                        .cloned()
                {
                    if download {
                        this.choose_download_entry(entry, cx);
                    } else {
                        let view = cx.entity().downgrade();
                        cx.defer(move |cx| {
                            let _ = handle.update(cx, |_, window, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    if this.listing_request == request {
                                        this.open_text_entry(entry, window, cx)
                                    }
                                });
                            });
                        });
                    }
                }
            },
            cx,
        );
        cx.notify();
    }

    pub(crate) fn submit_path(&mut self, path: String, cx: &mut Context<Self>) {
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
        let path = resolve_input_path(&path, &self.remote.path, self.home_path.as_deref());
        let path = if path.starts_with('/') {
            path
        } else {
            join_posix(&self.remote.path, &path)
        };
        self.open_remote(path, cx);
    }

    pub fn set_change_download_directory(&mut self, change: ChangeDownloadDirectory) {
        self.change_download_directory = Some(change);
    }

    pub fn set_open_folder_in_terminal_callback(&mut self, callback: OpenFolderInTerminal) {
        self.open_folder_in_terminal = Some(callback);
    }

    fn locate_terminal(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.with_terminal_directory(window, cx, |this, path, _, cx| this.submit_path(path, cx));
    }

    fn next_listing_request(&mut self) -> u64 {
        self.completion.reset();
        self.completion.cache = None;
        self.listing_request = self.listing_request.wrapping_add(1);
        self.listing_request
    }

    fn load_remote(&mut self, path: String, cx: &mut Context<Self>) {
        self.load_remote_path(path, false, cx);
    }

    fn travel(&mut self, delta: isize, cx: &mut Context<Self>) {
        if self.remote.loading {
            return;
        }
        let Some((index, path)) = self.navigation.target(delta) else {
            return;
        };
        let path = path.to_owned();
        self.remote.loading = true;
        self.request_directory(path, false, Some(index), cx);
        cx.notify();
    }

    fn load_remote_path(&mut self, path: String, bookmark: bool, cx: &mut Context<Self>) {
        self.request_directory(path, bookmark, None, cx);
    }

    fn request_directory(
        &mut self,
        path: String,
        bookmark: bool,
        target: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        let sftp = self.sftp.clone();
        let request = self.next_listing_request();
        self.listing_path = Some(path.clone());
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
            move |this, result, cx| {
                if request == this.listing_request {
                    this.listing_path = None;
                }
                if bookmark && let Err(error) = &result {
                    if request == this.listing_request {
                        this.remote.loading = false;
                        this.status = Some(
                            t!(
                                "Could not open bookmarked directory: {error}",
                                error = error
                            )
                            .into_owned(),
                        );
                        cx.notify();
                    }
                    return;
                }
                this.set_remote_listing(request, error_path, result, target, cx);
            },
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
        target: Option<usize>,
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
                {
                    let mut fresh = TreeNode::new(node.name.clone(), path.clone());
                    fresh.children = directory_nodes(&entries);
                    fresh.loaded = true;
                    merge_tree_state(node, &mut fresh, &path);
                    node.children = fresh.children;
                    node.loaded = true;
                    node.loading = false;
                    node.expanded = true;
                }
                let previous = (self.remote.path == path)
                    .then(|| {
                        self.remote
                            .selected
                            .and_then(|i| self.remote.entries.get(i))
                            .map(|e| e.path.clone())
                    })
                    .flatten();
                let from = self.remote.path.clone();
                if self.remote.path != path {
                    self.leave_directory();
                    if let Some(p) = self.browsing.history.iter().find(|p| p.path == path) {
                        self.file_order = p.order;
                    }
                    self.remote_scroll.set_offset(point(px(0.), px(0.)));
                }
                let same_directory = self.remote.path == path;
                self.navigation.visit(&path, target);
                self.remote.path = path.clone();
                self.update_bookmark_state();
                self.path_input_path = None;
                let tree_path = path.clone();
                let tree_entries = entries.clone();
                let mut entries = entries;
                sort_files(&mut entries, self.file_order);
                if same_directory && self.pending_reveal.is_none() {
                    preserve_file_anchor(
                        &self.remote_scroll,
                        self.remote.entries.iter().map(|e| e.path.as_str()),
                        entries.iter().map(|e| e.path.as_str()),
                    );
                }
                self.remote.entries = entries;
                let reveal = self.pending_reveal.take();
                if reveal.is_some() {
                    self.browsing.marks.clear();
                } else if !self.browsing.marks.is_empty() {
                    let items = &self.remote.entries;
                    self.browsing.marks = items
                        .iter()
                        .filter(|e| self.browsing.marks.contains(&e.path))
                        .map(|e| e.path.clone())
                        .collect();
                }
                let previous = if !same_directory && reveal.is_none() {
                    self.restore_position(&from)
                } else {
                    previous
                };
                let scroll_to_selection = reveal.is_some();
                self.remote.selected = reveal.or(previous).and_then(|archive| {
                    self.remote
                        .entries
                        .iter()
                        .position(|entry| entry.path == archive)
                });
                if !self.browsing.marks.is_empty() {
                    if self.remote.selected.is_none() {
                        self.remote.selected = self
                            .remote
                            .entries
                            .iter()
                            .position(|e| self.browsing.marks.contains(&e.path));
                    }
                    if self.browsing.marks.len() == 1 {
                        self.browsing.marks.clear();
                    }
                }
                if scroll_to_selection && let Some(index) = self.remote.selected {
                    self.remote_scroll
                        .set_offset(point(px(0.), px(-28. * index.saturating_sub(2) as f32)));
                }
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
                self.pending_reveal = None;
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

    fn update_bookmark_state(&mut self) {
        self.bookmarked = self
            .store
            .directory_bookmarks(&self.host.id)
            .is_ok_and(|paths| paths.contains(&self.remote.path));
    }

    fn directory_bookmark_button(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let view = cx.entity().downgrade();
        Button::new("sftp-directory-bookmarks")
            .frequent_toolbar_icon(cx)
            .small()
            .icon(IconName::Bookmark)
            .when(self.bookmarked, |button| {
                button.bg(cx.theme().primary.opacity(0.16))
            })
            .tooltip(t!("Directory bookmarks"))
            .accessibility_label(t!("Directory bookmarks"))
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let manage = view.clone();
                let menu = menu.item(
                    PopupMenuItem::new(t!("Open directory or bookmark…"))
                        .icon(Icon::new(IconName::Bookmark))
                        .on_click(move |_, window, cx| {
                            let manage = manage.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = manage
                                    .update(cx, |this, cx| this.open_bookmark_dialog(window, cx));
                            });
                        }),
                );
                let Some(entity) = view.upgrade() else {
                    return menu;
                };
                let state = entity.read(cx);
                let home = view.clone();
                let menu = menu.item(
                    PopupMenuItem::new(t!("Home directory"))
                        .icon(Icon::new(IconName::House))
                        .disabled(
                            state.remote.loading
                                || state.home_path.is_none()
                                || state.transfers.read(cx).active.is_some(),
                        )
                        .on_click(move |_, _, cx| {
                            let _ = home.update(cx, |this, cx| this.go_home(cx));
                        }),
                );
                let Ok(paths) = state.store.directory_bookmarks(&state.host.id) else {
                    return menu;
                };
                let saved = paths.contains(&state.remote.path);
                let full = !saved && paths.len() >= DIRECTORY_BOOKMARK_LIMIT;
                let target = view.clone();
                let path = state.remote.path.clone();
                let menu = menu.item(
                    PopupMenuItem::new(if saved {
                        t!("Remove directory bookmark")
                    } else if full {
                        t!("Directory bookmarks full (5)")
                    } else {
                        t!("Bookmark current directory")
                    })
                    .disabled(
                        full || path.is_empty()
                            || state.remote.loading
                            || state.remote.error.is_some(),
                    )
                    .on_click(move |_, window, cx| {
                        let _ = target.update(cx, |this, cx| {
                            let result = if saved {
                                this.store.remove_directory_bookmark(&this.host.id, &path)
                            } else {
                                this.store.add_directory_bookmark(&this.host.id, &path)
                            };
                            if let Err(error) = result {
                                window.push_notification(error.to_string(), cx);
                            }
                            this.update_bookmark_state();
                            cx.notify();
                        });
                    }),
                );
                if paths.is_empty() {
                    return menu;
                }
                paths.into_iter().fold(menu.separator(), |menu, path| {
                    let target = view.clone();
                    menu.item(
                        PopupMenuItem::new(path.clone())
                            .icon(Icon::new(IconName::Folder))
                            .on_click(move |_, _, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    this.open_bookmarked_path(path.clone(), cx)
                                });
                            }),
                    )
                })
            })
    }

    fn open_bookmarked_path(&mut self, path: String, cx: &mut Context<Self>) {
        self.remote.loading = true;
        self.status = None;
        self.load_remote_path(path, true, cx);
        cx.notify();
    }

    fn open_bookmark_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let host = self.host.id.clone();
        let current = self.remote.path.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(current.clone()));
        let view = cx.entity().downgrade();
        let focus = input.clone();
        let input_subscription = std::rc::Rc::new(cx.subscribe(&input, |_, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.refresh_windows();
            }
        }));
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::form(dialog);
            let store = store.clone();
            let host = host.clone();
            let field = input.clone();
            let open = view.clone();
            let row_open = view.clone();
            let refresh = view.clone();
            let open_input = input.clone();
            let input_subscription = input_subscription.clone();
            dialog.title(t!("Open directory or bookmark…")).width(px(500.))
                .content(move |content, window, cx| {
                    let _subscription = &input_subscription;
                    let paths = store.directory_bookmarks(&host).unwrap_or_default();
                    let added = refresh.clone();
                    let removed = refresh.clone();
                    let add_store = store.clone();
                    let add_host = host.clone();
                    let add_input = field.clone();
                    let current = field.read(cx).value().to_string();
                    let selected = current.trim();
                    let cannot_add = !selected.starts_with('/') || paths.len() >= DIRECTORY_BOOKMARK_LIMIT
                        || paths.iter().any(|path| path == selected);
                    let remove_store = store.clone();
                    let remove_host = host.clone();
                    let remove_path = selected.to_owned();
                    content.child(v_flex().gap_3()
                        .child(form_input(&field, window, cx, |input| input.id("bookmark-directory-path")))
                        .child(v_flex().gap_1()
                            .child(h_flex().items_center().justify_between()
                                .child(div().text_sm().child(t!("Directory bookmarks")))
                                .child(h_flex().gap_1()
                                    .child(Button::new("remove-directory-bookmark").destructive_icon(IconName::Trash, cx).small().tooltip(t!("Remove directory bookmark"))
                                        .disabled(!paths.iter().any(|path| path == selected))
                                        .on_click(move |_, window, cx| {
                                            if let Err(error) = remove_store.remove_directory_bookmark(&remove_host, &remove_path) {
                                                window.push_notification(error.to_string(), cx);
                                            }
                                            let _ = removed.update(cx, |this, cx| {
                                                this.update_bookmark_state();
                                                cx.notify();
                                            });
                                            window.refresh();
                                        }))
                                    .child(Button::new("add-directory-bookmark").outline().small()
                                        .icon(IconName::Plus).label(if paths.len() >= DIRECTORY_BOOKMARK_LIMIT {
                                            t!("Directory bookmarks full (5)")
                                        } else { t!("Add bookmark") })
                                        .disabled(cannot_add)
                                        .on_click(move |_, window, cx| {
                                            let path = add_input.read(cx).value().trim().to_owned();
                                            if let Err(error) = add_store.add_directory_bookmark(&add_host, &path) {
                                                window.push_notification(error.to_string(), cx);
                                            }
                                            let _ = added.update(cx, |this, cx| {
                                                this.update_bookmark_state();
                                                cx.notify();
                                            });
                                            window.refresh();
                                        }))))
                            .child(v_flex().id("directory-bookmark-list")
                                .border_1().border_color(visual::divider(cx)).rounded_md().overflow_hidden()
                                .when(paths.is_empty(), |list| list.child(
                                    div().p_2().text_sm().text_color(cx.theme().muted_foreground)
                                        .child(t!("No directory bookmarks."))))
                                .children(paths.into_iter().enumerate().map(|(index, path)| {
                                    let field = field.clone();
                                    let row_open = row_open.clone();
                                    h_flex().id(("directory-bookmark", index)).gap_2().px_2().h(px(30.))
                                        .cursor_pointer().items_center()
                                        .when(path == selected, |row| row.bg(visual::selected(cx)))
                                        .hover(|row| row.bg(visual::hover(cx)))
                                        .child(Icon::new(IconName::Bookmark).xsmall())
                                        .child(div().min_w_0().text_sm().whitespace_nowrap().text_ellipsis().child(path.clone()))
                                        .on_click(move |event, window, cx| {
                                            field.update(cx, |field, cx| field.set_value(path.clone(), window, cx));
                                            if visual::opens_row(event) {
                                                let _ = row_open.update(cx, |this, cx| this.open_bookmarked_path(path.clone(), cx));
                                                window.close_dialog(cx);
                                            }
                                            window.refresh();
                                        })
                                })))))
                })
                .footer(DialogFooter::new()
                    .child(DialogClose::new().child(Button::new("cancel").outline().label(t!("Cancel"))))
                    .child(DialogAction::new().child(Button::new("open-bookmarked-directory").primary().label(t!("Open")))))
                .button_props(DialogButtonProps::default().ok_text(t!("Open")).on_ok(move |_, _, cx| {
                    let path = open_input.read(cx).value().trim().to_owned();
                    if path.is_empty() { return false; }
                    let _ = open.update(cx, |this, cx| this.open_bookmarked_path(path, cx));
                    true
                }))
        });
        focus_name_on_open(&focus, None, window, cx);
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

    fn open_text_entry(&mut self, entry: FileEntry, window: &mut Window, cx: &mut Context<Self>) {
        if entry.is_dir || self.remote.loading || self.transfers.read(cx).active.is_some() {
            return;
        }
        if self
            .editor_window
            .as_ref()
            .is_some_and(|editor| editor.activate_path(&entry.path, cx))
        {
            return;
        }
        let view = cx.entity().clone();
        let sftp = self.sftp.clone();
        let read_sftp = sftp.clone();
        let runtime = self.runtime.clone();
        let operation_runtime = runtime.clone();
        let operation_path = entry.path.clone();
        let log_path = entry.path.clone();
        let refresh_view = view.downgrade();
        let refresh = Arc::new(move |cx: &mut App| {
            let _ = refresh_view.update(cx, |view, cx| view.refresh(cx));
        });
        self.status = Some(t!("Loading file…").into_owned());
        cx.notify();
        logging::debug("editor", format!("opening remote text file {log_path:?}"));
        window
            .spawn(cx, async move |cx| {
                let result = operation_runtime
                    .spawn(async move {
                        read_sftp
                            .open_editor_text(
                                &operation_path,
                                crate::remote_editor::language_for_name(&operation_path) == "log",
                            )
                            .await
                    })
                    .await
                    .map_err(|err| anyhow::anyhow!("text editor task failed: {err}"))
                    .and_then(|result| result);
                let _ = cx.update(|_, cx| {
                    view.update(cx, |this, cx| {
                        if this.closed || this.switching_identity || !Arc::ptr_eq(&this.sftp, &sftp)
                        {
                            return;
                        }
                        match result {
                            Ok(file) => {
                                this.status = None;
                                if let Err(error) = RemoteEditorWindow::open_file(
                                    &mut this.editor_window,
                                    cx,
                                    TextFileTarget {
                                        name: entry.name,
                                        path: entry.path,
                                        session: this.host.name.clone(),
                                        host_identity: format!(
                                            "{}:{}@{}:{}",
                                            this.host.id,
                                            this.host.username,
                                            this.host.address,
                                            this.host.port
                                        ),
                                    },
                                    file,
                                    sftp,
                                    runtime,
                                    refresh,
                                ) {
                                    this.status = Some(editor_error(&error));
                                }
                                cx.notify();
                            }
                            Err(err) => {
                                logging::warn(
                                    "editor",
                                    format!("open {log_path:?} failed: {err:#}"),
                                );
                                this.status = Some(editor_error(&err));
                                cx.notify();
                            }
                        }
                    });
                });
            })
            .detach();
    }

    fn enter_row(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(entry) = self.remote.entries.get(index).cloned() else {
            return;
        };
        if entry.is_dir {
            self.remote.loading = true;
            self.open_remote(join_posix(&self.remote.path, &entry.name), cx);
        } else {
            self.open_text_entry(entry, window, cx);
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

    fn drop_upload(
        &mut self,
        paths: &ExternalPaths,
        directory: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.upload_drop_hint = None;
        cx.notify();
        if directory.is_empty() || !self.can_drop_upload(cx) {
            return;
        }
        if !paths.paths().is_empty() {
            self.check_dropped_upload(
                DroppedUpload {
                    paths: paths.paths().to_vec(),
                    directory,
                    name: String::new(),
                    mode: self.transfer_mode,
                },
                window.window_handle(),
                cx,
            );
        }
    }

    fn can_drop_upload(&self, _cx: &App) -> bool {
        !self.remote.loading && !self.closed && !self.switching_identity && self.deleting.is_none()
    }

    fn check_dropped_upload(
        &mut self,
        plan: DroppedUpload,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.switching_identity {
            return;
        }
        let sftp = self.sftp.clone();
        let identity = sftp.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = async {
                let mut plan = plan;
                let (packed, size) = inspect_dropped_paths(&plan.paths).await?;
                if plan.name.is_empty() {
                    plan.name = dropped_upload_name(&plan.paths)?;
                }
                let mut items = Vec::new();
                let conflict = if packed {
                    for local in &plan.paths {
                        items.push(
                            packed_upload::PackedItem::inspect(
                                local.clone(),
                                &sftp,
                                Some(plan.directory.clone()),
                            )
                            .await?,
                        );
                    }
                    plan.mode = packed_upload::resolve_mode(plan.mode, &items);
                    None
                } else {
                    sftp.upload_target(&plan.remote_path()).await?
                };
                Ok::<_, anyhow::Error>((plan, items, size, conflict))
            }
            .await;
            let _ = tx.send(result);
        });
        let view = cx.entity().downgrade();
        cx.spawn(async move |_, cx| {
            let Ok(result) = rx.await else {
                return;
            };
            let _ = cx.update_window(window, |_, window, cx| {
                let _ = view.update(cx, |this, cx| {
                    if this.closed || this.switching_identity || !Arc::ptr_eq(&this.sftp, &identity)
                    {
                        return;
                    }
                    match result {
                        Ok((plan, items, _, _)) if !items.is_empty() => {
                            this.confirm_packed_upload(plan, Arc::new(items), window, cx)
                        }
                        Ok((plan, _, size, Some(conflict))) => {
                            this.confirm_dropped_upload(plan, size, conflict, window, cx)
                        }
                        Ok((plan, _, size, None)) => {
                            this.start_dropped_upload(plan, size, None, window.window_handle(), cx)
                        }
                        Err(error) => {
                            window.push_notification(file_transfer_error(&error, true), cx)
                        }
                    }
                });
            });
        })
        .detach();
    }

    fn confirm_packed_upload(
        &mut self,
        plan: DroppedUpload,
        items: Arc<Vec<packed_upload::PackedItem>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut conflicts = Vec::new();
        for item in items.iter() {
            item.conflicts(&plan.directory, &mut conflicts);
        }
        if conflicts.is_empty() {
            self.start_packed_upload(plan, items, false, window.window_handle(), cx);
            return;
        }
        let can_overwrite = conflicts.iter().any(|(_, replaceable)| *replaceable);
        let has_incompatible = conflicts.iter().any(|(_, replaceable)| !replaceable);
        let view = cx.entity().downgrade();
        let identity = self.sftp.clone();
        let paths = conflicts
            .iter()
            .take(8)
            .map(|(path, _)| path.as_str())
            .map(str::to_owned)
            .collect::<Vec<_>>();
        let count = conflicts.len();
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::panel(dialog);
            let submit = {
                let view = view.clone();
                let plan = plan.clone();
                let items = items.clone();
                let identity = identity.clone();
                move |overwrite, window: &mut Window, cx: &mut App| {
                    window.close_dialog(cx);
                    let _ = view.update(cx, |this, cx| {
                        if !Arc::ptr_eq(&identity, &this.sftp)
                            || this.switching_identity
                            || this.closed
                        {
                            return;
                        }
                        this.start_packed_upload(
                            plan.clone(),
                            items.clone(),
                            overwrite,
                            window.window_handle(),
                            cx,
                        );
                    });
                }
            };
            let skip = submit.clone();
            let paths = paths.clone();
            dialog
                .title(t!("Upload destination already exists"))
                .width(px(560.))
                .content(move |content, _, _| {
                    content
                        .child(
                            div()
                                .text_sm()
                                .child(t!("Conflicting items ({count})", count = count)),
                        )
                        .children(
                            paths.iter().map(|path| {
                                div().text_sm().whitespace_normal().child(path.clone())
                            }),
                        )
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            Button::new("skip-conflicts")
                                .outline()
                                .label(t!("Skip conflicts"))
                                .on_click(move |_, window, cx| skip(false, window, cx)),
                        )
                        .when(can_overwrite, |footer| {
                            footer.child(
                                Button::new("overwrite-conflicts")
                                    .danger()
                                    .label(if has_incompatible {
                                        t!("Overwrite files and skip other conflicts")
                                    } else {
                                        t!("Overwrite")
                                    })
                                    .on_click(move |_, window, cx| submit(true, window, cx)),
                            )
                        }),
                )
        });
    }

    fn start_packed_upload(
        &mut self,
        plan: DroppedUpload,
        items: Arc<Vec<packed_upload::PackedItem>>,
        overwrite: bool,
        window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        if self.sftp.is_elevated() || plan.mode == TransferMode::Direct {
            let mut queued = false;
            for item in items.iter() {
                if let Some(transfer) =
                    item.direct_transfer(&plan.directory, overwrite, self.sftp.is_elevated())
                {
                    self.run_resumable_file(transfer, cx);
                    queued = true;
                }
            }
            if !queued {
                self.status = Some(t!("No transferable folder entries.").into_owned());
                cx.notify();
            }
            return;
        }
        let sftp = self.sftp.clone();
        self.run_transfer(
            plan.name.clone(),
            true,
            0,
            None,
            {
                let plan = plan.clone();
                move |progress| async move {
                    packed_upload::upload(&sftp, &plan, &items, overwrite, |update| {
                        progress.send(update);
                    })
                    .await
                }
            },
            Some((plan, window)),
            false,
            cx,
        );
    }

    fn offer_sftp_retry(
        &self,
        mut plan: DroppedUpload,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        plan.mode = TransferMode::Direct;
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::panel(dialog);
            let view = view.clone();
            let plan = plan.clone();
            dialog
                .title(t!("Could not extract the upload on the server."))
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            Button::new("retry-sftp")
                                .primary()
                                .label(t!("Retry using SFTP"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let _ = view.update(cx, |this, cx| {
                                        this.check_dropped_upload(
                                            plan.clone(),
                                            window.window_handle(),
                                            cx,
                                        )
                                    });
                                }),
                        ),
                )
        });
    }

    fn confirm_dropped_upload(
        &self,
        plan: DroppedUpload,
        size: u64,
        conflict: wqshell_sftp::UploadTarget,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let view = cx.entity().downgrade();
        let host = self.host.name.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::panel(dialog);
            let rename_view = view.clone();
            let rename = plan.clone();
            let overwrite_view = view.clone();
            let overwrite = plan.clone();
            let expected = conflict.clone();
            dialog
                .title(t!("Upload destination already exists"))
                .width(px(470.))
                .content({
                    let message = t!(
                        "Upload target on {host}: {path}",
                        host = host.as_str(),
                        path = plan.remote_path()
                    )
                    .into_owned();
                    move |content, _, _| content.child(div().text_sm().child(message.clone()))
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            Button::new("upload-save-as")
                                .outline()
                                .label(t!("Save as…"))
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    let plan = rename.clone();
                                    let input_name = plan.name.clone();
                                    let view = rename_view.clone();
                                    let window_handle = window.window_handle();
                                    window.defer(cx, move |window, cx| {
                                        open_remote_name_dialog(
                                            RemoteNamePrompt::UploadAs(&input_name),
                                            window,
                                            cx,
                                            move |name, cx| {
                                                let mut next = plan.clone();
                                                next.name = name;
                                                let _ = view.update(cx, |this, cx| {
                                                    this.check_dropped_upload(
                                                        next,
                                                        window_handle,
                                                        cx,
                                                    )
                                                });
                                            },
                                        );
                                    });
                                }),
                        )
                        .when(conflict.regular && conflict.stamp.is_some(), |footer| {
                            footer.child(
                                Button::new("upload-replace")
                                    .danger()
                                    .label(t!("Overwrite"))
                                    .on_click(move |_, window, cx| {
                                        window.close_dialog(cx);
                                        let _ = overwrite_view.update(cx, |this, cx| {
                                            this.start_dropped_upload(
                                                overwrite.clone(),
                                                size,
                                                Some(expected.clone()),
                                                window.window_handle(),
                                                cx,
                                            );
                                        });
                                    }),
                            )
                        }),
                )
        });
    }

    fn start_dropped_upload(
        &mut self,
        plan: DroppedUpload,
        size: u64,
        expected: Option<wqshell_sftp::UploadTarget>,
        _window: AnyWindowHandle,
        cx: &mut Context<Self>,
    ) {
        let remote = plan.remote_path();
        let transfer = PendingFileTransfer {
            job: journal::Journal::new(),
            name: plan.name,
            local: plan.paths[0].clone(),
            remote,
            total: size,
            checkpoint: Arc::new(tokio::sync::Mutex::new(FileCheckpoint::Upload {
                target: expected,
                state: Default::default(),
            })),
            upload: true,
            elevated: self.sftp.is_elevated(),
        };
        self.run_resumable_file(transfer, cx);
    }

    fn select_upload(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        self.choose_upload(window, false, cx);
    }

    fn select_upload_folder(&mut self, window: AnyWindowHandle, cx: &mut Context<Self>) {
        self.choose_upload(window, true, cx);
    }

    fn choose_upload(&mut self, window: AnyWindowHandle, folders: bool, cx: &mut Context<Self>) {
        if self.remote.loading || self.remote.path.is_empty() {
            return;
        }
        let directory = self.remote.path.clone();
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: !folders,
            directories: folders,
            multiple: true,
            prompt: Some(
                if folders {
                    t!("Select a local folder to upload")
                } else {
                    t!("Select a local file to upload")
                }
                .into(),
            ),
        });
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(paths)) => {
                    if !paths.is_empty() {
                        this.check_dropped_upload(
                            DroppedUpload {
                                paths,
                                directory,
                                name: String::new(),
                                mode: this.transfer_mode,
                            },
                            window,
                            cx,
                        );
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

    pub fn set_file_preferences(
        &mut self,
        directory: std::path::PathBuf,
        ask: bool,
        transfer_mode: TransferMode,
        icon_theme: crate::file_icons::FileIconTheme,
        cx: &mut Context<Self>,
    ) {
        self.download_directory = directory;
        self.ask_download_destination = ask;
        self.transfer_mode = transfer_mode;
        self.file_icon_theme = icon_theme;
        cx.notify();
    }

    fn choose_download_entry(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if entry.is_dir {
            self.status =
                Some(t!("Only files can be transferred; open the folder first.").into_owned());
            cx.notify();
            return;
        }
        let remote = join_posix(&self.remote.path, &entry.name);
        self.choose_download_destination(
            entry.name,
            TransferSource::Download,
            entry.size,
            remote,
            cx,
        );
    }

    fn choose_folder_download(
        &mut self,
        entry: FileEntry,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !entry.is_dir
            || entry.is_symlink
            || self.remote.loading
            || archive_member(&entry.name).is_err()
        {
            self.status = Some(t!("Cannot download this folder.").into_owned());
            cx.notify();
            return;
        }
        if !self.ask_download_destination {
            self.confirm_folder_destination(entry, self.download_directory.clone(), window, cx);
            return;
        }
        let receiver = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Select download directory").into()),
        });
        let handle = window.window_handle();
        let identity = self.sftp.clone();
        cx.spawn(async move |this, cx| {
            let Ok(Ok(Some(paths))) = receiver.await else {
                return;
            };
            let Some(parent) = paths.into_iter().next() else {
                return;
            };
            let _ = cx.update_window(handle, |_, window, cx| {
                let _ = this.update(cx, |this, cx| {
                    if !this.closed && Arc::ptr_eq(&identity, &this.sftp) {
                        this.confirm_folder_destination(entry, parent, window, cx);
                    }
                });
            });
        })
        .detach();
    }

    fn confirm_folder_destination(
        &mut self,
        entry: FileEntry,
        parent: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        use download::Conflict;
        let local = parent.join(&entry.name);
        if !local.try_exists().unwrap_or(true) {
            self.begin_transfer_task(
                entry.name,
                TransferSource::Folder(Conflict::New),
                0,
                local,
                entry.path,
                cx,
            );
            return;
        }
        if !std::fs::symlink_metadata(&local).is_ok_and(|m| m.is_dir()) {
            window.push_notification(t!("The download destination already exists."), cx);
            return;
        }
        let identity = self.sftp.clone();
        let view = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::panel(dialog);
            let path = local.display().to_string();
            let action = |id: &'static str, policy, label: std::borrow::Cow<'static, str>| {
                let local = local.clone();
                let entry = entry.clone();
                let identity = identity.clone();
                let view = view.clone();
                Button::new(id)
                    .outline()
                    .label(label)
                    .on_click(move |_, window, cx| {
                        window.close_dialog(cx);
                        let _ = view.update(cx, |this, cx| {
                            if !this.closed && Arc::ptr_eq(&identity, &this.sftp) {
                                this.begin_transfer_task(
                                    entry.name.clone(),
                                    TransferSource::Folder(policy),
                                    0,
                                    local.clone(),
                                    entry.path.clone(),
                                    cx,
                                );
                            }
                        });
                    })
            };
            dialog
                .title(t!("Merge into existing folder?"))
                .content(move |body, _, _| body.child(div().text_sm().child(path.clone())))
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(action(
                            "download-skip",
                            Conflict::Skip,
                            t!("Skip existing files"),
                        ))
                        .child(action(
                            "download-overwrite",
                            Conflict::Overwrite,
                            t!("Overwrite existing files"),
                        )),
                )
        });
    }

    fn choose_packed_download(&mut self, entry: FileEntry, cx: &mut Context<Self>) {
        if !entry.is_dir || entry.is_symlink || self.remote.loading {
            return;
        }
        if let Err(error) = archive_member(&entry.name) {
            self.status = Some(error.to_string());
            cx.notify();
            return;
        }
        self.choose_download_destination(
            format!("{}.tar.gz", entry.name),
            TransferSource::PackedDownload,
            0,
            entry.path,
            cx,
        );
    }

    fn choose_download_destination(
        &mut self,
        name: String,
        source: TransferSource,
        total: u64,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        let local = self.download_directory.join(&name);
        if !self.ask_download_destination
            && !(matches!(source, TransferSource::PackedDownload) && local.exists())
        {
            self.begin_transfer_task(name, source, total, local, remote, cx);
            return;
        }
        let directory = self.download_directory.clone();
        let receiver = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .map_err(|_| anyhow::anyhow!(t!("the operation was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| match result {
                Ok(Some(local)) => {
                    this.begin_transfer_task(name, source, total, local, remote, cx);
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

    fn begin_transfer_task(
        &mut self,
        name: String,
        source: TransferSource,
        total: u64,
        local: PathBuf,
        remote: String,
        cx: &mut Context<Self>,
    ) {
        let checkpoint = match source {
            TransferSource::Download => {
                match wqshell_sftp::DownloadCheckpoint::for_destination(&local) {
                    Ok(state) => FileCheckpoint::Download(state),
                    Err(error) => {
                        self.status = Some(file_transfer_error(&error, false));
                        cx.notify();
                        return;
                    }
                }
            }
            TransferSource::PackedDownload => {
                FileCheckpoint::Archive(download::Folder::new(TransferMode::Gzip, None))
            }
            TransferSource::Folder(policy) => {
                FileCheckpoint::Archive(download::Folder::new(self.transfer_mode, Some(policy)))
            }
        };
        self.run_resumable_file(
            PendingFileTransfer {
                job: journal::Journal::new(),
                name,
                local,
                remote,
                total,
                upload: false,
                elevated: self.sftp.is_elevated(),
                checkpoint: Arc::new(tokio::sync::Mutex::new(checkpoint)),
            },
            cx,
        );
    }

    pub(crate) fn set_reconnect_files(&mut self, reconnect: Rc<dyn Fn(&mut App)>) {
        self.reconnect_files = Some(reconnect);
    }

    pub(crate) fn resume_pending_file(&mut self, cx: &mut Context<Self>) {
        let jobs = self.transfers.update(cx, |log, cx| {
            cx.notify();
            std::mem::take(&mut log.reconnect_jobs)
        });
        for job in jobs {
            let Some(pending) = self
                .transfers
                .read(cx)
                .pending_files
                .iter()
                .find(|p| Arc::ptr_eq(&p.job, &job))
                .cloned()
            else {
                continue;
            };
            self.run_resumable_file(pending, cx);
        }
    }

    fn advance_queue(&mut self, cx: &mut Context<Self>) {
        if self.closed
            || self.deleting.is_some()
            || self.switching_identity
            || self.transfers.read(cx).active.is_some()
        {
            return;
        }
        // A lost channel must not trigger one reconnect per waiting item.
        if self.sftp.is_closed() {
            self.transfers.update(cx, |log, cx| {
                while let Some(task) = log.waiting.pop_front() {
                    if let Some(job) = task.job {
                        log.failed.push(job);
                    } else {
                        let id = log.begin(task.name, self.host.name.clone(), task.upload, 0, None);
                        log.finish(
                            id,
                            None,
                            Some(t!("File connection lost before transfer.").into_owned()),
                            false,
                        );
                    }
                }
                cx.notify();
            });
            return;
        }
        let next = self.transfers.update(cx, |log, cx| {
            cx.notify();
            log.waiting.pop_front()
        });
        if let Some(task) = next {
            (task.start)(self, cx);
        }
    }

    fn run_resumable_file(&mut self, transfer: PendingFileTransfer, cx: &mut Context<Self>) {
        if self.closed
            || self.deleting.is_some()
            || self.switching_identity
            || self.transfers.read(cx).scheduled(&transfer.job)
        {
            return;
        }
        if transfer.elevated != self.sftp.is_elevated() {
            self.status = Some(
                t!("Switch to the original file identity to resume this transfer.").into_owned(),
            );
            cx.notify();
            return;
        }
        if self.transfers.read(cx).active.is_some() {
            self.transfers.update(cx, |log, cx| {
                log.remember(transfer.clone());
                log.enqueue(
                    transfer.name.clone(),
                    transfer.upload,
                    Some(transfer.job.clone()),
                    Box::new(move |view, cx| view.run_resumable_file(transfer, cx)),
                );
                cx.notify();
            });
            cx.notify();
            return;
        }
        if self.sftp.is_closed()
            && let Some(reconnect) = self.reconnect_files.clone()
        {
            let first = self.transfers.update(cx, |log, cx| {
                log.reconnect_jobs.push(transfer.job.clone());
                log.remember(transfer);
                cx.notify();
                log.reconnect_jobs.len() == 1
            });
            if first {
                cx.defer(move |cx| reconnect(cx));
            }
            return;
        }
        self.transfers.update(cx, |log, _| {
            log.active_job = Some(transfer.job.clone());
            log.remember(transfer.clone());
        });
        let record = transfer.recorder::<wqshell_sftp::SavedProgress>(&self.host);
        let folder_record = transfer.recorder::<directory::Cursor>(&self.host);
        let sftp = self.sftp.clone();
        self.run_transfer(
            transfer.name.clone(),
            transfer.upload,
            transfer.total,
            (!transfer.upload).then(|| transfer.local.clone()),
            move |progress| async move {
                // Resumable copies first report the verified checkpoint, before any new I/O.
                let mut first = true;
                let report = |bytes| {
                    progress.send(if std::mem::take(&mut first) {
                        TransferUpdate::Offset(bytes)
                    } else {
                        TransferUpdate::Bytes(bytes)
                    });
                };
                let mut checkpoint = transfer.checkpoint.lock().await;
                if let FileCheckpoint::Saved(saved) = &*checkpoint {
                    *checkpoint = if transfer.upload {
                        let (state, target) = saved.upload(&transfer.remote, &sftp)?;
                        FileCheckpoint::Upload { state, target }
                    } else {
                        FileCheckpoint::Download(saved.download(&transfer.local)?)
                    };
                }
                match &mut *checkpoint {
                    FileCheckpoint::Folder(state) => {
                        state
                            .run(
                                &sftp,
                                &transfer.local,
                                &transfer.remote,
                                &transfer.job,
                                folder_record,
                                report,
                            )
                            .await
                    }
                    FileCheckpoint::Archive(state) => {
                        state
                            .run(&sftp, &transfer.remote, &transfer.local, |event| {
                                progress.send(event);
                            })
                            .await
                    }
                    FileCheckpoint::Saved(_) => unreachable!(),
                    FileCheckpoint::Download(state) => {
                        state.record = Some(Box::new(record));
                        sftp.download_resumable(&transfer.remote, &transfer.local, state, report)
                            .await
                    }
                    FileCheckpoint::Upload { target, state } => {
                        state.record = Some(Box::new(record));
                        sftp.upload_resumable(
                            &transfer.local,
                            &transfer.remote,
                            target.as_ref(),
                            state,
                            report,
                        )
                        .await
                    }
                }
            },
            None,
            true,
            cx,
        );
    }

    fn run_transfer<F>(
        &mut self,
        name: String,
        upload: bool,
        total: u64,
        download_path: Option<PathBuf>,
        transfer: impl FnOnce(ProgressSender) -> F + Send + 'static,
        retry_drop: Option<(DroppedUpload, AnyWindowHandle)>,
        resumable: bool,
        cx: &mut Context<Self>,
    ) where
        F: Future<Output = anyhow::Result<u64>> + Send + 'static,
    {
        if self.closed || self.switching_identity || self.deleting.is_some() {
            return;
        }
        if self.transfers.read(cx).active.is_some() {
            self.transfers.update(cx, |log, cx| {
                log.enqueue(
                    name.clone(),
                    upload,
                    None,
                    Box::new(move |view, cx| {
                        view.run_transfer(
                            name,
                            upload,
                            total,
                            download_path,
                            transfer,
                            retry_drop,
                            resumable,
                            cx,
                        );
                    }),
                );
                cx.notify();
            });
            cx.notify();
            return;
        }
        let host = self.host.name.clone();
        let transfers = self.transfers.clone();
        let id = transfers.update(cx, |log, cx| {
            let id = log.begin(name.clone(), host, upload, total, download_path);
            cx.notify();
            id
        });
        self.transfer_id = Some(id);
        self.status = None;
        let (progress_tx, mut progress_rx) = tokio::sync::watch::channel(
            transfers
                .read(cx)
                .active
                .clone()
                .expect("just started transfer"),
        );
        let final_progress = progress_rx.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let transfer_task = self.runtime.spawn(async move {
            let result = transfer(ProgressSender(progress_tx)).await;
            let _ = tx.send(result);
        });
        transfers.update(cx, |log, cx| {
            log.set_cancel(transfer_task.abort_handle());
            cx.notify();
        });
        cx.spawn(async move |this, cx| {
            // Refresh at most eight times per second, sleeping once an idle rate expires.
            let mut ticking = false;
            loop {
                if !ticking && progress_rx.changed().await.is_err() {
                    break;
                }

                let mut state = progress_rx.borrow_and_update().clone();

                state.display_sample(Instant::now());
                ticking = state.speed > 0.
                    || state.sample_bytes != state.transferred
                        && state.sample_at.elapsed().as_secs() < 3;
                let ok = this.update(cx, |this, cx| {
                    if this.transfer_id != Some(id) {
                        return false;
                    }
                    this.transfers.update(cx, |log, cx| {
                        let changed = log.active.as_ref().is_some_and(|a| {
                            a.transferred != state.transferred
                                || a.phase != state.phase
                                || a.speed != state.speed
                                || a.total != state.total
                                || a.offset != state.offset
                        });
                        if changed && log.publish(state) {
                            cx.notify();
                        }
                    });
                    true
                });
                if !matches!(ok, Ok(true)) {
                    return;
                }
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(125))
                    .await;
            }
        })
        .detach();
        let refresh_path = retry_drop
            .as_ref()
            .map(|(plan, _)| plan.directory.clone())
            .or_else(|| {
                let log = self.transfers.read(cx);
                let job = log.active_job.as_ref()?;
                let file = log
                    .pending_files
                    .iter()
                    .find(|p| Arc::ptr_eq(&p.job, job))?;
                parent_path(&file.remote)
            })
            .unwrap_or_else(|| self.remote.path.clone());
        cx.spawn(async move |this, cx| {
            let received = rx.await;
            let aborted = received.is_err();
            let result = received
                .map_err(|_| anyhow::anyhow!(t!("the transfer was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                if this.transfer_id != Some(id) {
                    return;
                }
                // Drain even short transfers and cancellations before the final UI tick.
                this.transfers.update(cx, |log, _| {
                    log.publish(final_progress.borrow().clone());
                });
                if aborted && this.transfers.read(cx).pausing {
                    this.transfer_id = None;
                    this.transfers.update(cx, |log, cx| {
                        log.complete_pause(id);
                        cx.notify();
                    });
                    this.advance_queue(cx);
                    cx.notify();
                    return;
                }
                let extraction_failed = result
                    .as_ref()
                    .err()
                    .is_some_and(|error| error.is::<packed_upload::RemoteExtractionFailed>());
                let refresh_failed_upload = upload && result.is_err();
                if resumable
                    && this.transfer_id == Some(id)
                    && (result.is_ok()
                        || result.as_ref().is_err_and(|error| {
                            error.is::<wqshell_sftp::TransferChanged>()
                                || wqshell_sftp::is_remote_permission_denied(error)
                        }))
                {
                    this.transfers.update(cx, |log, cx| {
                        if let Some(job) = log.active_job.take() {
                            if result.is_err() {
                                let log = cx.entity();
                                cx.defer(move |cx| {
                                    log.update(cx, |log, cx| log.cancel_job(&job, cx))
                                });
                            } else {
                                log.discard(&job);
                            }
                        }
                    });
                }
                this.finish_transfer(result, upload, refresh_path.clone(), cx);
                this.advance_queue(cx);
                if refresh_failed_upload {
                    this.refresh_changed(&refresh_path, cx);
                }
                if extraction_failed && let Some((plan, window)) = retry_drop {
                    let view = cx.entity().downgrade();
                    let _ = cx.update_window(window, |_, window, cx| {
                        let _ = view.update(cx, |this, cx| this.offer_sftp_retry(plan, window, cx));
                    });
                }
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
        let error = result
            .as_ref()
            .err()
            .map(|err| file_transfer_error(err, upload));
        let offer_sudo = upload
            && !self.sftp.is_elevated()
            && self.host.username != "root"
            && result
                .as_ref()
                .is_err_and(wqshell_sftp::is_remote_permission_denied);
        let bytes = result.as_ref().ok().copied();
        if let Some(id) = transfer_id {
            self.transfers.update(cx, |log, cx| {
                log.finish(id, bytes, error, offer_sudo);
                if upload
                    && result.is_ok()
                    && let Some(record) = log.history.first_mut().filter(|r| r.id == id)
                {
                    record.uploaded_path = Some(join_posix(&refresh_path, &record.name));
                }
                cx.spawn(async move |log, cx| {
                    cx.background_executor()
                        .timer(std::time::Duration::from_secs(2))
                        .await;
                    let _ = log.update(cx, |_, cx| cx.notify());
                })
                .detach();
                cx.notify();
            });
        }
        match result {
            Ok(bytes) => {
                if let Some(name) = name {
                    if upload && refresh_path == self.remote.path {
                        self.uploaded = Some((join_posix(&refresh_path, &name), Instant::now()));
                        cx.spawn(async move |view, cx| {
                            cx.background_executor()
                                .timer(std::time::Duration::from_secs(2))
                                .await;
                            let _ = view.update(cx, |_, cx| cx.notify());
                        })
                        .detach();
                    }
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
                    self.refresh_changed(&refresh_path, cx);
                } else {
                    cx.notify();
                }
            }
            Err(err) => {
                self.status = Some(file_transfer_error(&err, upload));
                cx.notify();
            }
        }
    }

    fn new_folder(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let base = self.remote.path.clone();
        open_remote_name_dialog(RemoteNamePrompt::NewFolder, window, cx, move |name, cx| {
            view.update(cx, |view, cx| {
                view.create_folder(join_posix(&base, &name), cx)
            });
        });
    }

    fn new_file(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let base = self.remote.path.clone();
        open_remote_name_dialog(RemoteNamePrompt::NewFile, window, cx, move |name, cx| {
            view.update(cx, |view, cx| {
                view.create_file(join_posix(&base, &name), cx)
            });
        });
    }

    fn create_file(&mut self, path: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let Some(refresh) = parent_path(&path) else {
            return;
        };
        let created = FileEntry::created(path.clone(), false);
        self.remote.loading = true;
        self.status = None;
        cx.notify();
        self.spawn(
            async move { sftp.create_file(&path).await },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("File created.").into_owned());
                    if this.remote.path == refresh && this.listing_path.is_none() {
                        this.pending_reveal = Some(created.path.clone());
                    }
                    this.show_created(created);
                    this.remote.loading = false;
                    this.refresh_changed(&refresh, cx);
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

    fn rename_entry(&mut self, entry: FileEntry, window: &mut Window, cx: &mut Context<Self>) {
        let view = cx.entity();
        let Some(base) = parent_path(&entry.path) else {
            return;
        };
        let from = entry.path;
        open_remote_name_dialog(
            RemoteNamePrompt::Rename {
                name: &entry.name,
                is_dir: entry.is_dir,
            },
            window,
            cx,
            move |name, cx| {
                view.update(cx, |view, cx| {
                    view.rename_remote(from.clone(), join_posix(&base, &name), cx)
                });
            },
        );
    }

    fn can_move_remote(&self, cx: &App) -> bool {
        !self.closed
            && !self.switching_identity
            && self.remote.error.is_none()
            && self.can_drop_upload(cx)
    }

    fn move_remote(&mut self, from: String, to: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let request = self.listing_request;
        let target = to.clone();
        let source = from.clone();
        self.remote.loading = true;
        self.status = None;
        cx.notify();
        self.spawn(
            async move {
                if sftp.upload_target(&to).await?.is_some() {
                    return Ok(false);
                }
                // Standard SFTP v3 rename must not replace an existing target.
                sftp.rename(&from, &to).await?;
                Ok(true)
            },
            move |this, result, cx| {
                if this.closed || request != this.listing_request {
                    return;
                }
                this.remote.loading = matches!(result, Ok(true));
                this.status = Some(match result {
                    Ok(true) => {
                        this.show_renamed(&source, &target);
                        this.refresh_changed(&this.remote.path.clone(), cx);
                        t!("Moved to {path}", path = target.as_str()).into_owned()
                    }
                    Ok(false) => t!(
                        "Move blocked by existing file {path}",
                        path = target.as_str()
                    )
                    .into_owned(),
                    Err(err) => format!("{err:#}"),
                });
                cx.notify();
            },
            cx,
        );
    }

    fn rename_remote(&mut self, from: String, to: String, cx: &mut Context<Self>) {
        let sftp = self.sftp.clone();
        let Some(refresh) = parent_path(&from) else {
            return;
        };
        let old = from.clone();
        let new = to.clone();
        self.remote.loading = true;
        cx.notify();
        self.spawn(
            async move {
                anyhow::ensure!(
                    sftp.upload_target(&to).await?.is_none(),
                    "Destination already exists: {to}"
                );
                sftp.rename(&from, &to).await
            },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Renamed.").into_owned());
                    this.show_renamed(&old, &new);
                    if let Some(suffix) = this.remote.path.strip_prefix(&old)
                        && (suffix.is_empty() || suffix.starts_with('/'))
                        && this.listing_path.is_none()
                    {
                        this.load_remote(format!("{new}{suffix}"), cx);
                        return;
                    }
                    this.remote.loading = false;
                    this.refresh_changed(&refresh, cx);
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
        let Some(refresh) = parent_path(&path) else {
            return;
        };
        let created = FileEntry::created(path.clone(), true);
        self.remote.loading = true;
        cx.notify();
        self.spawn(
            async move { sftp.create_dir(&path).await },
            move |this, result, cx| match result {
                Ok(()) => {
                    this.status = Some(t!("Folder created.").into_owned());
                    if this.remote.path == refresh && this.listing_path.is_none() {
                        this.pending_reveal = Some(created.path.clone());
                    }
                    this.show_created(created);
                    this.remote.loading = false;
                    this.refresh_changed(&refresh, cx);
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

    fn render_path_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        let transferring = self.deleting.is_some() || self.transfers.read(cx).active.is_some();
        let idle = !self.closed && !self.remote.loading && self.remote.error.is_none();
        let can_upload = idle && self.deleting.is_none() && !self.remote.path.is_empty();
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
            .child({
                self.path_field(window, cx)
            })
            .child({
                let root = self.sftp.is_elevated();
                let login_is_root = self.host.username == "root";
                Button::new("sftp-file-identity")
                    .small()
                    .ghost()
                    .flex_none()
                    .label("sudo")
                    .when(root || login_is_root, |button| crate::visual::root_identity(button, cx))
                    .tooltip(if login_is_root { "root".into() } else if root {
                        t!("Switch back to {user}", user = self.host.username)
                    } else {
                        t!("Switch file window to root")
                    })
                    .disabled(transferring || self.remote.loading || self.host.username == "root")
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.switch_file_identity(None, window.window_handle(), cx);
                    }))
            })
            .child(
                gpui_kit::component::toolbar::Toolbar::new("sftp-navigation").small()
                    .flex_none().items_center().gap_0p5()
                    .child(
                        Button::new("sftp-up")
                            .file_toolbar_icon(cx)
                            .small()
                            .icon(IconName::ArrowUp)
                            .tooltip(t!("Parent directory"))
                            .disabled(self.remote.loading || self.remote.path == "/")
                            .on_click(cx.listener(|this, _, _, cx| this.go_up(cx))),
                    )
                    .child(
                        Button::new("sftp-refresh")
                            .file_toolbar_icon(cx)
                            .small()
                            .icon(IconName::RefreshCw)
                            .tooltip(t!("Refresh"))
                            .disabled(self.remote.loading)
                            .on_click(cx.listener(|this, _, _, cx| this.refresh(cx))),
                    ),
            )
            .child(
                gpui_kit::component::toolbar::Toolbar::new("sftp-tools").small()
                    .flex_none()
                    .items_center()
                    .gap_0p5()
                    .content(div().w(px(1.)).h(px(16.)).mx_1().bg(visual::divider(cx)))
                    .child(
                        Button::new("sftp-open-terminal")
                            .file_toolbar_icon(cx)
                            .small()
                            .icon(IconName::Terminal)
                            .tooltip(t!("Change terminal directory"))
                            .accessibility_label(t!("Change terminal directory"))
                            .disabled(self.remote.loading || self.remote.path.is_empty()
                                || self.remote.error.is_some() || self.open_folder_in_terminal.is_none())
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(action) = this.open_folder_in_terminal.clone() {
                                    let path = this.remote.path.clone();
                                    window.defer(cx, move |window, cx| action(&path, window, cx));
                                }
                            })),
                    )
                    .child(
                        Button::new("sftp-locate-terminal")
                            .file_toolbar_icon(cx)
                            .small()
                            .icon(IconName::FolderOpen)
                            .tooltip(t!("Open terminal directory in Files"))
                            .accessibility_label(t!("Open terminal directory in Files"))
                            .disabled(self.remote.loading || transferring || self.directory_query.is_none())
                            .on_click(cx.listener(|this, _, window, cx| this.locate_terminal(window, cx))),
                    )
                    .when(self.remote.loading, |bar| {
                        bar.content(
                            Icon::new(IconName::LoaderCircle)
                                .small()
                                .text_color(cx.theme().muted_foreground),
                        )
                    })
                    .content(div().w(px(1.)).h(px(16.)).mx_1().bg(visual::divider(cx)))
                    .child(
                        Button::new("sftp-upload")
                            .file_toolbar_icon(cx)
                            .small()
                            .icon(IconName::CloudUpload)
                            .tooltip(t!("Upload"))
                            .disabled(!can_upload)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_upload(window.window_handle(), cx)
                            })),
                    )
                    .child(
                        Button::new("sftp-upload-folder")
                            .file_toolbar_icon(cx)
                            .small()
                            .icon(Icon::default().data(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"><path d="M20 20H4a2 2 0 0 1-2-2V5a2 2 0 0 1 2-2h5l3 3h8a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2ZM12 17V10m-3 3 3-3 3 3"/></svg>"#))
                            .tooltip(t!("Upload folder…"))
                            .disabled(!can_upload)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.select_upload_folder(window.window_handle(), cx)
                            })),
                    )
                    .content(render_transfer_popover(
                        self.show_transfers.clone(),
                        self.transfers.clone(),
                        self.download_directory.clone(),
                        self.change_download_directory.clone(),
                        cx,
                    )),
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
        let terminal_action = self.open_folder_in_terminal.clone();
        let menu_loading = row.loading || self.remote.loading;
        let blocked =
            menu_loading || self.deleting.is_some() || self.transfers.read(cx).active.is_some();
        let folder = FileEntry::created(row.path.clone(), true);
        h_flex()
            .id(ElementId::Name(format!("remote-tree-row-{index}").into()))
            .w_full()
            .min_w_0()
            .flex_none()
            .items_center()
            .h(px(28.))
            .px_1()
            .cursor_pointer()
            .map(|row| visual::list_row(row, selected, cx))
            .when(self.can_drop_upload(cx), |target| {
                upload_drop_target(target, row.path.clone(), cx)
            })
            .when(self.can_move_remote(cx), |target| {
                remote_move_target(target, row.path.clone(), cx)
            })
            .test_support()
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
                let terminal_item =
                    open_in_terminal_item(copy_path.clone(), terminal_action.clone());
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
                .item(terminal_item)
                .item(
                    PopupMenuItem::new(t!("Copy folder path"))
                        .icon(Icon::new(IconName::Copy))
                        .on_click(move |_, _, cx| {
                            copy_view.update(cx, |view, cx| view.copy_path(copy_path.clone(), cx));
                        }),
                )
                .when(folder.path != "/", |menu| {
                    let download = view.clone();
                    let rename = view.clone();
                    let delete = view.clone();
                    let item = folder.clone();
                    let edit = folder.clone();
                    let path = folder.path.clone();
                    let folder_view = view.clone();
                    let folder_entry = folder.clone();
                    menu.item(
                        PopupMenuItem::new(t!("Download"))
                            .icon(Icon::new(IconName::CloudDownload))
                            .disabled(blocked)
                            .on_click(move |_, window, cx| {
                                folder_view.update(cx, |v, cx| {
                                    v.choose_folder_download(folder_entry.clone(), window, cx)
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Download as Archive"))
                            .icon(Icon::new(IconName::CloudDownload))
                            .disabled(blocked)
                            .on_click(move |_, _, cx| {
                                download
                                    .update(cx, |v, cx| v.choose_packed_download(item.clone(), cx))
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Rename"))
                            .icon(Icon::new(IconName::Pencil))
                            .disabled(blocked)
                            .on_click(move |_, w, cx| {
                                rename.update(cx, |v, cx| v.rename_entry(edit.clone(), w, cx))
                            }),
                    )
                    .separator()
                    .item(
                        PopupMenuItem::new(t!("Delete"))
                            .icon(Icon::new(IconName::Trash))
                            .disabled(blocked)
                            .on_click(move |_, w, cx| {
                                delete
                                    .update(cx, |v, cx| v.confirm_remove(path.clone(), true, w, cx))
                            }),
                    )
                })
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
                div().w(px(16.)).flex_none().into_any_element()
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
                    .child(crate::file_icons::entry_icon(
                        self.file_icon_theme,
                        &row.name,
                        true,
                        row.expanded,
                        false,
                        cx,
                    ))
                    .child(directory_label(("remote-tree-name", index), &row.name).text_xs())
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
            .w(px(self.tree_width))
            .max_w(relative(0.5))
            .min_w_0()
            .h_full()
            .min_h(px(0.))
            .flex_none()
            .overflow_hidden()
            .bg(visual::sidebar(cx))
            .child(file_scroll_pane(
                "remote-tree",
                &self.tree_scroll,
                v_flex().w_full().children(content),
            ))
            .into_any_element()
    }

    fn render_remote_row(
        &self,
        index: usize,
        entry: &FileEntry,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected =
            self.browsing.marks.contains(&entry.path) || self.remote.selected == Some(index);
        let terminal_action = self.open_folder_in_terminal.clone();
        let view = cx.entity().clone();
        let menu_entry = entry.clone();
        let transferring = self.deleting.is_some() || self.transfers.read(cx).active.is_some();
        let loading = self.remote.loading;
        h_flex()
            .id(ElementId::Name(format!("remote-row-{index}").into()))
            .w_full()
            .flex_none()
            .items_center()
            .h(px(28.))
            .gap(px(FILE_SPACING))
            .px(px(FILE_SPACING))
            .cursor_pointer()
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .map(|row| visual::list_row(row, selected, cx))
            .when(
                !selected
                    && self
                        .uploaded
                        .as_ref()
                        .is_some_and(|(p, t)| p == &entry.path && t.elapsed().as_secs() < 2),
                |row| row.bg(cx.theme().primary.opacity(0.12)),
            )
            .when(self.can_drop_upload(cx), |target| {
                let directory = if entry.is_dir {
                    entry.path.clone()
                } else {
                    self.remote.path.clone()
                };
                upload_drop_target(target, directory, cx)
            })
            .when(
                self.can_move_remote(cx) && self.browsing.marks.is_empty(),
                |row| {
                    let drag = RemoteDrag {
                        view: cx.entity_id(),
                        request: self.listing_request,
                        source: entry.path.clone(),
                        name: entry.name.clone(),
                    };
                    row.on_drag(drag, |drag, _, _, cx| cx.new(|_| drag.clone()))
                        .when(entry.is_dir, |target| {
                            remote_move_target(target, entry.path.clone(), cx)
                        })
                },
            )
            .test_support()
            .child(
                file_cell(h_flex(), &self.file_widths, 0)
                    .gap_2()
                    .items_center()
                    .overflow_hidden()
                    .child(crate::file_icons::entry_icon(
                        self.file_icon_theme,
                        &entry.name,
                        entry.is_dir,
                        false,
                        entry.is_symlink,
                        cx,
                    ))
                    .child(file_name_label(
                        ("remote-file-name", index),
                        &entry.name,
                        entry.is_dir,
                    )),
            )
            .child(
                file_cell(div(), &self.file_widths, 1)
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(if entry.is_dir {
                        String::new()
                    } else {
                        format_size(entry.size)
                    }),
            )
            .child(
                file_cell(div(), &self.file_widths, 2)
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(if entry.is_symlink {
                        t!("Link")
                    } else if entry.is_dir {
                        t!("Folder")
                    } else {
                        t!("File")
                    }),
            )
            .child(
                file_cell(div(), &self.file_widths, 3)
                    .truncate()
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
                file_cell(div(), &self.file_widths, 4)
                    .truncate()
                    .font_family("monospace")
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(entry.permissions.clone().unwrap_or_else(|| "—".into())),
            )
            .child(
                file_cell(div(), &self.file_widths, 5)
                    .truncate()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format_owner_group(
                        entry.owner.as_deref(),
                        entry.group.as_deref(),
                    )),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if event.standard_click() {
                    this.activate_remote_row(index, event, window, cx);
                }
            }))
            .context_menu(move |menu, _, cx| {
                if selected && view.read(cx).browsing.marks.len() > 1 {
                    let v = view.clone();
                    return menu.item(
                        PopupMenuItem::new(crate::monitor::detail::tr(
                            "复制所选路径",
                            "Copy selected paths",
                        ))
                        .on_click(move |_, _, cx| {
                            v.update(cx, |this, cx| {
                                let paths = this
                                    .remote
                                    .entries
                                    .iter()
                                    .filter(|e| this.browsing.marks.contains(&e.path))
                                    .map(|e| e.path.as_str())
                                    .collect::<Vec<_>>()
                                    .join("\n");
                                if !paths.is_empty() {
                                    this.copy_path(paths, cx);
                                }
                            })
                        }),
                    );
                }
                view.update(cx, |this, cx| {
                    this.browsing.marks.clear();
                    this.remote.selected = Some(index);
                    cx.notify();
                });
                let open_view = view.clone();
                let open_entry = menu_entry.clone();
                let folder_view = view.clone();
                let folder_entry = menu_entry.clone();
                let pack_view = view.clone();
                let pack_entry = menu_entry.clone();
                let copy_view = view.clone();
                let copy_path = menu_entry.path.clone();
                let rename_view = view.clone();
                let rename_entry = menu_entry.clone();
                let edit_view = view.clone();
                let edit_entry = menu_entry.clone();
                let delete_view = view.clone();
                let delete_entry = menu_entry.clone();
                let cleanup = view.clone();
                menu.item(
                    PopupMenuItem::new(if menu_entry.is_dir {
                        t!("Open")
                    } else {
                        t!("Download")
                    })
                    .icon(Icon::new(if menu_entry.is_dir {
                        IconName::FolderOpen
                    } else {
                        IconName::CloudDownload
                    }))
                    .disabled(loading)
                    .on_click(move |_, _, cx| {
                        open_view.update(cx, |view, cx| view.open_entry(open_entry.clone(), cx));
                    }),
                )
                .when(
                    !menu_entry.is_dir && looks_like_log(&menu_entry.path),
                    |menu| {
                        let log = view.clone();
                        let path = menu_entry.path.clone();
                        menu.item(
                            PopupMenuItem::new(t!("View live log"))
                                .icon(Icon::new(IconName::Activity))
                                .on_click(move |_, _, cx| {
                                    if let Some(term) =
                                        log.read(cx).log_terminal.as_ref().and_then(|f| f(cx))
                                    {
                                        if let Err(e) = crate::docker_session::remote_logs(
                                            term,
                                            path.clone(),
                                            None,
                                            cx,
                                        ) {
                                            log.update(cx, |this, cx| {
                                                this.remote.error = Some(e.to_string());
                                                cx.notify()
                                            });
                                        }
                                    }
                                }),
                        )
                    },
                )
                .when(menu_entry.is_dir, |menu| {
                    menu.item(open_in_terminal_item(
                        menu_entry.path.clone(),
                        terminal_action.clone(),
                    ))
                })
                .when(menu_entry.is_dir, |menu| {
                    menu.item(
                        PopupMenuItem::new(t!("Download"))
                            .icon(Icon::new(IconName::CloudDownload))
                            .disabled(loading || folder_entry.is_symlink)
                            .on_click(move |_, window, cx| {
                                folder_view.update(cx, |v, cx| {
                                    v.choose_folder_download(folder_entry.clone(), window, cx)
                                });
                            }),
                    )
                    .item(
                        PopupMenuItem::new(t!("Download as Archive"))
                            .icon(Icon::new(IconName::CloudDownload))
                            .disabled(loading)
                            .on_click(move |_, _, cx| {
                                pack_view.update(cx, |view, cx| {
                                    view.choose_packed_download(pack_entry.clone(), cx)
                                });
                            }),
                    )
                })
                .when(!menu_entry.is_dir, |menu| {
                    menu.item(
                        PopupMenuItem::new(t!("Edit"))
                            .icon(Icon::new(IconName::Pencil))
                            .disabled(transferring || loading)
                            .on_click(move |_, window, cx| {
                                edit_view.update(cx, |view, cx| {
                                    view.open_text_entry(edit_entry.clone(), window, cx)
                                });
                            }),
                    )
                })
                .separator()
                .item(
                    PopupMenuItem::new(if menu_entry.is_dir {
                        t!("Copy folder path")
                    } else {
                        t!("Copy file path")
                    })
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
                .when(
                    !menu_entry.is_dir
                        && !menu_entry.is_symlink
                        && mutations::stage_name(&menu_entry.name),
                    |menu| {
                        menu.item(
                            PopupMenuItem::new(t!("Clean up upload remnants"))
                                .icon(Icon::new(IconName::Trash))
                                .disabled(transferring || loading)
                                .on_click(move |_, window, cx| {
                                    cleanup.update(cx, |v, cx| v.confirm_cleanup(window, cx))
                                }),
                        )
                    },
                )
                .separator()
                .item(
                    PopupMenuItem::new(t!("Delete"))
                        .icon(Icon::new(IconName::Trash))
                        .disabled(transferring || loading)
                        .on_click(move |_, window, cx| {
                            delete_view.update(cx, |view, cx| {
                                view.confirm_remove(
                                    delete_entry.path.clone(),
                                    delete_entry.is_dir,
                                    window,
                                    cx,
                                )
                            });
                        }),
                )
            })
            .into_any_element()
    }

    fn activate_remote_row(
        &mut self,
        index: usize,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.select_entry(index, event.modifiers());
        if self.browsing.marks.is_empty() && visual::opens_row(event) {
            self.enter_row(index, window, cx);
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
        let terminal_action = self.open_folder_in_terminal.clone();
        let current_path = self.remote.path.clone();
        let transferring = self.deleting.is_some() || self.transfers.read(cx).active.is_some();
        let loading =
            self.remote.loading || !self.remote.error.is_none() || self.remote.path.is_empty();
        let has_stages = self
            .remote
            .entries
            .iter()
            .any(|e| !e.is_dir && !e.is_symlink && mutations::stage_name(&e.name));
        // One horizontal viewport keeps the header aligned with the independently scrolling rows.
        let min_width = file_table_width(&self.file_widths);
        let table = v_flex()
            .w_full()
            .min_w(px(min_width))
            .h_full()
            .flex_none()
            .child(file_list_header(
                "remote-files-header",
                "files",
                &self.file_widths,
                self.file_order,
                Self::reorder_files,
                |v| &mut v.file_widths,
                cx,
            ))
            .child(file_scroll_pane(
                "remote-files",
                &self.remote_scroll,
                v_flex().w_full().min_h(relative(1.)).children(rows).child(
                    div()
                        .id("remote-files-blank")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.browsing.marks.clear();
                            this.remote.selected = None;
                            cx.notify();
                        }))
                        .w_full()
                        .flex_1()
                        .min_h(px(120.))
                        .when(self.can_drop_upload(cx), |target| {
                            upload_drop_target(target, current_path.clone(), cx)
                        })
                        .context_menu(move |menu, _, cx| {
                            view.update(cx, |this, cx| {
                                this.browsing.marks.clear();
                                this.remote.selected = None;
                                cx.notify();
                            });
                            let folder_view = view.clone();
                            let file_view = view.clone();
                            let upload_view = view.clone();
                            let upload_folder_view = view.clone();
                            let refresh_view = view.clone();
                            let cleanup = view.clone();
                            let copy_view = view.clone();
                            let copy_path = current_path.clone();
                            menu.item(open_in_terminal_item(
                                current_path.clone(),
                                terminal_action.clone(),
                            ))
                            .item(
                                PopupMenuItem::new(t!("Copy current folder path"))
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
                                PopupMenuItem::new(t!("New file"))
                                    .icon(Icon::new(IconName::FilePlus))
                                    .disabled(transferring || loading)
                                    .on_click(move |_, window, cx| {
                                        file_view.update(cx, |view, cx| view.new_file(window, cx));
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(t!("New folder"))
                                    .icon(Icon::new(IconName::FolderPlus))
                                    .disabled(transferring || loading)
                                    .on_click(move |_, window, cx| {
                                        folder_view
                                            .update(cx, |view, cx| view.new_folder(window, cx));
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(t!("Upload file…"))
                                    .icon(Icon::new(IconName::FolderInput))
                                    .disabled(loading)
                                    .on_click(move |_, window, cx| {
                                        upload_view.update(cx, |view, cx| {
                                            view.select_upload(window.window_handle(), cx)
                                        });
                                    }),
                            )
                            .item(
                                PopupMenuItem::new(t!("Upload folder…"))
                                    .icon(Icon::new(IconName::FolderInput))
                                    .disabled(loading)
                                    .on_click(move |_, window, cx| {
                                        upload_folder_view.update(cx, |view, cx| {
                                            view.select_upload_folder(window.window_handle(), cx)
                                        });
                                    }),
                            )
                            .when(has_stages, |menu| {
                                menu.item(
                                    PopupMenuItem::new(t!("Clean up upload remnants"))
                                        .icon(Icon::new(IconName::Trash))
                                        .disabled(transferring || loading)
                                        .on_click(move |_, window, cx| {
                                            cleanup.update(cx, |view, cx| {
                                                view.confirm_cleanup(window, cx)
                                            })
                                        }),
                                )
                            })
                            .item(
                                PopupMenuItem::new(t!("Refresh"))
                                    .icon(Icon::new(IconName::RefreshCw))
                                    .disabled(transferring || loading)
                                    .on_click(move |_, _, cx| {
                                        refresh_view.update(cx, |view, cx| view.refresh(cx));
                                    }),
                            )
                        }),
                ),
            ));
        div()
            .id("remote-columns")
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_x_scrollbar()
            .child(table)
            .into_any_element()
    }

    fn render_status(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(job) = &self.deleting {
            return self.deletion_status(job, cx);
        }
        let active = self.transfers.read(cx).active.clone();
        let text = match &active {
            Some(transfer) => {
                let transferred = format_size(transfer.transferred);
                let total = format_size(transfer.total);
                if let Some(phase) = transfer.phase_label() {
                    phase
                } else if transfer.upload {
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
        let drop_hint = self.upload_drop_hint.as_ref().filter(|(bounds, _)| {
            cx.has_active_drag() && bounds.contains(&window.mouse_position())
        });
        let text = drop_hint.map_or(text, |(_, hint)| hint.clone());
        if text.is_empty() {
            return div().flex_none().h(px(0.)).into_any_element();
        }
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
                    .text_color(if drop_hint.is_some() {
                        cx.theme().primary
                    } else {
                        cx.theme().muted_foreground
                    })
                    .child(text),
            )
            .into_any_element()
    }
}

fn file_transfer_error(error: &anyhow::Error, upload: bool) -> String {
    if error.is::<wqshell_sftp::TransferChanged>() {
        t!("Source or destination changed. Review conflicts and start a new transfer.").into_owned()
    } else if wqshell_sftp::is_remote_permission_denied(error) {
        if upload {
            t!("Permission denied. You may lack write access to the remote destination.")
                .into_owned()
        } else {
            t!("Permission denied. Check access to the remote file and local destination.")
                .into_owned()
        }
    } else {
        format!("{error:#}")
    }
}

fn show_sudo_password_prompt(view: WeakEntity<SftpView>, window: &mut Window, cx: &mut App) {
    let input = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Remote sudo password")));
    let focus = input.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::form(dialog);
        let field = input.clone();
        let input = input.clone();
        let view = view.clone();
        dialog
            .title(t!("Switch file window to root"))
            .width(px(400.))
            .content(move |content, window, cx| {
                content
                    .child(
                        div()
                            .text_sm()
                            .child(t!("Enter the sudo password for the remote login user.")),
                    )
                    .child(form_input(&field, window, cx, |input| {
                        input
                            .id("sftp-sudo-password")
                            .content_type(InputContentType::Password)
                    }))
            })
            .footer(
                DialogFooter::new()
                    .gap_2()
                    .child(
                        DialogClose::new()
                            .child(Button::new("cancel").outline().label(t!("Cancel"))),
                    )
                    .child(
                        DialogAction::new().child(
                            Button::new("sudo-submit")
                                .primary()
                                .label(t!("Switch to root")),
                        ),
                    ),
            )
            .button_props(
                DialogButtonProps::default()
                    .ok_text(t!("Switch to root"))
                    .on_ok(move |_, window, cx| {
                        let password = input.read(cx).value().to_string();
                        if password.is_empty() {
                            return false;
                        }
                        input.update(cx, |input, cx| input.set_value("", window, cx));
                        let _ = view.update(cx, |view, cx| {
                            view.switch_file_identity(Some(password), window.window_handle(), cx)
                        });
                        true
                    }),
            )
    });
    focus_name_on_open(&focus, None, window, cx);
}

#[derive(Clone, Copy, Default)]
pub(crate) struct FileOrder {
    column: usize,
    reverse: bool,
}
pub(crate) trait FileMetadata {
    fn fields(&self) -> (bool, &str, Option<u64>, &str, Option<u64>, &str, &str, &str);
}
impl FileMetadata for FileEntry {
    fn fields(&self) -> (bool, &str, Option<u64>, &str, Option<u64>, &str, &str, &str) {
        (
            self.is_dir,
            &self.name,
            Some(self.size),
            if self.is_dir {
                "d"
            } else if self.is_symlink {
                "l"
            } else {
                "f"
            },
            self.modified,
            self.permissions.as_deref().unwrap_or_default(),
            self.owner.as_deref().unwrap_or_default(),
            self.group.as_deref().unwrap_or_default(),
        )
    }
}
pub(crate) fn sort_files<T: FileMetadata>(entries: &mut [T], order: FileOrder) {
    entries.sort_by_cached_key(|entry| {
        let (dir, name, size, kind, date, mode, owner, group) = entry.fields();
        let value = match order.column {
            1 => (size, String::new()),
            2 => (None, kind.to_owned()),
            3 => (date, String::new()),
            4 => (None, mode.to_owned()),
            5 => (None, format!("{owner}/{group}")),
            _ => (None, name.to_lowercase()),
        };
        (!dir, value)
    });
    if order.reverse {
        let n = entries.partition_point(|e| e.fields().0);
        entries[..n].reverse();
        entries[n..].reverse();
    }
}
impl SftpView {
    fn reorder_files(&mut self, order: FileOrder, cx: &mut Context<Self>) {
        let selected = self
            .remote
            .selected
            .and_then(|i| self.remote.entries.get(i))
            .map(|e| e.path.clone());
        self.file_order = order;
        sort_files(&mut self.remote.entries, order);
        self.remote.selected =
            selected.and_then(|p| self.remote.entries.iter().position(|e| e.path == p));
        self.remote_scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
    }
}

pub(crate) fn file_list_header<V: 'static>(
    id: &'static str,
    key: &'static str,
    widths: &[f32; 6],
    order: FileOrder,
    sort: fn(&mut V, FileOrder, &mut Context<V>),
    access: fn(&mut V) -> &mut [f32; 6],
    cx: &mut Context<V>,
) -> impl IntoElement {
    let labels = [
        t!("Name"),
        t!("Size"),
        t!("Type"),
        t!("Modified"),
        t!("Permissions"),
        t!("Owner/group"),
    ];
    h_flex()
        .id(id)
        .test_support()
        .w_full()
        .h(px(32.))
        .flex_none()
        .items_center()
        .gap(px(FILE_SPACING))
        .px(px(FILE_SPACING))
        .bg(visual::chrome(cx))
        .border_b_1()
        .border_color(visual::divider(cx))
        .text_xs()
        .font_semibold()
        .text_color(cx.theme().foreground)
        .on_drag_move(
            cx.listener(move |view, event: &DragMoveEvent<FileDivider>, _, cx| {
                let i = event.drag(cx).0;
                resize_file_column(
                    access(view),
                    i,
                    event.bounds.size.width.as_f32(),
                    (event.event.position.x - event.bounds.left()).as_f32(),
                );
                crate::columns::save(key, access(view).to_vec());
                cx.notify();
            }),
        )
        .children(labels.into_iter().enumerate().map(|(i, label)| {
            file_cell(h_flex(), widths, i)
                .relative()
                .items_center()
                .h_full()
                .gap_2()
                .when(i == 0, |cell| {
                    cell.child(Icon::new(IconName::File).xsmall())
                })
                .child(
                    div()
                        .id(("file-sort", i))
                        .test_support()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .cursor_pointer()
                        .on_click(cx.listener(move |v, _, _, cx| {
                            sort(
                                v,
                                FileOrder {
                                    column: i,
                                    reverse: order.column == i && !order.reverse,
                                },
                                cx,
                            )
                        }))
                        .child(if order.column == i {
                            format!("{} {}", label, if order.reverse { "↓" } else { "↑" })
                        } else {
                            label.into_owned()
                        }),
                )
                .child(
                    div()
                        .id(("file-divider", i))
                        .test_support()
                        .absolute()
                        .right(px(-8.))
                        .w(px(8.))
                        .h_full()
                        .cursor(CursorStyle::ResizeLeftRight)
                        .on_click(cx.listener(move |view, ev: &ClickEvent, _, cx| {
                            if ev.click_count() == 2 {
                                access(view)[i] = FILE_WIDTHS[i];
                                crate::columns::save(key, access(view).to_vec());
                                cx.notify();
                            }
                        }))
                        .on_drag(FileDivider(i), |_, _, _, cx| cx.new(|_| Empty))
                        .child(div().ml(px(3.)).w(px(1.)).h_full().bg(visual::divider(cx))),
                )
        }))
}

pub(crate) fn file_scroll_pane(
    id: &'static str,
    handle: &ScrollHandle,
    content: impl IntoElement + Styled,
) -> impl IntoElement {
    div()
        .id((ElementId::from(id), "frame"))
        .relative()
        .w_full()
        .flex_1()
        .min_h(px(0.))
        .overflow_hidden()
        .child(
            v_flex()
                .id(id)
                .size_full()
                .overflow_y_scroll()
                .lock_scroll_axis()
                .track_scroll(handle)
                .child(content.flex_none())
                .test_support(),
        )
        .vertical_scrollbar(handle)
}

impl Render for SftpView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.ensure_path_input(window, cx);
        self.sync_path_input(window, cx);
        v_flex()
            .id("sftp-files-view")
            .focusable()
            .size_full()
            .bg(visual::surface(cx))
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let key = &event.keystroke;
                let m = key.modifiers;
                if key.key == "escape"
                    && !this
                        .path_input
                        .as_ref()
                        .is_some_and(|i| i.read(cx).focus_handle(cx).is_focused(window))
                    && this.remote.selected.is_some()
                {
                    this.remote.selected = None;
                    this.browsing.marks.clear();
                    cx.stop_propagation();
                    cx.notify();
                    return;
                }
                if key.key == "l"
                    && !m.alt
                    && (if cfg!(target_os = "macos") {
                        m.platform && !m.control
                    } else {
                        m.control && !m.platform
                    })
                {
                    if m.shift {
                        if !this.remote.path.is_empty() {
                            this.copy_path(this.remote.path.clone(), cx);
                        }
                    } else if let Some(input) = &this.path_input {
                        let len = input.read(cx).value().len();
                        crate::dialog_input::focus_name(input, Some(0..len), window, cx);
                        cx.notify();
                    }
                    window.prevent_default();
                    cx.stop_propagation();
                    return;
                }
                if key.modifiers.alt
                    && !key.modifiers.control
                    && !key.modifiers.platform
                    && !key.modifiers.shift
                    && !this
                        .path_input
                        .as_ref()
                        .is_some_and(|input| input.read(cx).focus_handle(cx).is_focused(window))
                {
                    let delta = match key.key.as_str() {
                        "left" => -1,
                        "right" => 1,
                        _ => return,
                    };
                    this.travel(delta, cx);
                    window.prevent_default();
                    cx.stop_propagation();
                }
            }))
            .child(self.render_path_bar(window, cx))
            .child(
                file_tree_split(
                    "file-tree",
                    "file-tree-divider",
                    self.render_tree(cx),
                    |view: &mut Self| &mut view.tree_width,
                    cx,
                )
                .child(self.render_remote_list(cx)),
            )
            .when_some(self.multi_summary(), |el, summary| {
                el.child(div().px_2().text_xs().truncate().child(summary))
            })
            .child(self.render_status(window, cx))
    }
}

fn render_transfer_popover(
    show: Option<ShowTransfers>,
    transfers: Entity<TransferLog>,
    directory: PathBuf,
    change: Option<ChangeDownloadDirectory>,
    cx: &App,
) -> Popover {
    let log = transfers.read(cx);
    let button = Button::new("sftp-download-list")
        .file_toolbar_icon(cx)
        .small()
        .p_0()
        .w(px(24.))
        .h(px(24.))
        .flex_none();
    let button = if let Some(active) = &log.active {
        let percent = transfer_percent(active);
        let progress = if active.total > 0 {
            format!("{percent:.0}%")
        } else {
            format_size(active.transferred)
        };
        button
            .tooltip(format!(
                "{}  {}  {}  {}",
                active.name,
                log.activity_label().unwrap_or_default(),
                progress,
                active.rate_label()
            ))
            .child(
                gpui_kit::component::progress::ProgressCircle::new("transfer-ring")
                    .with_size(px(24.))
                    .flex_none()
                    .value(percent)
                    .loading(active.total == 0)
                    .color(cx.theme().primary)
                    .child(
                        Icon::new(if active.upload {
                            IconName::ArrowUp
                        } else {
                            IconName::ArrowDown
                        })
                        .size(px(12.))
                        .text_color(cx.theme().primary),
                    ),
            )
    } else if !log.reconnect_jobs.is_empty() {
        button.loading(true).tooltip(t!("Reconnecting…"))
    } else if !log.failed.is_empty()
        || !log.cleanup_errors.is_empty()
        || log.history.first().is_some_and(|r| r.error.is_some())
    {
        button.tooltip(t!("Failed")).child(
            Icon::new(IconName::CircleAlert)
                .size(px(16.))
                .text_color(cx.theme().danger),
        )
    } else if !log.pending_files.is_empty() {
        button.tooltip(t!("Paused")).child(
            Icon::new(IconName::Pause)
                .size(px(16.))
                .text_color(cx.theme().warning),
        )
    } else if let Some(record) = log
        .history
        .first()
        .filter(|r| (Local::now() - r.finished).num_seconds() < 2)
    {
        button
            .tooltip(format!(
                "{} · {} · {}",
                t!("Transfer completed"),
                record.name,
                format_size(record.bytes)
            ))
            .child(
                Icon::new(IconName::Check)
                    .size(px(16.))
                    .text_color(visual::success_icon(cx)),
            )
    } else {
        button.icon(IconName::List).tooltip(t!("Transfer list"))
    };
    crate::overlay::toolbar_popover("sftp-transfers-popover")
        .trigger(button)
        .content(move |_, window, cx| {
            let popup = cx.entity().downgrade();
            let width = (window.viewport_size().width.as_f32() - 40.).clamp(260., 480.);
            v_flex()
                .id("sftp-transfer-popover-content")
                .test_support()
                .w(px(width))
                .child(download_folder_bar(&directory, change.clone(), cx))
                .child(
                    div()
                        .id("recent-transfer-scroll")
                        .max_h((window.viewport_size().height - px(210.)).clamp(px(96.), px(400.)))
                        .overflow_y_scroll()
                        .child(transfers.read(cx).render_list(transfers.clone(), true, cx)),
                )
                .when_some(show.clone(), |panel, action| {
                    panel.child(
                        h_flex().justify_end().px_2().py_1().child(
                            Button::new("all-transfers")
                                .small()
                                .ghost()
                                .label(crate::monitor::detail::tr("查看全部传输", "All transfers"))
                                .on_click(move |_, w, cx| {
                                    let _ = popup.update(cx, |p, cx| p.dismiss(w, cx));
                                    action(w, cx);
                                }),
                        ),
                    )
                })
        })
}

fn download_folder_bar(
    folder: &Path,
    change: Option<ChangeDownloadDirectory>,
    cx: &App,
) -> impl IntoElement {
    let path = folder.display().to_string();
    let mut chars = path.chars();
    let summary = if chars.clone().count() > 36 {
        let start: String = chars.by_ref().take(15).collect();
        let end: String = chars
            .rev()
            .take(20)
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();
        format!("{start}…{end}")
    } else {
        path.clone()
    };
    h_flex()
        .items_center()
        .gap_2()
        .px_2()
        .py_1()
        .border_b_1()
        .border_color(visual::divider(cx))
        .child(
            Icon::new(IconName::Folder)
                .xsmall()
                .text_color(visual::icon(cx)),
        )
        .child(
            div()
                .id("transfer-default-download-folder")
                .flex_1()
                .min_w_0()
                .text_xs()
                .whitespace_nowrap()
                .text_ellipsis()
                .tooltip(move |_, cx| cx.new(|_| Tooltip::new(path.clone())).into())
                .child(summary),
        )
        .when_some(change, |row, change| {
            row.child(
                Button::new("change-default-download-folder")
                    .outline()
                    .xsmall()
                    .label(t!("Change"))
                    .on_click(move |_, window, cx| {
                        let change = change.clone();
                        crate::settings_pages::choose_download_directory(
                            move |path, window, cx| change(path, window, cx),
                            window,
                            cx,
                        );
                    }),
            )
        })
        .child(open_download_folder_button(
            "open-default-download-folder",
            folder.to_path_buf(),
            true,
            cx,
        ))
}

fn open_download_folder_button(
    id: impl Into<ElementId>,
    folder: PathBuf,
    create: bool,
    cx: &App,
) -> Button {
    Button::new(id)
        .frequent_tool(cx)
        .xsmall()
        .icon(IconName::FolderOpen)
        .tooltip(t!("Open download folder"))
        .accessibility_label(t!("Open download folder"))
        .on_click(move |_, window, cx| {
            if create && let Err(error) = std::fs::create_dir_all(&folder) {
                window.push_notification(error.to_string(), cx);
                return;
            }
            if folder.is_dir() {
                cx.open_with_system(&folder);
            } else {
                window.push_notification(t!("Download folder no longer exists."), cx);
            }
        })
}

impl Render for TransferLog {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.render_list(cx.entity(), false, cx)
    }
}

impl TransferLog {
    fn render_list(&self, log: Entity<Self>, compact: bool, cx: &App) -> AnyElement {
        let active = self.active.clone();
        let idle = active.is_none();
        let limit = if compact { 3 } else { usize::MAX };
        use crate::monitor::detail::tr;
        let mut history = self
            .history
            .iter()
            .take(limit)
            .cloned()
            .enumerate()
            .collect::<Vec<_>>();
        if !compact {
            history.sort_by_key(|(_, r)| r.error.is_none());
        }
        let failures = history.iter().filter(|(_, r)| r.error.is_some()).count();
        let heading = |text: &'static str| {
            div()
                .flex_none()
                .pl(px(visual::TOOL_CONTENT_LEFT))
                .py_1()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text)
        };
        let can_clear = !history.is_empty();
        let clear_log = log.clone();
        let history_log = log.clone();
        let resume_log = log.clone();
        let clear = || {
            Button::new("clear-transfer-history")
                .destructive_tool(cx)
                .when(compact, |button| button.xsmall())
                .when(!compact, |button| button.small())
                .icon(IconName::Trash)
                .label(t!("Clear transfer history"))
                .disabled(!can_clear)
                .on_click({
                    let log = clear_log.clone();
                    move |_, _, cx| {
                        log.update(cx, |this, cx| {
                            this.clear_history();
                            cx.notify();
                        })
                    }
                })
        };
        let content = v_flex()
            .id("transfer-log")
            .test_support()
            .when(!compact, |list| list.size_full())
            .min_h(px(0.))
            .bg(visual::surface(cx))
            .when(!compact, |list| {
                list.child(
                    h_flex()
                        .h(px(34.))
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .pl(px(visual::TOOL_CONTENT_LEFT))
                        .bg(visual::chrome(cx))
                        .border_b_1()
                        .border_color(visual::divider(cx))
                        .child(div().flex_1())
                        .child(clear()),
                )
            })
            .map(|this| {
                let this = this.when(!compact && !idle, |el| {
                    el.child(heading(tr("传输中", "In progress")))
                });
                if let Some(transfer) = active {
                    let status = if let Some(phase) = transfer.phase_label() {
                        phase
                    } else if transfer.upload {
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
                            .when(!compact, |row| row.pl(px(visual::TOOL_CONTENT_LEFT)))
                            .gap_2()
                            .border_b_1()
                            .border_color(visual::subtle_divider(cx))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .text_xs()
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .overflow_hidden()
                                            .text_ellipsis()
                                            .child(status),
                                    )
                                    .child(div().text_color(cx.theme().muted_foreground).child(
                                        if transfer.total == 0 {
                                            format_size(transfer.transferred)
                                        } else {
                                            format!("{:.0}%", transfer_percent(&transfer))
                                        },
                                    ))
                                    .when(self.active_job.is_some(), |row| {
                                        let pause = log.clone();
                                        let id = transfer.id;
                                        row.child(
                                            Button::new("pause-transfer")
                                                .outline()
                                                .xsmall()
                                                .label(t!("Pause transfer"))
                                                .disabled(self.pausing)
                                                .on_click(move |_, _, cx| {
                                                    pause.update(cx, |log, cx| {
                                                        log.pause(id);
                                                        cx.notify();
                                                    })
                                                }),
                                        )
                                    })
                                    .child(
                                        Button::new("cancel-transfer")
                                            .disabled(self.pausing)
                                            .ghost()
                                            .xsmall()
                                            .icon(IconName::X)
                                            .label(t!("Cancel"))
                                            .on_click(move |_, _, cx| {
                                                log.update(cx, |this, cx| {
                                                    if !this
                                                        .active
                                                        .as_ref()
                                                        .is_some_and(|a| a.id == transfer.id)
                                                    {
                                                        return;
                                                    }
                                                    if let Some(job) = this.active_job.take() {
                                                        this.cancel_job(&job, cx);
                                                    }
                                                    this.cancel_active();
                                                    cx.notify();
                                                });
                                            }),
                                    ),
                            )
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_3()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .when(!compact, |row| row.child(transfer.host.clone()))
                                    .when(transfer.offset > 0, |row| {
                                        row.child(
                                            t!(
                                                "Resumed at {size}",
                                                size = format_size(transfer.offset)
                                            )
                                            .into_owned(),
                                        )
                                    })
                                    .when(transfer.speed > 0. || transfer.phase.is_none(), |row| {
                                        row.child(transfer.rate_label())
                                    }),
                            )
                            .child(
                                Progress::new("active-transfer")
                                    .small()
                                    .value(transfer_percent(&transfer)),
                            ),
                    )
                } else {
                    this
                }
            })
            .when(!self.reconnect_jobs.is_empty(), |list| {
                list.child(
                    div()
                        .px_3()
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Reconnecting…")),
                )
            })
            .when(!compact && !self.retryable().is_empty(), |list| {
                let view = self.file_view.clone();
                list.child(
                    h_flex()
                        .px_3()
                        .when(!compact, |row| row.pl(px(visual::TOOL_CONTENT_LEFT)))
                        .py_1()
                        .child(
                            Button::new("retry-failed-transfers")
                                .outline()
                                .small()
                                .label(t!("Retry failed transfers"))
                                .disabled(view.as_ref().and_then(WeakEntity::upgrade).is_none())
                                .on_click(move |_, _, cx| {
                                    if let Some(view) = &view {
                                        let _ = view.update(cx, |view, cx| {
                                            let tasks = view.transfers.read(cx).retryable();
                                            for task in tasks {
                                                view.run_resumable_file(task, cx);
                                            }
                                        });
                                    }
                                }),
                        ),
                )
            })
            .child(
                v_flex()
                    .id("waiting-transfers")
                    .min_h(px(0.))
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .when(!compact && !self.waiting.is_empty(), |el| {
                        el.child(heading(tr("等待中", "Queued")))
                    })
                    .children(self.waiting.iter().take(limit).map(|task| {
                        let id = task.id;
                        let cancel = resume_log.clone();
                        h_flex()
                            .flex_none()
                            .px_3()
                            .when(!compact, |row| row.pl(px(visual::TOOL_CONTENT_LEFT)))
                            .py_1()
                            .gap_2()
                            .text_xs()
                            .child(t!("Queued transfer"))
                            .child(div().flex_1().min_w_0().truncate().child(format!(
                                "{} {}",
                                if task.upload { "↑" } else { "↓" },
                                task.name
                            )))
                            .child(
                                Button::new(("cancel-queued", id as usize))
                                    .ghost()
                                    .xsmall()
                                    .label(t!("Cancel"))
                                    .on_click(move |_, _, cx| {
                                        cancel.update(cx, |log, cx| {
                                            if let Some(index) =
                                                log.waiting.iter().position(|w| w.id == id)
                                                && let Some(task) = log.waiting.remove(index)
                                                && let Some(job) = task.job
                                            {
                                                log.cancel_job(&job, cx);
                                            }
                                            cx.notify();
                                        })
                                    }),
                            )
                    }))
                    .when(
                        !compact && self.pending_files.iter().any(|p| !self.scheduled(&p.job)),
                        |el| el.child(heading(tr("待处理", "Needs attention"))),
                    )
                    .children(
                        self.pending_files
                            .iter()
                            .filter(|p| !self.scheduled(&p.job))
                            .take(limit)
                            .cloned()
                            .enumerate()
                            .map(|(index, pending)| {
                                let job = pending.job.clone();
                                let view = self.file_view.clone();
                                let discard = resume_log.clone();
                                let remove = discard.clone();
                                let remove_job = job.clone();
                                let observed =
                                    job.observed.load(std::sync::atomic::Ordering::Relaxed);
                                let paths =
                                    format!("{} ↔ {}", pending.local.display(), pending.remote);
                                let cleanup = self
                                    .cleanup_errors
                                    .iter()
                                    .find(|(j, _)| Arc::ptr_eq(j, &job))
                                    .map(|(_, e)| e.clone());
                                let failed = self.failed.iter().any(|j| Arc::ptr_eq(j, &job));
                                div()
                                    .flex_none()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .px_3()
                                            .when(!compact, |row| {
                                                row.pl(px(visual::TOOL_CONTENT_LEFT))
                                            })
                                            .py_1()
                                            .when(observed > 0, |row| {
                                                row.child(
                                                    div()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(if pending.total > 0 {
                                                            format!(
                                                                "{} / {}",
                                                                format_size(observed),
                                                                format_size(pending.total)
                                                            )
                                                        } else {
                                                            format_size(observed)
                                                        }),
                                                )
                                            })
                                            .child(div().text_xs().child(if failed {
                                                t!("Failed")
                                            } else {
                                                t!("Paused")
                                            }))
                                            .child(
                                                div()
                                                    .flex_1()
                                                    .min_w_0()
                                                    .text_xs()
                                                    .overflow_hidden()
                                                    .text_ellipsis()
                                                    .id(("pending-path", index))
                                                    .tooltip(move |_, cx| {
                                                        cx.new(|_| Tooltip::new(paths.clone()))
                                                            .into()
                                                    })
                                                    .child(format!(
                                                        "{} {}",
                                                        if pending.upload { "↑" } else { "↓" },
                                                        pending.name
                                                    )),
                                            )
                                            .child(
                                                Button::new(("resume-single-file", index))
                                                    .outline()
                                                    .xsmall()
                                                    .label(t!("Resume transfer"))
                                                    .disabled(
                                                        view.as_ref()
                                                            .and_then(WeakEntity::upgrade)
                                                            .is_none(),
                                                    )
                                                    .on_click(move |_, _, cx| {
                                                        if let Some(view) = &view {
                                                            let _ = view.update(cx, |view, cx| {
                                                                if view
                                                                    .transfers
                                                                    .read(cx)
                                                                    .pending_files
                                                                    .iter()
                                                                    .any(|p| {
                                                                        Arc::ptr_eq(
                                                                            &p.job,
                                                                            &pending.job,
                                                                        )
                                                                    })
                                                                {
                                                                    view.run_resumable_file(
                                                                        pending.clone(),
                                                                        cx,
                                                                    );
                                                                }
                                                            });
                                                        }
                                                    }),
                                            )
                                            .child(
                                                Button::new(("discard-transfer-progress", index))
                                                    .destructive_tool(cx)
                                                    .xsmall()
                                                    .label(t!("Discard progress"))
                                                    .on_click(move |_, _, cx| {
                                                        discard.update(cx, |log, cx| {
                                                            if !log.scheduled(&job) {
                                                                log.cancel_job(&job, cx);
                                                                cx.notify();
                                                            }
                                                        });
                                                    }),
                                            ),
                                    )
                                    .when_some(cleanup, |row, error| {
                                        row.child(
                                            h_flex()
                                                .px_3()
                                                .gap_2()
                                                .child(
                                                    div()
                                                        .flex_1()
                                                        .min_w_0()
                                                        .text_xs()
                                                        .text_color(cx.theme().danger)
                                                        .child(error),
                                                )
                                                .child(
                                                    Button::new(("forget-transfer", index))
                                                        .xsmall()
                                                        .outline()
                                                        .label(t!("Remove record only"))
                                                        .on_click(move |_, _, cx| {
                                                            remove.update(cx, |log, cx| {
                                                                if !log.scheduled(&remove_job) {
                                                                    log.discard(&remove_job);
                                                                    cx.notify();
                                                                }
                                                            })
                                                        }),
                                                ),
                                        )
                                    })
                            }),
                    ),
            )
            .when(
                history.is_empty() && idle && self.pending_files.is_empty(),
                |list| {
                    list.child(
                        div()
                            .p_4()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No transfers yet.")),
                    )
                },
            )
            .when(!history.is_empty(), |list| {
                list.child(
                    v_flex()
                        .id("transfer-history")
                        .test_support()
                        .when(!compact, |list| list.flex_1())
                        .when(compact, |list| list.max_h(px(248.)))
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .children(
                            history
                                .into_iter()
                                .enumerate()
                                .map(|(pos, (index, record))| {
                                    let direction = if record.upload {
                                        t!("Upload")
                                    } else {
                                        t!("Download")
                                    };
                                    let destination = record
                                        .download_path
                                        .as_deref()
                                        .and_then(Path::parent)
                                        .map_or_else(
                                            || record.host.clone(),
                                            |directory| directory.display().to_string(),
                                        );
                                    let status = if record.error.is_some() {
                                        t!("Transfer failed")
                                    } else {
                                        t!("Transfer completed")
                                    };
                                    let detail = record
                                        .error
                                        .as_ref()
                                        .map(|err| format!("{direction} · {err}"))
                                        .unwrap_or_else(|| {
                                            format!(
                                                "{direction} · {destination} · {} · {} · {}{}",
                                                format_size(record.bytes),
                                                record.finished.format("%H:%M:%S"),
                                                if record.elapsed == 0 {
                                                    "<1s".to_string()
                                                } else {
                                                    format_transfer_duration(record.elapsed)
                                                },
                                                if record.offset > 0 {
                                                    format!(
                                                        " · {}",
                                                        t!(
                                                            "Resumed at {size}",
                                                            size = format_size(record.offset)
                                                        )
                                                    )
                                                } else {
                                                    String::new()
                                                }
                                            )
                                        });
                                    let sudo_view =
                                        if record.offer_sudo && idle && !self.file_view_elevated {
                                            self.file_view.clone()
                                        } else {
                                            None
                                        };
                                    let tooltip = format!("{}\n{detail}", record.name);
                                    let remove_log = history_log.clone();
                                    let record_id = record.id;
                                    let row = h_flex()
                                        .id(ElementId::Name(format!("transfer-row-{index}").into()))
                                        .tooltip(move |_, cx| {
                                            cx.new(|_| Tooltip::new(tooltip.clone())).into()
                                        })
                                        .test_support()
                                        .items_center()
                                        .gap_2()
                                        .px_3()
                                        .when(!compact, |row| row.pl(px(visual::TOOL_CONTENT_LEFT)))
                                        .py_1()
                                        .border_b_1()
                                        .border_color(visual::subtle_divider(cx))
                                        .child(
                                            Icon::new(if record.upload {
                                                IconName::CloudUpload
                                            } else {
                                                IconName::CloudDownload
                                            })
                                            .xsmall()
                                            .text_color(if record.error.is_some() {
                                                cx.theme().danger
                                            } else {
                                                cx.theme().success
                                            }),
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
                                                        .whitespace_nowrap()
                                                        .text_ellipsis()
                                                        .child(record.name),
                                                )
                                                .child(
                                                    h_flex()
                                                        .gap_2()
                                                        .min_w_0()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(
                                                            div()
                                                                .flex_none()
                                                                .text_color(
                                                                    if record.error.is_some() {
                                                                        cx.theme().danger
                                                                    } else {
                                                                        cx.theme().success
                                                                    },
                                                                )
                                                                .child(status),
                                                        )
                                                        .child(
                                                            div()
                                                                .min_w_0()
                                                                .whitespace_nowrap()
                                                                .text_ellipsis()
                                                                .child(detail),
                                                        ),
                                                ),
                                        )
                                        .when_some(sudo_view, |row, view| {
                                            row.child(
                                                Button::new(("transfer-sudo", index))
                                                    .ghost()
                                                    .xsmall()
                                                    .label("sudo")
                                                    .tooltip(t!("Switch file window to root"))
                                                    .on_click(move |_, window, cx| {
                                                        let _ = view.update(cx, |this, cx| {
                                                            if !this.sftp.is_elevated() {
                                                                this.switch_file_identity(
                                                                    None,
                                                                    window.window_handle(),
                                                                    cx,
                                                                );
                                                            }
                                                        });
                                                    }),
                                            )
                                        })
                                        .when_some(record.uploaded_path.zip(self.file_view.as_ref().and_then(WeakEntity::upgrade).and_then(|v|v.read(cx).locate_upload.clone())),|row,(path,locate)|{
 row.child(Button::new(("locate-upload",index)).tool().xsmall().icon(IconName::FolderOpen).tooltip(tr("定位远端文件","Show in remote files")).disabled(!idle).on_click(move|_,w,cx|locate(path.clone(),w,cx)))
 })
                                        .when_some(record.download_path, |row, path| {
                                            let reveal=path.clone();
                                            row.child(
                                                Button::new(("open-downloaded-file", index))
                                                    .tool()
                                                    .xsmall()
                                                    .icon(IconName::ExternalLink)
                                                    .tooltip(t!("Open downloaded file"))
                                                    .accessibility_label(t!("Open downloaded file"))
                                                    .on_click(move |_, window, cx| {
                                                        if path.is_file() {
                                                            cx.open_with_system(&path);
                                                        } else {
                                                            window.push_notification(
                                                        t!("Downloaded file no longer exists."),
                                                        cx,
                                                    );
                                                        }
                                                    }),
                                            )
.child(Button::new(("open-download-directory",index)).tool().xsmall().icon(IconName::FolderOpen).tooltip(tr("在文件夹中显示","Show in folder")).on_click(move|_,w,cx|{if reveal.exists(){cx.reveal_path(&reveal)}else{w.push_notification(t!("Downloaded file no longer exists."),cx)}}))
                                        })
                                        .child(
                                            Button::new(("remove-transfer", index))
                                                .ghost()
                                                .xsmall()
                                                .icon(IconName::X)
                                                .tooltip(t!("Remove from history"))
                                                .accessibility_label(t!("Remove from history"))
                                                .on_click(move |_, _, cx| {
                                                    remove_log.update(cx, |log, cx| {
                                                        log.history.retain(|r| r.id != record_id);
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .into_any_element();
                                    if !compact && (pos == 0 || pos == failures) {
                                        v_flex()
                                            .flex_none()
                                            .child(heading(if pos < failures {
                                                tr("失败记录", "Failed")
                                            } else {
                                                tr("已完成", "Completed")
                                            }))
                                            .child(row)
                                            .into_any_element()
                                    } else {
                                        row
                                    }
                                }),
                        ),
                )
            })
            .when(compact && self.waiting.len() > limit, |list| {
                list.child(
                    div()
                        .px_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!(
                            "{} {}",
                            crate::monitor::detail::tr("排队中", "Queued"),
                            self.waiting.len()
                        )),
                )
            });
        content.into_any_element()
    }
}

fn transfer_percent(transfer: &TransferProgress) -> f32 {
    if transfer.total == 0 {
        0.
    } else {
        (transfer.transferred as f32 / transfer.total as f32 * 100.).clamp(0., 100.)
    }
}

fn transfer_eta(transfer: &TransferProgress) -> Option<u64> {
    if transfer.speed < 1. || transfer.transferred >= transfer.total {
        return None;
    }
    Some(((transfer.total - transfer.transferred) as f64 / transfer.speed).ceil() as u64)
}

fn format_transfer_duration(seconds: u64) -> String {
    if seconds >= 3600 {
        format!("{}h {}m", seconds / 3600, seconds % 3600 / 60)
    } else if seconds >= 60 {
        format!("{}m {}s", seconds / 60, seconds % 60)
    } else {
        format!("{seconds}s")
    }
}

#[derive(Clone)]
struct DroppedUpload {
    mode: TransferMode,
    paths: Vec<PathBuf>,
    directory: String,
    name: String,
}

impl DroppedUpload {
    fn remote_path(&self) -> String {
        join_posix(&self.directory, &self.name)
    }
}

fn upload_drop_target(
    target: Stateful<Div>,
    directory: String,
    cx: &mut Context<SftpView>,
) -> Stateful<Div> {
    if directory.is_empty() {
        return target;
    }
    let hover_path = directory.clone();
    target
        .drag_over::<ExternalPaths>(|style, _, _, cx| style.bg(visual::selected(cx)))
        .on_drag_move(
            cx.listener(move |view, drag: &DragMoveEvent<ExternalPaths>, _, cx| {
                if drag.bounds.contains(&drag.event.position) {
                    let count = drag.drag(cx).paths().len();
                    let hint = if count > 1 {
                        t!(
                            "Upload {count} items to {path}",
                            count = count,
                            path = hover_path.as_str()
                        )
                    } else {
                        t!("Upload to {path}", path = hover_path.as_str())
                    }
                    .into_owned();
                    if view.upload_drop_hint.as_ref().is_some_and(|(bounds, old)| {
                        bounds.contains(&drag.event.position)
                            && bounds.size.width <= drag.bounds.size.width
                            && bounds.size.height <= drag.bounds.size.height
                            && (*bounds != drag.bounds || *old == hint)
                    }) {
                        return;
                    }
                    view.upload_drop_hint = Some((drag.bounds, hint));
                    cx.notify();
                }
            }),
        )
        .on_drop(cx.listener(move |view, paths: &ExternalPaths, window, cx| {
            cx.stop_propagation();
            view.drop_upload(paths, directory.clone(), window, cx);
        }))
}

fn open_in_terminal_item(path: String, action: Option<OpenFolderInTerminal>) -> PopupMenuItem {
    PopupMenuItem::new(t!("Change terminal directory"))
        .icon(Icon::new(IconName::Terminal))
        .disabled(action.is_none() || path.is_empty())
        .on_click(move |_, window, cx| {
            if let Some(action) = action.clone() {
                let path = path.clone();
                window.defer(cx, move |window, cx| action(&path, window, cx));
            }
        })
}

async fn inspect_dropped_paths(paths: &[PathBuf]) -> anyhow::Result<(bool, u64)> {
    let mut names = std::collections::HashSet::new();
    let mut packed = paths.len() > 1;
    let mut size = 0;
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .context("upload paths must have UTF-8 file names")?;
        anyhow::ensure!(valid_remote_name(name), "invalid upload name: {name}");
        anyhow::ensure!(names.insert(name), "duplicate name in upload: {name}");
        let metadata = tokio::fs::symlink_metadata(path).await?;
        anyhow::ensure!(
            metadata.is_file() || metadata.is_dir(),
            "unsupported upload item: {}",
            path.display()
        );
        packed |= metadata.is_dir();
        size = metadata.len();
    }
    Ok((packed, if packed { 0 } else { size }))
}

fn dropped_upload_name(paths: &[PathBuf]) -> anyhow::Result<String> {
    if paths.len() > 1 {
        return Ok(t!("Batch upload ({count} items)", count = paths.len()).into_owned());
    }
    paths
        .first()
        .and_then(|path| path.file_name())
        .and_then(|name| name.to_str())
        .map(str::to_owned)
        .context("upload has no file name")
}

async fn pack_paths(paths: &[PathBuf], archive: &Path) -> anyhow::Result<()> {
    pack_paths_with_options(paths, archive, &[], true).await
}

pub(crate) async fn pack_portable_paths(paths: &[PathBuf], archive: &Path) -> anyhow::Result<()> {
    pack_paths_with_options(paths, archive, &["--no-xattrs", "--no-acls"], true).await
}

async fn pack_paths_with_options(
    paths: &[PathBuf],
    archive: &Path,
    options: &[&str],
    compress: bool,
) -> anyhow::Result<()> {
    let archive_dir =
        tokio::fs::canonicalize(archive.parent().context("archive has no parent")?).await?;
    let mut tar = tokio::process::Command::new("tar");
    tar.kill_on_drop(true)
        .env_remove("TAR_OPTIONS")
        .env("COPYFILE_DISABLE", "1")
        .args(options)
        .arg(if compress { "-czf" } else { "-cf" })
        .arg(archive);
    for path in paths {
        let parent = path.parent().context("upload item has no parent")?;
        let name = path.file_name().context("upload item has no name")?;
        let parent = tokio::fs::canonicalize(parent).await?;
        anyhow::ensure!(
            !archive_dir.starts_with(parent.join(name)),
            "cannot create the archive inside the source folder"
        );
        // Prefix each member with ./ so names starting with a dash are operands.
        tar.arg("-C").arg(parent).arg(Path::new(".").join(name));
    }
    let output = tar.output().await.context("could not run tar")?;
    anyhow::ensure!(
        output.status.success(),
        "tar failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

async fn pack_directory(source: &Path, archive: &Path) -> anyhow::Result<()> {
    let name = source.file_name().context("select a folder with a name")?;
    let parent = source.parent().context("folder has no parent")?;
    anyhow::ensure!(
        tokio::fs::symlink_metadata(source).await?.is_dir(),
        "only folders can be packed"
    );
    anyhow::ensure!(
        !tokio::fs::canonicalize(archive.parent().context("archive has no parent")?)
            .await?
            .starts_with(tokio::fs::canonicalize(source).await?),
        "cannot create the archive inside the source folder"
    );
    let output = tokio::process::Command::new("tar")
        .kill_on_drop(true)
        .env_remove("TAR_OPTIONS")
        .env("COPYFILE_DISABLE", "1")
        .arg("-czf")
        .arg(archive)
        .arg("-C")
        .arg(parent)
        .arg("--")
        .arg(name)
        .output()
        .await
        .context("could not run tar")?;
    anyhow::ensure!(
        output.status.success(),
        "tar failed: {}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(())
}

fn archive_member(name: &str) -> anyhow::Result<&str> {
    anyhow::ensure!(
        valid_remote_name(name) && !name.contains(['\\', ':']),
        "unsupported archive member name: {name:?}"
    );
    #[cfg(windows)]
    {
        let base = name
            .split('.')
            .next()
            .unwrap_or_default()
            .trim_end()
            .to_ascii_uppercase();
        anyhow::ensure!(
            !name.ends_with(['.', ' '])
                && !name.contains(['<', '>', '"', '|', '?', '*'])
                && !name.chars().any(char::is_control)
                && !matches!(
                    base.as_str(),
                    "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
                )
                && !["COM", "LPT"].iter().any(|prefix| base
                    .strip_prefix(prefix)
                    .is_some_and(|suffix| suffix.chars().count() == 1
                        && suffix.chars().all(char::is_numeric))),
            "unsupported Windows name: {name:?}"
        );
    }
    Ok(name)
}

async fn list_remote(sftp: &wqshell_sftp::Sftp, path: &str) -> anyhow::Result<Vec<FileEntry>> {
    let entries = sftp.list_dir(path).await?;
    Ok(entries
        .into_iter()
        .map(|entry| FileEntry {
            name: entry.name,
            path: entry.path,
            is_dir: entry.is_dir,
            is_symlink: entry.is_symlink,
            size: entry.size,
            modified: entry.modified,
            permissions: entry.permissions,
            owner: entry.owner,
            group: entry.group,
        })
        .collect())
}

async fn build_remote_tree(
    sftp: &wqshell_sftp::Sftp,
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
    // A loaded node is authoritative, even if the new listing is empty.
    // Only carry cached children for branches that weren't read this time.
    if !current.loaded && current.children.is_empty() {
        *current = previous.clone();
        current.loading = false;
        return;
    }
    if current.path == fresh_path {
        current.expanded = true;
    }
    for child in &mut current.children {
        if let Some(old) = previous.children.iter().find(|n| n.path == child.path) {
            merge_tree_state(old, child, fresh_path);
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

fn resolve_input_path(path: &str, current: &str, home: Option<&str>) -> String {
    match (path, home) {
        ("..", _) => parent_path(current).unwrap_or_else(|| "/".into()),
        ("~" | "~/", Some(base)) => base.into(),
        (_, Some(base)) if path.starts_with("~/") => join_posix(base, &path[2..]),
        _ => path.into(),
    }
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

enum RemoteNamePrompt<'a> {
    NewFile,
    NewFolder,
    UploadAs(&'a str),
    Rename { name: &'a str, is_dir: bool },
}

fn rename_selection(name: &str, is_dir: bool) -> std::ops::Range<usize> {
    let end = if !is_dir && !name.starts_with('.') {
        if let Some(ext) = [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"]
            .into_iter()
            .find(|ext| {
                name.get(name.len().saturating_sub(ext.len())..)
                    .is_some_and(|s| s.eq_ignore_ascii_case(ext))
            })
        {
            return 0..name.len() - ext.len();
        }
        name.rsplit_once('.')
            .filter(|(_, extension)| !extension.is_empty())
            .map_or(name.len(), |(stem, _)| stem.len())
    } else {
        name.len()
    };
    0..end
}

fn open_remote_name_dialog(
    prompt: RemoteNamePrompt<'_>,
    window: &mut Window,
    cx: &mut App,
    submit: impl Fn(String, &mut App) + 'static,
) {
    let (id, title, placeholder, action, name, selection) = match prompt {
        RemoteNamePrompt::NewFolder => (
            "folder-name",
            t!("New folder"),
            t!("Folder name"),
            t!("Create"),
            "",
            None,
        ),
        RemoteNamePrompt::NewFile => (
            "file-name",
            t!("New file"),
            t!("File name"),
            t!("Create"),
            "",
            None,
        ),
        RemoteNamePrompt::UploadAs(name) => (
            "upload-as-name",
            t!("Save as…"),
            t!("File name"),
            t!("Upload"),
            name,
            Some(rename_selection(name, false)),
        ),
        RemoteNamePrompt::Rename { name, is_dir } => (
            "rename-name",
            t!("Rename {name}", name = name),
            t!("New name"),
            t!("Rename"),
            name,
            Some(rename_selection(name, is_dir)),
        ),
    };
    let accept_same_name = matches!(prompt, RemoteNamePrompt::UploadAs(_));
    let name = name.to_owned();
    let input = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(placeholder)
            .default_value(name.clone())
    });
    let initial_focus = input.clone();
    let submit = std::rc::Rc::new(submit);
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::form(dialog);
        let input = input.clone();
        let content_input = input.clone();
        let original = name.clone();
        let submit = submit.clone();
        dialog
            .title(title.clone())
            .width(px(360.))
            .content(move |content, window, cx| {
                content.child(form_input(&content_input, window, cx, |input| input.id(id)))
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
                            .child(Button::new("ok").label(action.clone()).primary()),
                    ),
            )
            .button_props(DialogButtonProps::default().ok_text(action.clone()).on_ok(
                move |_, window, cx| {
                    let value = input.read(cx).value().trim().to_string();
                    if !valid_remote_name(&value) {
                        window.push_notification(
                            t!("Enter a valid name without “/”, “.” or “..”."),
                            cx,
                        );
                        focus_name(&input, None, window, cx);
                        return false;
                    }
                    if value != original || accept_same_name {
                        submit(value, cx);
                    }
                    true
                },
            ))
    });
    focus_name_on_open(&initial_focus, selection, window, cx);
}

fn valid_remote_name(name: &str) -> bool {
    !name.is_empty() && name != "." && name != ".." && !name.contains('/') && !name.contains('\0')
}

pub(crate) fn format_modified(seconds: u64) -> String {
    DateTime::<Utc>::from_timestamp(seconds as i64, 0)
        .map(|time| {
            time.with_timezone(&Local)
                .format("%Y-%m-%d %H:%M")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

pub(crate) fn format_owner_group(owner: Option<&str>, group: Option<&str>) -> String {
    match (owner, group) {
        (Some(owner), Some(group)) => format!("{owner}/{group}"),
        (Some(owner), None) => owner.into(),
        (None, Some(group)) => format!("/{group}"),
        (None, None) => "—".into(),
    }
}

pub(crate) fn format_size(bytes: u64) -> String {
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

impl TransferLog {
    pub(crate) fn update_busy(&self) -> bool {
        self.active.is_some()
            || !self.pending_files.is_empty()
            || !self.waiting.is_empty()
            || !self.cleaning.is_empty()
            || !self.reconnect_jobs.is_empty()
    }
}

#[derive(Default)]
struct Completion {
    serial: u64,
    cache: Option<(String, Vec<String>)>,
    items: Vec<String>,
    index: Option<usize>,
}
impl Completion {
    fn reset(&mut self) {
        self.serial = self.serial.wrapping_add(1);
        self.items.clear();
        self.index = None;
    }
    fn fill(&mut self, prefix: &str, paths: &[String], marks: &[String]) {
        let hidden = prefix.rsplit('/').next().unwrap_or("").starts_with('.');
        self.items.clear();
        for path in marks.iter().chain(paths) {
            if path.starts_with(prefix)
                && path != prefix
                && (hidden || !path.rsplit('/').next().unwrap_or("").starts_with('.'))
                && !self.items.contains(path)
            {
                self.items.push(path.clone());
                if self.items.len() == 6 {
                    break;
                }
            }
        }
    }
}
#[core::prelude::v1::test]
fn completion_order() {
    let mut c = Completion::default();
    let paths = ["/a".into(), "/b".into(), "/.ssh".into()];
    c.fill("/", &paths, &["/b".into()]);
    assert_eq!(c.items, ["/b", "/a"]);
    c.fill("/.", &paths, &[]);
    assert_eq!(c.items, ["/.ssh"]);
}

fn looks_like_log(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or("").to_ascii_lowercase();
    let base = name
        .rsplit_once('.')
        .filter(|(_, tail)| !tail.is_empty() && tail.bytes().all(|c| c.is_ascii_digit()))
        .map_or(name.as_str(), |(base, _)| base);
    base.ends_with(".log")
        || matches!(base, "syslog" | "messages" | "secure" | "kern" | "dmesg")
        || (path.starts_with("/var/log/")
            && !base.contains('.')
            && !matches!(base, "wtmp" | "btmp" | "lastlog"))
}
#[core::prelude::v1::test]
fn live_log_actions_are_contextual() {
    for path in ["/app/server.LOG", "/var/log/syslog.1", "/app/a.log.3"] {
        assert!(looks_like_log(path))
    }
    for path in ["app.jar", "x.log.gz", "/var/log/wtmp"] {
        assert!(!looks_like_log(path))
    }
}

fn path_parts(path: &str) -> Vec<(String, String)> {
    let mut parts = vec![("/".to_string(), "/".to_string())];
    let mut current = String::new();
    for name in path.split('/').filter(|s| !s.is_empty()) {
        current.push('/');
        current.push_str(name);
        parts.push((name.to_owned(), current.clone()));
    }
    parts
}

pub(crate) fn path_segments(
    path: &str,
    input: Entity<InputState>,
    right: f32,
    go: impl Fn(&String, &mut Window, &mut App) + 'static,
    cx: &App,
) -> Div {
    let go = std::rc::Rc::new(go);
    let parts = path_parts(path);
    let last = parts.len() - 1;
    let mut content = h_flex()
        .flex_none()
        .min_w_full()
        .items_center()
        .text_sm()
        .whitespace_nowrap();
    for (i, (name, target)) in parts.into_iter().enumerate() {
        if i > 1 {
            content = content.child("/");
        }
        if i == last {
            content = content.child(name);
            continue;
        }
        let go = go.clone();
        content = content.child(
            div()
                .id(("path-part", i))
                .cursor_pointer()
                .flex_none()
                .hover(|el| el.text_color(cx.theme().primary).underline())
                .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                .on_click(move |_, w, cx| {
                    cx.stop_propagation();
                    go(&target, w, cx)
                })
                .child(name),
        );
    }
    h_flex()
        .absolute()
        .left(px(4.))
        .right(px(right))
        .top(px(2.))
        .bottom(px(2.))
        .bg(cx.theme().background)
        .pl_1()
        .overflow_hidden()
        .justify_end()
        .items_center()
        .cursor_text()
        .on_mouse_down(MouseButton::Left, move |_, w, cx| {
            let n = input.read(cx).value().len();
            crate::dialog_input::focus_name(&input, Some(0..n), w, cx);
            w.refresh();
            cx.stop_propagation();
        })
        .child(content)
}

#[core::prelude::v1::test]
fn absolute_segments_keep_names_and_targets() {
    assert_eq!(path_parts("/").len(), 1);
    assert_eq!(
        path_parts("/a b/中文/")[2],
        ("中文".into(), "/a b/中文".into())
    );
}

pub(crate) fn preserve_file_anchor<'a>(
    scroll: &ScrollHandle,
    mut old: impl Iterator<Item = &'a str>,
    mut new: impl Iterator<Item = &'a str>,
) {
    let mut offset = scroll.offset();
    if offset.y >= px(0.) {
        return;
    }
    let first = (-offset.y.as_f32() / 28.).floor() as usize;
    if let Some(name) = old.nth(first)
        && let Some(index) = new.position(|e| e == name)
    {
        offset.y += px((first as f32 - index as f32) * 28.);
        scroll.set_offset(offset);
    }
}

#[core::prelude::v1::test]
fn file_sort_respects_directories_and_numeric_sizes() {
    let mut entries = [
        FileEntry::created("/b".into(), false),
        FileEntry::created("/z".into(), true),
        FileEntry::created("/a".into(), false),
    ];
    entries[0].size = 100;
    entries[2].size = 9;
    for (reverse, expected) in [(false, "a"), (true, "b")] {
        sort_files(&mut entries, FileOrder { column: 1, reverse });
        assert_eq!(entries[0].name, "z");
        assert_eq!(entries[1].name, expected);
    }
}

#[core::prelude::v1::test]
fn rename_keeps_archive_suffix() {
    for (name, stem) in [
        ("项目.tar.gz", "项目"),
        (".env", ".env"),
        ("a.tar.XZ", "a"),
        ("hello.log", "hello"),
    ] {
        assert_eq!(&name[rename_selection(name, false)], stem);
        assert_eq!(&name[rename_selection(name, true)], name);
    }
}
