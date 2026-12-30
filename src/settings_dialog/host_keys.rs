use super::*;
use gpui_kit::component::{Disableable, button::ButtonVariant, dialog::DialogButtonProps};
use std::sync::Arc;
use wqshell_ssh::KnownHosts;

const PAGE: usize = 50;
struct Manager {
    snapshot: Option<Arc<KnownHosts>>,
    busy: bool,
    error: Option<String>,
    search: Entity<InputState>,
    page: usize,
    _subscription: Subscription,
}

pub(crate) fn open(window: &mut Window, cx: &mut App, query: String) {
    let search = cx.new(|cx| {
        InputState::new(window, cx)
            .default_value(query)
            .placeholder(t!("Search host, port, algorithm or fingerprint"))
    });
    let manager = cx.new(|cx: &mut Context<Manager>| {
        let subscription = cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                this.page = 0;
                cx.notify();
            }
        });
        Manager {
            snapshot: None,
            busy: false,
            error: None,
            search,
            page: 0,
            _subscription: subscription,
        }
    });
    manager.update(cx, |this, cx| this.refresh(None, cx));
    window.open_dialog(cx, move |dialog, window, _| {
        let dialog = crate::overlay::panel(dialog);
        let manager = manager.clone();
        dialog
            .title(t!("Host fingerprints"))
            .width((window.viewport_size().width - px(40.)).min(px(730.)))
            .content(move |content, _, _| content.child(manager.clone()))
    });
}

impl Manager {
    fn refresh(&mut self, remove: Option<(Arc<KnownHosts>, usize)>, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.busy = true;
        self.error = None;
        cx.notify();
        let task = cx.background_executor().spawn(async move {
            if let Some((db, index)) = remove {
                db.remove(index).map_err(|e| {
                    format!(
                        "{} {e:#}",
                        t!("Could not remove fingerprint. Refresh and check known_hosts.")
                    )
                })?;
            }
            KnownHosts::read()
                .map(Arc::new)
                .map_err(|e| format!("{} {e:#}", t!("Could not read known_hosts.")))
        });
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.busy = false;
                match result {
                    Ok(db) => this.snapshot = Some(db),
                    Err(error) => {
                        this.error = Some(error);
                        this.snapshot = None;
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn confirm(&self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(db) = self.snapshot.clone() else {
            return;
        };
        let Some(key) = db.keys().get(index) else {
            return;
        };
        let details = format!("{}  ·  {}\n{}", key.host, key.algorithm, key.fingerprint);
        let manager = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, window, _| {
            let alert = crate::overlay::alert(alert);
            let db=db.clone();
            let manager=manager.clone();
            let warning = t!("This edits the shared OpenSSH known_hosts file. Existing sessions stay connected. Verify the server fingerprint before trusting a new key.");
            alert.width(px(680.).min(window.viewport_size().width-px(40.))).title(t!("Remove this host fingerprint?"))
                .description(v_flex().gap_3()
                    .child(div().font_family("monospace").text_sm().child(details.clone()))
                    .child(warning))
                .button_props(DialogButtonProps::default().show_cancel(true).cancel_text(t!("Cancel"))
                    .ok_text(t!("Remove")).ok_variant(ButtonVariant::Danger)
                    .on_ok(move|_,_,cx|{
                        let _=manager.update(cx,|this,cx|this.refresh(Some((db.clone(),index)),cx));
                        true
                    }))
        });
    }
}

impl Render for Manager {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let keys = self.snapshot.as_ref().map_or(&[][..], |s| s.keys());
        let matches: Vec<_> = keys
            .iter()
            .enumerate()
            .filter(|(_, k)| {
                query.is_empty()
                    || [&k.host, &k.algorithm, &k.fingerprint]
                        .iter()
                        .any(|v| v.to_lowercase().contains(&query))
            })
            .collect();
        let pages = matches.len().div_ceil(PAGE).max(1);
        self.page = self.page.min(pages - 1);
        let height = (window.viewport_size().height - px(255.)).clamp(px(90.), px(440.));
        let mut list = v_flex()
            .id(("known-host-list", self.page))
            .h(height)
            .overflow_y_scroll();
        for &(index, key) in matches.iter().skip(self.page * PAGE).take(PAGE) {
            let fp = key.fingerprint.clone();
            let data = v_flex()
                .flex_1()
                .min_w_0()
                .gap_1()
                .child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .child(key.host.clone()),
                        )
                        .child(
                            div()
                                .flex_none()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(key.algorithm.clone()),
                        ),
                )
                .child(
                    div()
                        .id(("key-fingerprint", index))
                        .overflow_x_scroll()
                        .whitespace_nowrap()
                        .font_family("monospace")
                        .text_sm()
                        .child(fp.clone()),
                );
            let copy = Button::new(("copy-key-fingerprint", index))
                .small()
                .tool()
                .icon(IconName::Copy)
                .tooltip(t!("Copy fingerprint"))
                .on_click(move |_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(fp.clone()))
                });
            let remove = Button::new(("remove-host-key", index))
                .small()
                .destructive_icon(IconName::Trash, cx)
                .disabled(self.busy || !key.removable())
                .tooltip(if key.removable() {
                    t!("Remove")
                } else {
                    t!("Read-only")
                })
                .on_click(cx.listener(move |this, _, window, cx| this.confirm(index, window, cx)));
            list = list.child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .py_2()
                    .border_b_1()
                    .border_color(cx.theme().border)
                    .child(data)
                    .child(copy)
                    .child(remove),
            );
        }
        if let Some(error) = &self.error {
            list = list.child(div().text_color(cx.theme().danger).child(error.clone()));
        } else if matches.is_empty() && !self.busy {
            list = list.child(div().py_3().child(if keys.is_empty() {
                t!("No saved host fingerprints.")
            } else {
                t!("No matching hosts.")
            }));
        }
        let header = h_flex()
            .gap_2()
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .child(crate::dialog_input::tool_search(
                        &self.search,
                        "host-key-search",
                        cx,
                    )),
            )
            .child(
                Button::new("reload-host-keys")
                    .small()
                    .outline()
                    .icon(IconName::RefreshCw)
                    .label(t!("Refresh"))
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, _, cx| this.refresh(None, cx))),
            );
        v_flex()
            .id("host-key-manager")
            .test_support()
            .gap_2()
            .child(header)
            .child(list)
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("~/.ssh/known_hosts  ·  {}", matches.len())),
                    )
                    .when(pages > 1, |bar| {
                        bar.child(
                            Button::new("prev-keys")
                                .small()
                                .tool()
                                .icon(IconName::ChevronLeft)
                                .disabled(self.page == 0)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page = this.page.saturating_sub(1);
                                    cx.notify();
                                })),
                        )
                        .child(format!("{} / {pages}", self.page + 1))
                        .child(
                            Button::new("next-keys")
                                .small()
                                .tool()
                                .icon(IconName::ChevronRight)
                                .disabled(self.page + 1 >= pages)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.page += 1;
                                    cx.notify();
                                })),
                        )
                    }),
            )
    }
}
