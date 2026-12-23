use super::*;
use wqshell_hosts::ForwardRule;

#[derive(Default)]
pub(super) struct Manager {
    pub(super) selected: Option<String>,
    entries: HashMap<String, Entry>,
}

struct Entry {
    host: String,
    state: TunnelState,
    stop: Option<tokio::sync::oneshot::Sender<()>>,
    generation: tokio::task::Id,
}

impl Manager {
    pub(super) fn running(&self, id: &str) -> bool {
        self.entries.get(id).is_some_and(|e| e.state.active())
    }
}

impl Workspace {
    pub(super) fn forward_request(
        &self,
        host: &Host,
        rule: ForwardRule,
        cx: &App,
    ) -> (wqshell_ssh::Forward, Option<String>) {
        let http_domain = (rule.direction == ForwardDirection::Http).then(|| {
            let saved_host = self.store.host(&host.id).ok().flatten();
            crate::forward_dialog::effective_http_domain(
                &rule.listen_host,
                saved_host.as_ref().unwrap_or(host).http_alias.as_deref(),
            )
        });
        let forward = match rule.direction {
            ForwardDirection::Http => wqshell_ssh::Forward::Http {
                domain: http_domain.clone().expect("HTTP mapping domain"),
                listen_port: cx.global::<HttpMappingPort>().0,
                target_host: rule.target_host,
                target_port: rule.target_port,
            },
            ForwardDirection::Dynamic => wqshell_ssh::Forward::Dynamic {
                listen_port: rule.listen_port,
            },
            ForwardDirection::Local => wqshell_ssh::Forward::Local {
                listen_port: rule.listen_port,
                target_host: rule.target_host,
                target_port: rule.target_port,
            },
            ForwardDirection::Remote => wqshell_ssh::Forward::Remote {
                listen_host: if rule.listen_host.is_empty() {
                    "127.0.0.1".to_string()
                } else {
                    rule.listen_host
                },
                listen_port: rule.listen_port,
                target_host: rule.target_host,
                target_port: rule.target_port,
            },
        };
        (forward, http_domain)
    }

    fn tab_owner(&self, id: &str) -> Option<usize> {
        self.tool_states.iter().find_map(|(tab, tool)| {
            tool.tunnels
                .get(id)
                .is_some_and(TunnelState::active)
                .then_some(*tab)
        })
    }

    pub(super) fn rule_active(&self, id: &str) -> bool {
        self.forwarding.running(id) || self.tab_owner(id).is_some()
    }

    pub(super) fn rule_state(&self, tab: Option<usize>, id: &str) -> &TunnelState {
        if let Some(owner) = self.tab_owner(id) {
            return &self.tool_states[&owner].tunnels[id];
        }
        if self.forwarding.running(id) || tab.is_none() {
            return self
                .forwarding
                .entries
                .get(id)
                .map_or(&TunnelState::Stopped, |e| &e.state);
        }
        tab.and_then(|tab| self.tool_states.get(&tab)?.tunnels.get(id))
            .unwrap_or(&TunnelState::Stopped)
    }

    pub(super) fn stop_rule(&mut self, id: &str, cx: &mut Context<Self>) {
        if let Some(owner) = self.tab_owner(id) {
            self.stop_tunnel(owner, id.to_owned(), cx);
        }
        if let Some(entry) = self.forwarding.entries.get_mut(id)
            && let Some(stop) = entry.stop.take()
        {
            entry.state = TunnelState::Stopping;
            let _ = stop.send(());
        }
        cx.notify();
    }

    pub(super) fn start_independent(&mut self, host: &Host, id: String, cx: &mut Context<Self>) {
        self.launch_forward(host, id, None, cx);
    }

    fn launch_forward(
        &mut self,
        host: &Host,
        id: String,
        trust: Option<HostKeyChallenge>,
        cx: &mut Context<Self>,
    ) {
        if self.rule_active(&id) {
            return;
        }
        let Some(rule) = self
            .store
            .forward_rules(&host.id)
            .ok()
            .and_then(|rules| rules.into_iter().find(|r| r.id == id))
        else {
            return;
        };
        let (request, http_domain) = self.forward_request(host, rule.clone(), cx);
        let host = host.clone();
        let host_id = host.id.clone();
        let retry = (host.clone(), rule.clone());
        let store = self.store.clone();
        let secrets = self.secrets.clone();
        let (stop, mut stopped) = tokio::sync::oneshot::channel();
        let (started, ready) = tokio::sync::oneshot::channel();
        // Dropping the workspace also closes the stop channel, including during authentication.
        let task = self.runtime.spawn(async move {
            let setup = async {
                if let Some(key) = trust {
                    key.remember()?;
                }
                let (auth, jumps) = Self::prepare_connection(&store, &*secrets, &host)?;
                let transport = wqshell_ssh::connect_forwarding(
                    &jumps,
                    &host.address,
                    host.port,
                    &host.username,
                    auth,
                )
                .await?;
                let lease = transport.forwarding();
                let (listener, rx) = lease.start(request)?;
                let port = rx.await??;
                anyhow::Ok((transport, lease, listener, port))
            };
            let (transport, lease, listener, port) = tokio::select! {
                _ = &mut stopped => return Ok(()),
                result = setup => result?,
            };
            let valid = || -> anyhow::Result<bool> {
                let Some(saved) = store.host(&host.id)? else {
                    return Ok(false);
                };
                Ok(saved.address == host.address
                    && saved.port == host.port
                    && saved.username == host.username
                    && saved.auth == host.auth
                    && saved.jump_host_id == host.jump_host_id
                    && store.forward_rules(&host.id)?.contains(&rule))
            };
            if !valid()? {
                return Ok(());
            }
            let _ = started.send((listener, port));
            loop {
                tokio::select! {
                    _ = &mut stopped => break,
                    _ = tokio::time::sleep(std::time::Duration::from_secs(2)) => {
                        if transport.handle().is_closed() {
                            anyhow::bail!("{}", t!("SSH connection closed"))
                        }
                        if !valid()? { break }
                    }
                }
            }
            lease.stop(listener)?.await??;
            anyhow::Ok(())
        });
        let generation = task.id();
        self.forwarding.entries.insert(
            id.clone(),
            Entry {
                host: host_id,
                state: TunnelState::Starting,
                stop: Some(stop),
                generation,
            },
        );
        cx.notify();
        cx.spawn(async move |this, cx| {
            if let Ok((listener, port)) = ready.await {
                let _ = this.update(cx, |this, cx| {
                    if let Some(entry) = this.forwarding.entries.get_mut(&id)
                        && entry.generation == generation
                        && entry.stop.is_some()
                    {
                        entry.state = TunnelState::Listening {
                            id: listener,
                            port,
                            http_domain,
                        };
                        cx.notify();
                    }
                });
            }
            let result = task.await.map_err(anyhow::Error::from).and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let Some(entry) = this.forwarding.entries.get_mut(&id) else {
                    return;
                };
                if entry.generation != generation {
                    return;
                }
                let cancelled = entry.stop.take().is_none();
                cx.notify();
                let Err(error) = result else {
                    this.forwarding.entries.remove(&id);
                    return;
                };
                entry.state = TunnelState::Error(format!("{error:#}"));
                if cancelled {
                    return;
                }
                if let Some(key) = error.downcast_ref::<HostKeyChallenge>() {
                    let check = id.clone();
                    let (host, rule) = retry;
                    this.verify_route_key(
                        key.clone(),
                        move |ws| {
                            ws.forwarding
                                .entries
                                .get(&check)
                                .is_some_and(|e| e.generation == generation)
                        },
                        move |ws, result, cx| {
                            let Some(entry) = ws.forwarding.entries.get_mut(&id) else {
                                return;
                            };
                            if entry.generation != generation {
                                return;
                            }
                            match result {
                                Ok(key)
                                    if ws.store.host(&host.id).ok().flatten().as_ref()
                                        == Some(&host)
                                        && ws
                                            .store
                                            .forward_rules(&host.id)
                                            .is_ok_and(|rules| rules.contains(&rule)) =>
                                {
                                    ws.launch_forward(&host, id.clone(), Some(key), cx);
                                }
                                Ok(_) => {
                                    ws.forwarding.entries.remove(&id);
                                }
                                Err(error) => {
                                    entry.state = TunnelState::Error(format!("{error:#}"))
                                }
                            }
                            cx.notify();
                        },
                        cx,
                    );
                }
            });
        })
        .detach();
    }

    pub(super) fn forwarding_manager(&self, id: &str, cx: &mut Context<Self>) -> AnyElement {
        let hosts = self.store.hosts().unwrap_or_default();
        let selected = hosts
            .iter()
            .find(|h| h.id == id)
            .or_else(|| {
                hosts
                    .iter()
                    .find(|h| self.forwarding.entries.values().any(|e| e.host == h.id))
            })
            .or(hosts.first());
        let mut sidebar = v_flex()
            .id("forward-hosts")
            .w(px(190.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .gap_1()
            .p_2()
            .border_r_1()
            .border_color(visual::divider(cx));
        for (i, h) in hosts.iter().enumerate() {
            let key = h.id.clone();
            let count = self
                .forwarding
                .entries
                .values()
                .filter(|e| e.host == key && e.state.active())
                .count();
            sidebar = sidebar.child(
                h_flex()
                    .id(("forward-host", i))
                    .cursor_pointer()
                    .rounded_md()
                    .px_2()
                    .py_1()
                    .gap_1()
                    .when(selected == Some(h), |row| row.bg(visual::selected(cx)))
                    .hover(|row| row.bg(visual::hover(cx)))
                    .child(div().flex_1().min_w_0().truncate().child(h.name.clone()))
                    .when(count > 0, |row| {
                        row.child(
                            div()
                                .text_color(visual::success_icon(cx))
                                .child(count.to_string()),
                        )
                    })
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.forwarding.selected = Some(key.clone());
                        cx.notify();
                    })),
            );
        }
        let content = if let Some(host) = selected {
            self.render_forwarding_panel(host, None, cx)
        } else {
            let panel = self.host_panel.clone();
            div()
                .p_3()
                .child(
                    Button::new("forward-add-host")
                        .primary()
                        .icon(IconName::Plus)
                        .label(t!("New host"))
                        .on_click(move |_, window, cx| {
                            crate::host_dialog::open_new(window, cx, panel.clone())
                        }),
                )
                .into_any_element()
        };
        let back = Button::new("back-from-forwarding")
            .small()
            .outline()
            .label(t!("Home"))
            .on_click(cx.listener(|this, _, _, cx| {
                this.forwarding.selected = None;
                this.home_import = false;
                cx.notify();
            }));
        let hint =
            t!("Rules started here run without a terminal until stopped or this window closes.");
        v_flex()
            .id("forward-manager")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                h_flex().p_3().gap_3().child(back).child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!("Forwarding manager")),
                ),
            )
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(hint),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar)
                    .child(div().flex_1().min_w_0().h_full().child(content)),
            )
            .into_any_element()
    }
}
