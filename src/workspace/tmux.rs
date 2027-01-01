use super::*;
use crate::monitor::detail::tr;
use gpui_kit::component::{input::Input, scroll::ScrollableElement as _};
use wqshell_ssh::TmuxTarget;

const FORMAT: &str = "#{pid}\t#{session_id}\t#{session_created}\t#{session_windows}\t#{session_attached}\t#{session_name}";
const CHECK: &str = r#"if ! command -v tmux >/dev/null 2>&1; then
    for tool in apt-get dnf yum apk pacman zypper; do
        if command -v "$tool" >/dev/null 2>&1; then echo "WQ_NO_TMUX $tool"; exit 0; fi
    done
    echo WQ_NO_TMUX
    exit 0
fi"#;

fn install_hint(tool: &str, root: bool) -> Option<String> {
    let cmd = match tool {
        "apt-get" => "apt-get install tmux",
        "yum" => "yum install tmux",
        "dnf" => "dnf install tmux",
        "apk" => "apk add tmux",
        "pacman" => "pacman -S tmux",
        "zypper" => "zypper install tmux",
        _ => return None,
    };
    Some(if root {
        cmd.to_string()
    } else {
        format!("sudo {cmd}")
    })
}

#[derive(Clone)]
pub(super) struct Session {
    pub(super) target: TmuxTarget,
    pub(super) name: String,
    windows: u32,
    attached: u32,
}
fn parse(line: &str) -> Option<Session> {
    let mut parts = line.splitn(6, '\t');
    let target = TmuxTarget {
        server_pid: parts.next()?.parse().ok()?,
        session_id: parts.next()?.strip_prefix('$')?.parse().ok()?,
        created: parts.next()?.parse().ok()?,
    };
    let windows = parts.next()?.parse().ok()?;
    let attached = parts.next()?.parse().ok()?;
    let name = parts.next()?.trim_end_matches('\r');
    if name.is_empty()
        || name.chars().any(char::is_control)
        || target.server_pid == 0
        || windows == 0
    {
        return None;
    }
    Some(Session {
        target,
        name: name.into(),
        windows,
        attached,
    })
}
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('-')
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, '-' | '_'))
}
fn command(new: Option<&str>) -> Option<String> {
    let format = shell_quote(FORMAT);
    match new {
        Some(name) if valid_name(name) => Some(format!(
            "{CHECK}\nexec tmux -u new-session -d -P -F {format} -s {}",
            shell_quote(name)
        )),
        Some(_) => None,
        None => Some(format!(
            r#"{CHECK}
out=$(LC_ALL=C tmux -u list-sessions -F {format} 2>&1) && {{ printf '%s\n' "$out"; exit 0; }}
case "$out" in
    "no server running"*|"failed to connect to server"*": No such file or directory"|"error connecting to "*": No such file or directory"|"error connecting to "*" (No such file or directory)"|"no sessions") exit 0;;
    *) printf '%s\n' "$out" >&2; exit 1;;
esac"#
        )),
    }
}
struct Manager {
    owner: WeakEntity<Workspace>,
    terminal: Entity<Terminal>,
    host: Host,
    generation: u64,
    input: Entity<InputState>,
    sessions: Vec<Session>,
    busy: bool,
    missing: bool,
    install: Option<String>,
    copied: bool,
    status: String,
}
impl Workspace {
    pub(super) fn open_tmux_manager(&self, id: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.iter().find(|t| t.id == id) else {
            return;
        };
        let TabState::Open(view) = &tab.state else {
            return;
        };
        let terminal = view.read(cx).terminal.clone();
        if !terminal.read(cx).is_connected() {
            return;
        }
        let owner = cx.weak_entity();
        let title = format!("{} · tmux", t!("Persistent terminal"));
        let manager = cx.new(|cx| {
            let input = cx.new(|cx| {
                InputState::new(w, cx)
                    .placeholder(tr("会话名称，如 build", "Session name, e.g. build"))
            });
            let mut m = Manager {
                owner,
                generation: terminal.read(cx).session_generation(),
                terminal,
                host: tab.host.clone(),
                input,
                sessions: vec![],
                busy: false,
                missing: false,
                install: None,
                copied: false,
                status: String::new(),
            };
            m.refresh(None, w, cx);
            m
        });
        w.open_dialog(cx, move |d, w, cx| {
            let manager = manager.clone();
            crate::overlay::panel(d)
                .title(title.clone())
                .centered()
                .bg(visual::detail_canvas(cx))
                .width(px(590.).min((w.viewport_size().width - px(48.)).max(px(160.))))
                .content(move |body, _, _| body.child(manager.clone()))
        });
    }
    pub(super) fn attach_tmux(&mut self, host: Host, session: Session, cx: &mut Context<Self>) {
        if let Some(index) = self.tabs.iter().position(|t| {
            t.host == host && t.tmux.as_ref().is_some_and(|s| s.target == session.target)
        }) {
            let tab = &self.tabs[index];
            let id = tab.id;
            let retry = match &tab.state {
                TabState::Open(view) => matches!(
                    view.read(cx).terminal.read(cx).status,
                    TerminalStatus::Disconnected { .. }
                ),
                TabState::Connecting => false,
                _ => true,
            };
            self.tabs[index].tmux = Some(session);
            self.activate_tab(index, cx);
            if retry {
                self.reconnect_terminal(id, cx)
            }
            return;
        }
        let id = self.push_connecting_tab(host, TabKind::Terminal);
        self.tabs.last_mut().unwrap().tmux = Some(session);
        self.active_tab = Some(self.tabs.len() - 1);
        self.tool_states.entry(id).or_default();
        self.start_connect(id, cx);
        self.sync_monitor(cx);
        cx.notify();
    }
}
impl Manager {
    fn valid(&self, cx: &App) -> bool {
        let term = self.terminal.read(cx);
        term.is_connected() && term.session_generation() == self.generation
    }
    fn attach(&self, session: Session, w: &mut Window, cx: &mut Context<Self>) {
        if !self.valid(cx) {
            return;
        }
        let host = self.host.clone();
        w.close_dialog(cx);
        let _ = self
            .owner
            .update(cx, |ws, cx| ws.attach_tmux(host, session, cx));
    }
    fn refresh(&mut self, new: Option<String>, w: &mut Window, cx: &mut Context<Self>) {
        if self.busy || !self.valid(cx) {
            return;
        }
        let Some(cmd) = command(new.as_deref()) else {
            self.status = tr(
                "名称可用汉字、字母、数字、下划线和短横线，不能以短横线开头，最多 64 字节。",
                "Use letters, numbers, underscores or hyphens, no leading hyphen, up to 64 bytes.",
            )
            .into();
            cx.notify();
            return;
        };
        let Some(rx) = self
            .terminal
            .read(cx)
            .session_writer()
            .and_then(|writer| writer.exec_with_diagnostics(cmd, true).ok())
        else {
            self.status = t!("Disconnected").into_owned();
            cx.notify();
            return;
        };
        self.busy = true;
        self.copied = false;
        self.status = tr("正在读取…", "Working…").into();
        cx.notify();
        let handle = w.window_handle();
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |weak, cx| {
            let result = await_remote_output(rx, timer).await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = weak.update(cx, |m, cx| {
                    m.busy = false;

                    cx.notify();
                    if !m.valid(cx) {
                        return;
                    }
                    match result {
                        Ok(text)
                            if text.trim() == "WQ_NO_TMUX"
                                || text.trim().starts_with("WQ_NO_TMUX ") =>
                        {
                            m.missing = true;
                            m.install = install_hint(
                                text.trim().strip_prefix("WQ_NO_TMUX ").unwrap_or(""),
                                m.host.username == "root",
                            );
                            m.sessions.clear();
                            m.status.clear();
                        }
                        Ok(text) => {
                            m.missing = false;
                            m.install = None;
                            let mut sessions = text.lines().filter_map(parse).collect::<Vec<_>>();
                            if let Some(name) = new {
                                if sessions.len() == 1 && sessions[0].name == name {
                                    m.attach(sessions.remove(0), w, cx)
                                } else {
                                    m.status = tr(
                                        "未能确认新会话，请刷新列表。",
                                        "Could not verify the new session. Refresh the list.",
                                    )
                                    .into();
                                }
                            } else {
                                m.status = if sessions.is_empty() {
                                    if text.trim().is_empty() {
                                        ""
                                    } else {
                                        tr(
                                            "无法解析 tmux 会话列表",
                                            "Could not read the tmux session list",
                                        )
                                    }
                                } else {
                                    ""
                                }
                                .into();
                                m.sessions = sessions;
                            }
                        }
                        Err(e) => {
                            m.status = if e.to_string().contains("duplicate session") {
                                tr(
                                    "会话已存在，请刷新后选择连接。",
                                    "Session already exists. Refresh and attach.",
                                )
                                .into()
                            } else {
                                e.to_string()
                            }
                        }
                    }
                });
            });
        })
        .detach();
    }
}
impl Render for Manager {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let valid = self.valid(cx);
        let disabled = self.busy || !valid;
        let muted = cx.theme().muted_foreground;
        let caption = || div().text_xs().text_color(muted);
        let refresh = Button::new("tmux-refresh")
            .small()
            .ghost()
            .icon(IconName::RefreshCw)
            .tooltip(t!("Refresh"))
            .accessibility_label(t!("Refresh"))
            .disabled(disabled)
            .on_click(cx.listener(|m, _, w, cx| m.refresh(None, w, cx)));
        let head = h_flex()
            .gap_2()
            .child(Icon::new(IconName::Terminal).text_color(cx.theme().primary))
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .truncate()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child(format!("{} · {}", self.host.name, self.host.username)),
            )
            .child(refresh);
        let mut body = v_flex()
            .id("tmux-manager")
            .gap_3()
            .text_sm()
            .max_h((w.viewport_size().height - px(150.)).max(px(110.)))
            .overflow_y_scrollbar()
            .child(head);
        if !valid {
            return body.child(t!("Disconnected"));
        }
        let empty = self.sessions.is_empty();
        if empty {
            let headline = tr(
                "断开 SSH 后，让任务继续运行",
                "Keep tasks running after SSH disconnects",
            );
            let start = tr(
                "先新建持久终端，再在新标签里运行编译、备份等长任务。已有命令不会自动迁入 tmux。",
                "Create a persistent terminal first, then start your build or backup in its new tab. Existing commands stay in the original shell.",
            );
            let resume = tr(
                "关闭标签即可分离。用同一账号重连这台主机，在这里选择「恢复」。",
                "Close the tab to detach. Reconnect to this host with the same account and choose Resume here.",
            );
            let intro = visual::detail_section(cx)
                .gap_2()
                .child(div().font_weight(FontWeight::SEMIBOLD).child(headline))
                .child(start)
                .child(resume);
            body = body.child(intro);
        }
        if self.missing {
            let mut help = visual::detail_section(cx)
                .gap_2()
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(tr("远端未找到 tmux", "tmux not found on this host")),
                )
                .child(tr(
                    "请在远端安装 tmux，或联系管理员。安装后点击右上角刷新。",
                    "Install tmux on the remote host or ask its administrator, then refresh above.",
                ));
            if let Some(cmd) = &self.install {
                help = help.child(
                    h_flex()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .font(font(cx.theme().mono_font_family.clone()))
                                .child(cmd.clone()),
                        )
                        .child(
                            Button::new("tmux-copy")
                                .small()
                                .outline()
                                .icon(IconName::Copy)
                                .label(if self.copied {
                                    tr("已复制", "Copied")
                                } else {
                                    tr("复制命令", "Copy command")
                                })
                                .on_click(cx.listener(|m, _, _, cx| {
                                    if let Some(cmd) = &m.install {
                                        cx.write_to_clipboard(ClipboardItem::new_string(
                                            cmd.clone(),
                                        ));
                                        m.copied = true;
                                        cx.notify();
                                    }
                                })),
                        ),
                );
            }
            body = body.child(help);
        } else {
            if !empty {
                if self.sessions.iter().any(|s| s.attached > 0) {
                    body = body.child(caption().child(tr(
                        "共享接入时，所有已连接的客户端都能看到输入和输出。",
                        "When you join, all attached clients share input and output.",
                    )));
                }
                let mut list = v_flex()
                    .id("tmux-list")
                    .gap_2()
                    .max_h((w.viewport_size().height - px(380.)).clamp(px(110.), px(310.)))
                    .overflow_y_scrollbar();
                for (i, session) in self.sessions.iter().enumerate() {
                    let item = session.clone();
                    let attached = session.attached > 0;
                    let local = self.owner.upgrade().is_some_and(|ws| {
                        ws.read(cx).tabs.iter().any(|t| {
                            t.host == self.host
                                && t.tmux.as_ref().is_some_and(|s| s.target == session.target)
                                && matches!(&t.state, TabState::Open(v) if v.read(cx).terminal.read(cx).is_connected())
                        })
                    });
                    let label = if local {
                        tr("定位", "Show tab")
                    } else if attached {
                        tr("共享接入", "Join")
                    } else {
                        tr("恢复", "Resume")
                    };
                    let state = if attached {
                        format!("{} {}", tr("已连接", "Attached"), session.attached)
                    } else {
                        tr("已分离", "Detached").into()
                    };
                    let mut meta = format!(
                        "{state} · {} {}",
                        session.windows,
                        if session.windows == 1 {
                            tr("窗口", "window")
                        } else {
                            tr("窗口", "windows")
                        }
                    );
                    if let Ok(ts) = i64::try_from(session.target.created)
                        && let Some(when) = chrono::DateTime::from_timestamp(ts, 0)
                    {
                        meta.push_str(&format!(
                            " · {} {}",
                            tr("创建于", "Created"),
                            when.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M")
                        ));
                    }
                    let info = v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(
                            div()
                                .truncate()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(session.name.clone()),
                        )
                        .child(caption().child(meta));
                    let action = Button::new(("tmux-attach", i))
                        .small()
                        .outline()
                        .disabled(disabled)
                        .label(label)
                        .on_click(cx.listener(move |m, _, w, cx| m.attach(item.clone(), w, cx)));
                    list = list.child(
                        h_flex()
                            .gap_2()
                            .py_1()
                            .child(div().size(px(7.)).rounded_full().bg(if attached {
                                cx.theme().success
                            } else {
                                muted
                            }))
                            .child(info)
                            .child(action),
                    );
                }
                body = body.child(visual::detail_section(cx).child(list));
            }
            let create = Button::new("tmux-create")
                .primary()
                .icon(IconName::Plus)
                .disabled(disabled)
                .label(tr("新建持久终端", "New terminal"))
                .on_click(cx.listener(|m, _, w, cx| {
                    let name = m.input.read(cx).value().trim().to_string();
                    m.refresh(Some(name), w, cx);
                }));
            body = body.child(
                h_flex()
                    .gap_2()
                    .flex_none()
                    .child(div().flex_1().min_w_0().child(Input::new(&self.input)))
                    .child(create),
            );
        }
        if !self.status.is_empty() {
            body = body.child(
                div()
                    .text_xs()
                    .text_color(if self.busy { muted } else { cx.theme().danger })
                    .child(self.status.clone()),
            );
        }
        body.child(caption().child(tr(
            "退出最后一个 Shell 或重启服务器会结束 tmux 会话。",
            "Exiting the last shell or rebooting the server ends the tmux session.",
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::{command, install_hint, parse};
    #[test]
    fn only_known_package_managers_offer_copyable_hints() {
        assert_eq!(
            install_hint("apt-get", false).as_deref(),
            Some("sudo apt-get install tmux")
        );
        assert_eq!(install_hint("apk", true).as_deref(), Some("apk add tmux"));
        assert_eq!(install_hint("dnf; id", false), None);
        assert!(!command(None).unwrap().contains("install tmux"));
    }
    #[test]
    fn names_are_validated_before_creation() {
        for s in [
            "", "-d", "$1", "a:b", "a.b", "x\nexit", "a;id", "a'b", "$(id)",
        ] {
            assert!(command(Some(s)).is_none());
        }
        assert!(
            command(Some("测试_build-2"))
                .unwrap()
                .contains(" -s '测试_build-2'")
        );
        assert!(!command(None).unwrap().contains("new-session"));
    }
    #[test]
    fn renamed_sessions_keep_identity() {
        let original = parse("10\t$1\t300\t2\t0\tbuild").unwrap();
        let renamed = parse("10\t$1\t300\t3\t2\tnew build").unwrap();
        assert_eq!(original.target, renamed.target);
        assert_ne!(
            original.target,
            parse("10\t$2\t300\t3\t2\tbuild").unwrap().target
        );
        assert_ne!(
            original.target,
            parse("11\t$1\t301\t1\t0\tbuild").unwrap().target
        );
        assert!(parse("10\t$1;id\t300\t2\t0\tname").is_none());
        assert!(parse("10\t$0\t1\t1\t0\tbad\u{1b}").is_none());
    }
}

#[cfg(test)]
mod ui_tests {
    use super::{Host, InputState, Manager, Root, Store, Terminal, Workspace, install_hint, parse};
    use gpui_kit::{AppContext as _, TestAppContext, px, size, test::TestWindowExt as _};
    use std::sync::Arc;
    use wqshell_hosts::MemorySecretStore;

    #[gpui_kit::test]
    fn tmux_empty_missing_and_long_lists(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(940.), px(720.)), |w, cx| {
            let ws = cx.new(|cx| {
                Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    w,
                    cx,
                )
            });
            workspace = Some(ws.clone());
            Root::new(ws, w, cx)
        });
        cx.update_window(handle.into(), |_, w, cx| {
            use gpui_kit::component::WindowExt as _;
            let ws = workspace.unwrap();
            let terminal = cx.new(|_| Terminal::new(80, 24));
            let input = cx.new(|cx| InputState::new(w, cx));
            let manager = cx.new(|cx| Manager {
                owner: ws.downgrade(),
                generation: terminal.read(cx).session_generation(),
                terminal,
                host: Host::new("test", "host", "me"),
                input,
                sessions: vec![],
                busy: false,
                missing: false,
                install: None,
                copied: false,
                status: String::new(),
            });
            let panel = manager.clone();
            w.open_dialog(cx, move |d, _, _| {
                let panel = panel.clone();
                crate::overlay::panel(d)
                    .width(px(590.))
                    .content(move |body, _, _| gpui_kit::ParentElement::child(body, panel.clone()))
            });
            w.render_frame(cx);
            assert!(w.find("tmux-create").visible());
            manager.update(cx, |m, cx| {
                m.missing = true;
                m.install = install_hint("apt-get", false);
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.try_find("tmux-create").is_none());
            w.click("tmux-copy", cx);
            assert_eq!(
                cx.read_from_clipboard().unwrap().text().as_deref(),
                Some("sudo apt-get install tmux")
            );
            manager.update(cx, |m, cx| {
                m.missing = false;
                m.sessions = (0..30)
                    .map(|i| parse(&format!("10\t${i}\t300\t1\t1\tbuild-{i}")).unwrap())
                    .collect();
                cx.notify();
            });
            w.render_frame(cx);
            assert!(w.find(("tmux-attach", 0usize)).visible());
            assert!(w.find("tmux-create").visible());
        })
        .unwrap();
    }
}
