use super::*;
use crate::monitor::detail::tr;

// Window-local navigation history. Never retain credentials, terminal bytes or input.
pub(super) struct Closed {
    host: String,
    address: String,
    user: String,
    port: u16,
    alias: Option<String>,
    directory: Option<String>,
    tmux: Option<tmux::Session>,
}
impl Workspace {
    pub(super) fn next_number(&self, host: &Host) -> usize {
        (1..)
            .find(|n| {
                !self
                    .tabs
                    .iter()
                    .any(|t| t.kind == TabKind::Terminal && t.host.id == host.id && t.number == *n)
            })
            .unwrap()
    }
    pub(super) fn remember_closed(&mut self, index: usize, cx: &App) {
        let t = &self.tabs[index];
        if t.kind != TabKind::Terminal {
            return;
        }
        let directory = match &t.state {
            TabState::Open(v) if t.tmux.is_none() => v
                .read(cx)
                .visible_directory(cx)
                .filter(|p| p.starts_with('/') && !p.chars().any(char::is_control)),
            _ => None,
        };
        self.closed.push_front(Closed {
            host: t.host.id.clone(),
            address: t.host.address.clone(),
            user: t.host.username.clone(),
            port: t.host.port,
            alias: t.alias.clone(),
            directory,
            tmux: t.tmux.clone(),
        });
        self.closed.truncate(10);
    }
    pub(super) fn reopen(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        if w.has_active_dialog(cx) {
            return;
        }
        let Some(item) = self.closed.front() else {
            return;
        };
        if let Some(session) = &item.tmux {
            let owner = cx.weak_entity();
            let msg = format!(
                "{} · {}\n{}",
                item.address,
                session.name,
                tr(
                    "其他客户端可能共享此会话的输入和输出。",
                    "Other clients may share this session’s input and output."
                )
            );
            w.open_alert_dialog(cx, move |a, _, _| {
                let owner = owner.clone();
                crate::overlay::alert(a)
                    .title(t!("Reopen closed terminal"))
                    .description(msg.clone())
                    .button_props(
                        DialogButtonProps::default()
                            .show_cancel(true)
                            .ok_text(t!("Reconnect"))
                            .on_ok(move |_, w, cx| {
                                let _ = owner.update(cx, |ws, cx| ws.restore_closed(w, cx));
                                true
                            }),
                    )
            });
        } else {
            self.restore_closed(w, cx)
        }
    }
    fn restore_closed(&mut self, w: &mut Window, cx: &mut Context<Self>) {
        let Some(item) = self.closed.pop_front() else {
            return;
        };
        let Some(host) = self
            .host_panel
            .read(cx)
            .saved_host(&item.host)
            .filter(|h| h.address == item.address && h.username == item.user && h.port == item.port)
            .cloned()
        else {
            w.push_notification(
                tr(
                    "主机已删除或连接信息已更改，请从主机列表重新连接。",
                    "Host removed or changed. Reconnect from the host list.",
                ),
                cx,
            );
            return;
        };
        if let Some(s) = item.tmux {
            let next = self.next_tab_id;
            self.attach_tmux(host, s, cx);
            if let Some(i) = self.terminal_index_by_id(next) {
                self.tabs[i].alias = item.alias;
                self.sync_monitor(cx);
            }
        } else {
            let id = self.push_connecting_tab(host, TabKind::Terminal);
            self.active_tab = Some(self.tabs.len() - 1);
            self.tabs.last_mut().unwrap().alias = item.alias;
            self.tool_states.entry(id).or_default().restore_directory = item.directory;
            self.start_connect(id, cx);
            self.sync_monitor(cx);
            cx.notify();
        }
    }
}
