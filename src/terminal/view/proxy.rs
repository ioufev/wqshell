use super::*;
use crate::sync::proxy::{self, Endpoint};
use gpui_kit::{
    AppContext as _,
    component::{checkbox::Checkbox, dialog::DialogButtonProps},
};
use wqshell_ssh::{Forward, SessionWriter};

pub(super) struct Tunnel(SessionWriter, u64);

impl Drop for Tunnel {
    fn drop(&mut self) {
        let _ = self.0.stop_forward(self.1);
    }
}

pub(super) struct ProxyShell {
    endpoint: Endpoint,
    pub view: Entity<TerminalView>,
    _tunnel: Subscription,
    _observer: Subscription,
}

fn shell_command(port: u16, socks: bool) -> String {
    let scheme = if socks { "socks5h" } else { "http" };
    let url = format!("{scheme}://127.0.0.1:{port}");
    // OpenSSH starts the PTYs as siblings. Only follow a unique login
    // shell on a different PTY. Never splice remote path text into a command.
    let script = format!(
        r#"
if [ -d /proc/self ] && [ "$PPID" -gt 1 ] 2>/dev/null; then
    peer=$(LC_ALL=C ps --ppid "$PPID" -o pid=,tty=,comm= 2>/dev/null |
        awk -v me="$$" -v shell="${{SHELL##*/}}" '$1 != me && $2 ~ /^pts\/[0-9]+$/ {{count++; if ($3 == shell) pid=$1}} END {{if (count==1) print pid}}')
    case "$peer" in
        ""|*[!0-9]*) ;;
        *) cd -P "/proc/$peer/cwd" 2>/dev/null || : ;;
    esac
fi
exec env http_proxy={url} https_proxy={url} HTTP_PROXY={url} HTTPS_PROXY={url} all_proxy={url} ALL_PROXY={url} "$SHELL" -i"#
    );
    format!("exec /bin/sh -c {}", crate::workspace::shell_quote(&script))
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
    pub(crate) fn proxy_endpoint(&self) -> Option<Endpoint> {
        self.proxy_shell.as_ref().map(|s| s.endpoint)
    }

    pub(crate) fn proxy_pending(&self) -> bool {
        self.proxy_pending
    }

    pub(crate) fn request_proxy(
        &mut self,
        endpoint: Option<Endpoint>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.proxy_pending {
            return;
        }
        let stopping = self.proxy_shell.is_some();
        if stopping != endpoint.is_none() {
            return;
        }
        if let Some(endpoint) = endpoint
            && proxy::skip_confirmation()
        {
            self.start_proxy(endpoint, window, cx);
            return;
        }
        let owner = cx.entity().downgrade();
        let generation = self.terminal.read(cx).session_generation();
        let host = self.host.name.clone();
        let skip = Rc::new(std::cell::Cell::new(false));
        let current = self.proxy_endpoint();
        window.open_alert_dialog(cx,move |dialog,_,_|{
            let owner=owner.clone();
            let skip_click=skip.clone();
            let skip_ok=skip.clone();
            let text=if stopping{t!("Exiting stops programs in the temporary shell and returns to the original terminal.")}else{
                t!("This server can use your local proxy through SSH. The temporary shell uses the current directory when available, otherwise the login directory. Other users on this server may also access the proxy.")
            };
            dialog.title(if stopping{t!("Exit proxy shell")}else{t!("Use local proxy")})
              .description(v_flex().gap_2().child(host.clone()).child(proxy::endpoint_label(endpoint.or(current).unwrap())).child(text)
                .when(!stopping,|body|body.child(Checkbox::new("skip-proxy-confirm").checked(skip.get())
                  .label(t!("Do not ask again on this device").into_owned())
                  .on_click(move|checked,window,_|{skip_click.set(*checked);window.refresh();}))))
              .button_props(DialogButtonProps::default().show_cancel(true).cancel_text(t!("Cancel"))
                .ok_text(if stopping{t!("Exit proxy shell")}else{t!("Enable proxy")})
                .on_ok(move|_,window,cx|{
                    let _=owner.update(cx,|this,cx|{
                        if generation!=this.terminal.read(cx).session_generation() || current!=this.proxy_endpoint(){return;}
                        if let Some(endpoint)=endpoint{
                            if skip_ok.get() && let Err(err)=proxy::remember_confirmation(){window.push_notification(err.to_string(),cx);}
                            this.start_proxy(endpoint,window,cx);
                        }else{
                            this.proxy_shell=None;
                            cx.refresh_windows();
                            this.focus(window,cx);
                            cx.notify();
                        }
                    });
                    true
                }))
        });
    }

    fn start_proxy(&mut self, endpoint: Endpoint, window: &mut Window, cx: &mut Context<Self>) {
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
                    .spawn(async move { proxy::Settings::check_endpoint(endpoint) })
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
                let child = cx.new(|cx| {
                    let mut child = TerminalView::new(this.host.clone(), terminal.clone(), cx);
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
                        cx.refresh_windows();
                        cx.notify();
                    }
                });
                cx.refresh_windows();
                this.proxy_shell = Some(ProxyShell {
                    endpoint,
                    view: child,
                    _tunnel: Subscription::new(move || drop(tunnel)),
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

#[gpui_kit::test]
fn proxy_directory_and_history_follow_visible_terminal(cx: &mut gpui_kit::TestAppContext) {
    use gpui_kit::test::TestWindowExt as _;
    cx.update(gpui_kit::init);
    let original = cx.new(|_| Terminal::new(80, 24));
    let proxy = cx.new(|_| Terminal::new(80, 24));
    let host = Host::new("server", "localhost", "user");
    let child = cx.new(|cx| TerminalView::new(host.clone(), proxy.clone(), cx));
    let mut parent = None;
    let handle = cx.open_window(size(px(800.), px(480.)), |_, cx| {
        parent = Some(cx.entity());
        let mut view = TerminalView::new(host, original.clone(), cx);
        view.proxy_shell = Some(ProxyShell {
            endpoint: ("127.0.0.1:7890".parse().unwrap(), false),
            view: child.clone(),
            _observer: cx.observe(&proxy, |_, _, cx| cx.notify()),
            _tunnel: Subscription::new(|| {}),
        });
        view
    });
    let parent = parent.unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        original.update(cx, |t, _| t.feed(b"\x1b[?1049h"));
        let command = "cd -- '/srv/example folder'";
        let output = cx.new(|_| crate::group_task::TerminalOutput {
            command: "echo test".into(),
            bytes: b"test".to_vec(),
            result: None,
        });
        parent.update(cx, |v, cx| {
            assert!(v.enter_history_command(command, true, window, cx).unwrap());
            assert!(!v.enter_history_command("pwd", false, window, cx).unwrap());
            v.show_batch_output(output, cx);
        });
        window.render_frame(cx);
        assert!(window.try_find("terminal-batch-output-text").is_some());
        original.update(cx, |t, _| t.feed(b"\x1b[?1049l"));
        proxy.update(cx, |t, cx| {
            t.feed(b"\x1b[?1049h");
            cx.notify();
        });
        window.render_frame(cx);
        assert!(window.try_find("terminal-batch-output-text").is_none());
        parent.update(cx, |v, cx| {
            assert!(v.enter_history_command(command, true, window, cx).is_err());
            v.proxy_shell = None;
            assert!(v.enter_history_command(command, true, window, cx).unwrap());
        });
    })
    .unwrap();
}

#[cfg(unix)]
#[test]
fn proxy_startup_follows_only_one_known_shell_directory() {
    use std::os::unix::fs::{PermissionsExt, symlink};
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path().canonicalize().unwrap();
    let work = root.join("a path's $(false)");
    std::fs::create_dir(&work).unwrap();
    std::fs::create_dir_all(root.join("proc/self")).unwrap();
    std::fs::create_dir_all(root.join("proc/42")).unwrap();
    symlink(&work, root.join("proc/42/cwd")).unwrap();
    for (name, script) in [("ps", "echo \"$PEERS\""), ("bash", "pwd -P")] {
        let path = root.join(name);
        std::fs::write(&path, format!("#!/bin/sh\n{script}\n")).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    for (peers, expected) in [
        ("42 pts/0 bash", &work),
        ("42 pts/0 bash\n43 pts/1 bash", &root),
        ("42 pts/0 vim", &root),
        ("43 pts/0 bash", &root),
        ("", &root),
    ] {
        let out = std::process::Command::new("/bin/sh")
            .current_dir(&root)
            .env("PATH", format!("{}:/usr/bin:/bin", root.display()))
            .env("SHELL", root.join("bash"))
            .env("PEERS", peers)
            .arg("-c")
            .arg(shell_command(12345, false).replace("/proc/", "./proc/"))
            .output()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            expected.to_str().unwrap(),
            "{peers}"
        );
    }
}
