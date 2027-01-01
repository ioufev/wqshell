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
    proxy: Option<(Endpoint, u16)>,
    pub view: Entity<TerminalView>,
    _tunnel: Subscription,
    _observer: Subscription,
}

// Remote paths are untrusted. Only octal escapes enter the login shell's command.
fn encoded(value: &str) -> String {
    use std::fmt::Write;
    value.bytes().fold(String::new(), |mut s, b| {
        write!(s, "\\{b:03o}").unwrap();
        s
    })
}

fn directory_script(
    report: Option<(&str, &str)>,
    address: &str,
    proxy_port: Option<u16>,
) -> String {
    let mut script = String::new();
    if let Some((host, path)) = report.filter(|(host, _)| !host.is_empty()) {
        let check = if host.eq_ignore_ascii_case(address) {
            "true".to_owned()
        } else {
            format!(
                r#"[ "$(hostname 2>/dev/null)" = "$(printf '{}')" ]"#,
                encoded(host)
            )
        };
        script.push_str(&format!(
            r#"
if {check}; then
    if cd -P "$(printf '{}')" 2>/dev/null; then found=1; fi
else
    foreign=1
fi
"#,
            encoded(path)
        ));
    }
    // With no authority (or no integration), read the actual SSH peer's cwd.
    // The temporary shell and the original share a parent; distinguish the
    // former by the forwarding port that we assigned to its environment.
    let filter = proxy_port.map(|port| format!(r#"grep -zEq '^http_proxy=(http|socks5h)://127\.0\.0\.1:{port}$' "/proc/$pid/environ" 2>/dev/null || continue"#)).unwrap_or_default();
    script.push_str(&format!(r#"
if [ "$found" != 1 ] && [ "$foreign" != 1 ] && [ -d /proc/self ] && [ "$PPID" -gt 1 ] 2>/dev/null; then
    peer=
    for pid in $(LC_ALL=C ps --ppid "$PPID" -o pid=,tty=,comm= 2>/dev/null |
        awk -v me="$$" -v shell="${{SHELL##*/}}" '$1 != me && $1 ~ /^[0-9]+$/ && $2 ~ /^pts\/[0-9]+$/ && $3 == shell {{print $1}}'); do
        {filter}
        if [ -n "$peer" ]; then peer=; break; fi
        peer=$pid
    done
    if [ -n "$peer" ] && cd -P "/proc/$peer/cwd" 2>/dev/null; then found=1; fi
fi
"#));
    format!("found=0\nforeign=0\n{script}")
}

fn shell_command(port: u16, socks: bool, directory: &str) -> String {
    let scheme = if socks { "socks5h" } else { "http" };
    let url = format!("{scheme}://127.0.0.1:{port}");
    let script = format!(
        r#"{directory}
exec env http_proxy={url} https_proxy={url} HTTP_PROXY={url} HTTPS_PROXY={url} all_proxy={url} ALL_PROXY={url} "$SHELL" -i"#
    );
    format!("exec /bin/sh -c {}", crate::workspace::shell_quote(&script))
}
async fn open(
    writer: SessionWriter,
    directory: String,
    endpoint: (std::net::SocketAddr, bool),
) -> anyhow::Result<(Tunnel, u16, wqshell_ssh::Session)> {
    let (id, reply) = writer.start_forward(Forward::TerminalProxy(endpoint.0))?;
    let tunnel = Tunnel(writer, id);
    let port = reply.await??;
    let session = tunnel
        .0
        .exec_pty(shell_command(port, endpoint.1, &directory))?
        .await??;
    Ok((tunnel, port, session))
}

fn integrated_command(directory: &str) -> String {
    let script = format!("{directory}\n{}", include_str!("integration.sh"));
    format!("exec /bin/sh -c {}", crate::workspace::shell_quote(&script))
}

impl TerminalView {
    pub(crate) fn integration_active(&self) -> bool {
        self.proxy_shell
            .as_ref()
            .is_some_and(|shell| shell.proxy.is_none())
    }

    pub(crate) fn request_integration(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.proxy_pending || self.proxy_endpoint().is_some() {
            return;
        }
        let stopping = self.integration_active();
        let generation = self.terminal.read(cx).session_generation();
        let owner = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::alert(dialog);
            let owner = owner.clone();
            dialog.title(t!("Temporary shell integration"))
                .description(if stopping {
                    t!("Exiting stops programs in the temporary shell and returns to the original terminal.")
                } else {
                    t!("Open a separate Bash or Zsh session to report directories and command status. Your original session stays open. Startup files are not modified.")
                })
                .button_props(DialogButtonProps::default().show_cancel(true).cancel_text(t!("Cancel"))
                    .ok_text(if stopping { t!("Exit temporary shell") } else { t!("Open temporary shell") })
                    .on_ok(move |_,window,cx| {
                        let _ = owner.update(cx, |this,cx| {
                            if this.terminal.read(cx).session_generation()!=generation || this.integration_active()!=stopping { return; }
                            if stopping {
                                this.proxy_shell=None;
                                this.focus(window,cx);
                                cx.refresh_windows();
                                cx.notify();
                            } else {
                                this.start_temporary(None, window, cx);
                            }
                        });
                        true
                    }))
        });
    }

    pub(crate) fn visible_directory(&self, cx: &App) -> Option<String> {
        let view = self.proxy_shell.as_ref().map_or(self, |p| p.view.read(cx));
        let terminal = view.terminal.read(cx);
        if !terminal.is_connected() || view.mode(cx).contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let (_, path) = terminal.reported_directory()?;
        (path.starts_with('/') && !path.chars().any(char::is_control)).then(|| path.to_owned())
    }

    pub(crate) fn directory_query(
        &self,
        cx: &App,
    ) -> Option<(Entity<Terminal>, u64, String, Entity<Terminal>)> {
        let visible = self.proxy_shell.as_ref().map_or(self, |p| p.view.read(cx));
        let term = visible.terminal.read(cx);
        if !term.is_connected() || visible.mode(cx).contains(TermMode::ALT_SCREEN) {
            return None;
        }
        let mut script = directory_script(
            term.reported_directory(),
            &self.host.address,
            self.proxy_shell
                .as_ref()
                .and_then(|p| p.proxy.map(|(_, port)| port)),
        );
        script.push_str(r#"[ "$found" = 1 ] && pwd -P"#);
        Some((
            visible.terminal.clone(),
            term.session_generation(),
            format!("exec /bin/sh -c {}", crate::workspace::shell_quote(&script)),
            self.terminal.clone(),
        ))
    }

    pub(crate) fn proxy_endpoint(&self) -> Option<Endpoint> {
        self.proxy_shell
            .as_ref()
            .and_then(|s| s.proxy.map(|(endpoint, _)| endpoint))
    }

    pub(crate) fn proxy_failed(&self, cx: &App) -> bool {
        self.proxy_failed == Some(self.terminal.read(cx).session_generation())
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
        let stopping = self.proxy_endpoint().is_some();
        if stopping != endpoint.is_none() {
            return;
        }
        if let Some(endpoint) = endpoint
            && proxy::skip_confirmation()
        {
            self.start_temporary(Some(endpoint), window, cx);
            return;
        }
        let owner = cx.entity().downgrade();
        let generation = self.terminal.read(cx).session_generation();
        let host = self.host.name.clone();
        let skip = Rc::new(std::cell::Cell::new(false));
        let current = self.proxy_endpoint();
        window.open_alert_dialog(cx,move |dialog,_,_|{
            let dialog = crate::overlay::alert(dialog);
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
                            this.start_temporary(Some(endpoint),window,cx);
                        }else{
                            this.exit_proxy();
                            cx.refresh_windows();
                            this.focus(window,cx);
                            cx.notify();
                        }
                    });
                    true
                }))
        });
    }

    fn install_temporary(&mut self, shell: ProxyShell) {
        if shell.proxy.is_some() {
            self.parked_integration = self.proxy_shell.take();
        }
        self.proxy_shell = Some(shell);
    }

    fn exit_proxy(&mut self) {
        self.proxy_shell = self.parked_integration.take();
    }

    pub(super) fn start_temporary(
        &mut self,
        endpoint: Option<Endpoint>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.proxy_pending
            || self.proxy_endpoint().is_some()
            || (endpoint.is_none() && self.integration_active())
        {
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            return;
        };
        let generation = self.terminal.read(cx).session_generation();
        let visible = self
            .proxy_shell
            .as_ref()
            .map_or(&*self, |p| p.view.read(cx));
        let terminal = visible.terminal.read(cx);
        let report = if visible.mode(cx).contains(TermMode::ALT_SCREEN) {
            None
        } else {
            terminal.reported_directory()
        };
        let directory = directory_script(report, &self.host.address, None);
        self.proxy_failed = None;
        self.proxy_pending = true;
        cx.notify();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let Some(endpoint) = endpoint else {
                    let session = writer.exec_pty(integrated_command(&directory))?.await??;
                    return Ok::<_, anyhow::Error>((None, session));
                };
                let endpoint = executor
                    .spawn(async move { proxy::Settings::check_endpoint(endpoint) })
                    .await?;
                let (tunnel, port, session) = open(writer, directory, endpoint).await?;
                Ok((Some((tunnel, port)), session))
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
                        if endpoint.is_some(){this.proxy_failed=Some(generation);}
                        let detail = match error.to_string().as_str() {
                            "Cannot verify remote loopback listener. Check ss and GatewayPorts." =>
                                t!("Cannot verify remote loopback listener. Check ss and GatewayPorts.").into_owned(),
                            _ => format!("{error:#}"),
                        };
                        window.push_notification(
                            format!("{} {detail}", if endpoint.is_none() { t!("Could not start temporary shell.") } else { t!("Could not start terminal proxy.") }),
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
                    let mut child = TerminalView::new(this.host.clone(), terminal.clone(), cx);child.action_handler=this.action_handler.clone();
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
                        this.preview_paste,
                        this.highlights.clone(),
                        cx,
                    );
                    child
                });
                let observer = cx.observe_in(&terminal, window, move |this, term, window, cx| {
                    if endpoint.is_none() && this.parked_integration.is_some() {
                        if !term.read(cx).is_connected() {
                            this.parked_integration = None;
                        }
                        return;
                    }
                    if term.read(cx).is_connected() {
                        if let Some(result) = term.update(cx, |t, _| t.reports.commands.take_update()) {
                            cx.emit(super::CommandUpdate(result));
                            cx.notify();
                        }
                    } else {
                        if endpoint.is_none() && matches!(term.read(cx).status, super::super::TerminalStatus::Disconnected {reason: Some(_)}) {
                            window.push_notification(t!("Temporary shell ended with an error. Check Bash or Zsh availability."), cx);
                        }
                        this.exit_proxy();
                        cx.refresh_windows();
                        cx.notify();
                    }
                });
                cx.refresh_windows();
                this.install_temporary(ProxyShell {
                    proxy: endpoint.zip(tunnel.as_ref().map(|(_, port)| *port)),
                    view: child,
                    _tunnel: Subscription::new(move || drop(tunnel)),
                    _observer: observer,
                });
            });
        })
        .detach();
    }
}

#[test]
fn shell_only_receives_remote_loopback_url() {
    for (socks, scheme) in [(true, "socks5h"), (false, "http")] {
        let command = shell_command(12345, socks, "");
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
            proxy: Some((("127.0.0.1:7890".parse().unwrap(), false), 12345)),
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
        assert_eq!(parent.read(cx).directory_query(cx).unwrap().0, proxy);
        assert_eq!(parent.read(cx).directory_query(cx).unwrap().3, original);
        proxy.update(cx, |term, _| {
            term.status = super::super::TerminalStatus::Connected;
            term.feed(b"\x1b[?2004h\x1b]133;C\x07");
        });
        assert_eq!(
            parent.read(cx).command_status(cx),
            Some(super::super::CommandStatus::Running)
        );
        let command = "cd -- '/srv/example folder'";
        let output = cx.new(|_| crate::group_task::TerminalOutput {
            command: "echo test".into(),
            bytes: b"test".to_vec(),
            result: None,
        });
        parent.update(cx, |v, cx| {
            assert!(v.enter_history_command(command, true, window, cx).unwrap());
            let active = &v.proxy_shell.as_ref().unwrap().view;
            assert_eq!(
                active
                    .read(cx)
                    .pasted_command
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .text,
                command
            );
            assert!(!v.enter_history_command("pwd", false, window, cx).unwrap());
            let active = &v.proxy_shell.as_ref().unwrap().view;
            assert_eq!(
                active
                    .read(cx)
                    .pasted_command
                    .borrow()
                    .as_ref()
                    .unwrap()
                    .text,
                "pwd"
            );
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
            assert!(v.directory_query(cx).is_none());
            let active = v.proxy_shell.take().unwrap();
            let integrated = cx.new(|_| Terminal::new(80, 24));
            v.install_temporary(ProxyShell {
                proxy: None,
                view: cx.new(|cx| TerminalView::new(v.host.clone(), integrated.clone(), cx)),
                _observer: cx.observe(&integrated, |_, _, cx| cx.notify()),
                _tunnel: Subscription::new(|| {}),
            });
            v.install_temporary(active);
            assert!(v.proxy_endpoint().is_some());
            v.exit_proxy();
            assert!(v.integration_active());
            assert_eq!(v.directory_query(cx).unwrap().0, integrated);
            v.proxy_shell = None;
            assert_eq!(v.directory_query(cx).unwrap().0, original);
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
    for (host, expected) in [("server", &work), ("foreign.invalid", &root)] {
        let script = directory_script(Some((host, work.to_str().unwrap())), "server", None);
        let out = std::process::Command::new("/bin/sh")
            .current_dir(&root)
            .env("SHELL", root.join("bash"))
            .arg("-c")
            .arg(shell_command(12345, false, &script))
            .output()
            .unwrap();
        assert!(out.status.success());
        assert_eq!(
            String::from_utf8(out.stdout).unwrap().trim(),
            expected.to_str().unwrap()
        );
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
            .arg(
                shell_command(12345, false, &directory_script(None, "", None))
                    .replace("/proc/", "./proc/"),
            )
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

#[cfg(unix)]
#[test]
fn temporary_shell_reports_directory_and_status_without_editing_rc() {
    use std::io::Write;
    use std::process::{Command, Stdio};
    for (shell, rc) in [("/bin/bash", ".bashrc"), ("/bin/zsh", ".zshrc")] {
        if !std::path::Path::new(shell).exists() {
            continue;
        }
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("中文 folder;%");
        std::fs::create_dir(&path).unwrap();
        let config = home.path().join(rc);
        let content = "printf 'user-config-loaded\\n'\n";
        std::fs::write(&config, content).unwrap();
        let mut child = Command::new("/bin/sh")
            .arg("-c")
            .arg(integrated_command(""))
            .env_clear()
            .env("PATH", "/usr/bin:/bin")
            .env("TERM", "xterm")
            .env("SHELL", shell)
            .env("HOME", home.path())
            .env("WQ_TEST_PATH", &path)
            .current_dir(home.path())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        child
            .stdin
            .take()
            .unwrap()
            .write_all("cd \"$WQ_TEST_PATH\"\nfalse\nexit 0\n".as_bytes())
            .unwrap();
        let out = child.wait_with_output().unwrap();
        let mut bytes = out.stdout;
        bytes.extend(out.stderr);
        let text = String::from_utf8_lossy(&bytes);
        assert!(
            out.status.success() && text.contains("user-config-loaded"),
            "{shell}: {text}"
        );
        for marker in ["A", "B", "C", "D;1"] {
            assert!(
                text.contains(&format!("\x1b]133;{marker}\x07")),
                "{shell}: {text}"
            );
        }
        let mut terminal = Terminal::new(80, 24);
        terminal.feed(&bytes);
        assert_eq!(
            terminal.reported_directory().unwrap().1,
            path.to_str().unwrap()
        );
        assert_eq!(std::fs::read_to_string(config).unwrap(), content);
    }
}
