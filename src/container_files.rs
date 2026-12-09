use std::io::Write as _;
use std::path::PathBuf;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    menu::{DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::Deserialize;

use crate::{i18n::t, terminal::Terminal, workspace::shell_quote};

const LIST_LIMIT: usize = 256 * 1024;
const FILE_LIMIT: usize = 1024 * 1024;
const ROOTLESS: &str = "env -u DOCKER_CONTEXT docker --host \"unix://${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/docker.sock\"";

#[derive(Clone, Copy)]
enum Engine {
    Current,
    RootlessSocket,
}

impl Engine {
    fn command(self) -> &'static str {
        match self {
            Self::Current => "docker",
            Self::RootlessSocket => ROOTLESS,
        }
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Container {
    #[serde(rename = "ID")]
    id: String,
    names: String,
    image: String,
    status: String,
    state: String,
}

struct Entry {
    name: String,
    kind: String,
}

pub(crate) struct ContainerFiles {
    terminal: Entity<Terminal>,
    engines: Vec<(Engine, bool)>,
    engine: usize,
    containers: Vec<Container>,
    selected: Option<Container>,
    path: String,
    input: Entity<InputState>,
    entries: Vec<Entry>,
    scroll: ScrollHandle,
    busy: bool,
    error: Option<String>,
    _input_events: Subscription,
}

impl ContainerFiles {
    pub(crate) fn new(
        terminal: Entity<Terminal>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value("/"));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.list(input.read(cx).value().to_string(), window, cx);
            }
        });
        let mut view = Self {
            terminal,
            engines: Vec::new(),
            engine: 0,
            containers: Vec::new(),
            selected: None,
            path: "/".into(),
            input,
            entries: Vec::new(),
            scroll: ScrollHandle::new(),
            busy: false,
            error: None,
            _input_events: events,
        };
        view.discover(window, cx);
        view
    }

    pub(crate) fn replace_terminal(&mut self, terminal: Entity<Terminal>) {
        self.terminal = terminal;
    }

    fn run(
        &mut self,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) -> anyhow::Result<()>
        + 'static,
    ) {
        if self.busy {
            return;
        }
        let Some(reply) = self.terminal.read(cx).exec(command) else {
            self.error = Some(t!("Docker requires an active SSH session.").into_owned());
            cx.notify();
            return;
        };
        self.error = None;
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = reply.await.ok().and_then(Result::ok);
            let _ = view.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.error = match result {
                    Some(output) => apply(this, output, window, cx).err().map(|error| error.to_string()),
                    None => Some(t!("Docker request failed. Check the SSH user's Docker permissions and the container's utilities.").into_owned()),
                };
                cx.notify();
            });
        }).detach();
    }

    fn discover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let command = format!(
            "printf 'current '; docker info --format '{{{{.ID}}}} {{{{json .SecurityOptions}}}}' 2>/dev/null || printf '\\n'; printf 'rootless '; {ROOTLESS} info --format '{{{{.ID}}}} {{{{json .SecurityOptions}}}}' 2>/dev/null || printf '\\n'"
        );
        self.run(command, window, cx, |this, output, window, cx| {
            let mut engines = Vec::new();
            let mut ids = Vec::new();
            for line in output.lines() {
                let mut parts = line.splitn(3, ' ');
                let Some(label) = parts.next() else { continue };
                let Some(id) = parts.next().filter(|id| !id.is_empty()) else {
                    continue;
                };
                let rootless = parts
                    .next()
                    .is_some_and(|options| options.contains("name=rootless"));
                let engine = match label {
                    "current" => Engine::Current,
                    "rootless" if rootless => Engine::RootlessSocket,
                    _ => continue,
                };
                if !ids.contains(&id) {
                    ids.push(id);
                    engines.push((engine, rootless));
                }
            }
            anyhow::ensure!(
                !engines.is_empty(),
                "{}",
                t!("No Docker instance is accessible to the SSH login user.")
            );
            this.engines = engines;
            this.engine = 0;
            this.containers.clear();
            this.selected = None;
            this.entries.clear();
            this.load_containers(0, window, cx);
            Ok(())
        });
    }

    fn load_containers(&mut self, engine: usize, window: &mut Window, cx: &mut Context<Self>) {
        let command = format!(
            "{} ps -a --no-trunc --format '{{{{json .}}}}'",
            self.engines[engine].0.command()
        );
        self.run(command, window, cx, move |this, output, _, _| {
            this.containers = output
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            this.engine = engine;
            this.selected = None;
            this.entries.clear();
            Ok(())
        });
    }

    fn list(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(container) = &self.selected else {
            return;
        };
        if self.busy || container.state != "running" {
            return;
        }
        if !path.starts_with('/') || path.contains('\0') {
            self.error = Some(t!("Enter an absolute container path.").into_owned());
            cx.notify();
            return;
        }
        let command = format!(
            "{} exec {} find -H {} -mindepth 1 -maxdepth 1 -printf '%y\\0%f\\0'",
            self.engines[self.engine].0.command(),
            shell_quote(&container.id),
            shell_quote(&path)
        );
        let command = format!("{command} | head -c {}", LIST_LIMIT + 1);
        self.run(
            format!("bash -o pipefail -c {}", shell_quote(&command)),
            window,
            cx,
            move |this, output, window, cx| {
                anyhow::ensure!(
                    output.len() <= LIST_LIMIT,
                    "{}",
                    t!("This container directory has too many entries to display.")
                );
                let mut fields = output.split_terminator('\0');
                let mut entries = Vec::new();
                while let Some(kind) = fields.next() {
                    let name = fields
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("incomplete directory listing"))?;
                    entries.push(Entry {
                        name: name.into(),
                        kind: kind.into(),
                    });
                }
                entries.sort_by(|left, right| {
                    (left.kind != "d", &left.name).cmp(&(right.kind != "d", &right.name))
                });
                this.entries = entries;
                this.scroll.set_offset(point(px(0.), px(0.)));
                this.path = path;
                this.input.update(cx, |input, cx| {
                    input.set_value(this.path.clone(), window, cx)
                });
                Ok(())
            },
        );
    }

    fn read_file(
        &mut self,
        name: String,
        download: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(container) = &self.selected else {
            return;
        };
        let path = format!("{}/{}", self.path.trim_end_matches('/'), name);
        let command = format!(
            "{} exec {} head -c {} -- {} | base64",
            self.engines[self.engine].0.command(),
            shell_quote(&container.id),
            FILE_LIMIT + 1,
            shell_quote(&path)
        );
        self.run(
            format!("bash -o pipefail -c {}", shell_quote(&command)),
            window,
            cx,
            move |_, output, window, cx| {
                let encoded: String = output
                    .chars()
                    .filter(|ch| !ch.is_ascii_whitespace())
                    .collect();
                let bytes = STANDARD.decode(encoded)?;
                anyhow::ensure!(
                    bytes.len() <= FILE_LIMIT,
                    "{}",
                    t!("This file exceeds the 1 MiB container file limit.")
                );
                if download {
                    let directory = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
                    let receiver = cx.prompt_for_new_path(&directory, Some(&name));
                    cx.spawn_in(window, async move |_, cx| {
                        let Ok(Ok(Some(destination))) = receiver.await else {
                            return;
                        };
                        let result = (|| -> anyhow::Result<()> {
                            let parent = destination
                                .parent()
                                .ok_or_else(|| anyhow::anyhow!("missing destination directory"))?;
                            let mut file = tempfile::NamedTempFile::new_in(parent)?;
                            file.write_all(&bytes)?;
                            file.persist_noclobber(destination)?;
                            Ok(())
                        })();
                        let _ = cx.update(|window, cx| {
                            window.push_notification(
                                result.map_or_else(
                                    |error| error.to_string(),
                                    |_| t!("Download complete").into_owned(),
                                ),
                                cx,
                            );
                        });
                    })
                    .detach();
                } else {
                    let text = String::from_utf8(bytes)
                        .map_err(|_| anyhow::anyhow!(t!("This file is not UTF-8 text.")))?;
                    anyhow::ensure!(
                        !text.contains('\0'),
                        "{}",
                        t!("This file is not UTF-8 text.")
                    );
                    crate::remote_editor::register_syntax();
                    let language = crate::remote_editor::language_for_name(&path);
                    let state = cx.new(|cx| {
                        EditorState::new(window, cx)
                            .language(language)
                            .line_number(true)
                            .default_value(text)
                    });
                    window.open_dialog(cx, move |dialog, _, _| {
                        let state = state.clone();
                        dialog
                            .title(path.clone())
                            .width(px(720.))
                            .content(move |body, _, cx| {
                                body.child(
                                    Editor::new(&state)
                                        .readonly(true)
                                        .h(px(360.))
                                        .font(font(cx.theme().mono_font_family.clone())),
                                )
                            })
                    });
                }
                Ok(())
            },
        );
    }
}

impl Render for ContainerFiles {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        let engines = self.engines.clone();
        let containers = self.containers.clone();
        let parent = self
            .path
            .trim_end_matches('/')
            .rsplit_once('/')
            .map_or(
                "/",
                |(parent, _)| if parent.is_empty() { "/" } else { parent },
            )
            .to_owned();
        let selected = self.selected.as_ref();
        let running = selected.is_some_and(|container| container.state == "running");
        let container_label = selected
            .map(|item| item.names.clone())
            .unwrap_or_else(|| t!("Choose a container").into_owned());
        let mut toolbar = h_flex().gap_2().child(
            Button::new("discover-docker")
                .small()
                .outline()
                .icon(IconName::RefreshCw)
                .label(t!("Refresh"))
                .disabled(self.busy)
                .on_click(cx.listener(|this, _, window, cx| this.discover(window, cx))),
        );
        if let Some((_, rootless)) = self.engines.get(self.engine) {
            let label = engine_label(*rootless);
            if engines.len() > 1 {
                let target = entity.clone();
                toolbar = toolbar.child(
                    Button::new("container-engine")
                        .small()
                        .outline()
                        .label(label)
                        .disabled(self.busy)
                        .dropdown_menu(move |menu, _, _| {
                            engines
                                .iter()
                                .enumerate()
                                .fold(menu, |menu, (index, (_, rootless))| {
                                    let target = target.clone();
                                    menu.item(PopupMenuItem::new(engine_label(*rootless)).on_click(
                                        move |_, window, cx| {
                                            let _ = target.update(cx, |this, cx| {
                                                this.load_containers(index, window, cx)
                                            });
                                        },
                                    ))
                                })
                        }),
                );
            } else {
                toolbar = toolbar.child(div().text_sm().child(label));
            }
        }
        toolbar = toolbar.child(
            Button::new("container-picker")
                .small()
                .outline()
                .label(container_label)
                .disabled(self.busy || containers.is_empty())
                .dropdown_menu(move |menu, _, _| {
                    containers.iter().fold(menu, |menu, item| {
                        let target = entity.clone();
                        let item = item.clone();
                        menu.item(
                            PopupMenuItem::new(format!(
                                "{} · {} · {}",
                                item.names, item.image, item.status
                            ))
                            .on_click(move |_, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    this.selected = Some(item.clone());
                                    this.entries.clear();
                                    this.error = None;
                                    this.path = "/".into();
                                    this.input
                                        .update(cx, |input, cx| input.set_value("/", window, cx));
                                    if item.state == "running" {
                                        this.list("/".into(), window, cx);
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                    })
                }),
        );

        let mut view = v_flex()
            .id("container-files-view")
            .test_support()
            .size_full()
            .min_h_0()
            .gap_2()
            .p_2()
            .child(toolbar);
        if self.busy {
            view = view.child(div().text_sm().child(t!("Loading container files")));
        }
        if let Some(error) = &self.error {
            view = view.child(div().text_sm().child(error.clone()));
        } else if selected.is_some() && !running {
            view = view.child(
                div()
                    .text_sm()
                    .child(t!("Directory browsing requires a running container.")),
            );
        } else if !self.busy && !self.engines.is_empty() && self.containers.is_empty() {
            view = view.child(div().text_sm().child(t!("No containers found.")));
        }
        if running {
            view = view.child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("container-parent")
                            .small()
                            .outline()
                            .icon(IconName::ArrowUp)
                            .label(t!("Parent directory"))
                            .disabled(self.busy || self.path == "/")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.list(parent.clone(), window, cx)
                            })),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(Input::new(&self.input).small()),
                    ),
            );
            view = view.child(
                v_flex()
                    .id("container-file-list")
                    .track_scroll(&self.scroll)
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .children(self.entries.iter().enumerate().map(|(index, item)| {
                        let name = item.name.clone();
                        let path = format!("{}/{}", self.path.trim_end_matches('/'), name);
                        let file = item.kind == "f";
                        let directory = item.kind == "d";
                        let opened = name.clone();
                        h_flex()
                            .gap_2()
                            .border_b_1()
                            .border_color(cx.theme().border)
                            .child(
                                div()
                                    .id(("container-entry", index))
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .py_1()
                                    .text_sm()
                                    .truncate()
                                    .when(directory || file, |row| {
                                        row.cursor_pointer().on_click(cx.listener(
                                            move |this, event: &ClickEvent, window, cx| {
                                                if event.click_count() != 2 {
                                                    return;
                                                }
                                                if directory {
                                                    this.list(path.clone(), window, cx);
                                                } else {
                                                    this.read_file(
                                                        opened.clone(),
                                                        false,
                                                        window,
                                                        cx,
                                                    );
                                                }
                                            },
                                        ))
                                    })
                                    .child(if directory {
                                        format!("{name}/")
                                    } else {
                                        name.clone()
                                    }),
                            )
                            .when(file, |row| {
                                row.child(
                                    Button::new(("download-container-file", index))
                                        .small()
                                        .ghost()
                                        .icon(IconName::Download)
                                        .label(t!("Download"))
                                        .disabled(self.busy)
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.read_file(name.clone(), true, window, cx);
                                        })),
                                )
                            })
                    })),
            );
        }
        view
    }
}

fn engine_label(rootless: bool) -> std::borrow::Cow<'static, str> {
    if rootless {
        t!("Rootless Docker")
    } else {
        t!("Docker context")
    }
}
