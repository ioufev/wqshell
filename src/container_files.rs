use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::PathBuf;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::Deserialize;

use crate::{
    dialog_input::blur_input_on_outside_click,
    file_icons::{FileIconTheme, entry_icon},
    i18n::t,
    sftp::{file_list_header, file_scroll_pane, format_modified, format_owner_group, format_size},
    terminal::Terminal,
    visual,
    workspace::shell_quote,
};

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

#[derive(Clone)]
struct Entry {
    name: String,
    kind: String,
    size: Option<u64>,
    modified: Option<u64>,
    permissions: String,
    owner: String,
    group: String,
}

fn parse_entries(output: &str) -> anyhow::Result<Vec<Entry>> {
    let mut fields = output.split_terminator('\0');
    let mut entries = Vec::new();
    while let Some(kind) = fields.next() {
        let mut next = || {
            fields
                .next()
                .ok_or_else(|| anyhow::anyhow!("incomplete directory listing"))
        };
        entries.push(Entry {
            kind: kind.into(),
            name: next()?.into(),
            size: next()?.parse().ok(),
            modified: next()?
                .split('.')
                .next()
                .and_then(|seconds| seconds.parse().ok()),
            permissions: next()?.into(),
            owner: next()?.into(),
            group: next()?.into(),
        });
    }
    entries.sort_by(|left, right| {
        (left.kind != "d", &left.name).cmp(&(right.kind != "d", &right.name))
    });
    Ok(entries)
}

fn child_path(parent: &str, name: &str) -> String {
    format!("{}/{}", parent.trim_end_matches('/'), name)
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
    tree_scroll: ScrollHandle,
    directories: HashMap<String, Vec<String>>,
    expanded: HashSet<String>,
    selected_entry: Option<String>,
    icon_theme: FileIconTheme,
    busy: bool,
    error: Option<String>,
    _input_events: Subscription,
}

impl ContainerFiles {
    pub(crate) fn new(
        terminal: Entity<Terminal>,
        icon_theme: FileIconTheme,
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
            tree_scroll: ScrollHandle::new(),
            directories: HashMap::new(),
            expanded: HashSet::new(),
            selected_entry: None,
            icon_theme,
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

    pub(crate) fn set_icon_theme(&mut self, theme: FileIconTheme) {
        self.icon_theme = theme;
    }

    fn reset_tree(&mut self) {
        self.directories.clear();
        self.expanded.clear();
        self.selected_entry = None;
        self.tree_scroll.set_offset(point(px(0.), px(0.)));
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
            this.reset_tree();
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
            this.reset_tree();
            Ok(())
        });
    }

    fn list(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if !path.starts_with('/') || path.contains('\0') {
            self.error = Some(t!("Enter an absolute container path.").into_owned());
            cx.notify();
            return;
        }
        let path = path.trim_end_matches('/');
        self.load_directory(
            if path.is_empty() {
                "/".into()
            } else {
                path.to_owned()
            },
            true,
            window,
            cx,
        );
    }

    fn load_directory(
        &mut self,
        path: String,
        navigate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(container) = &self.selected else {
            return;
        };
        if self.busy || container.state != "running" {
            return;
        }
        let command = format!(
            "{} exec {} find -H {} -mindepth 1 -maxdepth 1 -printf '%y\\0%f\\0%s\\0%T@\\0%M\\0%u\\0%g\\0'",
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
                let entries = parse_entries(&output)?;
                let directories = entries
                    .iter()
                    .filter(|entry| entry.kind == "d")
                    .map(|entry| entry.name.clone())
                    .collect();
                this.directories.insert(path.clone(), directories);
                this.expanded.insert(path.clone());
                if navigate {
                    if this.path != path {
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        this.selected_entry = None;
                    }
                    this.entries = entries;
                    this.path = path;
                    this.input.update(cx, |input, cx| {
                        input.set_value(this.path.clone(), window, cx)
                    });
                }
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

impl ContainerFiles {
    fn tree_rows(
        &self,
        path: &str,
        depth: usize,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("/");
        let expanded = self.expanded.contains(path);
        let toggle = path.to_owned();
        let navigate = path.to_owned();
        let menu_path = path.to_owned();
        let view = cx.entity().downgrade();
        rows.push(
            h_flex()
                .id(SharedString::from(format!("container-tree-row-{path}")))
                .h(px(28.))
                .pl(px(4. + depth as f32 * 12.))
                .pr_1()
                .gap_1()
                .flex_none()
                .cursor_pointer()
                .when(path == self.path, |row| row.bg(visual::selected(cx)))
                .hover(|row| row.bg(visual::hover(cx)))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.standard_click() {
                        this.list(navigate.clone(), window, cx);
                    }
                }))
                .context_menu(move |menu, _, _| {
                    let open = view.clone();
                    let path = menu_path.clone();
                    menu.item(
                        PopupMenuItem::new(t!("Open")).on_click(move |_, window, cx| {
                            let _ = open.update(cx, |this, cx| this.list(path.clone(), window, cx));
                        }),
                    )
                    .item(copy_path_item(menu_path.clone()))
                })
                .child(
                    Button::new(SharedString::from(format!("container-tree-toggle-{path}")))
                        .small()
                        .ghost()
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if this.expanded.remove(&toggle) {
                                cx.notify();
                            } else {
                                this.load_directory(toggle.clone(), false, window, cx);
                            }
                        })),
                )
                .child(entry_icon(self.icon_theme, name, true, expanded, false, cx))
                .child(div().min_w_0().truncate().text_sm().child(name.to_owned()))
                .into_any_element(),
        );
        if expanded && let Some(children) = self.directories.get(path) {
            for name in children {
                self.tree_rows(&child_path(path, name), depth + 1, rows, cx);
            }
        }
    }

    fn file_row(&self, index: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let name = entry.name.clone();
        let path = child_path(&self.path, &name);
        let directory = entry.kind == "d";
        let file = entry.kind == "f";
        let link = entry.kind == "l";
        let busy = self.busy;
        let view = cx.entity().downgrade();
        let clicked = path.clone();
        let opened = name.clone();
        let menu_name = name.clone();
        let cell = |width, value: String| {
            div()
                .w(px(width))
                .flex_none()
                .truncate()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(value)
        };
        h_flex()
            .id(("container-entry", index))
            .w_full()
            .h(px(28.))
            .flex_none()
            .gap_2()
            .px_2()
            .items_center()
            .cursor_pointer()
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .when(self.selected_entry.as_ref() == Some(&path), |row| {
                row.bg(visual::selected(cx))
            })
            .hover(|row| row.bg(visual::hover(cx)))
            .child(entry_icon(
                self.icon_theme,
                &name,
                directory,
                false,
                link,
                cx,
            ))
            .child(div().flex_1().min_w_0().truncate().text_sm().child(name))
            .child(cell(
                72.,
                if directory {
                    String::new()
                } else {
                    entry.size.map(format_size).unwrap_or_else(|| "—".into())
                },
            ))
            .child(cell(
                56.,
                if link {
                    t!("Link")
                } else if directory {
                    t!("Folder")
                } else if file {
                    t!("File")
                } else {
                    t!("Other")
                }
                .into_owned(),
            ))
            .child(cell(
                132.,
                entry
                    .modified
                    .map(format_modified)
                    .unwrap_or_else(|| "—".into()),
            ))
            .child(cell(100., entry.permissions.clone()))
            .child(cell(
                120.,
                format_owner_group(Some(&entry.owner), Some(&entry.group)),
            ))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.selected_entry = Some(clicked.clone());
                if event.click_count() == 2 {
                    if directory {
                        this.list(clicked.clone(), window, cx);
                    } else if file {
                        this.read_file(opened.clone(), false, window, cx);
                    }
                }
                cx.notify();
            }))
            .context_menu(move |menu, _, _| {
                let mut menu = menu;
                if directory || file {
                    let target = view.clone();
                    let open_path = path.clone();
                    let name = menu_name.clone();
                    menu = menu.item(
                        PopupMenuItem::new(if directory { t!("Open") } else { t!("Preview") })
                            .disabled(busy)
                            .on_click(move |_, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    if directory {
                                        this.list(open_path.clone(), window, cx);
                                    } else {
                                        this.read_file(name.clone(), false, window, cx);
                                    }
                                });
                            }),
                    );
                }
                menu = menu.item(copy_path_item(path.clone()));
                if file {
                    let target = view.clone();
                    let name = menu_name.clone();
                    menu = menu.item(PopupMenuItem::new(t!("Download")).disabled(busy).on_click(
                        move |_, window, cx| {
                            let _ = target.update(cx, |this, cx| {
                                this.read_file(name.clone(), true, window, cx)
                            });
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }
}

fn copy_path_item(path: String) -> PopupMenuItem {
    PopupMenuItem::new(t!("Copy path"))
        .icon(Icon::new(IconName::Copy))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())))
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
        let mut toolbar = h_flex()
            .h(px(36.))
            .px_2()
            .flex_none()
            .gap_2()
            .bg(visual::chrome(cx))
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .child(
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
                                    this.reset_tree();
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
                    .h(px(44.))
                    .flex_none()
                    .gap_1()
                    .px_2()
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::subtle_divider(cx))
                    .child(
                        blur_input_on_outside_click(
                            &self.input,
                            cx,
                            Input::new(&self.input)
                                .id("container-path-input")
                                .w_full()
                                .h(px(32.))
                                .text_sm(),
                        )
                        .flex_1()
                        .min_w_0(),
                    )
                    .child(
                        Button::new("container-parent")
                            .small()
                            .ghost()
                            .icon(IconName::ArrowUp)
                            .tooltip(t!("Parent directory"))
                            .disabled(self.busy || self.path == "/")
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.list(parent.clone(), window, cx)
                            })),
                    )
                    .child(
                        Button::new("container-refresh-directory")
                            .small()
                            .ghost()
                            .icon(IconName::RefreshCw)
                            .tooltip(t!("Refresh"))
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.list(this.path.clone(), window, cx);
                            })),
                    ),
            );
            let mut tree = Vec::new();
            self.tree_rows("/", 0, &mut tree, cx);
            let rows = self
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| self.file_row(index, entry, cx))
                .collect::<Vec<_>>();
            view = view.child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .id("container-tree-pane")
                            .test_support()
                            .w(px(220.))
                            .h_full()
                            .min_h_0()
                            .flex_none()
                            .bg(visual::sidebar(cx))
                            .border_r_1()
                            .border_color(visual::divider(cx))
                            .child(file_scroll_pane(
                                "container-tree",
                                &self.tree_scroll,
                                v_flex().children(tree),
                            )),
                    )
                    .child(
                        v_flex()
                            .id("container-files-table")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .min_h_0()
                            .h_full()
                            .overflow_x_scroll()
                            .child(
                                v_flex()
                                    .w_full()
                                    .min_w(px(610.))
                                    .h_full()
                                    .min_h_0()
                                    .child(file_list_header("container-files-header", cx))
                                    .child(file_scroll_pane(
                                        "container-file-list",
                                        &self.scroll,
                                        v_flex().children(rows),
                                    )),
                            ),
                    ),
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

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, TestAppContext, px, size};

    use super::{Container, ContainerFiles, Entry, FileIconTheme, Terminal, parse_entries};

    fn listing() -> Vec<Entry> {
        parse_entries(concat!(
            "f\x00nginx.conf\x00",
            "8192\x00",
            "1733000000.125\x00",
            "-rw-r--r--\x00deploy\x00staff\x00",
            "d\x00conf.d\x00",
            "4096\x00",
            "1733000001.000\x00",
            "drwxr-xr-x\x00root\x00root\x00",
        ))
        .unwrap()
    }

    #[test]
    fn parses_docker_find_metadata_and_sorts_folders_first() {
        let entries = listing();
        assert_eq!(entries[0].name, "conf.d");
        let file = &entries[1];
        assert_eq!(file.name, "nginx.conf");
        assert_eq!(file.size, Some(8192));
        assert_eq!(file.modified, Some(1733000000));
        assert_eq!(file.permissions, "-rw-r--r--");
        assert_eq!(file.owner, "deploy");
        assert_eq!(file.group, "staff");
        assert!(parse_entries("f\x00partial\x00").is_err());
    }

    #[gpui_kit::test]
    fn container_browser_shows_tree_path_and_shared_table(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(1100.), px(600.)), |window, cx| {
            let terminal = cx.new(|_| Terminal::new(80, 24));
            let browser = cx.new(|cx| {
                let mut browser = ContainerFiles::new(terminal, FileIconTheme::Color, window, cx);
                browser.error = None;
                browser.selected = Some(Container {
                    id: "example".into(),
                    names: "nginx".into(),
                    image: "nginx".into(),
                    status: "Up".into(),
                    state: "running".into(),
                });
                browser.entries = listing();
                browser.expanded.insert("/".into());
                browser
                    .directories
                    .insert("/".into(), vec!["conf.d".into()]);
                browser
            });
            gpui_kit::component::Root::new(browser, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let tree = window.find("container-tree-pane").bounds();
            let header = window.find("container-files-header").bounds();
            assert!(tree.right() <= header.left());
            assert_eq!(header.size.height, px(32.));
            assert!(window.try_find("container-path-input").is_some());
        })
        .unwrap();
    }
}
