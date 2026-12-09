use std::collections::VecDeque;
use std::io::Write as _;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Root, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogButtonProps,
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::Host;

use crate::{
    docker::{Container, Engine},
    i18n::t,
    terminal::{Terminal, TerminalView},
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
        shell.starts_with('/') && !shell.contains('\0'),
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
    args.extend(["--", &target.container.id, shell]);
    let writer = target
        .terminal
        .read(cx)
        .session_writer()
        .ok_or_else(|| anyhow::anyhow!(t!("Docker requires an active SSH session.")))?;
    let reply = writer.exec_pty(target.command("exec", &args))?;
    let settings = crate::settings::Settings::load();
    cx.open_window(window_options(target.title()), move |_, cx| {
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
        if let Err(error) = open_shell(target, "", "", "/bin/sh", cx) {
            window.push_notification(error.to_string(), cx);
        }
        return;
    }
    let user = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Container default")));
    let directory = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Container default")));
    let shell = cx.new(|cx| InputState::new(window, cx).default_value("/bin/sh"));
    window.open_alert_dialog(cx, move |alert, _, _| {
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
                    .child(Input::new(state).small())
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

struct LogView {
    target: Target,
    compose: Option<(crate::docker_compose::Project, String)>,
    tail: usize,
    follow: bool,
    filter: Entity<InputState>,
    _filter_subscription: Subscription,
    lines: VecDeque<String>,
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
    open_logs(target, None, title, cx)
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
    open_logs(project.target.clone(), Some((project, service)), title, cx)
}

fn open_logs(
    target: Target,
    compose: Option<(crate::docker_compose::Project, String)>,
    title: String,
    cx: &mut App,
) -> anyhow::Result<()> {
    cx.open_window(
        window_options(format!("{title} · {}", t!("Logs"))),
        move |window, cx| {
            let view = cx.new(|cx| {
                let filter =
                    cx.new(|cx| InputState::new(window, cx).placeholder(t!("Filter logs")));
                let subscription = cx.subscribe(&filter, |_, _, event: &InputEvent, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.notify();
                    }
                });
                let mut view = LogView {
                    target,
                    compose,
                    tail: 200,
                    follow: false,
                    filter,
                    _filter_subscription: subscription,
                    lines: VecDeque::new(),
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
        let line = String::from_utf8_lossy(&self.partial)
            .trim_end_matches(['\r', '\n'])
            .to_owned();
        self.partial.clear();
        self.bytes += line.len();
        self.lines.push_back(line);
        while self.bytes > MAX_BYTES || self.lines.len() > MAX_LINES {
            self.bytes -= self.lines.pop_front().unwrap().len();
            self.truncated = true;
        }
    }

    fn start(&mut self, cx: &mut Context<Self>) {
        self.task = None;
        let Some(writer) = self.target.terminal.read(cx).session_writer() else {
            self.follow = false;
            self.status = Some(t!("Docker requires an active SSH session.").into_owned());
            cx.notify();
            return;
        };
        let tail = self.tail.to_string();
        let mut args = vec!["--timestamps", "--tail", &tail];
        if self.follow {
            args.push("--follow");
        }
        let command = if let Some((project, service)) = &self.compose {
            args.push("--no-color");
            project.command("logs", Some(service), &args)
        } else {
            args.extend(["--", &self.target.container.id]);
            self.target.command("logs", &args)
        };
        let Ok(mut stream) = writer.stream(command) else {
            self.follow = false;
            self.status = Some(t!("Docker requires an active SSH session.").into_owned());
            cx.notify();
            return;
        };
        self.lines.clear();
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
                        if at_bottom {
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

    fn save(&self, filtered: bool, cx: &mut Context<Self>) {
        let matcher = log_matcher(&self.filter.read(cx).value());
        let snapshot = self
            .lines
            .iter()
            .filter(|line| {
                !filtered
                    || matcher
                        .as_ref()
                        .is_none_or(|matcher| matcher.is_match(line))
            })
            .cloned()
            .collect::<Vec<_>>()
            .join("\n");
        let name = format!(
            "{}-{}.log",
            self.compose
                .as_ref()
                .map_or_else(
                    || self.target.container.names.clone(),
                    |(project, service)| format!("{}-{service}", project.name),
                )
                .replace(['/', '\\', ':'], "_"),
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

impl Render for LogView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        use gpui_kit::component::menu::{DropdownMenu as _, PopupMenuItem};

        let matcher = log_matcher(&self.filter.read(cx).value());
        let target = cx.entity().downgrade();
        let save = target.clone();
        let matches: Vec<_> = self
            .lines
            .iter()
            .filter(|line| {
                matcher
                    .as_ref()
                    .is_none_or(|matcher| matcher.is_match(line))
            })
            .map(|line| {
                let highlights = matcher
                    .iter()
                    .flat_map(|matcher| matcher.find_iter(line))
                    .map(|matched| {
                        (
                            matched.range(),
                            HighlightStyle {
                                background_color: Some(cx.theme().warning.opacity(0.24)),
                                ..Default::default()
                            },
                        )
                    });
                div()
                    .text_xs()
                    .child(StyledText::new(line.clone()).with_highlights(highlights))
            })
            .collect();
        let follow_label = if self.follow {
            t!("Stop following")
        } else {
            t!("Follow logs")
        };
        v_flex()
            .size_full()
            .min_h_0()
            .gap_2()
            .p_2()
            .bg(crate::visual::surface(cx))
            .child(
                h_flex()
                    .gap_2()
                    .flex_none()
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
                        crate::dialog_input::blur_input_on_outside_click(
                            &self.filter,
                            cx,
                            Input::new(&self.filter).small(),
                        )
                        .w(px(240.))
                        .min_w_0(),
                    )
                    .child(
                        Button::new("docker-log-end")
                            .small()
                            .ghost()
                            .icon(IconName::ArrowDown)
                            .label(t!("Latest logs"))
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.scroll.scroll_to_bottom();
                                this.unseen = 0;
                                cx.notify();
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
            .when(self.unseen > 0, |view| {
                view.child(
                    div()
                        .text_xs()
                        .child(t!("New log lines: {count}", count = self.unseen)),
                )
            })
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
            .child(crate::sftp::file_scroll_pane(
                "docker-log-output",
                &self.scroll,
                v_flex()
                    .w_full()
                    .font_family(cx.theme().mono_font_family.clone())
                    .children(matches),
            ))
    }
}
