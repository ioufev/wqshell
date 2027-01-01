use super::*;
use crate::monitor::detail::tr;
use gpui_kit::component::input::{Enter, Escape, MoveDown, MoveUp};

#[derive(PartialEq)]
enum Target {
    Session(usize),
    Saved(String),
    Insert(usize, String),
}
struct Choice {
    label: String,
    detail: String,
    address: String,
    original: String,
    target: Target,
}
struct QuickPicker {
    owner: WeakEntity<Workspace>,
    input: Entity<InputState>,
    rows: Vec<Choice>,
    filtered: Vec<usize>,
    selected: usize,
    scroll: UniformListScrollHandle,
    _input: Subscription,
    _remote: Option<Subscription>,
}
impl Workspace {
    fn connections(&self, cx: &App) -> Vec<Choice> {
        let panel = self.host_panel.read(cx);
        let mut rows = Vec::new();
        let mut seen = BTreeSet::new();
        let mut add = |h: &Host, label: String, kind: &str, target| {
            let user = if panel.show_host_address {
                format!("{}@{}", h.username, h.address)
            } else {
                h.username.clone()
            };
            rows.push(Choice {
                label,
                detail: format!("{kind} · {user}"),
                address: h.address.clone(),
                original: h.name.clone(),
                target,
            });
        };
        for (i, t) in self
            .tabs
            .iter()
            .filter(|t| t.kind == TabKind::Terminal)
            .enumerate()
        {
            seen.insert(t.host.id.as_str());
            let dir = if let TabState::Open(v) = &t.state {
                v.read(cx).visible_directory(cx)
            } else {
                None
            };
            let dir = dir.map(|path| format!(" · {path}")).unwrap_or_default();
            let original = if t.alias.is_some() {
                format!(" · {}", t.default_label())
            } else {
                String::new()
            };
            add(
                &t.host,
                t.label(),
                &format!("{} {}{original}{dir}", tr("终端", "Terminal"), i + 1),
                Target::Session(t.id),
            );
        }
        for (h, kind) in self
            .recent_hosts
            .iter()
            .filter_map(|id| panel.saved_host(id))
            .map(|h| (h, tr("最近", "Recent")))
            .chain(panel.quick_hosts().iter().map(|h| (h, tr("主机", "Host"))))
        {
            if seen.insert(h.id.as_str()) {
                add(h, h.name.clone(), kind, Target::Saved(h.id.clone()));
            }
        }
        rows
    }
    pub(super) fn quick_picker(
        &mut self,
        id: Option<usize>,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if w.has_active_dialog(cx) {
            return;
        }
        if let Some(id) = id
            && self.tool_states.get(&id).is_some_and(|s| {
                !s.command.loading
                    && s.terminal
                        .as_ref()
                        .is_some_and(|v| v.read(cx).is_connected())
            })
        {
            self.refresh_remote_tool(id, ToolKind::Command, cx);
        }
        let title = if id.is_some() {
            t!("Command history")
        } else {
            t!("Quick connect")
        };
        let input = cx.new(|cx| {
            InputState::new(w, cx).placeholder(if id.is_some() {
                tr(
                    "搜索命令 · 回车填入，不执行",
                    "Search commands · Enter to insert only",
                )
            } else {
                tr(
                    "搜索主机、IP 或已打开的终端",
                    "Search hosts, IPs or open terminals",
                )
            })
        });
        let owner = cx.entity();
        let rows = match id {
            Some(id) => QuickPicker::commands(self, id, cx),
            None => self.connections(cx),
        };
        let picker = cx.new(|cx: &mut Context<QuickPicker>| {
            let sub = cx.subscribe(&input, |this, _, ev: &InputEvent, cx| {
                if matches!(ev, InputEvent::Change) {
                    this.filter(cx)
                }
            });
            let remote = id
                .filter(|id| self.tool_states.get(id).is_some_and(|s| s.command.loading))
                .map(|id| {
                    cx.observe(&owner, move |this, ws, cx| {
                        let ws = ws.read(cx);
                        if ws.tool_states.get(&id).is_some_and(|s| !s.command.loading) {
                            this._remote = None;
                            let old = std::mem::replace(
                                &mut this.rows,
                                QuickPicker::commands(ws, id, cx),
                            );
                            let selected =
                                this.filtered.get(this.selected).map(|i| &old[*i].target);
                            this.filter(cx);
                            if let Some(pos) = this
                                .filtered
                                .iter()
                                .position(|i| Some(&this.rows[*i].target) == selected)
                            {
                                this.selected = pos;
                                this.scroll.scroll_to_item(pos, ScrollStrategy::Center);
                            }
                        }
                    })
                });
            QuickPicker {
                owner: owner.downgrade(),
                input: input.clone(),
                filtered: (0..rows.len()).collect(),
                rows,
                selected: 0,
                scroll: UniformListScrollHandle::new(),
                _input: sub,
                _remote: remote,
            }
        });
        w.open_dialog(cx, move |d, w, _| {
            let picker = picker.clone();
            crate::overlay::panel(d)
                .title(title.clone())
                .centered()
                .width(px(540.).min(w.viewport_size().width - px(44.)))
                .content(move |b, _, _| b.child(picker.clone()))
        });
        crate::dialog_input::focus_name_on_open(&input, None, w, cx);
    }
}
impl QuickPicker {
    fn commands(ws: &Workspace, id: usize, cx: &App) -> Vec<Choice> {
        ws.picker_commands(id, cx)
            .into_iter()
            .map(|(detail, cmd)| Choice {
                label: cmd.replace(['\n', '\r'], " "),
                address: String::new(),
                original: String::new(),
                detail,
                target: Target::Insert(id, cmd),
            })
            .collect()
    }
    fn filter(&mut self, cx: &mut Context<Self>) {
        let query = self.input.read(cx).value().trim().to_lowercase();
        self.filtered = self
            .rows
            .iter()
            .enumerate()
            .filter(|(_, r)| {
                query.is_empty()
                    || match r.target {
                        Target::Insert(..) => {
                            super::commands::matches_terms(&r.detail, &r.label, &query)
                        }
                        _ => crate::host_panel::host_match(
                            &format!("{} {}", r.original, r.label),
                            &r.address,
                            &r.detail,
                            &query,
                        ),
                    }
            })
            .map(|(i, _)| i)
            .collect();
        self.selected = 0;
        self.scroll.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }
    fn step(&mut self, down: bool, cx: &mut Context<Self>) {
        cx.stop_propagation();
        let n = self.filtered.len();
        if n > 0 {
            self.selected = (self.selected + if down { 1 } else { n - 1 }) % n;
            self.scroll
                .scroll_to_item(self.selected, ScrollStrategy::Center);
            cx.notify();
        }
    }
    fn choose(&self, index: usize, duplicate: bool, w: &mut Window, cx: &mut Context<Self>) {
        let Some(row) = self.filtered.get(index).and_then(|i| self.rows.get(*i)) else {
            return;
        };
        w.close_dialog(cx);
        let _ = self.owner.update(cx, |ws, cx| match &row.target {
            Target::Session(id) => {
                if let Some(i) = ws.terminal_index_by_id(*id) {
                    if duplicate {
                        ws.open_terminal(ws.tabs[i].host.clone(), cx)
                    } else {
                        ws.activate_tab(i, cx)
                    }
                }
            }
            Target::Saved(id) => {
                let host = ws.host_panel.read(cx).saved_host(id).cloned();
                if let Some(h) = host {
                    ws.open_terminal(h, cx)
                }
            }
            Target::Insert(id, cmd) => ws.use_history_command(*id, cmd, false, w, cx),
        });
    }
}
impl Render for QuickPicker {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let hover = visual::selected(cx);
        let picker = cx.entity();
        let height = px(36. * self.filtered.len() as f32)
            .min((w.viewport_size().height - px(180.)).clamp(px(36.), px(360.)));
        let list = uniform_list("quick-results", self.filtered.len(), move |range, _, cx| {
            let this = picker.read(cx);
            range
                .map(|i| {
                    let r = &this.rows[this.filtered[i]];
                    let handle = picker.clone();
                    h_flex()
                        .id(("quick-choice", i))
                        .test_support()
                        .flex_none()
                        .h(px(36.))
                        .px_2()
                        .gap_2()
                        .rounded_md()
                        .cursor_pointer()
                        .when(i == this.selected, |el| el.bg(hover))
                        .hover(move |el| el.bg(hover))
                        .child(div().flex_1().min_w_0().truncate().child(r.label.clone()))
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .truncate()
                                .child(r.detail.clone()),
                        )
                        .on_click(move |_, w, cx| {
                            handle.update(cx, |this, cx| this.choose(i, false, w, cx))
                        })
                })
                .collect::<Vec<_>>()
        })
        .track_scroll(&self.scroll)
        .h(height)
        .w_full();
        v_flex()
            .gap_2()
            .capture_action(cx.listener(|this, _: &MoveDown, _, cx| this.step(true, cx)))
            .capture_action(cx.listener(|this, _: &MoveUp, _, cx| this.step(false, cx)))
            .capture_action(cx.listener(|this, event: &Enter, w, cx| {
                cx.stop_propagation();
                this.choose(this.selected, event.shift, w, cx);
            }))
            .capture_action(|_: &Escape, w, cx| {
                cx.stop_propagation();
                w.close_dialog(cx);
            })
            .child(tool_search(&self.input, "quick-search", cx))
            .when(self.filtered.is_empty(), |el| {
                el.child(div().p_2().child(if self._remote.is_some() {
                    tr("正在读取…", "Loading…")
                } else {
                    tr("没有匹配项", "No matches")
                }))
            })
            .child(list)
            .when(
                self.filtered
                    .get(self.selected)
                    .is_some_and(|i| matches!(self.rows[*i].target, Target::Session(_))),
                |el| {
                    el.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr(
                                "Enter 切换终端 · Shift+Enter 新建会话",
                                "Enter to switch · Shift+Enter for a new session",
                            )),
                    )
                },
            )
    }
}
