use super::*;
use gpui_kit::{AppContext as _, WeakEntity};
use wqshell_ssh::{Forward, SessionWriter};

pub(super) struct Tunnel(SessionWriter, u64);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.stop_forward(self.1);
    }
}

pub(super) struct ProxyShell {
    pub view: Entity<TerminalView>,
    _tunnel: Tunnel,
    _observer: Subscription,
}

fn shell_command(port: u16, socks: bool) -> String {
    let scheme = if socks { "socks5h" } else { "http" };
    let url = format!("{scheme}://127.0.0.1:{port}");
    format!(
        r#"exec env http_proxy={url} https_proxy={url} HTTP_PROXY={url} HTTPS_PROXY={url} all_proxy={url} ALL_PROXY={url} "$SHELL" -i"#
    )
}

async fn open(
    writer: SessionWriter,
    endpoint: (std::net::SocketAddr, bool),
) -> anyhow::Result<(Tunnel, wqshell_ssh::Session)> {
    let (id, reply) = writer.start_forward(Forward::TerminalProxy(endpoint.0))?;
    let tunnel = Tunnel(writer, id);
    let port = reply.await??;
    let session = tunnel
        .0
        .exec_pty(shell_command(port, endpoint.1))?
        .await??;
    Ok((tunnel, session))
}

impl TerminalView {
    pub(super) fn toggle_proxy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(parent) = &self.proxy_parent {
            let _ = parent.update(cx, |parent, cx| {
                parent.proxy_shell = None;
                parent.focus(window, cx);
                cx.notify();
            });
            return;
        }
        if self.proxy_pending || self.proxy_shell.is_some() {
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            return;
        };
        let generation = self.terminal.read(cx).session_generation();
        self.proxy_pending = true;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let endpoint = executor
                    .spawn(async { crate::sync::proxy::Settings::terminal_endpoint() })
                    .await?;
                open(writer, endpoint).await
            }
            .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.proxy_pending = false;
                cx.notify();
                let original = this.terminal.read(cx);
                if original.session_generation() != generation || !original.is_connected() {
                    return;
                }
                let (tunnel, session) = match result {
                    Ok(pair) => pair,
                    Err(error) => {
                        let detail = match error.to_string().as_str() {
                            "Cannot verify remote loopback listener. Check ss and GatewayPorts." =>
                                t!("Cannot verify remote loopback listener. Check ss and GatewayPorts.").into_owned(),
                            _ => format!("{error:#}"),
                        };
                        window.push_notification(
                            format!("{} {detail}", t!("Could not start terminal proxy.")),
                            cx,
                        );
                        return;
                    }
                };
                let palette = original.palette();
                let terminal = cx.new(|_| {
                    let mut term = Terminal::new(80, 24);
                    term.set_palette(palette);
                    term
                });
                Terminal::attach(&terminal, session, cx);
                let parent: WeakEntity<TerminalView> = cx.entity().downgrade();
                let child = cx.new(|cx| {
                    let mut child = TerminalView::new(this.host.clone(), terminal.clone(), cx);
                    child.proxy_parent = Some(parent);
                    child.focus_handle = this.focus_handle.clone();
                    child.set_terminal_font(
                        this.font_family.clone(),
                        this.font_size,
                        this.line_height,
                        cx,
                    );
                    child.chinese_font_family = this.chinese_font_family.clone();
                    child.set_terminal_visuals(
                        this.visuals.clone(),
                        this.background_image.clone(),
                        cx,
                    );
                    child.set_terminal_interaction(
                        this.cursor_style,
                        this.cursor_blinking,
                        this.highlights.clone(),
                        cx,
                    );
                    child
                });
                let observer = cx.observe(&terminal, |this, term, cx| {
                    if !term.read(cx).is_connected() {
                        this.proxy_shell = None;
                        cx.notify();
                    }
                });
                this.proxy_shell = Some(ProxyShell {
                    view: child,
                    _tunnel: tunnel,
                    _observer: observer,
                });
                this.focus(window, cx);
            });
        })
        .detach();
    }
}

#[test]
fn shell_only_receives_remote_loopback_url() {
    for (socks, scheme) in [(true, "socks5h"), (false, "http")] {
        let command = shell_command(12345, socks);
        assert_eq!(
            command
                .matches(&format!("={scheme}://127.0.0.1:12345"))
                .count(),
            6
        );
    }
}
