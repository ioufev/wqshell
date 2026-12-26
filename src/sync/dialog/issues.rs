use super::*;

struct IssueDialog {
    form: Entity<SyncForm>,
    details: bool,
}

impl SyncForm {
    pub(crate) fn retain_quick(&self) -> bool {
        self.running || self.issue_open || self.pending_issue
    }

    pub(crate) fn issue_color(&self, cx: &App) -> Option<Hsla> {
        self.pending_issue.then(|| {
            if self.conflicts.is_empty() {
                cx.theme().danger
            } else {
                cx.theme().warning
            }
        })
    }

    pub(crate) fn set_quick_visible(
        &mut self,
        visible: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.quick_visible = visible;
        if visible && self.pending_issue {
            let form = cx.entity().downgrade();
            window.defer(cx, move |window, cx| {
                let _ = form.update(cx, |form, cx| {
                    if form.quick_visible && !window.has_active_dialog(cx) {
                        form.open_issue(window, cx);
                    }
                });
            });
        }
    }

    pub(super) fn present_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pending_issue = true;
        if !self.compact
            || (self.quick_visible && window.is_window_active() && !window.has_active_dialog(cx))
        {
            self.open_issue(window, cx);
        }
        cx.notify();
    }

    pub(super) fn open_issue(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.issue_open || self.running || !self.pending_issue {
            return;
        }
        self.issue_open = true;
        let form = cx.entity();
        let content = cx.new(|cx: &mut Context<IssueDialog>| {
            cx.observe(&form, |_, _, cx| cx.notify()).detach();
            IssueDialog {
                form,
                details: false,
            }
        });
        window.open_dialog(cx, move |dialog, window, cx| {
            let conflict = !content.read(cx).form.read(cx).conflicts.is_empty();
            let width = if conflict { 640. } else { 460. };
            dialog
                .width(px(width).min(window.viewport_size().width - px(32.)))
                .title(if conflict {
                    t!("Sync conflicts")
                } else {
                    t!("Sync failed")
                })
                .keyboard(false)
                .close_button(false)
                .overlay_closable(false)
                .child(content.clone())
        });
        cx.notify();
    }
}

fn failure_summary(error: &str) -> (String, bool) {
    let lower = error.to_lowercase();
    if [
        "timeout",
        "timed out",
        "超时",
        "could not reach",
        "could not connect",
        "connection refused",
        "无法连接",
        "dns error",
    ]
    .iter()
    .any(|key| lower.contains(key))
    {
        (
            t!("Could not reach the sync service. Check your network and proxy.").into_owned(),
            true,
        )
    } else if lower.contains("incorrect sync password") {
        (
            t!("Check the sync password. The remote file may also be damaged.").into_owned(),
            false,
        )
    } else if [
        "http 401",
        "http 403",
        "authentication failed",
        "unauthorized",
        "invalid_grant",
    ]
    .iter()
    .any(|key| lower.contains(key))
    {
        (
            t!("Check the account, authorization and storage permissions.").into_owned(),
            false,
        )
    } else {
        (error.to_owned(), false)
    }
}

// Atomic records (connection parameters and forwards) must be chosen as a unit,
// but showing identical fields makes the actual conflict difficult to spot.
fn choice_text(conflict: &Conflict, side: Side) -> String {
    let selected = match side {
        Side::Local => &conflict.local,
        Side::Remote => &conflict.remote,
    };
    let (Some(serde_json::Value::Object(a)), Some(serde_json::Value::Object(b))) =
        (&conflict.local, &conflict.remote)
    else {
        return conflict_value(selected.as_ref());
    };
    let values = if side == Side::Local { a } else { b };
    a.keys()
        .chain(b.keys())
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .filter(|key| a.get(*key) != b.get(*key))
        .map(|key| {
            let label = match key.as_str() {
                "name" => t!("Name"),
                "address" => t!("Address"),
                "username" => t!("Username"),
                "port" => t!("Port"),
                "jump_host_id" => t!("Jump host"),
                "shared_key_name" => t!("Shared key"),
                "direction" => t!("Direction"),
                "listen_port" => t!("Listen port"),
                "target_host" => t!("Target host"),
                "target_port" => t!("Target port"),
                "group_id" | "parent_id" => t!("Group"),
                "sort_order" => t!("Order"),
                _ => key.as_str().into(),
            };
            let value = values
                .get(key)
                .map_or_else(|| "—".to_owned(), |v| conflict_value(Some(v)));
            format!("{label}  {value}")
        })
        .collect::<Vec<_>>()
        .join("\n")
}

impl Render for IssueDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let form = self.form.read(cx);
        let busy = form.running;
        let conflicts = !form.conflicts.is_empty();
        let mut body = v_flex()
            .id("sync-issue-body")
            .test_support()
            .gap_3()
            .min_h_0()
            .max_h((window.viewport_size().height - px(240.)).max(px(100.)))
            .overflow_y_scroll();
        let mut footer = h_flex().items_center().gap_2().flex_wrap();
        if conflicts {
            let total = form.conflicts.len();
            let done = form
                .conflicts
                .iter()
                .filter(|c| form.choices.contains_key(&c.path))
                .count();
            let mut bar =
                h_flex()
                    .items_center()
                    .gap_2()
                    .flex_wrap()
                    .child(div().flex_1().child(t!(
                        "Resolved {done} of {total}",
                        done = done,
                        total = total
                    )));
            for (id, side, label) in [
                ("sync-all-local", Side::Local, t!("Use all local")),
                ("sync-all-remote", Side::Remote, t!("Use all remote")),
            ] {
                bar = bar.child(
                    Button::new(id)
                        .small()
                        .outline()
                        .label(label)
                        .disabled(busy)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.form.update(cx, |form, cx| {
                                form.choices = form
                                    .conflicts
                                    .iter()
                                    .map(|c| (c.path.clone(), side))
                                    .collect();
                                cx.notify();
                            })
                        })),
                );
            }
            body = body.child(bar);
            for (index, c) in form.conflicts.iter().enumerate() {
                let mut pair = h_flex()
                    .gap_2()
                    .items_stretch()
                    .w_full()
                    .when(window.viewport_size().width < px(530.), |d| d.flex_col());
                for (n, (side, label)) in [(Side::Local, t!("Local")), (Side::Remote, t!("Remote"))]
                    .into_iter()
                    .enumerate()
                {
                    let path = c.path.clone();
                    let selected = form.choices.get(&path) == Some(&side);
                    pair = pair.child(
                        v_flex()
                            .id(("sync-choice", index * 2 + n))
                            .test_support()
                            .min_w_0()
                            .when(window.viewport_size().width >= px(530.), |d| d.flex_1())
                            .when(window.viewport_size().width < px(530.), |d| {
                                d.w_full().flex_none()
                            })
                            .gap_1()
                            .rounded_md()
                            .border_1()
                            .p_2()
                            .cursor_pointer()
                            .border_color(if selected {
                                cx.theme().primary
                            } else {
                                cx.theme().border
                            })
                            .when(selected, |d| d.bg(cx.theme().primary.opacity(0.09)))
                            .hover(|d| d.border_color(cx.theme().primary))
                            .child(
                                h_flex()
                                    .items_center()
                                    .gap_1()
                                    .text_xs()
                                    .text_color(if selected {
                                        cx.theme().primary
                                    } else {
                                        cx.theme().muted_foreground
                                    })
                                    .child(label)
                                    .when(selected, |d| {
                                        d.child(Icon::new(IconName::Check).size(px(14.)))
                                    }),
                            )
                            .child(div().w_full().child(choice_text(c, side)))
                            .when(!busy, |d| {
                                d.on_click(cx.listener(move |this, _, _, cx| {
                                    this.form.update(cx, |form, cx| {
                                        form.choices.insert(path.clone(), side);
                                        cx.notify();
                                    })
                                }))
                            }),
                    );
                }
                body = body.child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(conflict_title(c)),
                        )
                        .child(pair),
                );
            }
        } else if let Some((error, _)) = &form.status {
            let (summary, network) = failure_summary(error);
            let raw = error.clone();
            body = body
                .child(div().child(summary.clone()))
                .child(
                    h_flex()
                        .gap_2()
                        .when(summary != *error, |row| {
                            row.child(
                                Button::new("sync-details")
                                    .small()
                                    .outline()
                                    .label(t!("Details"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.details = !this.details;
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new("sync-copy-error")
                                .small()
                                .outline()
                                .label(t!("Copy details"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(raw.clone()))
                                }),
                        ),
                )
                .when(self.details && summary != *error, |d| {
                    d.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(error.clone()),
                    )
                });
            if let Some(open) = form.preferences.clone() {
                footer = footer.child(
                    Button::new("sync-failure-settings")
                        .small()
                        .outline()
                        .label(if network {
                            t!("Connection and network")
                        } else {
                            t!("Sync settings")
                        })
                        .on_click(cx.listener(move |this, _, window, cx| {
                            this.dismiss(window, cx);
                            open(network, window, cx);
                        })),
                );
            }
        }
        let ready = form
            .conflicts
            .iter()
            .all(|c| form.choices.contains_key(&c.path));
        footer = footer
            .child(div().flex_1())
            .child(
                Button::new("sync-issue-cancel")
                    .small()
                    .outline()
                    .label(t!("Cancel"))
                    .disabled(busy)
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
            )
            .child(
                Button::new("sync-issue-apply")
                    .small()
                    .primary()
                    .loading(busy)
                    .disabled(busy || !ready)
                    .label(if busy {
                        t!("Synchronizing…")
                    } else if conflicts && form.setup == Some(Setup::Join) {
                        t!("Preview merge")
                    } else if conflicts {
                        t!("Merge and sync")
                    } else {
                        t!("Retry sync")
                    })
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.details = false;
                        this.form.update(cx, |form, cx| {
                            let create = form.provider == Provider::Gist
                                && form.setup != Some(Setup::Join)
                                && form.destination.read(cx).value().trim().is_empty();
                            form.submit(create, window, cx);
                        });
                    })),
            );
        v_flex()
            .id("sync-issue")
            .test_support()
            .text_sm()
            .gap_3()
            .child(
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child(form.provider.label()),
            )
            .child(body)
            .child(footer)
    }
}

impl IssueDialog {
    fn dismiss(&self, window: &mut Window, cx: &mut App) {
        self.form.update(cx, |form, cx| {
            form.issue_open = false;
            if !form.compact && form.conflicts.is_empty() {
                form.status = None;
                form.pending_issue = false;
            }
            cx.notify();
        });
        window.close_dialog(cx);
    }
}
