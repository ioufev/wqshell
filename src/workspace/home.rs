use super::*;
use crate::import_dialog::{self, Source};

impl Workspace {
    pub(super) fn connection_manager(&self, cx: &mut Context<Self>) -> AnyElement {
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
        let content = v_flex()
            .w_full()
            .max_w(px(620.))
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        Icon::new(IconName::Server)
                            .size(px(24.))
                            .text_color(cx.theme().primary),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(t!("Connection manager")),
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
            )
            .child(
                div()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!(
                        "Select a host to view details, or double-click to connect."
                    )),
            )
            .child(
                div()
                    .mt_3()
                    .border_t_1()
                    .border_color(visual::divider(cx))
                    .pt_4()
                    .text_sm()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(t!("Import connections")),
            )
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
                        let title = source.map(Source::label).unwrap_or("wqshell");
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
            }));
        div()
            .id("connection-manager")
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
                    .child(content),
            )
            .into_any_element()
    }
}
