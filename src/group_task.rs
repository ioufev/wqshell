use std::{
    path::{Path, PathBuf},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, bail, ensure};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Root, Sizable, StyledExt, WindowExt,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputState, Textarea, TextareaState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::Host;
use rssh_sftp::Sftp;
use rssh_ssh::{Auth, JumpHop};

use crate::{i18n::t, workspace::shell_quote};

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
            Self::Script => t!("Run script on group"),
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
    script: Option<String>,
    marker: String,
    arguments: Vec<String>,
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
        let staged = join(parent, &format!(".rssh-upload-{}", uuid::Uuid::new_v4()));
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

fn command_for(plan: &Plan, script: &str) -> String {
    let arguments = plan
        .arguments
        .iter()
        .map(|arg| shell_quote(arg))
        .collect::<Vec<_>>()
        .join(" ");
    format!(
        "cd {} && sh {} {}",
        shell_quote(&plan.root),
        shell_quote(&format!("./{script}")),
        arguments
    )
}

async fn run(host: Host, auth: Auth, jumps: Vec<JumpHop>, plan: Arc<Plan>) -> Report {
    let mut result = Report::default();
    let sftp = match rssh_sftp::connect_jumps(
        &jumps,
        &host.address,
        host.port,
        &host.username,
        auth,
    )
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
    match transfer(&sftp, &plan, &mut result).await {
        Err(error) => {
            result.status = Status::UploadFailed;
            result.detail = format!("{error:#}");
        }
        Ok(()) if result.skipped > 0 => result.status = Status::Skipped,
        Ok(()) => {
            if let Some(script) = &plan.script {
                let command = command_for(&plan, script);
                let mut marker = Marker::new(&plan.marker);
                let execution = tokio::time::timeout(
                    COMMAND_TIMEOUT,
                    sftp.exec_with_output(&command, |error, bytes| {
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
    operation: Operation,
    runtime: Arc<tokio::runtime::Runtime>,
    prepare: Prepare,
    script: Option<PathBuf>,
    files: Vec<PathBuf>,
    directory: Entity<InputState>,
    marker: Entity<InputState>,
    arguments: Entity<TextareaState>,
    create_directory: bool,
    overwrite: bool,
    reports: Option<Vec<Report>>,
    running: bool,
    details: Option<usize>,
    show_hosts: bool,
}

pub(crate) fn open(
    group: &str,
    hosts: &[Host],
    operation: Operation,
    runtime: Arc<tokio::runtime::Runtime>,
    prepare: Prepare,
    cx: &mut App,
) -> anyhow::Result<()> {
    let group = group.to_owned();
    let hosts = hosts.to_vec();
    cx.open_window(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(operation.title().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(760.), px(650.)),
                cx,
            ))),
            window_min_size: Some(size(px(540.), px(450.))),
            ..Default::default()
        },
        move |window, cx| {
            let task = cx.new(|cx| GroupTask {
                group,
                hosts,
                operation,
                runtime,
                prepare,
                script: None,
                files: Vec::new(),
                directory: cx.new(|cx| InputState::new(window, cx).placeholder("/srv/deploy")),
                marker: cx.new(|cx| InputState::new(window, cx).placeholder("DEPLOY_OK")),
                arguments: cx.new(|cx| TextareaState::new(window, cx).rows(2)),
                create_directory: false,
                overwrite: false,
                reports: None,
                running: false,
                details: None,
                show_hosts: false,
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
    fn pick(&mut self, script: bool, directory: bool, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: !directory,
            directories: directory,
            multiple: !script,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| match prompt.await {
            Ok(Ok(Some(paths))) => {
                let _ = this.update_in(cx, |this, _, cx| {
                    if this.reports.is_some() {
                        return;
                    }
                    if script {
                        this.script = paths.into_iter().next();
                    } else {
                        for path in paths {
                            if !this.files.contains(&path) {
                                this.files.push(path);
                            }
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
            root.starts_with('/')
                && !root.contains('\0')
                && !root.split('/').any(|part| part == "." || part == ".."),
            "{}",
            t!("Enter an absolute remote directory.")
        );
        let mut entries = Vec::new();
        for path in &self.files {
            collect_entry(path, "", &mut entries)?;
        }
        let script = if self.operation == Operation::Script {
            let Some(path) = &self.script else {
                bail!("{}", t!("Choose a script first."));
            };
            collect_entry(path, "", &mut entries)?;
            let entry = entries.last().context("script is missing")?;
            ensure!(
                !entry.directory && entry.local == *path,
                "{}",
                t!("Choose a script first.")
            );
            Some(entry.relative.clone())
        } else {
            None
        };
        ensure!(
            !entries.is_empty(),
            "{}",
            t!("Choose files or folders first.")
        );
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
        let arguments: Vec<String> = self
            .arguments
            .read(cx)
            .value()
            .lines()
            .map(str::to_owned)
            .collect();
        ensure!(
            !arguments.iter().any(|value| value.contains('\0')),
            "{}",
            t!("Invalid script argument.")
        );
        Ok(Plan {
            root,
            entries,
            script,
            marker,
            arguments,
            create_directory: self.create_directory,
            overwrite: self.overwrite,
        })
    }

    fn start(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.reports.is_some() {
            return;
        }
        let plan = match self.build_plan(cx) {
            Ok(plan) => Arc::new(plan),
            Err(error) => {
                window.push_notification(error.to_string(), cx);
                return;
            }
        };
        let mut reports = Vec::with_capacity(self.hosts.len());
        let mut targets = Vec::new();
        for (index, host) in self.hosts.iter().enumerate() {
            match (self.prepare)(host) {
                Ok((auth, jumps)) => {
                    reports.push(Report::default());
                    targets.push((index, host.clone(), auth, jumps));
                }
                Err(error) => reports.push(Report {
                    status: Status::ConnectionFailed,
                    detail: format!("{error:#}"),
                    ..Report::default()
                }),
            }
        }
        self.reports = Some(reports);
        self.running = !targets.is_empty();
        cx.notify();
        if targets.is_empty() {
            return;
        }
        let (tx, mut rx) = tokio::sync::mpsc::channel(4);
        self.runtime.spawn(async move {
            let permits = Arc::new(tokio::sync::Semaphore::new(4));
            for (index, host, auth, jumps) in targets {
                let plan = plan.clone();
                let permits = permits.clone();
                let tx = tx.clone();
                tokio::spawn(async move {
                    let _permit = permits
                        .acquire_owned()
                        .await
                        .expect("group semaphore stays open");
                    let report = run(host, auth, jumps, plan).await;
                    let _ = tx.send((index, report)).await;
                });
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            while let Some((index, report)) = rx.recv().await {
                let _ = this.update_in(cx, |this, _, cx| {
                    if let Some(reports) = &mut this.reports {
                        reports[index] = report;
                    }
                    cx.notify();
                });
            }
            let _ = this.update_in(cx, |this, _, cx| {
                if let Some(reports) = &mut this.reports {
                    for report in reports
                        .iter_mut()
                        .filter(|report| report.status == Status::Pending)
                    {
                        report.status = Status::Unknown;
                    }
                }
                this.running = false;
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for GroupTask {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let script = self.operation == Operation::Script;
        let mut page = v_flex()
            .id("group-task")
            .test_support()
            .size_full()
            .gap_3()
            .p_4()
            .overflow_y_scroll()
            .child(
                div()
                    .text_lg()
                    .font_semibold()
                    .child(self.operation.title()),
            )
            .child(div().child(format!(
                "{} · {}",
                self.group,
                t!("{count} group hosts", count = self.hosts.len())
            )));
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
            for (index, (host, report)) in self.hosts.iter().zip(reports).enumerate() {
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
            return page;
        }
        if script {
            page = page
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            Button::new("group-script")
                                .outline()
                                .label(t!("Choose script"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.pick(true, false, window, cx)
                                })),
                        )
                        .child(
                            div().truncate().child(
                                self.script
                                    .as_ref()
                                    .map(|p| p.display().to_string())
                                    .unwrap_or_default(),
                            ),
                        ),
                )
                .child(
                    div()
                        .text_sm()
                        .child(t!("The script runs with sh in the remote directory.")),
                );
        }
        page = page.child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("group-files")
                        .outline()
                        .label(t!("Add files"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.pick(false, false, window, cx)),
                        ),
                )
                .child(
                    Button::new("group-folders")
                        .outline()
                        .label(t!("Add folders"))
                        .on_click(
                            cx.listener(|this, _, window, cx| this.pick(false, true, window, cx)),
                        ),
                ),
        );
        for (index, path) in self.files.iter().enumerate() {
            page = page.child(
                h_flex()
                    .gap_2()
                    .child(div().flex_1().truncate().child(path.display().to_string()))
                    .child(
                        Button::new(("group-remove-file", index))
                            .small()
                            .ghost()
                            .label(t!("Remove"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if index < this.files.len() {
                                    this.files.remove(index);
                                }
                                cx.notify();
                            })),
                    ),
            );
        }
        page = page
            .child(div().child(t!("Remote directory")))
            .child(Input::new(&self.directory))
            .child(
                Checkbox::new("group-create-directory")
                    .label(t!("Create missing remote directory").into_owned())
                    .checked(self.create_directory)
                    .on_click(cx.listener(|this, value, _, cx| {
                        this.create_directory = *value;
                        cx.notify();
                    })),
            )
            .child(
                Checkbox::new("group-overwrite")
                    .label(t!("Overwrite existing regular files").into_owned())
                    .checked(self.overwrite)
                    .on_click(cx.listener(|this, value, _, cx| {
                        this.overwrite = *value;
                        cx.notify();
                    })),
            );
        if script {
            page = page
                .child(div().child(t!("Success marker (optional)")))
                .child(Input::new(&self.marker))
                .child(div().child(t!("Arguments (one per line)")))
                .child(Textarea::new(&self.arguments));
        }
        page.child(
            Button::new("group-targets")
                .small()
                .ghost()
                .label(if self.show_hosts {
                    t!("Hide target hosts")
                } else {
                    t!("Show target hosts")
                })
                .on_click(cx.listener(|this, _, _, cx| {
                    this.show_hosts = !this.show_hosts;
                    cx.notify();
                })),
        )
        .when(self.show_hosts, |page| {
            page.child(
                v_flex()
                    .id("group-host-list")
                    .max_h(px(160.))
                    .overflow_y_scroll()
                    .children(self.hosts.iter().map(|host| {
                        div()
                            .text_sm()
                            .child(format!("{} · {}:{}", host.name, host.address, host.port))
                    })),
            )
        })
        .child(
            Button::new("group-start")
                .primary()
                .label(if script {
                    t!("Start on {count} hosts", count = self.hosts.len())
                } else {
                    t!("Upload to {count} hosts", count = self.hosts.len())
                })
                .disabled(if script {
                    self.script.is_none()
                } else {
                    self.files.is_empty()
                })
                .on_click(cx.listener(|this, _, window, cx| this.start(window, cx))),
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
    fn script_arguments_and_paths_are_shell_quoted() {
        let plan = Plan {
            root: "/srv/my dir".into(),
            entries: Vec::new(),
            script: None,
            marker: String::new(),
            arguments: vec!["$HOME".into(), "a'b".into()],
            create_directory: false,
            overwrite: false,
        };
        assert_eq!(
            command_for(&plan, "-deploy.sh"),
            "cd '/srv/my dir' && sh './-deploy.sh' '$HOME' 'a'\\''b'"
        );
    }
}
