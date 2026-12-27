use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, ensure};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Root, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{InputState, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wqshell_hosts::Host;
use wqshell_sftp::Sftp;
use wqshell_ssh::{Auth, JumpHop};

use crate::{
    dialog_input::{blur_on_outside_click, form_border_color, form_input},
    i18n::t,
    visual,
    workspace::shell_quote,
};

const OUTPUT_LIMIT: usize = 64 * 1024;
const COMMAND_TIMEOUT: Duration = Duration::from_secs(30 * 60);

type Prepare = Rc<dyn Fn(&Host) -> anyhow::Result<(Auth, Vec<JumpHop>)>>;

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Operation {
    Script,
    Upload,
}

impl Operation {
    pub(crate) fn title(self) -> String {
        match self {
            Self::Script => t!("Run command on group"),
            Self::Upload => t!("Upload files to group"),
        }
        .into_owned()
    }

    pub(crate) fn icon(self) -> IconName {
        match self {
            Self::Script => IconName::Terminal,
            Self::Upload => IconName::Upload,
        }
    }
}

struct FileEntry {
    local: PathBuf,
    relative: String,
    directory: bool,
}

struct Plan {
    root: String,
    entries: Vec<FileEntry>,
    command: Option<String>,
    marker: String,
    create_directory: bool,
    overwrite: bool,
}

fn collect_entry(path: &Path, parent: &str, entries: &mut Vec<FileEntry>) -> anyhow::Result<()> {
    let name = path
        .file_name()
        .and_then(|name| name.to_str())
        .context("a selected path has no UTF-8 file name")?;
    let kind = std::fs::symlink_metadata(path)?.file_type();
    ensure!(
        kind.is_file() || kind.is_dir(),
        "unsupported local file: {}",
        path.display()
    );
    let relative = if parent.is_empty() {
        name.to_owned()
    } else {
        format!("{parent}/{name}")
    };
    entries.push(FileEntry {
        local: path.to_owned(),
        relative: relative.clone(),
        directory: kind.is_dir(),
    });
    if kind.is_dir() {
        for child in std::fs::read_dir(path)? {
            collect_entry(&child?.path(), &relative, entries)?;
        }
    }
    Ok(())
}

fn join(directory: &str, name: &str) -> String {
    format!("{}/{name}", directory.trim_end_matches('/'))
}

async fn ensure_directory(sftp: &Sftp, directory: &str, create: bool) -> anyhow::Result<()> {
    if let Some(target) = sftp.upload_target(directory).await? {
        ensure!(target.directory, "{directory} is not a directory");
        return Ok(());
    }
    ensure!(create, "remote directory does not exist: {directory}");
    let mut prefix = String::new();
    for component in directory.split('/').filter(|segment| !segment.is_empty()) {
        prefix = join(&prefix, component);
        match sftp.upload_target(&prefix).await? {
            Some(target) => ensure!(target.directory, "{prefix} is not a directory"),
            None => {
                if let Err(error) = sftp.create_dir(&prefix).await {
                    if !sftp
                        .upload_target(&prefix)
                        .await?
                        .is_some_and(|target| target.directory)
                    {
                        return Err(error);
                    }
                }
            }
        }
    }
    Ok(())
}

async fn transfer(sftp: &Sftp, plan: &Plan, result: &mut Report) -> anyhow::Result<()> {
    ensure_directory(sftp, &plan.root, plan.create_directory).await?;
    for entry in &plan.entries {
        let remote = join(&plan.root, &entry.relative);
        if entry.directory {
            ensure_directory(sftp, &remote, true).await?;
            continue;
        }
        let target = sftp.upload_target(&remote).await?;
        if target.is_some() && !plan.overwrite {
            result.skipped += 1;
            append_output(&mut result.transfers, format!("↷ {remote}\n").as_bytes());
            continue;
        }
        let parent = remote.rsplit_once('/').map_or("", |(parent, _)| parent);
        let staged = join(parent, &format!(".wqshell-upload-{}", uuid::Uuid::new_v4()));
        let upload = async {
            sftp.upload_new(&entry.local, &staged, |_| {}).await?;
            if let Some(target) = target {
                ensure!(
                    sftp.replace_uploaded_file(&staged, &remote, &target)
                        .await?,
                    "remote file changed: {remote}"
                );
            } else {
                sftp.publish_new_upload(&staged, &remote).await?;
            }
            Ok::<_, anyhow::Error>(())
        }
        .await;
        let _ = sftp.remove_file(&staged).await;
        upload?;
        append_output(&mut result.transfers, format!("✓ {remote}\n").as_bytes());
    }
    Ok(())
}

#[derive(Default)]
struct Report {
    skipped: usize,
    transfers: Vec<u8>,
    output: Vec<u8>,
    error: Vec<u8>,
    status: Status,
    detail: String,
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Status {
    #[default]
    Pending,
    ConnectionFailed,
    UploadFailed,
    Skipped,
    Success,
    Failed,
    Unconfirmed,
    Unknown,
}

impl Status {
    fn label(self) -> String {
        match self {
            Self::Pending => t!("Waiting for result"),
            Self::ConnectionFailed => t!("Group connection failed"),
            Self::UploadFailed => t!("Group upload failed"),
            Self::Skipped => t!("Existing files skipped"),
            Self::Success => t!("Group task succeeded"),
            Self::Failed => t!("Script failed"),
            Self::Unconfirmed => t!("Success marker missing"),
            Self::Unknown => t!("Script result unknown"),
        }
        .into_owned()
    }
}

fn append_output(output: &mut Vec<u8>, bytes: &[u8]) {
    output.extend(
        bytes
            .iter()
            .copied()
            .take(OUTPUT_LIMIT.saturating_sub(output.len())),
    );
}

struct Marker<'a> {
    expected: &'a [u8],
    offset: Option<usize>,
    found: bool,
}

impl<'a> Marker<'a> {
    fn new(expected: &'a str) -> Self {
        Self {
            expected: expected.as_bytes(),
            offset: Some(0),
            found: expected.is_empty(),
        }
    }

    fn feed(&mut self, bytes: &[u8]) {
        if self.found {
            return;
        }
        for &byte in bytes {
            if byte == b'\n' {
                self.found |= self.at_end();
                self.offset = Some(0);
            } else {
                self.offset = self.offset.and_then(|offset| {
                    if self.expected.get(offset) == Some(&byte)
                        || (offset == self.expected.len() && byte == b'\r')
                    {
                        Some(offset + 1)
                    } else {
                        None
                    }
                });
            }
        }
    }

    fn at_end(&self) -> bool {
        self.offset == Some(self.expected.len()) || self.offset == Some(self.expected.len() + 1)
    }
}

fn command_for(directory: &str, command: &str) -> String {
    let invocation = format!("exec sh -c {}", shell_quote(command));
    if directory.is_empty() {
        invocation
    } else {
        format!("cd {} && {invocation}", shell_quote(directory))
    }
}

async fn run(
    host: Host,
    auth: Auth,
    jumps: Vec<JumpHop>,
    plan: Arc<Plan>,
    mut output: impl FnMut(&[u8]),
) -> Report {
    let mut result = Report::default();
    let sftp =
        match wqshell_sftp::connect_jumps(&jumps, &host.address, host.port, &host.username, auth)
            .await
        {
            Ok(sftp) => sftp,
            Err(error) => {
                return Report {
                    status: Status::ConnectionFailed,
                    detail: format!("{error:#}"),
                    ..result
                };
            }
        };
    let upload = if plan.command.is_none() {
        transfer(&sftp, &plan, &mut result).await
    } else {
        Ok(())
    };
    match upload {
        Err(error) => {
            result.status = Status::UploadFailed;
            result.detail = format!("{error:#}");
        }
        Ok(()) if result.skipped > 0 => result.status = Status::Skipped,
        Ok(()) => {
            if let Some(command) = &plan.command {
                let command = command_for(&plan.root, command);
                let mut marker = Marker::new(&plan.marker);
                let execution = tokio::time::timeout(
                    COMMAND_TIMEOUT,
                    sftp.exec_with_output(&command, |error, bytes| {
                        output(bytes);
                        if error {
                            append_output(&mut result.error, bytes);
                        } else {
                            marker.feed(bytes);
                            append_output(&mut result.output, bytes);
                        }
                    }),
                )
                .await;
                match execution {
                    Ok(Ok(0)) if marker.found || marker.at_end() => result.status = Status::Success,
                    Ok(Ok(0)) => result.status = Status::Unconfirmed,
                    Ok(Ok(code)) => {
                        result.status = Status::Failed;
                        result.detail = t!("Script exit code: {code}", code = code).into_owned();
                    }
                    Ok(Err(error)) => {
                        result.status = Status::Unknown;
                        result.detail = format!("{error:#}");
                    }
                    Err(_) => {
                        result.status = Status::Unknown;
                        result.detail = t!("Remote script timed out").into_owned();
                    }
                }
            } else {
                result.status = Status::Success;
            }
        }
    }
    let _ = tokio::time::timeout(Duration::from_secs(3), sftp.close()).await;
    result
}

struct GroupTask {
    group: String,
    hosts: Vec<Host>,
    selected: Vec<bool>,
    operation: Operation,
    runtime: Arc<tokio::runtime::Runtime>,
    prepare: Prepare,
    terminal_target: TerminalTarget,
    command: Entity<TextareaState>,
    command_expanded: bool,
    files: Vec<PathBuf>,
    directory: Entity<InputState>,
    marker: Entity<InputState>,
    show_execution_options: bool,
    create_directory: bool,
    overwrite: bool,
    reports: Option<Vec<Report>>,
    running: bool,
    details: Option<usize>,
}

pub(crate) type TerminalTarget =
    Rc<dyn Fn(&Host, &mut App) -> Option<Entity<crate::terminal::TerminalView>>>;

#[derive(Default)]
pub(crate) struct TerminalOutput {
    pub command: String,
    pub bytes: Vec<u8>,
    pub result: Option<String>,
}

enum Update {
    Output(usize, Vec<u8>),
    Finished(usize, Report),
}

pub(crate) fn open(
    group: &str,
    hosts: &[Host],
    operation: Operation,
    runtime: Arc<tokio::runtime::Runtime>,
    prepare: Prepare,
    terminal_target: TerminalTarget,
    cx: &mut App,
) -> anyhow::Result<()> {
    let group = group.to_owned();
    let hosts = hosts.to_vec();
    cx.open_window_sync(
        WindowOptions {
            kind: WindowKind::Normal,
            is_resizable: true,
            is_minimizable: true,
            titlebar: Some(TitlebarOptions {
                title: Some(operation.title().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(900.), px(580.)),
                cx,
            ))),
            window_min_size: Some(size(px(740.), px(440.))),
            ..Default::default()
        },
        move |window, cx| {
            let task = cx.new(|cx| GroupTask {
                group,
                selected: vec![true; hosts.len()],
                hosts,
                operation,
                runtime,
                prepare,
                terminal_target,
                command: cx.new(|cx| {
                    TextareaState::new(window, cx)
                        .rows(2)
                        .placeholder("sh ./deploy.sh")
                }),
                command_expanded: false,
                files: Vec::new(),
                directory: cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("For example: /srv/deploy"))
                }),
                marker: cx.new(|cx| InputState::new(window, cx).placeholder("OK")),
                show_execution_options: false,
                create_directory: false,
                overwrite: false,
                reports: None,
                running: false,
                details: None,
            });
            let weak = task.downgrade();
            window.on_window_should_close(cx, move |window, cx| {
                if weak.upgrade().is_some_and(|task| task.read(cx).running) {
                    window.push_notification(
                        t!("Wait for the group task to finish before closing."),
                        cx,
                    );
                    false
                } else {
                    true
                }
            });
            cx.new(|cx| Root::new(task, window, cx))
        },
    )?;
    Ok(())
}

impl GroupTask {
    fn pick(&mut self, directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: true,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| match prompt.await {
            Ok(Ok(Some(paths))) => {
                let _ = this.update_in(cx, |this, _, cx| {
                    if this.reports.is_some() {
                        return;
                    }
                    for path in paths {
                        if !this.files.contains(&path) {
                            this.files.push(path);
                        }
                    }
                    cx.notify();
                });
            }
            Ok(Err(error)) => {
                let _ = this.update_in(cx, |_, window, cx| {
                    window.push_notification(error.to_string(), cx)
                });
            }
            _ => {}
        })
        .detach();
    }

    fn build_plan(&self, cx: &App) -> anyhow::Result<Plan> {
        let root = self.directory.read(cx).value().trim().to_owned();
        ensure!(
            (self.operation == Operation::Script && root.is_empty())
                || (root.starts_with('/')
                    && !root.contains('\0')
                    && !root.split('/').any(|part| part == "." || part == "..")),
            "{}",
            t!("Enter an absolute remote directory.")
        );
        let mut entries = Vec::new();
        for path in &self.files {
            collect_entry(path, "", &mut entries)?;
        }
        let command = if self.operation == Operation::Script {
            let command = self.command.read(cx).value().to_string();
            ensure!(
                !command.trim().is_empty() && !command.contains('\0'),
                "{}",
                t!("Enter a remote command.")
            );
            Some(command)
        } else {
            ensure!(
                !entries.is_empty(),
                "{}",
                t!("Choose files or folders first.")
            );
            None
        };
        let mut paths = std::collections::BTreeSet::new();
        for entry in &entries {
            ensure!(
                paths.insert(&entry.relative),
                "{}",
                t!("Local items have duplicate names.")
            );
        }
        let marker = self.marker.read(cx).value().trim().to_owned();
        ensure!(
            marker.len() <= 1024,
            "{}",
            t!("The success marker is too long.")
        );
        Ok(Plan {
            root,
            entries,
            command,
            marker,
            create_directory: self.create_directory,
            overwrite: self.overwrite,
        })
    }

    fn selected_hosts(&self) -> impl Iterator<Item = &Host> {
        self.hosts
            .iter()
            .zip(&self.selected)
            .filter_map(|(host, selected)| selected.then_some(host))
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let count = self.selected_hosts().count();
        if self.reports.is_some() || count == 0 {
            return;
        }
        let plan = match self.build_plan(cx) {
            Ok(plan) => Arc::new(plan),
            Err(error) => {
                window.push_notification(error.to_string(), cx);
                return;
            }
        };
        let mut reports = Vec::with_capacity(count);
        let mut targets = Vec::new();
        let mut terminals = Vec::with_capacity(count);
        for (index, host) in self.selected_hosts().enumerate() {
            let terminal = plan.command.as_ref().and_then(|command| {
                let terminal = (self.terminal_target)(host, cx)?;
                let output = cx.new(|_| TerminalOutput {
                    command: command
                        .lines()
                        .next()
                        .unwrap_or_default()
                        .chars()
                        .take(240)
                        .collect(),
                    ..TerminalOutput::default()
                });
                terminal.update(cx, |view, cx| view.show_batch_output(output.clone(), cx));
                Some(output)
            });
            let mirror = terminal.is_some();
            terminals.push(terminal);
            match (self.prepare)(host) {
                Ok((auth, jumps)) => {
                    reports.push(Report::default());
                    targets.push((index, host.clone(), auth, jumps, mirror));
                }
                Err(error) => {
                    let report = Report {
                        status: Status::ConnectionFailed,
                        detail: format!("{error:#}"),
                        ..Report::default()
                    };
                    if let Some(terminal) = &terminals[index] {
                        Self::finish_terminal_output(terminal, &report, cx);
                    }
                    reports.push(report);
                }
            }
        }
        self.reports = Some(reports);
        self.running = !targets.is_empty();
        cx.notify();
        if targets.is_empty() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::unbounded_channel();
        self.runtime.spawn(async move {
            let permits = Arc::new(tokio::sync::Semaphore::new(4));
            for (index, host, auth, jumps, mirror) in targets {
                let plan = plan.clone();
                let permits = permits.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _permit = permits
                        .acquire_owned()
                        .await
                        .expect("group semaphore stays open");
                    let mut remaining = if mirror { OUTPUT_LIMIT } else { 0 };
                    let report = run(host, auth, jumps, plan, |bytes| {
                        let count = bytes.len().min(remaining);
                        if count != 0 {
                            remaining -= count;
                            let _ = tx.send(Update::Output(index, bytes[..count].to_vec()));
                        }
                    })
                    .await;
                    let _ = tx.send(Update::Finished(index, report));
                });
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let mut updates = Vec::new();
            while rx.recv_many(&mut updates, 128).await != 0 {
                let _ = this.update_in(cx, |this, _, cx| {
                    for update in updates.drain(..) {
                        match update {
                            Update::Output(index, bytes) => {
                                if let Some(terminal) = &terminals[index] {
                                    terminal.update(cx, |output, cx| {
                                        output.bytes.extend(bytes);
                                        cx.notify();
                                    });
                                }
                            }
                            Update::Finished(index, report) => {
                                if let Some(terminal) = &terminals[index] {
                                    Self::finish_terminal_output(terminal, &report, cx);
                                }
                                if let Some(reports) = &mut this.reports {
                                    reports[index] = report;
                                }
                                cx.notify();
                            }
                        }
                    }
                });
            }
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(reports) = &mut this.reports {
                    for (index, report) in reports.iter_mut().enumerate() {
                        if report.status == Status::Pending {
                            report.status = Status::Unknown;
                            if let Some(terminal) = &terminals[index] {
                                Self::finish_terminal_output(terminal, report, cx);
                            }
                        }
                    }
                }
                this.running = false;
                cx.notify();
            });
        })
        .detach();
    }
    fn finish_terminal_output(terminal: &Entity<TerminalOutput>, report: &Report, cx: &mut App) {
        terminal.update(cx, |output, cx| {
            let status = report.status.label();
            output.result = Some(if report.detail.is_empty() {
                status
            } else {
                format!("{status} · {}", report.detail)
            });
            cx.notify();
        });
    }
}

fn execution_field(
    label_id: &'static str,
    label: impl Into<SharedString>,
    content: impl IntoElement,
) -> impl IntoElement {
    v_flex()
        .gap_1()
        .child(
            div()
                .id(label_id)
                .test_support()
                .text_sm()
                .child(label.into()),
        )
        .child(content)
}

impl Render for GroupTask {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let script = self.operation == Operation::Script;
        let selected_count = self.selected_hosts().count();
        let frame = v_flex()
            .id("group-task")
            .test_support()
            .size_full()
            .bg(visual::surface(cx));
        let header = h_flex()
            .id("group-task-toolbar")
            .test_support()
            .flex_none()
            .items_center()
            .gap_3()
            .px_4()
            .py_2()
            .border_b_1()
            .border_color(visual::divider(cx))
            .bg(visual::chrome(cx))
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(div().truncate().font_semibold().child(self.group.clone()))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!(
                                "{selected} of {total} hosts selected",
                                selected = selected_count,
                                total = self.hosts.len()
                            )),
                    ),
            )
            .when(self.reports.is_none(), |header| {
                header.child(
                    Button::new("group-start")
                        .small()
                        .primary()
                        .label(if script {
                            t!("Start on {count} hosts", count = selected_count)
                        } else {
                            t!("Upload to {count} hosts", count = selected_count)
                        })
                        .disabled(selected_count == 0 || (!script && self.files.is_empty()))
                        .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
                )
            });
        let frame = frame.child(header);
        let mut page = v_flex()
            .id("group-task-content")
            .test_support()
            .flex_1()
            .min_w_0()
            .min_h_0()
            .gap_3()
            .p_4()
            .text_sm()
            .overflow_y_scroll();
        if let Some(reports) = &self.reports {
            let success = reports
                .iter()
                .filter(|report| report.status == Status::Success)
                .count();
            let pending = reports
                .iter()
                .filter(|report| report.status == Status::Pending)
                .count();
            let skipped = reports
                .iter()
                .filter(|report| report.status == Status::Skipped)
                .count();
            let unknown = reports
                .iter()
                .filter(|report| matches!(report.status, Status::Unknown | Status::Unconfirmed))
                .count();
            let failed = reports.len() - success - pending - skipped - unknown;
            page = page.child(div().child(t!(
                "{success} succeeded · {failed} failed · {unknown} unknown · {skipped} skipped · {pending} pending",
                success = success, failed = failed, unknown = unknown, skipped = skipped, pending = pending,
            )));
            for (index, (host, report)) in self.selected_hosts().zip(reports).enumerate() {
                let mut row = v_flex()
                    .gap_2()
                    .p_2()
                    .border_1()
                    .rounded_md()
                    .border_color(cx.theme().border)
                    .child(
                        h_flex()
                            .gap_2()
                            .child(div().flex_1().child(host.name.clone()))
                            .child(div().child(report.status.label()))
                            .child(
                                Button::new(("group-report", index))
                                    .small()
                                    .ghost()
                                    .label(t!("View details"))
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.details =
                                            (this.details != Some(index)).then_some(index);
                                        cx.notify();
                                    })),
                            ),
                    );
                if self.details == Some(index) {
                    row = row
                        .child(div().child(host.address.clone()))
                        .child(div().child(report.detail.clone()));
                    for (stream, (heading, output)) in [
                        (t!("File transfer details"), &report.transfers),
                        (t!("Standard output"), &report.output),
                        (t!("Standard error"), &report.error),
                    ]
                    .into_iter()
                    .enumerate()
                    {
                        if !output.is_empty() {
                            row = row.child(div().text_xs().child(heading)).child(
                                div()
                                    .id(("group-output", stream))
                                    .max_h(px(200.))
                                    .overflow_y_scroll()
                                    .text_xs()
                                    .child(String::from_utf8_lossy(output).into_owned()),
                            );
                        }
                    }
                    if [&report.transfers, &report.output, &report.error]
                        .iter()
                        .any(|output| output.len() == OUTPUT_LIMIT)
                    {
                        row =
                            row.child(t!("Only the first 64 KiB of each output stream is shown."));
                    }
                }
                page = page.child(row);
            }
            return frame.child(page);
        }
        if !script {
            let files = v_flex()
                .id("group-file-list")
                .test_support()
                .border_1()
                .border_color(visual::divider(cx))
                .rounded_md()
                .overflow_hidden()
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .bg(visual::canvas(cx))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .font_semibold()
                                .child(t!("Local files")),
                        )
                        .child(
                            Button::new("group-files")
                                .small()
                                .outline()
                                .label(t!("Add files"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pick(false, window, cx)),
                                ),
                        )
                        .child(
                            Button::new("group-folders")
                                .small()
                                .outline()
                                .label(t!("Add folders"))
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pick(true, window, cx)),
                                ),
                        ),
                )
                .when(self.files.is_empty(), |files| {
                    files.child(
                        div()
                            .px_3()
                            .py_3()
                            .border_t_1()
                            .border_color(visual::divider(cx))
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No files selected")),
                    )
                })
                .children(self.files.iter().enumerate().map(|(index, path)| {
                    let name = path
                        .file_name()
                        .unwrap_or(path.as_os_str())
                        .to_string_lossy()
                        .into_owned();
                    let location = path.display().to_string();
                    h_flex()
                        .items_center()
                        .gap_2()
                        .px_3()
                        .py_2()
                        .border_t_1()
                        .border_color(visual::divider(cx))
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .child(div().truncate().child(name))
                                .child(
                                    div()
                                        .truncate()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(location),
                                ),
                        )
                        .child(
                            Button::new(("group-remove-file", index))
                                .small()
                                .ghost()
                                .icon(IconName::X)
                                .tooltip(t!("Remove"))
                                .accessibility_label(t!("Remove"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if index < this.files.len() {
                                        this.files.remove(index);
                                    }
                                    cx.notify();
                                })),
                        )
                }));

            page = page.child(files).child(
                v_flex()
                    .gap_2()
                    .child(div().font_semibold().child(t!("Remote directory")))
                    .child(
                        form_input(&self.directory, window, cx, |input| {
                            input.h(px(32.)).px_3().w_full().id("group-directory")
                        })
                        .w_full()
                        .max_w(px(440.)),
                    )
                    .child(
                        v_flex()
                            .gap_2()
                            .pt_2()
                            .child(
                                Checkbox::new("group-create-directory")
                                    .small()
                                    .label(t!("Create missing remote directory").into_owned())
                                    .checked(self.create_directory)
                                    .on_click(cx.listener(|this, value, _, cx| {
                                        this.create_directory = *value;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Checkbox::new("group-overwrite")
                                    .small()
                                    .label(t!("Overwrite existing regular files").into_owned())
                                    .checked(self.overwrite)
                                    .on_click(cx.listener(|this, value, _, cx| {
                                        this.overwrite = *value;
                                        cx.notify();
                                    })),
                            ),
                    ),
            );
        } else {
            let focus = self.command.read(cx).focus_handle(cx);
            page = page
                .child(
                    v_flex()
                        .gap_2()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(
                                    div()
                                        .id("group-command-label")
                                        .test_support()
                                        .flex_1()
                                        .font_semibold()
                                        .child(t!("Remote command")),
                                )
                                .child(
                                    Button::new("group-command-size")
                                        .small()
                                        .ghost()
                                        .label(if self.command_expanded {
                                            t!("Collapse command editor")
                                        } else {
                                            t!("Expand command editor")
                                        })
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            this.command_expanded = !this.command_expanded;
                                            cx.notify();
                                        })),
                                ),
                        )
                        .child(
                            blur_on_outside_click(
                                div()
                                    .id("group-command")
                                    .test_support()
                                    .aria_value(self.command.read(cx).value())
                                    .track_focus(&focus)
                                    .border_1()
                                    .rounded(cx.theme().radius)
                                    .border_color(form_border_color(focus.is_focused(window), cx)),
                                focus,
                            )
                            .child(
                                Textarea::new(&self.command)
                                    .bordered(false)
                                    .aria_label(t!("Remote command"))
                                    .font(font(cx.theme().mono_font_family.clone()))
                                    .w_full()
                                    .h(px(if self.command_expanded { 192. } else { 76. })),
                            ),
                        ),
                )
                .child(
                    h_flex().child(
                        Button::new("group-execution-options")
                            .small()
                            .outline()
                            .label(t!("Execution options"))
                            .icon(if self.show_execution_options {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_execution_options = !this.show_execution_options;
                                cx.notify();
                            })),
                    ),
                )
                .when(self.show_execution_options, |page| {
                    page.child(
                        v_flex()
                            .gap_3()
                            .px_3()
                            .border_l_1()
                            .border_color(visual::divider(cx))
                            .child(execution_field(
                                "group-directory-label",
                                t!("Remote directory (optional)"),
                                form_input(&self.directory, window, cx, |input| {
                                    input.h(px(32.)).px_3().w_full().id("group-directory")
                                })
                                .w_full(),
                            ))
                            .child(execution_field(
                                "group-marker-label",
                                t!("Success marker (optional)"),
                                form_input(&self.marker, window, cx, |input| {
                                    input.h(px(32.)).px_3().w_full().id("group-marker")
                                })
                                .w_full(),
                            )),
                    )
                });
        }
        let targets = v_flex()
            .id("group-targets-pane")
            .test_support()
            .w(px(270.))
            .flex_none()
            .min_h_0()
            .border_l_1()
            .border_color(visual::divider(cx))
            .bg(visual::canvas(cx))
            .child(
                v_flex()
                    .gap_2()
                    .px_3()
                    .pt_3()
                    .pb_2()
                    .flex_none()
                    .child(div().text_sm().font_semibold().child(t!("Target hosts")))
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                Button::new("group-select-all")
                                    .small()
                                    .outline()
                                    .label(t!("Select all"))
                                    .disabled(selected_count == self.hosts.len())
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected.fill(true);
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("group-clear-selection")
                                    .small()
                                    .ghost()
                                    .label(t!("Clear host selection"))
                                    .disabled(selected_count == 0)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.selected.fill(false);
                                        cx.notify();
                                    })),
                            ),
                    ),
            )
            .child(
                v_flex()
                    .id("group-host-list")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_1()
                    .px_2()
                    .pb_3()
                    .children(self.hosts.iter().enumerate().map(|(index, host)| {
                        div()
                            .px_1()
                            .py_1()
                            .rounded_md()
                            .overflow_hidden()
                            .hover(|style| style.bg(visual::selected(cx)))
                            .child(
                                Checkbox::new(("group-host", index))
                                    .w_full()
                                    .accessibility_label(format!(
                                        "{} · {}:{}",
                                        host.name, host.address, host.port
                                    ))
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .min_w_0()
                                            .child(
                                                div().truncate().text_sm().child(host.name.clone()),
                                            )
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_xs()
                                                    .text_color(cx.theme().muted_foreground)
                                                    .child(format!(
                                                        "{}:{}",
                                                        host.address, host.port
                                                    )),
                                            ),
                                    )
                                    .checked(self.selected[index])
                                    .on_click(cx.listener(move |this, checked, _, cx| {
                                        this.selected[index] = *checked;
                                        cx.notify();
                                    })),
                            )
                    })),
            );
        frame.child(
            h_flex()
                .flex_1()
                .min_h_0()
                .items_stretch()
                .child(page)
                .child(targets),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[::core::prelude::v1::test]
    fn success_marker_requires_a_whole_stdout_line_across_chunks() {
        let mut marker = Marker::new("OK");
        marker.feed(b"prefix OK\nOK suffix\nO");
        assert!(!marker.found);
        marker.feed(b"K\r");
        assert!(marker.at_end());
        marker.feed(b"\n");
        assert!(marker.found);
    }

    #[::core::prelude::v1::test]
    fn remote_directory_and_command_are_shell_quoted() {
        assert_eq!(command_for("", "df -h"), "exec sh -c 'df -h'");
        assert_eq!(
            command_for("/srv/my dir", "printf '%s' \"$HOME\""),
            r#"cd '/srv/my dir' && exec sh -c 'printf '\''%s'\'' "$HOME"'"#
        );
    }
}
