use super::*;
use crate::monitor::detail::tr;
use base64::Engine as _;
use gpui_kit::component::{
    input::{Textarea, TextareaState},
    scroll::ScrollableElement as _,
};
use std::io::Write as _;

const CRON: &str = include_str!("schedules/cron.sh");
const SAVE: &str = include_str!("schedules/save.sh");
const OFF: &str = "# WqShell disabled: ";
const LIMIT: usize = 65536;
const SYSTEM_CRON: &str = r#"for file in /etc/crontab /etc/cron.d/*; do
[ -f "$file" ] && [ -r "$file" ] || continue
printf '# %s\n' "$file"
cat "$file" || exit 1
echo
done
exit 0"#;
const PROPS: &str = "Id,Description,ActiveState,SubState,UnitFileState,NextElapseUSecRealtime,LastTriggerUSec,Triggers,TimersCalendar,TimersMonotonic,FragmentPath";

fn job(line: &str) -> Option<(&str, &str)> {
    let body = line.strip_prefix(OFF).unwrap_or(line).trim_start();
    if body.starts_with('#')
        || body.split_once('=').is_some_and(|(key, _)| {
            key.trim()
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
    {
        return None;
    }
    let mut rest = body;
    for _ in 0..if body.starts_with('@') { 1 } else { 5 } {
        rest = rest.split_once(char::is_whitespace)?.1.trim_start();
    }
    (!rest.is_empty()).then(|| (body[..body.len() - rest.len()].trim_end(), rest))
}
fn replace(base: &str, index: Option<usize>, replacement: Option<&str>) -> String {
    let mut lines = base.split_terminator('\n').collect::<Vec<_>>();
    match (index, replacement) {
        (Some(i), Some(s)) => lines[i] = s,
        (Some(i), None) => {
            lines.remove(i);
        }
        (None, Some(s)) => lines.push(s),
        _ => {}
    }
    if lines.is_empty() {
        String::new()
    } else {
        lines.join("\n") + "\n"
    }
}
fn save_command(offset: usize, length: usize) -> String {
    format!("offset={offset}\nlength={length}\n{CRON}\n{SAVE}")
}
fn timers(output: &str) -> Vec<BTreeMap<String, String>> {
    output
        .split("\n\n")
        .filter_map(|block| {
            let fields = block
                .lines()
                .filter_map(|l| l.split_once('=').map(|(k, v)| (k.to_owned(), v.to_owned())))
                .collect::<BTreeMap<_, _>>();
            let id = fields.get("Id")?;
            (id.ends_with(".timer")
                && !id.starts_with('-')
                && id.len() <= 255
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b"_.@:-\\".contains(&b)))
            .then_some(fields)
        })
        .collect()
}
#[derive(Clone, Copy, PartialEq)]
enum Page {
    Cron,
    SystemCron,
    Timer(bool),
}
pub(super) struct Panel {
    term: Entity<Terminal>,
    generation: u64,
    cron: bool,
    systemd: bool,
    page: Page,
    search: Entity<InputState>,
    _sub: Subscription,
    data: Option<String>,
    busy: bool,
    status: String,
    selected_job: Option<String>,
    direct_root: bool,
    sudo: bool,
    draft: Option<String>,
}
pub(super) fn create(
    term: Entity<Terminal>,
    direct_root: bool,
    cron: bool,
    scope: Option<bool>,
    w: &mut Window,
    cx: &mut App,
) -> Entity<Panel> {
    cx.new(|cx| {
        let search =
            cx.new(|cx| InputState::new(w, cx).placeholder(tr("搜索任务", "Search tasks")));
        let sub = cx.subscribe(&search, |_, _, _: &InputEvent, cx| cx.notify());
        Panel {
            generation: term.read(cx).session_generation(),
            term,
            cron,
            systemd: scope.is_some(),
            page: if cron {
                Page::Cron
            } else {
                Page::Timer(scope.unwrap_or(false))
            },
            search,
            _sub: sub,
            data: None,
            busy: false,
            status: String::new(),
            selected_job: None,
            direct_root,
            sudo: false,
            draft: None,
        }
    })
}
impl Panel {
    fn valid(&self, cx: &App) -> bool {
        let t = self.term.read(cx);
        t.is_connected() && t.session_generation() == self.generation
    }
    pub(super) fn select_timer(
        &mut self,
        name: &str,
        user: bool,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.busy || self.draft.is_some() || !self.systemd || !self.valid(cx) {
            return false;
        }
        self.page = Page::Timer(user);
        self.sudo = false;
        self.search
            .update(cx, |s, cx| s.set_value(name.to_owned(), w, cx));
        true
    }
    pub(super) fn load(&mut self, cx: &mut Context<Self>) {
        if self.busy || self.draft.is_some() {
            return;
        }
        self.data = None;
        let command = match self.page {
            Page::Cron => format!("{CRON}\nread_table\nbase64 < \"$d/current\""),
            Page::SystemCron => SYSTEM_CRON.into(),
            Page::Timer(user) => services::unit_list(user, "timer", PROPS),
        };
        self.execute(command, false, None, cx);
    }
    fn execute(
        &mut self,
        command: String,
        action: bool,
        pass: Option<String>,
        cx: &mut Context<Self>,
    ) {
        if !self.valid(cx) || self.busy {
            return;
        }
        let Some(writer) = self.term.read(cx).session_writer() else {
            return;
        };
        let rx = match pass {
            Some(p) => writer.exec_sudo(
                crate::docker_session::sudo_command(&command),
                (!p.is_empty()).then_some(p),
            ),
            None => writer.exec_with_diagnostics(command, true),
        };
        let Ok(rx) = rx else {
            self.status = t!("Disconnected").into_owned();
            cx.notify();
            return;
        };
        self.status = tr("正在处理…", "Working…").into();
        self.busy = true;
        cx.notify();
        let timer = cx.background_executor().timer(Duration::from_secs(20));
        cx.spawn(async move |panel, cx| {
            let out = await_remote_output(rx, timer).await;
            let _ = panel.update(cx, |p, cx| {
                p.busy = false;
                if !p.valid(cx) {
                    return;
                }
                p.status.clear();
                match out {
                    Ok(_) if action => p.load(cx),
                    Ok(s) if p.page == Page::Cron => {
                        p.data = base64::engine::general_purpose::STANDARD
                            .decode(s.split_whitespace().collect::<String>())
                            .ok()
                            .and_then(|v| String::from_utf8(v).ok())
                            .filter(|v| v.len() <= LIMIT && !v.contains('\0'));
                        if p.data.is_none() {
                            p.status = tr(
                                "无法安全编辑此任务表，仅支持 64 KiB 以内的 UTF-8 文本。",
                                "Editing requires a UTF-8 crontab up to 64 KiB.",
                            )
                            .into()
                        }
                    }
                    Ok(s) => p.data = Some(s),
                    Err(e) => p.status = e.to_string(),
                }
                cx.notify()
            });
        })
        .detach();
    }
    fn save(&mut self, new: String, cx: &mut Context<Self>) {
        if self.busy || !self.valid(cx) || self.page != Page::Cron {
            return;
        }
        let Some(base) = self.data.as_ref() else {
            return;
        };
        self.draft = Some(new.clone());
        cx.notify();
        if new.len() > LIMIT || new.contains('\0') {
            self.status = tr("内容过长或含无效字符", "Too large or invalid characters").into();
            return;
        }
        let file = (|| -> std::io::Result<_> {
            let mut f = tempfile::NamedTempFile::new()?;
            f.write_all(base.as_bytes())?;
            f.write_all(new.as_bytes())?;
            Ok(f)
        })();
        let Ok(f) = file else {
            self.status = tr("创建临时文件失败", "Temporary file failed").into();
            return;
        };
        let Some(rx) = self.term.read(cx).exec_with_file(
            save_command(base.len(), base.len() + new.len()),
            f.path().to_owned(),
        ) else {
            self.status = t!("Disconnected").into_owned();
            return;
        };
        self.busy = true;
        self.status = tr("正在保存…", "Saving…").into();
        cx.spawn(async move |panel, cx| {
            let result = rx.await;
            drop(f);
            let _ = panel.update(cx, |p, cx| {
                p.busy = false;
                if !p.valid(cx) {
                    return;
                }
                match result {
                    Ok(Ok(())) => {
                        p.draft = None;
                        p.load(cx)
                    }
                    Ok(Err(e)) if e.to_string().contains("WQ_CRON_CHANGED") => {
                        p.status = tr(
                            "远端任务表已变更，已停止保存。请复制草稿后重新加载。",
                            "Crontab changed. Copy your draft and reload.",
                        )
                        .into()
                    }
                    Ok(Err(e)) => p.status = e.to_string(),
                    _ => p.status = t!("Disconnected").into_owned(),
                }
                cx.notify();
            });
        })
        .detach();
    }
    fn edit(&self, index: Option<usize>, w: &mut Window, cx: &mut Context<Self>) {
        let Some(base) = self.data.clone() else {
            return;
        };
        let draft = self.draft.is_some();
        let initial = self.draft.clone().unwrap_or_else(|| {
            index
                .and_then(|i| base.lines().nth(i))
                .unwrap_or("")
                .to_owned()
        });
        let disabled = !draft && initial.starts_with(OFF);
        let body = cx.new(|cx| {
            TextareaState::new(w, cx)
                .rows(6)
                .default_value(if disabled {
                    initial[OFF.len()..].to_owned()
                } else {
                    initial.clone()
                })
        });
        let panel = cx.weak_entity();
        let sub = Rc::new(cx.subscribe(&body, |_, _, _: &InputEvent, cx| cx.refresh_windows()));
        w.open_dialog(cx, move |dialog, _, _| {
            let (body, panel, sub, base) = (body.clone(), panel.clone(), sub.clone(), base.clone());
            crate::overlay::form(dialog)
                .title(if draft {
                    tr("任务表草稿", "Crontab draft")
                } else if index.is_some() {
                    tr("编辑 Cron 任务", "Edit cron job")
                } else {
                    tr("新建 Cron 任务", "New cron job")
                })
                .width(px(560.))
                .content(move |content, _, cx| {
                    let _watch = &sub;
                    let raw = body.read(cx).value().to_string();
                    let line = raw.trim_end_matches(['\n', '\r']);
                    let valid = draft
                        || (!line.contains(['\n', '\r'])
                            && job(line).is_some()
                            && !line.trim_start().starts_with('#'));
                    let next = if draft {
                        if raw.is_empty() || raw.ends_with('\n') {
                            raw.clone()
                        } else {
                            format!("{raw}\n")
                        }
                    } else {
                        let value = if disabled {
                            format!("{OFF}{line}")
                        } else {
                            line.to_owned()
                        };
                        replace(&base, index, Some(&value))
                    };
                    let panel = panel.clone();
                    let base = base.clone();
                    content.child(
                        v_flex()
                            .gap_2()
                            .text_sm()
                            .child(if draft {
                                tr(
                                    "完整任务表。保存将替换当前用户的任务表。",
                                    "Full crontab. Saving replaces this user’s table.",
                                )
                            } else {
                                tr(
                                    "分 时 日 月 星期 命令 · 服务器时间",
                                    "Minute hour day month weekday command · Server time",
                                )
                            })
                            .when(!draft, |v| v.child("0 2 * * * /opt/backup.sh"))
                            .child(Textarea::new(&body).w_full().h(px(if draft {
                                240.
                            } else {
                                112.
                            })))
                            .when(disabled, |v| {
                                v.child(tr("保存后仍保持停用", "Remains disabled after saving"))
                            })
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("cancel")
                                            .label(t!("Cancel"))
                                            .on_click(|_, w, cx| w.close_dialog(cx)),
                                    )
                                    .child(
                                        Button::new("save")
                                            .primary()
                                            .label(t!("Save"))
                                            .disabled(!valid || next == base || next.len() > LIMIT)
                                            .on_click(move |_, w, cx| {
                                                let _ = panel.update(cx, |p, cx| {
                                                    if p.data.as_ref() == Some(&base) {
                                                        p.save(next.clone(), cx)
                                                    }
                                                });
                                                w.close_dialog(cx)
                                            }),
                                    ),
                            ),
                    )
                })
        });
    }

    fn confirm(
        &self,
        title: String,
        description: String,
        change: Change,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.weak_entity();
        let page = self.page;
        let sudo = self.sudo && page == Page::Timer(false);
        w.open_alert_dialog(cx, move |alert, _, _| {
            let panel = panel.clone();
            let change = change.clone();
            crate::overlay::alert(alert)
                .title(title.clone())
                .description(description.clone())
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(tr("确认", "Confirm"))
                        .on_ok(move |_, w, cx| {
                            let panel = panel.clone();
                            let change = change.clone();
                            let run = move |pass: Option<String>, cx: &mut App| {
                                let _ = panel.update(cx, |p, cx| {
                                    if p.page != page || p.busy {
                                        return;
                                    }
                                    match &change {
                                        Change::Cron(base, new)
                                            if p.data.as_ref() == Some(base) =>
                                        {
                                            p.save(new.clone(), cx)
                                        }
                                        Change::Timer(command) => {
                                            p.execute(command.clone(), true, pass, cx)
                                        }
                                        Change::Reload => {
                                            p.draft = None;
                                            p.load(cx)
                                        }
                                        _ => {}
                                    }
                                });
                            };
                            if sudo {
                                w.defer(cx, move |w, cx| {
                                    crate::docker_session::sudo_prompt(w, cx, move |pass, cx| {
                                        run(Some(pass), cx)
                                    })
                                })
                            } else {
                                run(None, cx)
                            }
                            true
                        }),
                )
        });
    }
}
#[derive(Clone)]
enum Change {
    Cron(String, String),
    Timer(String),
    Reload,
}

impl Render for Panel {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.valid(cx) {
            return div().child(t!("Disconnected")).into_any_element();
        }
        let locked = self.busy || self.draft.is_some();
        let mut bar = h_flex().flex_wrap().gap_1().items_center();
        for (i, (page, label)) in [
            (Page::Cron, tr("我的 Cron", "My cron")),
            (Page::SystemCron, tr("系统 Cron", "System cron")),
            (Page::Timer(false), tr("系统 Timer", "System timers")),
            (Page::Timer(true), tr("用户 Timer", "User timers")),
        ]
        .into_iter()
        .enumerate()
        {
            if !(if matches!(page, Page::Timer(_)) {
                self.systemd
            } else {
                self.cron
            }) {
                continue;
            }
            bar = bar.child(
                Button::new(("schedule-page", i))
                    .small()
                    .outline()
                    .label(label)
                    .disabled(locked)
                    .when(self.page == page, |b| b.primary())
                    .on_click(cx.listener(move |p, _, w, cx| {
                        if p.page != page {
                            p.selected_job = None;
                            p.page = page;
                            p.sudo = false;
                            p.search.update(cx, |s, cx| s.set_value("", w, cx));
                            p.load(cx)
                        }
                    })),
            );
        }
        bar = bar.child(div().flex_1());
        if self.page == Page::Timer(false) {
            bar = bar.child(
                Button::new("timer-sudo")
                    .small()
                    .outline()
                    .label("sudo")
                    .disabled(locked || self.direct_root)
                    .when(self.sudo || self.direct_root, |b| {
                        visual::root_identity(b, cx)
                    })
                    .on_click(cx.listener(|p, _, _, cx| {
                        p.sudo = !p.sudo;
                        cx.notify()
                    })),
            );
        }
        if self.page == Page::Cron && self.data.is_some() {
            bar = bar.child(
                Button::new("cron-new")
                    .small()
                    .primary()
                    .disabled(self.busy)
                    .label(if self.draft.is_some() {
                        tr("查看草稿", "View draft")
                    } else {
                        tr("新建任务", "New job")
                    })
                    .on_click(cx.listener(|p, _, w, cx| p.edit(None, w, cx))),
            );
        }
        bar = bar.child(
            operations_refresh("reload-schedules", self.busy).on_click(cx.listener(
                |p, _, w, cx| {
                    if p.draft.is_some() {
                        p.confirm(
                            tr("放弃草稿并重新加载？", "Discard draft and reload?").into(),
                            tr("未保存的修改将丢失。", "Unsaved changes will be lost.").into(),
                            Change::Reload,
                            w,
                            cx,
                        )
                    } else {
                        p.load(cx)
                    }
                },
            )),
        );
        let query = self.search.read(cx).value().to_lowercase();
        let mut rows = v_flex()
            .id("schedule-items")
            .pl(px(visual::TOOL_CONTENT_LEFT))
            .pr_2()
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .gap_1();
        let mut count = 0;
        let muted = cx.theme().muted_foreground;
        let data = self.data.as_deref().unwrap_or_default();
        if let Page::Timer(user) = self.page {
            for (i, fields) in timers(data).into_iter().enumerate() {
                if !fields.values().any(|v| v.to_lowercase().contains(&query)) {
                    continue;
                }
                let get = |key: &str| {
                    fields
                        .get(key)
                        .map(String::as_str)
                        .filter(|v| !v.is_empty())
                        .unwrap_or("—")
                };
                let id = get("Id").to_owned();
                let active = get("ActiveState") == "active";
                let mut line = h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(div().flex_1().min_w(px(140.)).truncate().child(id.clone()))
                    .child(
                        div()
                            .when(active, |d| d.text_color(cx.theme().success))
                            .when(get("ActiveState") == "failed", |d| {
                                d.text_color(cx.theme().danger)
                            })
                            .child(get("SubState").to_owned()),
                    )
                    .child(
                        div()
                            .text_color(muted)
                            .child(get("UnitFileState").to_owned()),
                    );
                let mut actions = vec![if active {
                    ("stop", tr("停止", "Stop"))
                } else {
                    ("start", tr("启动", "Start"))
                }];
                match get("UnitFileState") {
                    "enabled" => actions.push(("disable", tr("禁用自启", "Disable"))),
                    "disabled" => actions.push(("enable", tr("启用自启", "Enable"))),
                    _ => {}
                }
                for (verb, label) in actions {
                    let id = id.clone();
                    line = line.child(
                        Button::new((verb, i))
                            .small()
                            .outline()
                            .label(label)
                            .disabled(locked)
                            .on_click(cx.listener(move |p, _, w, cx| {
                                let command = format!(
                                    "{} {verb} -- {}",
                                    services::ctl(user),
                                    shell_quote(&id)
                                );
                                let scope = if user {
                                    tr("当前用户", "Current user")
                                } else {
                                    tr("系统", "System")
                                };
                                let note = if matches!(verb, "enable" | "disable") {
                                    tr(
                                        "只修改自启，不改变当前运行状态。",
                                        "Only changes automatic activation.",
                                    )
                                } else {
                                    tr(
                                        "只改变定时器状态，不直接启停关联服务。",
                                        "Changes the timer state only.",
                                    )
                                };
                                p.confirm(
                                    format!("{label} {id}?"),
                                    format!("{scope} · {note}"),
                                    Change::Timer(command),
                                    w,
                                    cx,
                                );
                            })),
                    );
                }
                let target = get("Triggers")
                    .split_whitespace()
                    .find(|s| s.ends_with(".service"))
                    .unwrap_or(&id)
                    .to_owned();
                let trigger = target.clone();
                line = line.child(
                    Button::new(("timer-log", i))
                        .small()
                        .ghost()
                        .label(tr("日志", "Logs"))
                        .on_click(cx.listener(move |p, _, _, cx| {
                            if let Err(e) = crate::docker_session::remote_logs(
                                p.term.clone(),
                                target.clone(),
                                Some(user),
                                cx,
                            ) {
                                p.status = e.to_string();
                                cx.notify()
                            }
                        })),
                );
                let next = get("NextElapseUSecRealtime");
                let last = get("LastTriggerUSec");
                let schedule = ["TimersCalendar", "TimersMonotonic"]
                    .into_iter()
                    .map(get)
                    .filter(|s| *s != "—")
                    .collect::<Vec<_>>()
                    .join(" · ");
                let key = format!("timer-{user}-{id}");
                rows = rows.child(
                    v_flex()
                        .id(("timer-item", i))
                        .map(|el| {
                            visual::list_row(el, self.selected_job.as_ref() == Some(&key), cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_job = Some(key.clone());
                            cx.notify();
                        }))
                        .p_2()
                        .gap_1()
                        .rounded_md()
                        .child(line)
                        .child(div().text_color(muted).child(format!(
                            "{} {next}     {} {last}",
                            tr("下次", "Next"),
                            tr("上次", "Last")
                        )))
                        .child(
                            div()
                                .text_xs()
                                .text_color(muted)
                                .child(format!("{trigger} · {schedule}")),
                        ),
                );
                count += 1;
            }
        } else {
            let mut source = "";
            for (i, line) in data.split_terminator('\n').enumerate() {
                if self.page == Page::SystemCron
                    && let Some(path) = line.strip_prefix("# /etc/")
                {
                    source = path;
                    continue;
                }
                let Some((when, command)) = job(line) else {
                    continue;
                };
                if !line.to_lowercase().contains(&query) && !source.to_lowercase().contains(&query)
                {
                    continue;
                }
                let disabled = line.starts_with(OFF);
                let mut row = h_flex()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .child(div().w(px(118.)).child(when.to_owned()))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(command.to_owned()),
                    );
                if self.page == Page::SystemCron {
                    row = row.child(div().text_color(muted).child(format!("/etc/{source}")));
                } else {
                    if disabled {
                        row = row.child(div().text_color(muted).child(tr("已停用", "Disabled")))
                    }
                    row = row.child(
                        Button::new(("edit-job", i))
                            .small()
                            .ghost()
                            .disabled(locked)
                            .label(tr("编辑", "Edit"))
                            .on_click(cx.listener(move |p, _, w, cx| p.edit(Some(i), w, cx))),
                    );
                    for (verb, label) in [
                        (
                            "toggle",
                            if disabled {
                                tr("启用", "Enable")
                            } else {
                                tr("停用", "Disable")
                            },
                        ),
                        ("delete", tr("删除", "Delete")),
                    ] {
                        row = row.child(
                            Button::new((verb, i))
                                .small()
                                .ghost()
                                .disabled(locked)
                                .label(label)
                                .on_click(cx.listener(move |p, _, w, cx| {
                                    let Some(base) = &p.data else { return };
                                    let Some(old) = base.split_terminator('\n').nth(i) else {
                                        return;
                                    };
                                    let replacement = if verb == "delete" {
                                        None
                                    } else {
                                        Some(
                                            old.strip_prefix(OFF)
                                                .map(str::to_owned)
                                                .unwrap_or_else(|| format!("{OFF}{old}")),
                                        )
                                    };
                                    let new = replace(base, Some(i), replacement.as_deref());
                                    p.confirm(
                                        format!("{label} Cron?"),
                                        old.to_owned(),
                                        Change::Cron(base.clone(), new),
                                        w,
                                        cx,
                                    );
                                })),
                        );
                    }
                }
                count += 1;
                let key = format!("cron-{source}-{i}-{line}");
                rows = rows.child(
                    row.id(("cron-item", i))
                        .min_h(px(28.))
                        .items_center()
                        .map(|el| {
                            visual::list_row(el, self.selected_job.as_ref() == Some(&key), cx)
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_job = Some(key.clone());
                            cx.notify();
                        })),
                );
            }
        }
        v_flex().size_full().gap_1().text_sm().child(operations_bar(cx)
            .child(div().text_xs().text_color(muted).child(format!("{count} {}",tr("个任务","tasks"))))
            .child(tool_search(&self.search,"schedule-search",cx).w(px(190.))).child(bar.flex_1().min_w(px(300.))))
            .when(self.page==Page::SystemCron,|v|v.child(div().text_xs().text_color(muted).child(tr("只读 · /etc/crontab 和 /etc/cron.d 中可读取的任务，命令前为执行用户。","Read only · Visible jobs in /etc/crontab and /etc/cron.d, with user before command."))))
            .when(!self.status.is_empty(),|v|v.child(div().text_color(muted).child(self.status.clone())))
            .when(count==0&&self.data.is_some(),|v|v.child(div().text_color(muted).child(tr("暂无匹配任务","No matching tasks"))))
            .child(rows).into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{OFF, job, replace, timers};
    #[test]
    fn cron_preserves_unrelated_lines() {
        let old = "# note\nMAILTO = ops@example.com\n\n@reboot echo hello\n0\t3 * * * echo a=b\n";
        for line in old.lines().take(3) {
            assert!(job(line).is_none())
        }
        assert_eq!(
            job(old.lines().nth(4).unwrap()),
            Some(("0\t3 * * *", "echo a=b"))
        );
        let off = format!("{OFF}@reboot echo hello");
        let disabled = replace(old, Some(3), Some(&off));
        assert_eq!(job(&off), Some(("@reboot", "echo hello")));
        assert_eq!(replace(&disabled, Some(3), Some("@reboot echo hello")), old);
        assert_eq!(replace("@daily echo x\n", Some(0), None), "");
        assert_eq!(replace("", None, Some("@hourly date")), "@hourly date\n");
        assert!(job("0 1 * * *").is_none());
    }
    #[test]
    fn scope_and_timer_validation() {
        let t = timers(
            "Id=foo@1.timer\nTriggers=foo.service\nTimersCalendar={ OnCalendar=daily }\n\nId=-bad.timer\n\nId=oops;echo.timer\n\nId=web.service\n",
        );
        assert_eq!(t.len(), 1);
        assert_eq!(t[0]["Triggers"], "foo.service");
        let cmd = super::services::unit_list(true, "timer", super::PROPS);
        assert!(
            cmd.contains("--user")
                && cmd.contains("--type=timer")
                && !cmd.contains("--type=service")
        );
    }
    #[cfg(unix)]
    #[test]
    fn isolated_install_rejects_stale_or_short_uploads() {
        use std::{
            fs,
            io::Write,
            os::unix::fs::PermissionsExt,
            process::{Command, Stdio},
        };
        let tmp = tempfile::tempdir().unwrap();
        let table = tmp.path().join("table");
        let tool = tmp.path().join("crontab");
        fs::write(
            &tool,
            "#!/bin/sh\nif [ \"$1\" = -l ]; then cat \"$TABLE\"; else cp \"$1\" \"$TABLE\"; fi\n",
        )
        .unwrap();
        fs::set_permissions(&tool, fs::Permissions::from_mode(0o755)).unwrap();
        let run = |base: &str, new: &str, extra: usize| {
            let mut cmd = Command::new("sh")
                .args([
                    "-c",
                    &super::save_command(base.len(), base.len() + new.len() + extra),
                ])
                .env("PATH", format!("{}:/bin:/usr/bin", tmp.path().display()))
                .env("TABLE", &table)
                .env("TMPDIR", tmp.path())
                .stdin(Stdio::piped())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap();
            cmd.stdin
                .take()
                .unwrap()
                .write_all(format!("{base}{new}").as_bytes())
                .unwrap();
            cmd.wait_with_output().unwrap()
        };
        fs::write(&table, "").unwrap();
        let first = "@daily echo '中文'\n";
        assert!(run("", first, 0).status.success());
        assert_eq!(fs::read_to_string(&table).unwrap(), first);
        let conflict = run("", "@daily date\n", 0);
        assert!(
            !conflict.status.success()
                && String::from_utf8_lossy(&conflict.stderr).contains("WQ_CRON_CHANGED")
        );
        assert!(!run(first, "", 1).status.success());
        assert_eq!(fs::read_to_string(&table).unwrap(), first);
        assert!(run(first, "", 0).status.success());
        assert_eq!(fs::read_to_string(&table).unwrap(), "");
        assert_eq!(fs::read_dir(tmp.path()).unwrap().count(), 2);
    }
}
