use super::*;
use crate::monitor::detail::tr;
use gpui_kit::component::{input::Input, scroll::ScrollableElement as _};
use wqshell_ssh::TmuxTarget;

const FORMAT: &str = "#{pid}\t#{session_id}\t#{session_created}\t#{session_windows}\t#{session_attached}\t#{session_name}";
const CHECK: &str = "command -v tmux >/dev/null 2>&1 || { echo WQ_NO_TMUX; exit 0; }";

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
        let title = format!("{} · {}", t!("Persistent sessions (tmux)"), tab.host.name);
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
                status: String::new(),
            };
            m.refresh(None, w, cx);
            m
        });
        w.open_dialog(cx, move |d, _, _| {
            let manager = manager.clone();
            crate::overlay::panel(d)
                .title(title.clone())
                .width(px(560.))
                .content(move |body, _, _| body.child(manager.clone()))
        });
    }
    fn attach_tmux(&mut self, host: Host, session: Session, cx: &mut Context<Self>) {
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
        self.status = tr("正在读取…", "Working…").into();
        cx.notify();
        let handle = w.window_handle();
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |weak, cx| {
            let result = await_remote_output(rx, timer).await;
            let _ = handle.update(cx, |_, w, cx| {
                let _ = weak.update(cx, |m, cx| {
                    m.busy = false;
                    m.missing = false;
                    cx.notify();
                    if !m.valid(cx) {
                        return;
                    }
                    match result {
                        Ok(text) if text.trim() == "WQ_NO_TMUX" => {
                            m.missing = true;
                            m.sessions.clear();
                            m.status = tr(
                                "远端未找到 tmux，请安装后刷新。",
                                "tmux was not found on the server. Install it and refresh.",
                            )
                            .into();
                        }
                        Ok(text) => {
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
                                        tr("暂无持久会话", "No persistent sessions")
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
        let mut list = v_flex()
            .id("tmux-list")
            .gap_1()
            .max_h((w.viewport_size().height - px(260.)).clamp(px(90.), px(340.)))
            .overflow_y_scrollbar();
        for (i, session) in self.sessions.iter().enumerate() {
            let item = session.clone();
            list = list.child(
                h_flex()
                    .gap_2()
                    .py_1()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .truncate()
                            .child(session.name.clone()),
                    )
                    .child(div().text_color(muted).child(format!(
                        "{} {} · {} {}",
                        session.windows,
                        tr("窗口", "windows"),
                        session.attached,
                        tr("已连接", "attached")
                    )))
                    .child(
                        Button::new(("tmux-attach", i))
                            .small()
                            .outline()
                            .disabled(disabled)
                            .label(if session.attached == 0 {
                                tr("恢复", "Resume")
                            } else {
                                tr("连接", "Attach")
                            })
                            .on_click(
                                cx.listener(move |m, _, w, cx| m.attach(item.clone(), w, cx)),
                            ),
                    ),
            );
        }
        v_flex().gap_3().text_sm()
            .child(div().text_color(muted).child(tr("关闭标签后，任务会在远端继续运行。退出最后一个 shell 会结束会话。","Closing the tab leaves tasks running remotely. Exiting the last shell ends the session.")))
            .child(h_flex().gap_2()
                .child(div().flex_1().min_w_0().child(Input::new(&self.input)))
                .child(Button::new("tmux-create").primary().disabled(disabled||self.missing).label(tr("新建并连接","Create & attach")).on_click(cx.listener(|m,_,w,cx|{
                    let name=m.input.read(cx).value().trim().to_string();
                    m.refresh(Some(name),w,cx);
                })))
                .child(Button::new("tmux-refresh").ghost().disabled(disabled).label(t!("Refresh")).on_click(cx.listener(|m,_,w,cx|m.refresh(None,w,cx)))))
            .when(!self.status.is_empty()||!valid,|v|v.child(div().text_color(muted).child(if valid{self.status.clone()}else{t!("Disconnected").into_owned()})))
            .child(list)
    }
}

#[cfg(test)]
mod tests {
    use super::{command, parse};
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
