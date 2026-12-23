use super::*;
use crate::import_dialog::{self, Source};

fn home_wordmark(dark: bool) -> StyledText {
    let colors = if dark {
        [0xbc9aff, 0xae9fff, 0xa0a5ff, 0x92aaff, 0x84afff, 0x76b4ff, 0x68b9ff]
    } else {
        [0x7638cb, 0x693ed0, 0x5b44d4, 0x4e4ad9, 0x4050dd, 0x3356e2, 0x255ce6]
    };
    StyledText::new("WqShell").with_highlights(colors.into_iter().enumerate().map(|(i, color)| {
        (i..i + 1, HighlightStyle {
            color: Some(rgb(color).into()),
            ..Default::default()
        })
    }))
}

impl Workspace {
    pub(super) fn showing_home_tab(&self) -> bool {
        self.home_tab_open && self.active_tab.is_none()
    }

    pub(super) fn reset_home(&mut self, cx: &mut Context<Self>) {
        self.home_tab_open = false;
        self.home_return = None;
        self.home_import = false;
        self.forwarding.selected = None;
        self.host_panel
            .update(cx, |panel, cx| panel.clear_selection(cx));
    }

    pub(super) fn enter_home(&mut self, cx: &mut Context<Self>) {
        if self.showing_home_tab() {
            return;
        }
        self.home_tab_open = true;
        self.recent_hosts = self.store.recent_host_ids().unwrap_or_default();
        if let Some(id) = self.active_terminal_id() {
            self.home_return = Some(id);
        }
        self.active_tab = None;
        self.pending_focus = None;
        self.terminal_fullscreen = false;
        self.home_import = false;
        self.forwarding.selected = None;
        self.sync_monitor(cx);
        cx.notify();
    }

    pub(super) fn show_home(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.enter_home(cx);
        self.home_focus.focus(window, cx);
    }

    pub(super) fn close_home(&mut self, cx: &mut Context<Self>) {
        self.home_tab_open = false;
        let id = self.home_return.take();
        self.home_import = false;
        self.forwarding.selected = None;
        if self.active_tab.is_none() {
            if let Some(index) = id
                .and_then(|id| self.terminal_index_by_id(id))
                .or_else(|| self.tabs.iter().position(|t| t.kind == TabKind::Terminal))
            {
                self.activate_tab(index, cx);
            }
        }
        cx.notify();
    }

    pub(super) fn home_controls(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .flex_none()
            .items_center()
            .gap_1()
            .when(self.home_tab_open, |bar| {
                bar.child(
                    visual::work_tab(self.active_tab.is_none(), cx)
                        .id("manager-tab")
                        .test_support()
                        .w(px(120.))
                        .child(div().flex_1().min_w_0().truncate().child(t!("Home")))
                        .child(
                            Button::new("close-manager")
                                .small()
                                .tool()
                                .icon(IconName::X)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    cx.stop_propagation();
                                    this.close_home(cx)
                                })),
                        )
                        .on_click(cx.listener(|this, _, window, cx| this.show_home(window, cx))),
                )
            })
            .child(
                Button::new("new-manager")
                    .small()
                    .tool()
                    .icon(IconName::Plus)
                    .tooltip(t!("New tab"))
                    .accessibility_label(t!("New tab"))
                    .on_click(cx.listener(|this, _, window, cx| this.show_home(window, cx))),
            )
            .into_any_element()
    }

    pub(super) fn render_home(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        if let Some(id) = &self.forwarding.selected {
            return self.forwarding_manager(id, cx);
        }
        let panel = self.host_panel.clone();
        let sources = [
            (Some(Source::FinalShell), "conn · JSON".to_owned()),
            (Some(Source::Xshell), "Sessions · .xsh".to_owned()),
            (Some(Source::SecureCRT), "Sessions · .ini".to_owned()),
            (
                Some(Source::MobaXterm),
                ".ini · .mxtsessions · .moba".to_owned(),
            ),
            (Some(Source::OpenSSH), "~/.ssh/config".to_owned()),
            (None, format!("{} · .toml", t!("Connection backup"))),
        ];
        let content = v_flex().w_full().max_w(px(680.)).gap_3()
            .when(!self.home_import, |page| page.child(
                v_flex()
                    .id("home-brand")
                    .test_support()
                    .aria_label("WqShell")
                    .w_full()
                    .justify_center()
                    .items_center()
                    .gap(px(10.))
                    .mb(px(20.))
                    .child(img(settings_dialog::app_icon()).size(px(if window.viewport_size().height < px(600.) { 64. } else { 88. })).object_fit(ObjectFit::Contain))
                    .child(div().text_size(px(32.)).line_height(px(38.)).font_weight(FontWeight::BOLD)
                        .child(home_wordmark(cx.theme().is_dark()))),
            ))
            .child(
            h_flex()
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("home-heading")
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .text_xl()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(if self.home_import {
                            t!("Import connections")
                        } else {
                            t!("Recent connections")
                        }),
                )
                .child(
                    Button::new("home-forwarding").outline().icon(IconName::ArrowLeftRight)
                        .label(t!("Port forwarding"))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.forwarding.selected = Some(String::new());
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("home-manager")
                        .outline()
                        .icon(IconName::Server)
                        .label(t!("Connection manager"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            let panel = this.manager_panel.clone();
                            panel.update(cx, |panel, cx| panel.refresh_data(cx));
                            window.open_dialog(cx, move |dialog, window, _| {
                                let panel = panel.clone();
                                let size = window.viewport_size();
                                dialog
                                    .title(t!("Connection manager"))
                                    .width((size.width - px(56.)).min(px(1180.)))
                                    .content(move |body, _, _| {
                                        body.child(
                                            div()
                                                .id("manager-dialog")
                                                .test_support()
                                                .h((size.height - px(160.)).min(px(700.)))
                                                .w_full()
                                                .child(panel.clone()),
                                        )
                                    })
                            });
                        })),
                )
                .child(
                    Button::new("home-new-host")
                        .primary()
                        .icon(IconName::Plus)
                        .label(t!("New host"))
                        .on_click(move |_, window, cx| {
                            crate::host_dialog::open_new(window, cx, panel.clone())
                        }),
                ),
        );
        let footer = h_flex()
            .w_full()
            .items_center()
            .gap_1()
            .text_color(cx.theme().muted_foreground)
            .child(
                Button::new("home-sync")
                    .small()
                    .ghost()
                    .icon(IconName::Cloud)
                    .label(t!("Sync"))
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_settings_section(
                            Some(settings_dialog::SettingsSection::Sync),
                            window,
                            cx,
                        )
                    })),
            )
            .child(
                Button::new("home-import-toggle")
                    .small()
                    .ghost()
                    .icon(if self.home_import {
                        IconName::ArrowLeft
                    } else {
                        IconName::FileInput
                    })
                    .label(if self.home_import {
                        t!("Back")
                    } else {
                        t!("Import connections")
                    })
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.home_import = !this.home_import;
                        cx.notify();
                    })),
            )
            .child(div().flex_1())
            .when(!self.home_import && !self.recent_hosts.is_empty(), |row| {
                row.child(
                    Button::new("clear-recent")
                        .small()
                        .ghost()
                        .icon(IconName::Trash)
                        .label(t!("Clear recent connections"))
                        .accessibility_label(t!("Clear recent connections"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            match this.store.clear_recent_hosts() {
                                Ok(()) => {
                                    this.recent_hosts.clear();
                                    this.manager_panel
                                        .update(cx, |panel, cx| panel.refresh_data(cx));
                                    cx.notify();
                                }
                                Err(error) => window.push_notification(error.to_string(), cx),
                            }
                        })),
                )
            });
        let content = if self.home_import {
            content
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!(
                            "Choose a source to preview connections before importing."
                        )),
                )
                .children(sources.chunks(2).map(|row| {
                    h_flex()
                        .gap_3()
                        .children(row.iter().cloned().map(|(source, description)| {
                            let title = source.map(Source::label).unwrap_or("WqShell");
                            let store = self.store.clone();
                            let panel = self.host_panel.clone();
                            let icon = match source {
                                Some(Source::OpenSSH) => IconName::Terminal,
                                Some(s) if s.directory() => IconName::Folder,
                                Some(_) => IconName::FileInput,
                                None => IconName::Archive,
                            };
                            h_flex()
                                .id(ElementId::Name(format!("home-import-{title}").into()))
                                .test_support()
                                .flex_1()
                                .min_w_0()
                                .items_center()
                                .gap_3()
                                .p_3()
                                .rounded_lg()
                                .border_1()
                                .border_color(visual::divider(cx))
                                .bg(visual::surface(cx))
                                .cursor_pointer()
                                .hover(|style| {
                                    style
                                        .bg(visual::hover(cx))
                                        .border_color(cx.theme().primary.opacity(0.5))
                                })
                                .child(div().p_2().rounded_md().bg(visual::selected(cx)).child(
                                    Icon::new(icon).size(px(18.)).text_color(cx.theme().primary),
                                ))
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w_0()
                                        .gap_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_sm()
                                                .font_weight(FontWeight::MEDIUM)
                                                .child(title),
                                        )
                                        .child(
                                            div()
                                                .truncate()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(description),
                                        ),
                                )
                                .child(
                                    Icon::new(IconName::ChevronRight)
                                        .small()
                                        .text_color(cx.theme().muted_foreground),
                                )
                                .on_click(move |_, window, cx| match source {
                                    Some(kind) => import_dialog::choose(
                                        kind,
                                        store.clone(),
                                        panel.clone(),
                                        window,
                                        cx,
                                    ),
                                    None => panel.update(cx, |panel, cx| {
                                        panel.import_connections(None, window, cx)
                                    }),
                                })
                        }))
                }))
        } else {
            let hosts = self.host_panel.read(cx);
            let recent = self
                .recent_hosts
                .iter()
                .filter_map(|id| hosts.saved_host(id))
                .collect::<Vec<_>>();
            content.child(div().grid().grid_cols(if recent.len() > 1 { 2 } else { 1 }).gap_2().w_full()
                .when(recent.is_empty(), |list| list.child(div().col_span_full().p_6()
                    .rounded_lg().bg(visual::surface(cx)).text_sm().text_color(cx.theme().muted_foreground)
                    .child(t!("No recent connections. Double-click a host in the sidebar or create a new one."))))
                .children(recent.into_iter().map(|host| {
                    let host = host.clone();
                    let subtitle = if hosts.show_host_address {
                        format!("{}@{}:{}", host.username, host.address, host.port)
                    } else { host.username.clone() };
                    h_flex().id(ElementId::Name(format!("recent-{}",host.id).into())).test_support()
                        .min_w_0().items_center().gap_3().px_4().py_3().cursor_pointer()
                        .rounded_lg().border_1().border_color(visual::divider(cx)).bg(visual::surface(cx))
                        .hover(|row| row.bg(visual::hover(cx)).border_color(cx.theme().primary.opacity(0.45)))
                        .child(hosts.recent_host_icon(&host, cx))
                        .child(v_flex().gap_1().flex_1().min_w_0()
                            .child(div().truncate().text_sm().font_weight(FontWeight::MEDIUM).child(host.name.clone()))
                            .child(div().truncate().text_xs().text_color(cx.theme().muted_foreground).child(subtitle)))
                        .child(Icon::new(IconName::ChevronRight).small().text_color(cx.theme().muted_foreground))
                        .on_click(cx.listener(move |this,_,_,cx| this.open_terminal(host.clone(),cx)))
                })))
        };
        div()
            .id("connection-manager")
            .track_focus(&self.home_focus)
            .test_support()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .child(
                v_flex()
                    .min_h(relative(1.))
                    .items_center()
                    .justify_center()
                    .p_6()
                    .child(content.child(footer).child(self.layout_button(cx))),
            )
            .into_any_element()
    }
}
