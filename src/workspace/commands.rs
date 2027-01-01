use super::*;
use gpui_kit::component::input::{Textarea, TextareaState};
use wqshell_hosts::sync::{Favorite, Favorites};

#[derive(Clone)]
struct DragFavorite(String);
#[derive(Clone)]
struct Row {
    id: Option<String>,
    item: Favorite,
}

fn ordered(items: &Favorites, host: &str) -> Vec<Row> {
    let mut rows: Vec<_> = items
        .iter()
        .filter(|(_, v)| v.host_id.as_deref().is_none_or(|h| h == host))
        .map(|(id, v)| Row {
            id: Some(id.clone()),
            item: v.clone(),
        })
        .collect();
    rows.sort_by_key(|r| (r.item.host_id.is_none(), r.item.sort_order));
    rows
}
fn reordered(items: &Favorites, host: &str, from: &str, to: &str) -> Option<Favorites> {
    let mut rows = ordered(items, host);
    let a = rows.iter().position(|r| r.id.as_deref() == Some(from))?;
    let b = rows.iter().position(|r| r.id.as_deref() == Some(to))?;
    if a == b || rows[a].item.host_id != rows[b].item.host_id {
        return None;
    }
    let moved = rows.remove(a);
    let group = moved.item.host_id.clone();
    rows.insert(b, moved);
    let mut next = items.clone();
    for (i, r) in rows
        .into_iter()
        .filter(|v| v.item.host_id == group)
        .enumerate()
    {
        next.get_mut(&r.id?)?.sort_order = i as i64;
    }
    Some(next)
}
impl Workspace {
    fn commit_commands(
        &mut self,
        next: Favorites,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.store.save_favorites(&self.favorites, &next).is_err() {
            if let Ok(f) = self.store.favorites() {
                self.favorites = f;
            }
            window.push_notification(
                t!("Could not save favorites. Check the list and retry."),
                cx,
            );
            cx.notify();
            return false;
        }
        self.favorites = next;
        cx.notify();
        true
    }
    pub(super) fn favorite_terminal_command(
        &mut self,
        command: String,
        host: &str,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if command.trim().is_empty()
            || ordered(&self.favorites, host)
                .iter()
                .any(|r| r.item.command == command)
        {
            return;
        }
        self.toggle_command(
            &Row {
                id: None,
                item: Favorite {
                    name: String::new(),
                    command,
                    host_id: None,
                    sort_order: 0,
                },
            },
            host,
            w,
            cx,
        )
    }
    fn toggle_command(
        &mut self,
        row: &Row,
        host: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.favorites.clone();
        if let Some(id) = &row.id {
            next.remove(id);
        } else {
            if crate::command_store::sensitive(&row.item.command) {
                self.edit_command(row.clone(), host.to_string(), window, cx);
                return;
            }
            let mut item = row.item.clone();
            item.sort_order = next
                .values()
                .map(|i| i.sort_order)
                .max()
                .unwrap_or(0)
                .saturating_add(1);
            next.insert(uuid::Uuid::new_v4().to_string(), item);
        }
        self.commit_commands(next, window, cx);
    }

    fn edit_command(&self, row: Row, host: String, window: &mut Window, cx: &mut Context<Self>) {
        let name = cx.new(|cx| InputState::new(window, cx).default_value(row.item.name.clone()));
        let body = cx.new(|cx| {
            TextareaState::new(window, cx)
                .rows(4)
                .default_value(row.item.command.clone())
        });
        let local = Rc::new(Cell::new(row.item.host_id.is_some()));
        let owner = cx.weak_entity();
        let sub = Rc::new(cx.subscribe(&body, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.refresh_windows()
            }
        }));
        window.open_dialog(cx,move |dialog,_,_|{
            let dialog = crate::overlay::form(dialog);
            let title=if row.id.is_some(){t!("Edit favorite")}else{t!("New favorite")};
            let name=name.clone();
            let body=body.clone();
            let local=local.clone();
            let owner=owner.clone();
            let host=host.clone();
            let row=row.clone();
            let sub=sub.clone();
            dialog.title(title).width(px(490.)).content(move |content,window,cx|{
                let _watch=&sub;
                let raw=body.read(cx).value().to_string();
                let sensitive=crate::command_store::sensitive(&raw);
                let advice=if sensitive{
                    t!("Possible secret. Remove it before saving. Favorites are stored locally and included in encrypted sync.")
                }else{ t!("Favorites are stored locally and included in encrypted sync.") };
                let scopes=h_flex().gap_1().children([false,true].into_iter().map(|here|{
                    let pick=local.clone();
                    Button::new(("command-scope",here as usize)).small()
                        .label(if here{t!("Current host")}else{t!("All hosts")})
                        .when(local.get()==here,|b|b.primary())
                        .on_click(move|_,_,cx|{pick.set(here);cx.refresh_windows();})
                }));
                let editor=Textarea::new(&body).w_full().h(px(100.))
                    .font(font(cx.theme().mono_font_family.clone()));
                let fields=v_flex().id("favorite-editor").test_support().gap_2().text_sm()
                    .child(t!("Name (optional)"))
                    .child(crate::dialog_input::form_input(&name,window,cx,|i|i.id("favorite-name")))
                    .child(t!("Command"))
                    .child(editor)
                    .child(scopes)
                    .child(div().text_xs().text_color(if sensitive{cx.theme().danger}else{cx.theme().muted_foreground}).child(advice));
                let owner=owner.clone();
                let host=host.clone();
                let row=row.clone();
                let local=local.clone();
                let name=name.clone();
                let body=body.clone();
                let save=Button::new("favorite-save").primary().label(t!("Save"))
                    .disabled(raw.trim().is_empty()||raw.len()>16384)
                    .on_click(move|_,window,cx|{
                        let _=owner.update(cx,|this,cx|{
                            let name=name.read(cx).value().trim().to_owned();
                            let cmd=body.read(cx).value().trim_end_matches(['\r','\n']).replace("\r\n","\n");
                            this.save_edit(&row,name,cmd,local.get().then(||host.clone()),window,cx);
                        });
                    });
                let cancel=Button::new("favorite-cancel").label(t!("Cancel")).on_click(|_,w,c|w.close_dialog(c));
                content.child(fields.child(h_flex().justify_end().gap_2().child(cancel).child(save)))
            })
        });
    }

    fn save_edit(
        &mut self,
        original: &Row,
        name: String,
        cmd: String,
        host_id: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let mut next = self.favorites.clone();
        let id = original
            .id
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        if original.id.is_some() && next.get(&id) != Some(&original.item) {
            window.push_notification(t!("Favorites changed. Reopen the editor."), cx);
            return;
        }
        let item = Favorite {
            name,
            command: cmd,
            sort_order: if original.id.is_some() && original.item.host_id == host_id {
                original.item.sort_order
            } else {
                next.values()
                    .map(|i| i.sort_order)
                    .max()
                    .unwrap_or(0)
                    .saturating_add(1)
            },
            host_id,
        };
        if next
            .iter()
            .any(|(k, v)| k != &id && v.command == item.command && v.host_id == item.host_id)
        {
            window.push_notification(t!("Already saved in this scope."), cx);
            return;
        }
        next.insert(id, item);
        if self.commit_commands(next, window, cx) {
            window.close_dialog(cx);
        }
    }
    fn command_row(
        &self,
        query: &str,
        row: Row,
        tab: usize,
        index: usize,
        host: String,
        saved: bool,
        connected: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let command = row.item.command.clone();
        let title = saved && !row.item.name.is_empty();
        let single = !command.contains(['\n', '\r']);
        let starred = row.id.is_some();
        let label = if starred {
            t!("Remove favorite")
        } else {
            t!("Add favorite")
        };
        let owner = cx.weak_entity();
        let (star, h, insert, tip, run) = (
            row.clone(),
            host.clone(),
            command.clone(),
            command.clone(),
            command.clone(),
        );
        h_flex()
            .id(("command-history-row", index))
            .test_support()
            .h(px(if title { 48. } else { 30. }))
            .pr_2()
            .gap_1()
            .items_center()
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .hover(|r| r.bg(visual::hover(cx)))
            .when_some(row.id.clone().filter(|_| saved), |r, id| {
                let host = host.clone();
                r.on_drag(DragFavorite(id.clone()), |_, _, _, cx| cx.new(|_| Empty))
                    .drag_over::<DragFavorite>(|r, _, _, cx| r.bg(visual::hover(cx)))
                    .on_drop(cx.listener(move |this, drag: &DragFavorite, w, cx| {
                        if let Some(next) = reordered(&this.favorites, &host, &drag.0, &id) {
                            this.commit_commands(next, w, cx);
                        }
                    }))
            })
            .child(
                Button::new(("command-star", index))
                    .small()
                    .ghost()
                    .size(px(26.))
                    .tooltip(label.clone())
                    .accessibility_label(label.clone())
                    .child(
                        div()
                            .text_base()
                            .text_color(if starred {
                                cx.theme().primary
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(if starred { "★" } else { "☆" }),
                    )
                    .on_click(
                        cx.listener(move |this, _, w, cx| this.toggle_command(&star, &h, w, cx)),
                    ),
            )
            .child(
                v_flex()
                    .id(ElementId::Name(
                        format!("command-history-item-{index}").into(),
                    ))
                    .test_support()
                    .flex_1()
                    .min_w_0()
                    .h_full()
                    .justify_center()
                    .text_sm()
                    .cursor_pointer()
                    .tooltip(move |_, cx| cx.new(|_| Tooltip::new(tip.clone())).into())
                    .when(title, |r| {
                        r.child(div().truncate().child(row.item.name.clone()))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font(font(cx.theme().mono_font_family.clone()))
                            .when(title, |r| {
                                r.text_xs().text_color(cx.theme().muted_foreground)
                            })
                            .child(highlight_command(command.replace('\n', " ↵ "), query, cx)),
                    )
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.use_history_command(tab, &insert, false, w, cx)
                    })),
            )
            .when(single, |r| {
                r.child(
                    Button::new(("command-history-run", index))
                        .small()
                        .frequent_tool(cx)
                        .icon(IconName::Play)
                        .label(t!("Run"))
                        .tooltip(t!("Run in terminal"))
                        .accessibility_label(t!("Run in terminal"))
                        .disabled(!connected)
                        .on_click(cx.listener(move |this, _, w, cx| {
                            this.use_history_command(tab, &run, true, w, cx)
                        })),
                )
            })
            .context_menu(move |mut menu, _, _| {
                for (i, text) in [
                    t!("Insert in terminal"),
                    t!("Run in terminal"),
                    t!("Copy"),
                    label.clone(),
                    if starred {
                        t!("Edit favorite")
                    } else {
                        t!("Save as favorite")
                    },
                ]
                .into_iter()
                .enumerate()
                {
                    if i == 1 && !single {
                        continue;
                    }
                    let (owner, row, host) = (owner.clone(), row.clone(), host.clone());
                    menu = menu.item(PopupMenuItem::new(text).on_click(move |_, w, cx| {
                        let _ = owner.update(cx, |this, cx| match i {
                            0 | 1 => {
                                this.use_history_command(tab, &row.item.command, i == 1, w, cx)
                            }
                            2 => cx.write_to_clipboard(ClipboardItem::new_string(
                                row.item.command.clone(),
                            )),
                            3 => this.toggle_command(&row, &host, w, cx),
                            _ => this.edit_command(row.clone(), host.clone(), w, cx),
                        });
                    }));
                }
                menu
            })
            .into_any_element()
    }
}
impl Workspace {
    pub(super) fn render_command_history(
        &self,
        tab_id: usize,
        host: &Host,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.tool_states.get(&tab_id);
        let filter = state.and_then(|state| state.history_filter.as_ref());
        let query = filter
            .map(|input| input.read(cx).value().to_string())
            .unwrap_or_default();
        let output = state.map(|state| &state.command);
        let loading = output.is_some_and(|output| output.loading);
        let connected = state
            .and_then(|state| state.terminal.as_ref())
            .is_some_and(|terminal| terminal.read(cx).is_connected());
        let saved = state.is_some_and(|s| s.favorites_only);
        let favorites = ordered(&self.favorites, &host.id);
        let needle = query.trim().to_lowercase();
        let blank = Row {
            id: None,
            item: Favorite {
                name: String::new(),
                command: String::new(),
                host_id: None,
                sort_order: 0,
            },
        };
        let commands: Vec<Row> = if saved {
            favorites
                .into_iter()
                .filter(|r| matches_terms(&r.item.name, &r.item.command, &needle))
                .collect()
        } else {
            let mut local = Vec::new();
            if let Some(TabState::Open(view)) =
                self.tabs.iter().find(|t| t.id == tab_id).map(|t| &t.state)
            {
                local.extend_from_slice(view.read(cx).recent_commands(cx));
            }
            local.extend(self.command_library.history_for(&host.id));
            let mut lookup = HashMap::new();
            for row in &favorites {
                lookup.entry(row.item.command.as_str()).or_insert(row);
            }
            crate::command_store::merge_history(local, output.map_or("", |o| o.text.as_str()), "")
                .into_iter()
                .filter_map(|command| {
                    let existing = lookup.get(command.as_str());
                    if !matches_terms(existing.map_or("", |r| &r.item.name), &command, &needle) {
                        return None;
                    }
                    Some(existing.map(|r| (**r).clone()).unwrap_or_else(|| Row {
                        id: None,
                        item: Favorite {
                            command,
                            ..blank.item.clone()
                        },
                    }))
                })
                .collect()
        };
        let empty = if !needle.is_empty() {
            t!("No matching commands.")
        } else if saved {
            t!("Star a recent command to keep it here.")
        } else {
            t!("No command history yet.")
        };
        let has_local = commands.iter().any(|r| r.item.host_id.is_some());
        let mut group = None;
        let host_id = host.id.clone();
        let command = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .and_then(|tab| Self::tab_command(tab, cx));
        let integrated = self.tabs.iter().any(|t| {
            t.id == tab_id
                && matches!(&t.state,TabState::Open(v) if v.read(cx).integration_active())
        });
        let timing_hint = if integrated {
            t!("Live shell history")
        } else {
            t!("Enable Shell integration for live Bash and Zsh history.")
        };
        let failed = output.is_some_and(|output| output.error.is_some()) && connected;
        let status = if saved {
            None
        } else if loading {
            Some(t!("Refreshing…"))
        } else if !connected {
            Some(t!("Connect a terminal to use this tool."))
        } else if failed {
            Some(t!("Could not read remote shell history."))
        } else {
            None
        };
        v_flex()
            .id("command-panel")
            .test_support()
            .w_full()
            .max_w(px(720.))
            .h_full()
            .min_h_0()
            .pr_3()
            .pl(px(visual::TOOL_CONTENT_LEFT))
            .py_2()
            .gap_2()
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .items_center()
                    .children(filter.map(|input| {
                        tool_search(input, "command-history-search", cx)
                            .flex_1()
                            .max_w(px(320.))
                    }))
                    .children([false, true].into_iter().map(|show| {
                        Button::new(if show {
                            "show-favorites"
                        } else {
                            "show-recent"
                        })
                        .small()
                        .label(if show {
                            t!("Favorite commands")
                        } else {
                            t!("Recent commands")
                        })
                        .when(show == saved, |b| b.primary())
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.tool_states.entry(tab_id).or_default().favorites_only = show;
                            cx.notify();
                        }))
                    }))
                    .when(saved, |bar| {
                        bar.child(
                            Button::new("new-favorite")
                                .tool()
                                .small()
                                .icon(IconName::Plus)
                                .tooltip(t!("New favorite"))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.edit_command(blank.clone(), host_id.clone(), w, cx)
                                })),
                        )
                    })
                    .when(!saved, |bar| {
                        bar.child(
                            Button::new("command-history-refresh")
                                .tool()
                                .size(px(28.))
                                .small()
                                .icon(IconName::RefreshCw)
                                .tooltip(format!("{} · {}", t!("Refresh"), timing_hint))
                                .disabled(!connected || loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.refresh_remote_tool(tab_id, ToolKind::Command, cx)
                                })),
                        )
                    }),
            )
            .when_some(command.filter(|_| !saved), |panel, status| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(status.color(cx))
                        .child(status.label()),
                )
            })
            .when_some(status, |panel, message| {
                panel.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(message)
                        .when(failed, |note| note.child(div().child(timing_hint.clone()))),
                )
            })
            .child(
                div()
                    .id("command-history-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .when(commands.is_empty() && (saved || !loading), |list| {
                        list.child(
                            div()
                                .pr_2()
                                .py_1()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(empty)
                                .when(!saved && connected && !failed, |note| {
                                    note.child(div().pt_1().text_xs().child(timing_hint.clone()))
                                }),
                        )
                    })
                    .children(commands.into_iter().enumerate().map(|(index, row)| {
                        let local = row.item.host_id.is_some();
                        let header = saved && has_local && group != Some(local);
                        group = Some(local);
                        v_flex()
                            .when(header, |v| {
                                v.child(
                                    div()
                                        .py_1()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(if local {
                                            t!("Current host")
                                        } else {
                                            t!("All hosts")
                                        }),
                                )
                            })
                            .child(self.command_row(
                                &needle,
                                row,
                                tab_id,
                                index,
                                host.id.clone(),
                                saved,
                                connected,
                                cx,
                            ))
                    })),
            )
            .into_any_element()
    }
}

#[::core::prelude::v1::test]
fn ordering_is_scoped_and_does_not_move_hidden_items() {
    let mut items = Favorites::new();
    for (i, host) in [None, Some("a"), Some("b"), None].into_iter().enumerate() {
        items.insert(
            i.to_string(),
            Favorite {
                command: i.to_string(),
                name: String::new(),
                host_id: host.map(String::from),
                sort_order: i as i64,
            },
        );
    }
    assert!(reordered(&items, "a", "1", "0").is_none());
    let next = reordered(&items, "a", "3", "0").unwrap();
    assert_eq!(next["2"], items["2"]);
    assert_eq!(
        ordered(&next, "a")
            .into_iter()
            .map(|r| r.item.command)
            .collect::<Vec<_>>(),
        ["1", "3", "0"]
    );
}

pub(super) fn matches_terms(name: &str, cmd: &str, q: &str) -> bool {
    let text = format!("{name} {cmd}").to_lowercase();
    q.split_whitespace().all(|term| text.contains(term))
}
#[core::prelude::v1::test]
fn command_terms() {
    assert!(matches_terms("Nginx", "docker logs web", "docker nginx"));
    assert!(!matches_terms("", "docker ps", "docker nginx"));
}

fn highlight_command(text: String, q: &str, cx: &App) -> StyledText {
    if q.is_empty() {
        return StyledText::new(text);
    }
    let lower = text.to_ascii_lowercase();
    let mut ranges: Vec<_> = q
        .split_whitespace()
        .flat_map(|term| lower.match_indices(term).map(|(i, t)| i..i + t.len()))
        .collect();
    ranges.sort_by_key(|r| r.start);
    let mut end = 0;
    let color = cx.theme().primary;
    StyledText::new(text).with_highlights(ranges.into_iter().filter_map(|r| {
        if r.end <= end {
            return None;
        }
        let start = r.start.max(end);
        end = r.end;
        Some((
            start..end,
            HighlightStyle {
                color: Some(color),
                ..Default::default()
            },
        ))
    }))
}

impl Workspace {
    pub(super) fn picker_commands(&self, id: usize, cx: &App) -> Vec<(String, String)> {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return vec![];
        };
        let mut local = Vec::new();
        if let TabState::Open(v) = &tab.state {
            local.extend_from_slice(v.read(cx).recent_commands(cx));
        }
        local.extend(self.command_library.history_for(&tab.host.id));
        let remote = self
            .tool_states
            .get(&id)
            .map_or("", |s| s.command.text.as_str());
        let history = crate::command_store::merge_history(local, remote, "");
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        let favorites = ordered(&self.favorites, &tab.host.id);
        for cmd in history.iter().take(6) {
            if seen.insert(cmd.clone()) {
                let label = favorites
                    .iter()
                    .find(|f| &f.item.command == cmd)
                    .map(|f| format!("★ {}", f.item.name))
                    .unwrap_or_else(|| crate::monitor::detail::tr("最近", "Recent").to_owned());
                rows.push((label, cmd.clone()));
            }
        }
        for r in favorites {
            if seen.insert(r.item.command.clone()) {
                rows.push((format!("★ {}", r.item.name), r.item.command));
            }
        }
        for cmd in history.into_iter().skip(6) {
            if seen.insert(cmd.clone()) {
                rows.push((String::new(), cmd));
            }
        }
        rows
    }
}
