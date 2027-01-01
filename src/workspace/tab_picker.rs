use super::*;
use gpui_kit::component::popover::Popover;

pub(super) struct Picker {
    previous: Option<FocusHandle>,
    input: Entity<InputState>,
    _subscription: Subscription,
    scroll: ScrollHandle,
    selected: Option<usize>,
}

impl Workspace {
    pub(super) fn tab_status_color(tab: &Tab, cx: &App) -> Hsla {
        match &tab.state {
            TabState::Connecting => cx.theme().warning,
            TabState::Failed(_) => cx.theme().danger,
            TabState::Open(view) => match view.read(cx).terminal.read(cx).status {
                TerminalStatus::Connected => cx.theme().success,
                TerminalStatus::Reconnecting => cx.theme().warning,
                TerminalStatus::Disconnected { .. } => cx.theme().muted_foreground,
            },
            TabState::Sftp(_) => cx.theme().success,
        }
    }

    pub(super) fn more_tabs(
        &self,
        shown: BTreeSet<usize>,
        hidden: usize,
        width: f32,
        cx: &mut Context<Self>,
    ) -> Popover {
        let owner = cx.entity().downgrade();
        crate::overlay::toolbar_popover("tab-picker")
            .trigger(
                Button::new("more-terminal-tabs")
                    .tool()
                    .small()
                    .w(px(width))
                    .icon(IconName::ChevronDown)
                    .label(hidden.to_string())
                    .tooltip(t!("More sessions"))
                    .accessibility_label(format!("{} ({hidden})", t!("More sessions"))),
            )
            .on_open_change(cx.listener(|this, open: &bool, window, cx| {
                this.tab_picker = open.then(|| {
                    let input = cx.new(|cx| {
                        InputState::new(window, cx).placeholder(t!("Search tabs by name or IP"))
                    });
                    let sub =
                        cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| {
                            if matches!(event, InputEvent::Change)
                                && let Some(picker) = this.tab_picker.as_mut()
                            {
                                picker.selected = None;
                                picker.scroll.set_offset(point(px(0.), px(0.)));
                                cx.notify();
                            }
                        });
                    let previous = window.focused(cx);
                    input.update(cx, |input, cx| input.focus(window, cx));
                    Picker {
                        previous,
                        input,
                        _subscription: sub,
                        scroll: ScrollHandle::new(),
                        selected: None,
                    }
                });
                cx.notify();
            }))
            .content(move |_, window, cx| {
                let Some(workspace) = owner.upgrade() else {
                    return div().into_any_element();
                };
                let this = workspace.read(cx);
                let Some(picker) = &this.tab_picker else {
                    return div().into_any_element();
                };
                let query = picker.input.read(cx).value().trim().to_lowercase();
                let mut tabs = this
                    .tabs
                    .iter()
                    .filter(|tab| {
                        tab.kind == TabKind::Terminal
                            && (query.is_empty()
                                || crate::host_panel::host_match(
                                    &format!("{} {}", tab.host.name, tab.label()),
                                    &tab.host.address,
                                    &tab.host.username,
                                    &query,
                                ))
                    })
                    .collect::<Vec<_>>();
                tabs.sort_by_key(|tab| shown.contains(&tab.id));
                let ids = tabs.iter().map(|tab| tab.id).collect::<Vec<_>>();
                let empty = ids.is_empty();
                let selected = picker.selected;
                let popup = cx.entity().downgrade();
                let keys_owner = workspace.clone();
                let keys_popup = popup.clone();
                let list_height =
                    (window.viewport_size().height - px(154.)).clamp(px(36.), px(360.));
                let show_address = this.host_panel.read(cx).show_host_address;
                let active = this.active_terminal_id();
                let mut list = v_flex()
                    .id("tab-results")
                    .test_support()
                    .w_full()
                    .max_h(list_height)
                    .overflow_y_scroll()
                    .track_scroll(&picker.scroll);
                let mut previous_hidden = false;
                for tab in tabs {
                    let id = tab.id;
                    let visible = shown.contains(&id);
                    let separator = visible && previous_hidden;
                    previous_hidden = !visible;
                    let switch = workspace.clone();
                    let close = workspace.clone();
                    let dismiss = popup.clone();
                    let hover = visual::hover(cx);
                    let name = tab.label();
                    let full = Self::tab_command(tab, cx).map_or_else(
                        || name.clone(),
                        |status| format!("{name} · {}", status.label()),
                    );
                    list = list.child(
                        h_flex()
                            .id(("pick-session", id))
                            .test_support()
                            .aria_label(name.clone())
                            .flex_none()
                            .w_full()
                            .h(px(36.))
                            .px_2()
                            .gap_2()
                            .cursor_pointer()
                            .rounded_md()
                            .when(separator, |row| {
                                row.border_t_1().border_color(visual::divider(cx))
                            })
                            .when(active == Some(id), |row| row.bg(visual::selected(cx)))
                            .when(selected == Some(id), |row| row.bg(hover))
                            .hover(move |row| row.bg(hover))
                            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(full.clone())).into())
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(Self::tab_status_color(tab, cx)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .overflow_hidden()
                                    .whitespace_nowrap()
                                    .text_ellipsis_middle()
                                    .child(name),
                            )
                            .when(show_address, |row| {
                                row.child(
                                    div()
                                        .max_w(px(120.))
                                        .truncate()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(tab.host.address.clone()),
                                )
                            })
                            .child(
                                Button::new(("close-session", id))
                                    .tool()
                                    .xsmall()
                                    .icon(IconName::X)
                                    .tooltip(t!("Close tab"))
                                    .on_click(move |_, w, cx| {
                                        cx.stop_propagation();
                                        close.update(cx, |this, cx| {
                                            if let Some(index) = this.terminal_index_by_id(id) {
                                                this.request_close(index, w, cx)
                                            }
                                        });
                                    }),
                            )
                            .on_click(move |_, window, cx| {
                                let _ = dismiss.update(cx, |state, cx| state.dismiss(window, cx));
                                switch.update(cx, |this, cx| {
                                    if let Some(index) = this.terminal_index_by_id(id) {
                                        this.activate_tab(index, cx)
                                    }
                                });
                            }),
                    );
                }
                crate::dialog_input::search_keys(
                    v_flex().w(px(328.)).p_2().gap_1().text_sm(),
                    move |key, window, cx| {
                        if key == "escape" {
                            cx.stop_propagation();
                            let previous = keys_owner
                                .read(cx)
                                .tab_picker
                                .as_ref()
                                .and_then(|picker| picker.previous.clone());
                            let _ = keys_popup.update(cx, |state, cx| state.dismiss(window, cx));
                            if let Some(focus) = previous {
                                focus.focus(window, cx);
                            }
                            return;
                        }
                        if ids.is_empty() || !matches!(key, "down" | "up" | "enter") {
                            return;
                        }
                        cx.stop_propagation();
                        let current = ids.iter().position(|id| Some(*id) == selected);
                        if key == "enter" {
                            let id = ids[current.unwrap_or(0)];
                            let _ = keys_popup.update(cx, |state, cx| state.dismiss(window, cx));
                            keys_owner.update(cx, |this, cx| {
                                if let Some(index) = this.terminal_index_by_id(id) {
                                    this.activate_tab(index, cx)
                                }
                            });
                        } else {
                            let next = if key == "down" {
                                current.map_or(0, |i| (i + 1) % ids.len())
                            } else {
                                (current.unwrap_or(0) + ids.len() - 1) % ids.len()
                            };
                            keys_owner.update(cx, |this, cx| {
                                if let Some(picker) = this.tab_picker.as_mut() {
                                    picker.selected = Some(ids[next]);
                                    picker.scroll.scroll_to_item(next);
                                    cx.notify();
                                }
                            });
                        }
                    },
                )
                .child(tool_search(&picker.input, "search-tabs", cx))
                .when(empty, |panel| {
                    panel.child(
                        div()
                            .p_2()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No matching tabs")),
                    )
                })
                .child(list)
                .into_any_element()
            })
    }
}
