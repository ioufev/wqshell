use crate::visual::ToolbarButton as _;
use std::collections::VecDeque;
use std::io::Write as _;
use std::ops::Range;

use alacritty_terminal::vte::ansi::{Attr, Color, Handler, NamedColor, Processor};

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Root, Sizable as _, WindowExt as _,
    button::Button,
    dialog::DialogButtonProps,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wqshell_hosts::Host;

use crate::{
    docker::{Container, Engine},
    i18n::t,
    settings::Settings,
    terminal::{
        Terminal, TerminalView,
        highlight::HighlightSet,
        theme::{Palette, to_hsla},
    },
    workspace::shell_quote,
};

#[derive(Clone)]
pub(crate) struct Target {
    pub host: Host,
    pub terminal: Entity<Terminal>,
    pub engine: Engine,
    pub instance: String,
    pub container: Container,
}

impl Target {
    fn title(&self) -> String {
        format!("{} · {}", self.host.name, self.container.names)
    }

    pub(crate) fn command(&self, verb: &str, args: &[&str]) -> String {
        let docker = self.engine.command();
        let arguments = args
            .iter()
            .map(|argument| shell_quote(argument))
            .collect::<Vec<_>>()
            .join(" ");
        format!(
            "if [ \"$({docker} info --format '{{{{.ID}}}}')\" = {} ]; then exec {docker} {verb} {arguments}; else printf '%s\\n' {} >&2; exit 1; fi",
            shell_quote(&self.instance),
            shell_quote(&t!("The Docker instance changed. Refresh and try again.")),
        )
    }
}

fn window_options(title: String) -> WindowOptions {
    WindowOptions {
        kind: WindowKind::Normal,
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        window_min_size: Some(size(px(560.), px(360.))),
        ..Default::default()
    }
}

fn open_shell(
    target: Target,
    user: &str,
    directory: &str,
    shell: &str,
    cx: &mut App,
) -> anyhow::Result<()> {
    anyhow::ensure!(
        shell.is_empty() || (shell.starts_with('/') && !shell.contains('\0')),
        "{}",
        t!("Enter an absolute shell path.")
    );
    anyhow::ensure!(
        directory.is_empty() || (directory.starts_with('/') && !directory.contains('\0')),
        "{}",
        t!("Enter an absolute container path.")
    );
    anyhow::ensure!(!user.contains('\0'), "{}", t!("Invalid container user."));
    let mut args = vec!["-it"];
    if !user.is_empty() {
        args.extend(["--user", user]);
    }
    if !directory.is_empty() {
        args.extend(["--workdir", directory]);
    }
    args.extend(["--", &target.container.id]);
    if shell.is_empty() {
        // Choose once inside the container with the requested user and workdir.
        // Starting Bash with exec preserves its exit status and avoids a second shell.
        args.extend([
            "/bin/sh",
            "-c",
            "if command -v bash >/dev/null 2>&1; then exec bash; fi; exec /bin/sh",
        ]);
    } else {
        args.push(shell);
    }
    let writer = target
        .terminal
        .read(cx)
        .session_writer()
        .ok_or_else(|| anyhow::anyhow!(t!("Docker requires an active SSH session.")))?;
    let reply = writer.exec_pty(target.command("exec", &args))?;
    let settings = crate::settings::Settings::load();
    cx.open_window_sync(window_options(target.title()), move |_, cx| {
        let terminal = cx.new(|_| {
            let mut terminal = Terminal::new(80, 24);
            terminal.set_palette(settings.terminal_scheme.palette());
            terminal
        });
        let weak = terminal.downgrade();
        cx.spawn(async move |cx| {
            let result = reply
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = cx.update(|cx| {
                if let Some(terminal) = weak.upgrade() {
                    match result {
                        Ok(session) => Terminal::attach(&terminal, session, cx),
                        Err(error) => terminal.update(cx, |terminal, cx| {
                            terminal.status = crate::terminal::TerminalStatus::Disconnected {
                                reason: Some(error.to_string()),
                            };
                            terminal.feed(format!("\r\n{error}\r\n").as_bytes());
                            cx.notify();
                        }),
                    }
                }
            });
        })
        .detach();
        cx.new(|cx| TerminalView::new(target.host, terminal, cx))
    })?;
    Ok(())
}

pub(crate) fn enter(target: Target, configure: bool, window: &mut Window, cx: &mut App) {
    if !configure {
        if let Err(error) = open_shell(target, "", "", "", cx) {
            window.push_notification(error.to_string(), cx);
        }
        return;
    }
    let user = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Container default")));
    let directory = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Container default")));
    let shell =
        cx.new(|cx| InputState::new(window, cx).placeholder(t!("Automatic: Bash, then sh")));
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let alert = crate::overlay::alert(alert);
        let fields = [
            (&user, t!("User")),
            (&directory, t!("Working directory")),
            (&shell, t!("Shell")),
        ];
        let inputs = [user.clone(), directory.clone(), shell.clone()];
        let target = target.clone();
        alert
            .title(t!("Enter container"))
            .description(v_flex().gap_2().children(fields.map(|(state, label)| {
                v_flex()
                    .gap_1()
                    .child(label)
                    .child(crate::dialog_input::field_input(
                        state,
                        cx,
                        Input::new(state).small(),
                    ))
            })))
            .button_props(
                DialogButtonProps::default()
                    .show_cancel(true)
                    .cancel_text(t!("Cancel"))
                    .ok_text(t!("Enter container"))
                    .on_ok(move |_, window, cx| {
                        let [user, directory, shell] = inputs
                            .each_ref()
                            .map(|input| input.read(cx).value().trim().to_owned());
                        match open_shell(target.clone(), &user, &directory, &shell, cx) {
                            Ok(()) => true,
                            Err(error) => {
                                window.push_notification(error.to_string(), cx);
                                false
                            }
                        }
                    }),
            )
    });
}

const MAX_LINES: usize = 4_000;
const MAX_LINE_BYTES: usize = 32 * 1024;
const MAX_BYTES: usize = 2 * 1024 * 1024;

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct LogStyle {
    foreground: Option<Color>,
    background: Option<Color>,
    bold: bool,
}

#[derive(Clone, Default)]
struct LogLine {
    text: String,
    ansi: Vec<(Range<usize>, LogStyle)>,
}

impl LogLine {
    fn buffered_bytes(&self) -> usize {
        self.text.capacity()
            + self.ansi.capacity() * std::mem::size_of::<(Range<usize>, LogStyle)>()
    }
}

#[derive(Default)]
struct LogAnsi {
    style: LogStyle,
    line: LogLine,
}

impl Handler for LogAnsi {
    fn input(&mut self, character: char) {
        let start = self.line.text.len();
        self.line.text.push(character);
        if self.style == LogStyle::default() {
            return;
        }
        let end = self.line.text.len();
        if let Some((range, style)) = self.line.ansi.last_mut()
            && range.end == start
            && *style == self.style
        {
            range.end = end;
        } else {
            self.line.ansi.push((start..end, self.style));
        }
    }

    fn put_tab(&mut self, count: u16) {
        for _ in 0..count {
            self.input('\t');
        }
    }

    fn terminal_attribute(&mut self, attr: Attr) {
        match attr {
            Attr::Reset => self.style = LogStyle::default(),
            Attr::Foreground(color) => {
                self.style.foreground =
                    (color != Color::Named(NamedColor::Foreground)).then_some(color);
            }
            Attr::Background(color) => {
                self.style.background =
                    (color != Color::Named(NamedColor::Background)).then_some(color);
            }
            Attr::Bold => self.style.bold = true,
            Attr::CancelBold | Attr::CancelBoldDim => self.style.bold = false,
            _ => {}
        }
    }
}

fn log_styles(
    line: &LogLine,
    palette: &Palette,
    keywords: &HighlightSet,
    matcher: Option<&regex::Regex>,
    search_color: Hsla,
) -> Vec<(Range<usize>, HighlightStyle)> {
    if line.ansi.is_empty() && keywords.is_empty() && matcher.is_none() {
        return Vec::new();
    }
    let keyword_colors = (!keywords.is_empty()).then(|| {
        keywords
            .rows_for_palette(std::slice::from_ref(&line.text), palette)
            .remove(0)
    });
    let mut ansi = line.ansi.iter().peekable();
    let mut hits = matcher
        .into_iter()
        .flat_map(|matcher| matcher.find_iter(&line.text))
        .peekable();
    let mut runs: Vec<(Range<usize>, HighlightStyle)> = Vec::new();
    for (index, (start, character)) in line.text.char_indices().enumerate() {
        while ansi.peek().is_some_and(|(range, _)| range.end <= start) {
            ansi.next();
        }
        while hits.peek().is_some_and(|hit| hit.end() <= start) {
            hits.next();
        }
        let style = ansi
            .peek()
            .filter(|(range, _)| range.contains(&start))
            .map_or_else(LogStyle::default, |(_, style)| *style);
        let resolve = |color| {
            to_hsla(match color {
                Color::Spec(color) => color,
                Color::Indexed(index) => palette.indexed_color(index as usize),
                Color::Named(color) => palette.indexed_color(color as usize),
            })
        };
        let highlight = HighlightStyle {
            color: style.foreground.map(resolve).or_else(|| {
                keyword_colors
                    .as_ref()
                    .and_then(|colors| colors[index])
                    .map(to_hsla)
            }),
            background_color: if hits.peek().is_some_and(|hit| hit.start() <= start) {
                Some(search_color)
            } else {
                style.background.map(resolve)
            },
            font_weight: style.bold.then_some(FontWeight::BOLD),
            ..Default::default()
        };
        let end = start + character.len_utf8();
        if highlight == HighlightStyle::default() {
            continue;
        }
        if let Some((range, previous)) = runs.last_mut()
            && range.end == start
            && *previous == highlight
        {
            range.end = end;
        } else {
            runs.push((start..end, highlight));
        }
    }
    runs
}

#[derive(Clone, Copy)]
struct LogResize {
    window: AnyWindowHandle,
    horizontal: bool,
    vertical: bool,
}

fn log_resize_edge(
    id: &'static str,
    horizontal: bool,
    vertical: bool,
    window: &Window,
    cx: &App,
) -> impl IntoElement {
    let drag = LogResize {
        window: window.window_handle(),
        horizontal,
        vertical,
    };
    let edge = if horizontal && vertical {
        crate::visual::resize_corner(cx)
    } else {
        div()
    };
    edge.id(id)
        .absolute()
        .right_0()
        .bottom_0()
        .when(horizontal && !vertical, |d| {
            d.w(px(6.)).h_full().cursor(CursorStyle::ResizeLeftRight)
        })
        .when(vertical && !horizontal, |d| {
            d.h(px(6.)).w_full().cursor(CursorStyle::ResizeUpDown)
        })
        .on_drag(drag, |_, _, _, cx| cx.new(|_| Empty))
}

enum Logs {
    Docker(Target, Option<(crate::docker_compose::Project, String)>),
    File(String),
    Journal(String, bool),
}
impl Logs {
    fn command(&self, tail: usize, follow: bool, range: usize) -> String {
        let count = tail.to_string();
        let since = ["", "1h", "24h"][range];
        match self {
            Self::Docker(target, compose) => {
                let mut args = vec!["--timestamps", "--tail", &count];
                if follow {
                    args.push("--follow")
                }
                if range != 0 {
                    args.extend(["--since", since])
                }
                if let Some((p, service)) = compose {
                    args.push("--no-color");
                    p.command("logs", Some(service), &args)
                } else {
                    args.extend(["--", &target.container.id]);
                    target.command("logs", &args)
                }
            }
            Self::File(path) => {
                let path = shell_quote(path);
                let flag = if follow { "-F" } else { "" };
                format!(
                    "test -f {path} && test -r {path} || {{ echo 'Cannot read regular file' >&2; exit 1; }}; exec tail {flag} -n {count} -- {path}"
                )
            }
            Self::Journal(unit, user) => {
                let scope = if *user { "--user" } else { "" };
                let flag = if follow { "-f" } else { "" };
                let since = ["", "--since=-1h", "--since=-24h"][range];
                format!(
                    "exec journalctl {scope} --no-pager {since} {flag} -n {count} -u {}",
                    shell_quote(unit)
                )
            }
        }
    }
}
pub(crate) fn sudo_command(command: &str) -> String {
    format!(
        "exec sudo -k -S -H -p {} -u root -- /bin/sh -c {}",
        shell_quote(wqshell_ssh::SUDO_PROMPT),
        shell_quote(&format!(
            "export PATH=/usr/sbin:/usr/bin:/sbin:/bin; exec 2>&1; {command}"
        ))
    )
}
pub(crate) fn remote_logs(
    terminal: Entity<Terminal>,
    name: String,
    user_service: Option<bool>,
    cx: &mut App,
) -> anyhow::Result<()> {
    let source = match user_service {
        Some(user) => Logs::Journal(name.clone(), user),
        None => Logs::File(name.clone()),
    };
    open_logs(terminal, source, name, cx)
}
struct LogView {
    terminal: Entity<Terminal>,
    generation: u64,
    source: Logs,
    title: String,
    range: usize,
    tail: usize,
    follow: bool,
    wrap: bool,
    filter: Entity<InputState>,
    _filter_subscription: Subscription,
    reading: Option<VecDeque<LogLine>>,
    lines: VecDeque<LogLine>,
    parser: Processor,
    ansi: LogAnsi,
    palette: Palette,
    highlights: HighlightSet,
    font_family: SharedString,
    font_size: u32,
    partial: Vec<u8>,
    bytes: usize,
    truncated: bool,
    status: Option<String>,
    task: Option<Task<()>>,
    scroll: ScrollHandle,
    unseen: usize,
}

pub(crate) fn logs(target: Target, cx: &mut App) -> anyhow::Result<()> {
    let title = target.title();
    open_logs(
        target.terminal.clone(),
        Logs::Docker(target, None),
        title,
        cx,
    )
}

pub(crate) fn compose_logs(
    project: crate::docker_compose::Project,
    service: String,
    cx: &mut App,
) -> anyhow::Result<()> {
    let title = format!(
        "{} · {} / {}",
        project.target.host.name, project.name, service
    );
    open_logs(
        project.target.terminal.clone(),
        Logs::Docker(project.target.clone(), Some((project, service))),
        title,
        cx,
    )
}

fn open_logs(
    terminal: Entity<Terminal>,
    source: Logs,
    title: String,
    cx: &mut App,
) -> anyhow::Result<()> {
    cx.open_window_sync(
        WindowOptions {
            is_resizable: true,
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1040.), px(640.)),
                cx,
            ))),
            ..window_options(format!("{title} · {}", t!("Logs")))
        },
        move |window, cx| {
            let view = cx.new(|cx| {
                let filter =
                    cx.new(|cx| InputState::new(window, cx).placeholder(t!("Filter logs")));
                let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                });
                let mut settings = Settings::load();
                settings.normalize_terminal_font(cx);
                let palette = terminal.read(cx).palette();
                let highlights =
                    HighlightSet::from_settings(&settings.highlights, settings.language);
                let follow = matches!(source, Logs::File(_));
                let mut view = LogView {
                    generation: terminal.read(cx).session_generation(),
                    terminal,
                    title,
                    range: 0,
                    source,
                    tail: 200,
                    follow,
                    wrap: true,
                    filter,
                    _filter_subscription: subscription,
                    reading: None,
                    lines: VecDeque::new(),
                    parser: Processor::new(),
                    ansi: LogAnsi::default(),
                    palette,
                    highlights,
                    font_family: settings.terminal_font.into(),
                    font_size: settings.terminal_font_size,
                    partial: Vec::new(),
                    bytes: 0,
                    truncated: false,
                    status: None,
                    task: None,
                    scroll: ScrollHandle::new(),
                    unseen: 0,
                };
                view.start(cx);
                view
            });
            cx.new(|cx| Root::new(view, window, cx))
        },
    )?;
    Ok(())
}

fn log_matcher(keyword: &str) -> Option<regex::Regex> {
    if keyword.is_empty() {
        return None;
    }
    regex::RegexBuilder::new(&regex::escape(keyword))
        .case_insensitive(true)
        .build()
        .ok()
}

impl LogView {
    fn latest(&mut self, cx: &mut Context<Self>) {
        self.reading = None;
        self.unseen = 0;
        self.scroll.scroll_to_bottom();
        cx.notify();
    }

    fn append(&mut self, chunk: &[u8]) {
        for segment in chunk.split_inclusive(|byte| *byte == b'\n') {
            let room = MAX_LINE_BYTES.saturating_sub(self.partial.len());
            self.partial
                .extend_from_slice(&segment[..segment.len().min(room)]);
            self.truncated |= segment.len() > room;
            if segment.ends_with(b"\n") {
                self.finish_line();
            }
        }
    }

    fn finish_line(&mut self) {
        self.parser.advance(&mut self.ansi, &self.partial);
        self.partial.clear();
        let line = std::mem::take(&mut self.ansi.line);
        self.bytes += line.buffered_bytes();
        self.lines.push_back(line);
        while self.bytes > MAX_BYTES || self.lines.len() > MAX_LINES {
            self.bytes -= self.lines.pop_front().unwrap().buffered_bytes();
            self.truncated = true;
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.read_logs(None, cx)
    }
    fn read_logs(&mut self, sudo: Option<String>, cx: &mut Context<Self>) {
        self.task = None;
        let term = self.terminal.read(cx);
        let Some(writer) = term
            .session_writer()
            .filter(|_| term.session_generation() == self.generation)
        else {
            self.follow = false;
            self.status = Some(t!("Disconnected").into_owned());
            cx.notify();
            return;
        };
        let command = self.source.command(self.tail, self.follow, self.range);
        let stream = if let Some(password) = sudo {
            writer.stream_sudo_stdout(
                sudo_command(&command),
                (!password.is_empty()).then_some(password),
            )
        } else {
            writer.stream(command)
        };
        let Ok(mut stream) = stream else {
            self.follow = false;
            self.status = Some(t!("Disconnected").into_owned());
            cx.notify();
            return;
        };
        self.reading = None;
        self.lines.clear();
        self.parser = Processor::new();
        self.ansi = LogAnsi::default();
        self.partial.clear();
        self.bytes = 0;
        self.truncated = false;
        self.status = None;
        self.unseen = 0;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.task = Some(cx.spawn(async move |view, cx| {
            while let Some(event) = stream.recv().await {
                cx.background_executor()
                    .timer(std::time::Duration::from_millis(32))
                    .await;
                let mut batch = vec![event];
                while batch.len() < 16 {
                    let Ok(event) = stream.try_recv() else { break };
                    batch.push(event);
                }
                if view
                    .update(cx, |this, cx| {
                        let at_bottom =
                            this.scroll.max_offset().y + this.scroll.offset().y <= px(4.);
                        // Keep the reader stable even when the live ring evicts its oldest lines.
                        if !at_bottom
                            && this.follow
                            && this.reading.is_none()
                            && !this.lines.is_empty()
                        {
                            this.reading = Some(this.lines.clone());
                        }
                        let mut new_lines = 0;
                        for event in batch {
                            match event {
                                Ok(bytes) => {
                                    new_lines +=
                                        bytes.iter().filter(|byte| **byte == b'\n').count();
                                    this.append(&bytes);
                                }
                                Err(error) => this.status = Some(error.to_string()),
                            }
                        }
                        if at_bottom && this.reading.is_none() {
                            this.scroll.scroll_to_bottom();
                            this.unseen = 0;
                        } else if this.follow {
                            this.unseen = this.unseen.saturating_add(new_lines);
                        }
                        cx.notify();
                    })
                    .is_err()
                {
                    return;
                }
            }
            let _ = view.update(cx, |this, cx| {
                if !this.partial.is_empty() {
                    if this.reading.is_some() {
                        this.unseen = this.unseen.saturating_add(1);
                    }
                    this.finish_line();
                }
                if this.follow {
                    this.status
                        .get_or_insert_with(|| t!("Log following ended.").into_owned());
                }
                this.follow = false;
                cx.notify();
            });
        }));
        cx.notify();
    }

    fn snapshot(&self, filtered: bool, cx: &App) -> String {
        let matcher = log_matcher(&self.filter.read(cx).value());
        if filtered {
            self.reading.as_ref().unwrap_or(&self.lines)
        } else {
            &self.lines
        }
        .iter()
        .map(|line| line.text.as_str())
        .filter(|line| {
            !filtered
                || matcher
                    .as_ref()
                    .is_none_or(|matcher| matcher.is_match(line))
        })
        .collect::<Vec<_>>()
        .join("\n")
    }

    fn save(&self, filtered: bool, cx: &mut Context<Self>) {
        let snapshot = self.snapshot(filtered, cx);
        let name = format!(
            "{}-{}.log",
            self.title.replace(['/', '\\', ':'], "_"),
            chrono::Local::now().format("%Y%m%d-%H%M%S")
        );
        let Some(directory) = dirs::download_dir().or_else(dirs::home_dir) else {
            return;
        };
        let receiver = cx.prompt_for_new_path(&directory, Some(&name));
        cx.spawn(async move |view, cx| {
            let Ok(Ok(Some(path))) = receiver.await else {
                return;
            };
            let result = cx
                .background_executor()
                .spawn(async move {
                    let parent = path
                        .parent()
                        .ok_or_else(|| anyhow::anyhow!("missing destination directory"))?;
                    let mut file = tempfile::NamedTempFile::new_in(parent)?;
                    file.write_all(snapshot.as_bytes())?;
                    file.write_all(b"\n")?;
                    file.persist_noclobber(path)?;
                    Ok::<_, anyhow::Error>(())
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.status = Some(
                    result.map_or_else(|error| error.to_string(), |_| t!("Log saved").into_owned()),
                );
                cx.notify();
            });
        })
        .detach();
    }
}

// Expand tabs only for painting. ANSI/search ranges use UTF-8 byte offsets.
fn log_display_text(text: &str, styles: &mut [(Range<usize>, HighlightStyle)]) -> String {
    if !text.contains('\t') {
        return text.to_owned();
    }
    let mut result = String::with_capacity(text.len());
    let mut extra = Vec::new();
    let mut col = 0;
    for (offset, ch) in text.char_indices() {
        if ch == '\t' {
            let spaces = 4 - col % 4;
            result.push_str(&"    "[..spaces]);
            col += spaces;
            extra.push((offset, result.len() - offset - 1));
        } else {
            result.push(ch);
            col += 1;
        }
    }
    let translate = |i| {
        let n = extra.partition_point(|&(pos, _)| pos < i);
        i + if n == 0 { 0 } else { extra[n - 1].1 }
    };
    for (range, _) in styles {
        *range = translate(range.start)..translate(range.end);
    }
    result
}

impl Render for LogView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::{
            button::ButtonVariants as _,
            menu::{DropdownMenu as _, PopupMenuItem},
        };

        let matcher = log_matcher(&self.filter.read(cx).value());
        let target = cx.entity().downgrade();
        let save = target.clone();
        let matches: Vec<_> = self
            .reading
            .as_ref()
            .unwrap_or(&self.lines)
            .iter()
            .filter(|line| {
                matcher
                    .as_ref()
                    .is_none_or(|matcher| matcher.is_match(&line.text))
            })
            .map(|line| {
                let mut styles = log_styles(
                    line,
                    &self.palette,
                    &self.highlights,
                    matcher.as_ref(),
                    cx.theme().warning.opacity(0.38),
                );
                let text = log_display_text(&line.text, &mut styles);
                div()
                    .flex_none()
                    .when(!self.wrap, |d| d.whitespace_nowrap())
                    .min_h(px(self.font_size as f32))
                    .child(StyledText::new(text).with_highlights(styles))
            })
            .collect();
        let follow_label = if self.follow {
            t!("Stop following")
        } else {
            t!("Follow logs")
        };
        v_flex()
            .size_full()
            .relative()
            .on_drag_move(|event: &DragMoveEvent<LogResize>, window, cx| {
                let drag = event.drag(cx);
                if drag.window != window.window_handle()
                    || window.is_fullscreen()
                    || window.is_maximized()
                {
                    return;
                }
                let mut next = window.viewport_size();
                if drag.horizontal {
                    next.width = (event.event.position.x + px(4.)).max(px(560.));
                }
                if drag.vertical {
                    next.height = (event.event.position.y + px(4.)).max(px(360.));
                }
                window.resize(next);
            })
            .min_h_0()
            .gap_2()
            .p_2()
            .bg(crate::visual::surface(cx))
            .child(
                h_flex()
                    .gap_2()
                    .flex_none()
                    .when(!matches!(self.source, Logs::File(_)), |bar| {
                        bar.child(
                            Button::new("logs-range")
                                .small()
                                .outline()
                                .label(
                                    [t!("All"), t!("1 hour"), t!("24 hours")][self.range].clone(),
                                )
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.range = (this.range + 1) % 3;
                                    this.start(cx)
                                })),
                        )
                    })
                    .when(
                        matches!(self.source, Logs::File(_) | Logs::Journal(_, false)),
                        |bar| {
                            bar.child(
                                Button::new("log-sudo")
                                    .small()
                                    .outline()
                                    .label("sudo")
                                    .on_click(cx.listener(|_, _, w, cx| {
                                        let weak = cx.weak_entity();
                                        sudo_prompt(w, cx, move |pass, cx| {
                                            let _ = weak
                                                .update(cx, |v, cx| v.read_logs(Some(pass), cx));
                                        })
                                    })),
                            )
                        },
                    )
                    .child(
                        Button::new("docker-log-tail")
                            .small()
                            .outline()
                            .label(t!("Last {count} lines", count = self.tail))
                            .dropdown_menu(move |menu, _, _| {
                                [200, 500, 1_000].into_iter().fold(menu, |menu, tail| {
                                    let target = target.clone();
                                    menu.item(
                                        PopupMenuItem::new(t!("Last {count} lines", count = tail))
                                            .on_click(move |_, _, cx| {
                                                let _ = target.update(cx, |this, cx| {
                                                    this.tail = tail;
                                                    this.start(cx);
                                                });
                                            }),
                                    )
                                })
                            }),
                    )
                    .child(
                        Button::new("docker-log-follow")
                            .small()
                            .outline()
                            .label(follow_label)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.follow = !this.follow;
                                if this.follow {
                                    this.start(cx);
                                } else {
                                    this.task = None;
                                    if !this.partial.is_empty() {
                                        this.finish_line();
                                    }
                                    cx.notify();
                                }
                            })),
                    )
                    .child(
                        crate::dialog_input::field_input(
                            &self.filter,
                            cx,
                            Input::new(&self.filter).small(),
                        )
                        .w(px(240.))
                        .min_w_0(),
                    )
                    .child(
                        Button::new("docker-log-wrap")
                            .small()
                            .auxiliary_tool()
                            .icon(IconName::TextWrap)
                            .tooltip(t!("Word wrap"))
                            .toggled(self.wrap)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.wrap = !this.wrap;
                                cx.notify();
                            })),
                    )
                    .child(
                        Button::new("docker-log-end")
                            .small()
                            .tool_action(IconName::ArrowDown, false)
                            .label(t!("Latest logs"))
                            .on_click(cx.listener(|this, _, _, cx| this.latest(cx))),
                    )
                    .child(
                        Button::new("docker-log-copy")
                            .small()
                            .auxiliary_tool()
                            .icon(IconName::Copy)
                            .tooltip(t!("Copy visible logs"))
                            .disabled(self.lines.is_empty())
                            .on_click(cx.listener(|this, _, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(
                                    this.snapshot(true, cx),
                                ));
                            })),
                    )
                    .child(
                        Button::new("docker-log-save")
                            .small()
                            .outline()
                            .label(t!("Save logs"))
                            .disabled(self.lines.is_empty())
                            .dropdown_menu(move |menu, _, _| {
                                [(false, t!("Loaded logs")), (true, t!("Filtered logs"))]
                                    .into_iter()
                                    .fold(menu, |menu, (filtered, label)| {
                                        let save = save.clone();
                                        menu.item(PopupMenuItem::new(label).on_click(
                                            move |_, _, cx| {
                                                let _ = save
                                                    .update(cx, |this, cx| this.save(filtered, cx));
                                            },
                                        ))
                                    })
                            }),
                    ),
            )
            .when(self.truncated, |view| {
                view.child(
                    div()
                        .text_xs()
                        .child(t!("Only the most recent buffered logs are shown.")),
                )
            })
            .when_some(self.status.clone(), |view, status| {
                view.child(div().text_sm().child(status))
            })
            .child(
                v_flex()
                    .flex_1()
                    .min_h_0()
                    .rounded_md()
                    .overflow_hidden()
                    .relative()
                    .bg(to_hsla(self.palette.background))
                    .text_color(to_hsla(self.palette.foreground))
                    .child({
                        let content = v_flex()
                            .p_3()
                            .font_family(self.font_family.clone())
                            .text_size(px(self.font_size as f32))
                            .children(matches);
                        if self.wrap {
                            crate::sftp::file_scroll_pane(
                                "docker-log-output",
                                &self.scroll,
                                content.w_full(),
                            )
                            .into_any_element()
                        } else {
                            use gpui_kit::component::scroll::{
                                ScrollableElement as _, ScrollbarAxis,
                            };
                            h_flex()
                                .id("docker-log-output")
                                .size_full()
                                .items_start()
                                .overflow_scroll()
                                .track_scroll(&self.scroll)
                                .child(content.min_w_full().flex_none())
                                .scrollbar(&self.scroll, ScrollbarAxis::Both)
                                .into_any_element()
                        }
                    })
                    .when(self.unseen > 0, |view| {
                        view.child(
                            div().absolute().bottom_3().right_4().child(
                                Button::new("logs-unseen")
                                    .small()
                                    .primary()
                                    .icon(IconName::ArrowDown)
                                    .label(t!("New log lines: {count}", count = self.unseen))
                                    .on_click(cx.listener(|this, _, _, cx| this.latest(cx))),
                            ),
                        )
                    }),
            )
            .when(!window.is_maximized() && !window.is_fullscreen(), |view| {
                view.child(log_resize_edge("log-right", true, false, window, cx))
                    .child(log_resize_edge("log-bottom", false, true, window, cx))
                    .child(log_resize_edge("log-corner", true, true, window, cx))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::{LogAnsi, log_matcher, log_styles};
    use alacritty_terminal::vte::ansi::Processor;
    use gpui_kit::{Hsla, rgb};

    use crate::{
        settings::HighlightRule,
        terminal::{highlight::HighlightSet, theme::to_hsla},
    };

    #[test]
    fn log_tabs_preserve_original_and_highlight_offsets() {
        let mut parser: Processor = Processor::new();
        let mut ansi = LogAnsi::default();
        parser.advance(&mut ansi, "\t例\tERROR".as_bytes());
        let mut styles = vec![(5..10, gpui_kit::HighlightStyle::default())];
        let text = super::log_display_text(&ansi.line.text, &mut styles);
        assert_eq!(ansi.line.text, "\t例\tERROR");
        assert_eq!(text, "    例   ERROR");
        assert_eq!(&text[styles[0].0.clone()], "ERROR");
    }

    #[test]
    fn log_styles_keep_ansi_priority_and_layer_search_over_unicode_keywords() {
        let mut parser: Processor = Processor::new();
        let mut ansi = LogAnsi::default();
        parser.advance(&mut ansi, b"\x1b[31mERR");
        parser.advance(&mut ansi, "OR\x1b[0m 中文 ERROR".as_bytes());
        let line = std::mem::take(&mut ansi.line);
        assert_eq!(line.text, "ERROR 中文 ERROR");

        let palette = crate::terminal::theme::TerminalScheme::default().palette();
        let mut rule = HighlightRule::new("ERROR|中文");
        rule.color = "#00ff00".into();
        let keywords = HighlightSet::new(&[rule]);
        let search = log_matcher("中文").unwrap();
        let search_color: Hsla = rgb(0x884400).into();
        let runs = log_styles(&line, &palette, &keywords, Some(&search), search_color);
        assert_eq!(runs.len(), 3);
        assert_eq!(runs[0].0, 0..5);
        assert_eq!(runs[0].1.color, Some(to_hsla(palette.ansi[1])));
        assert_eq!(&line.text[runs[1].0.clone()], "中文");
        assert_eq!(runs[1].1.background_color, Some(search_color));
        let keyword_color: Hsla = rgb(0x00ff00).into();
        assert_eq!(runs[1].1.color, Some(keyword_color));
        assert_eq!(runs[2].1.color, Some(keyword_color));
    }
}

pub(crate) fn sudo_prompt(w: &mut Window, cx: &mut App, run: impl Fn(String, &mut App) + 'static) {
    use gpui_kit::component::{
        button::ButtonVariants,
        dialog::{DialogAction, DialogClose, DialogFooter},
        input::InputContentType,
    };
    let input = cx.new(|cx| InputState::new(w, cx).placeholder(t!("Remote sudo password")));
    let focus = input.clone();
    let run = std::rc::Rc::new(run);
    w.open_dialog(cx, move |d, _, _| {
        let field = input.clone();
        let input = input.clone();
        let run = run.clone();
        crate::overlay::form(d)
            .title("sudo")
            .width(px(400.))
            .content(move |b, w, cx| {
                b.child(t!(
                    "This operation only. Leave blank for passwordless sudo."
                ))
                .child(crate::dialog_input::form_input(&field, w, cx, |i| {
                    i.id("once-password")
                        .content_type(InputContentType::Password)
                }))
            })
            .footer(
                DialogFooter::new()
                    .child(
                        DialogClose::new()
                            .child(Button::new("cancel").outline().label(t!("Cancel"))),
                    )
                    .child(
                        DialogAction::new()
                            .child(Button::new("continue").primary().label(t!("Continue"))),
                    ),
            )
            .button_props(DialogButtonProps::default().on_ok(move |_, w, cx| {
                let pass = input.read(cx).value().to_string();
                input.update(cx, |i, cx| i.set_value("", w, cx));
                run(pass, cx);
                true
            }))
    });
    crate::dialog_input::focus_name_on_open(&focus, None, w, cx);
}

#[cfg(test)]
mod live_log_tests {
    use super::Logs;
    #[test]
    fn journal_scope() {
        let s = Logs::Journal("web.service".into(), true).command(200, true, 1);
        assert!(s.contains("--user") && s.contains("--since=-1h") && s.contains("-f"));
    }
    #[cfg(unix)]
    #[test]
    fn file_log_quotes_and_limits_tail() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("my ' $HOME.log");
        std::fs::write(&path, "one\ntwo\nthree\n").unwrap();
        let cmd = Logs::File(path.display().to_string()).command(2, false, 0);
        let out = std::process::Command::new("sh")
            .args(["-c", &cmd])
            .output()
            .unwrap();
        assert_eq!(out.stdout, b"two\nthree\n");
    }
}
