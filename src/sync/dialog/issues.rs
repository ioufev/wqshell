use super::*;

struct IssueDialog {
    form: Entity<SyncForm>,
    details: bool,
    replacement: Entity<InputState>,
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
            let replacement = cx.new(|cx| InputState::new(window, cx));
            cx.observe(&replacement, |_, _, cx| cx.notify()).detach();
            IssueDialog {
                form,
                details: false,
                replacement,
            }
        });
        window.open_dialog(cx, move |dialog, window, cx| {
            let dialog = crate::overlay::panel(dialog);
            let state = content.read(cx).form.read(cx);
            let conflict = !state.conflicts.is_empty();
            let width = if conflict { 640. } else { 460. };
            dialog
                .width(px(width).min(window.viewport_size().width - px(32.)))
                .title(if state.reauthorizing {
                    t!("Reauthorize")
                } else if conflict {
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

pub(super) fn error_detail(error: &anyhow::Error) -> String {
    if let Some(ureq::Error::StatusCode(code)) = error.downcast_ref::<ureq::Error>() {
        return format!("HTTP {code} · {error}");
    }
    for cause in error.chain().skip(1) {
        if let Some(code) = http_status(&cause.to_string().to_lowercase()) {
            return format!("HTTP {code} · {error}");
        }
    }
    error.to_string()
}
#[derive(Clone, Copy, PartialEq, Debug)]
enum Recovery {
    Retry,
    Network,
    Authorize,
    Credential,
}
fn http_status(text: &str) -> Option<u16> {
    text.match_indices("http").find_map(|(i, _)| {
        let rest = text[i + 4..].trim_start();
        let rest = rest
            .strip_prefix("status")
            .unwrap_or(rest)
            .trim_start_matches([' ', ':']);
        let code = rest.split(|c: char| !c.is_ascii_digit()).next()?;
        (code.len() == 3).then(|| code.parse().ok()).flatten()
    })
}
fn failure_summary(error: &str, provider: Provider) -> (String, Recovery) {
    use Recovery::*;
    let lower = error.to_lowercase();
    let status = http_status(&lower);
    let has = |keys: &[&str]| keys.iter().any(|key| lower.contains(key));
    let auth = error == t!("Authorization canceled.")
        || status == Some(401)
        || (status.is_none()
            && (has(&[
                "authentication failed",
                "unauthorized",
                "invalid_grant",
                "oauth authorization failed",
            ]) || error
                == t!("The original sync file was not found. Reauthorize the original account.")));
    if auth {
        return match provider {
            Provider::Gist | Provider::GoogleDrive => (
                if error
                    == t!("The original sync file was not found. Reauthorize the original account.")
                {
                    error.to_owned()
                } else {
                    t!("Authorization is no longer valid. Reauthorize the original account to continue syncing.").into_owned()
                },
                Authorize,
            ),
            Provider::S3 => (
                t!("Check the S3 access key and update its secret.").into_owned(),
                Credential,
            ),
            _ => (
                t!("Check your WebDAV account and enter a new app password.").into_owned(),
                Credential,
            ),
        };
    }
    let message = match status {
        Some(403) if provider == Provider::S3 => {
            return (
                t!("S3 denied access. Check the key and bucket permissions.").into_owned(),
                Credential,
            );
        }
        Some(403) => t!("Access denied. Check permissions or service restrictions."),
        Some(404) => t!("Sync file not found. Check your account and storage location."),
        Some(409 | 412) => t!("The remote file changed. Retry to compare again."),
        Some(429) => t!("Too many requests. Please try again later."),
        Some(500..=599) => t!("The sync service is temporarily unavailable. Try again later."),
        Some(407 | 408) => {
            return (
                t!("Could not reach the sync service. Check your network and proxy.").into_owned(),
                Network,
            );
        }
        Some(_) => return (error.into(), Retry),
        None if has(&["incorrect sync password"]) => {
            t!("Check the sync password. The remote file may also be damaged.")
        }
        None if has(&[
            "timeout",
            "timed out",
            "超时",
            "could not reach",
            "could not connect",
            "connection refused",
            "无法连接",
            "dns error",
        ]) =>
        {
            return (
                t!("Could not reach the sync service. Check your network and proxy.").into_owned(),
                Network,
            );
        }
        _ => return (error.to_owned(), Retry),
    };
    (message.into_owned(), Retry)
}

#[cfg(test)]
#[::core::prelude::v1::test]
fn authorization_precedes_network_prefix() {
    use Recovery::*;
    let wrapped = anyhow::anyhow!("HTTP 401").context("WebDAV upload failed");
    assert_eq!(
        failure_summary(&error_detail(&wrapped), Provider::WebDav).1,
        Credential
    );
    for text in [
        "无法连接 GitHub Gist: http status: 401",
        "Could not connect: HTTP 401 Unauthorized",
        "HTTP status: 401",
    ] {
        assert_eq!(failure_summary(text, Provider::Gist).1, Authorize);
        assert_eq!(failure_summary(text, Provider::Jianguoyun).1, Credential);
    }
    assert_eq!(
        failure_summary("invalid_grant", Provider::GoogleDrive).1,
        Authorize
    );
    assert_eq!(failure_summary("HTTP 403", Provider::S3).1, Credential);
    for code in [403, 404, 409, 412, 429, 503] {
        assert_eq!(
            failure_summary(&format!("无法连接 HTTP {code}"), Provider::Gist).1,
            Retry
        );
    }
    assert_eq!(
        failure_summary("connection refused", Provider::Gist).1,
        Network
    );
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
        let recovery = form
            .status
            .as_ref()
            .filter(|_| form.conflicts.is_empty())
            .map_or(Recovery::Retry, |(e, _)| {
                failure_summary(e, form.provider).1
            });
        let authorizing = form.reauthorizing;
        let replacement = self.replacement.clone();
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
        } else if authorizing {
            if let Some(code) = form.github_code.clone() {
                body = body
                    .child(t!("Enter this code in GitHub to authorize wqshell."))
                    .child(
                        h_flex().gap_2().child(code.clone()).child(
                            Button::new("reauth-open")
                                .small()
                                .primary()
                                .label(t!("Copy and open GitHub"))
                                .on_click(move |_, _, cx| {
                                    cx.write_to_clipboard(ClipboardItem::new_string(code.clone()));
                                    cx.open_url("https://github.com/login/device");
                                }),
                        ),
                    );
            } else {
                body = body.child(t!("Waiting for authorization…"));
            }
        } else if let Some((error, _)) = &form.status {
            let (summary, action) = failure_summary(error, form.provider);
            let network = action == Recovery::Network;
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
            if action == Recovery::Credential {
                body = body.child(crate::dialog_input::form_input(
                    &self.replacement,
                    window,
                    cx,
                    |input| input.content_type(InputContentType::Password),
                ));
            }
            if action != Recovery::Authorize
                && let Some(open) = form.preferences.clone()
            {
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
                    .disabled(busy && !authorizing)
                    .on_click(cx.listener(|this, _, window, cx| this.dismiss(window, cx))),
            )
            .child(
                Button::new("sync-issue-apply")
                    .small()
                    .primary()
                    .loading(busy)
                    .disabled(
                        busy || !ready
                            || (recovery == Recovery::Credential
                                && replacement.read(cx).value().trim().is_empty()),
                    )
                    .label(if authorizing {
                        t!("Waiting for authorization…")
                    } else if recovery == Recovery::Authorize {
                        t!("Reauthorize")
                    } else if recovery == Recovery::Credential {
                        t!("Update and retry")
                    } else if busy {
                        t!("Synchronizing…")
                    } else if conflicts && form.setup == Some(Setup::Join) {
                        t!("Preview merge")
                    } else if conflicts {
                        t!("Merge and sync")
                    } else {
                        t!("Retry sync")
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.details = false;
                        this.form.update(cx, |form, cx| {
                            if recovery == Recovery::Authorize {
                                form.reauthorizing = true;
                                if form.provider == Provider::Gist {
                                    form.authorize_github(window, cx)
                                } else {
                                    form.authorize_cloud(window, cx)
                                }
                                form.reauthorizing = form.running;
                                return;
                            }
                            if recovery == Recovery::Credential {
                                let value = replacement.read(cx).value();
                                if value.trim().is_empty() {
                                    return;
                                }
                                form.token
                                    .update(cx, |input, cx| input.set_value(value, window, cx));
                                replacement.update(cx, |input, cx| input.set_value("", window, cx));
                            }
                            form.resume_sync(window, cx);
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
            if form.reauthorizing {
                form.github_attempt = form.github_attempt.wrapping_add(1);
                form.github_code = None;
                if let Some(cancel) = form.cloud_cancel.take() {
                    cancel.store(true, std::sync::atomic::Ordering::Release);
                }
                form.reauthorizing = false;
                form.running = false;
                form.status = Some((t!("Authorization canceled.").into_owned(), true));
            }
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
