use super::*;
use wqshell_hosts::ForwardRule;

#[derive(Default)]
pub(super) struct Manager {
    selected: String,
    entries: HashMap<String, Entry>,
}

#[derive(Clone)]
struct ForwardResize;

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
    pub(super) fn forwarding_button(&self, cx: &Context<Self>) -> impl IntoElement {
        // A rule may have an old failure in one tab and an active owner in another.
        let mut running = BTreeSet::new();
        let mut failed = BTreeSet::new();
        for (id, state) in self.forwarding.entries.iter().map(|(id, entry)| (id, &entry.state))
            .chain(self.tool_states.values().flat_map(|tool| tool.tunnels.iter()))
        {
            match state {
                TunnelState::Listening { .. } => { running.insert(id); }
                TunnelState::Error(_) => { failed.insert(id); }
                _ => {}
            }
        }
        let errors = failed.difference(&running).count();
        let label = t!("Port forwarding · {running} running · {failed} failed", running = running.len(), failed = errors);
        div().relative()
            .child(Button::new("global-forwarding").small().tool()
                .icon(Icon::new(IconName::ArrowLeftRight).size(px(16.)))
                .tooltip(label.clone()).accessibility_label(label)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.open_forwarding_manager(String::new(), window, cx);
                })))
            .when(errors > 0 || !running.is_empty(), |view| view.child(
                div().absolute().bottom(px(2.)).right(px(2.)).size(px(6.)).rounded_full()
                    .bg(rgb(if errors > 0 { 0xf59e0b } else { 0x22c55e }))
            ))
    }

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

    pub(super) fn open_forwarding_manager(
        &mut self,
        id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.forwarding.selected = id;
        let owner = cx.entity().downgrade();
        let search = cx.new(|cx| {
            InputState::new(window, cx).placeholder(t!("Search hosts or forwarding rules"))
        });
        let watch = Rc::new(
            cx.subscribe_in(&search, window, |_, _, _: &InputEvent, window, _| {
                window.refresh()
            }),
        );
        let dimensions = Rc::new(Cell::new((900., 490.)));
        window.open_dialog(cx, move |dialog, window, _| {
            let viewport = window.viewport_size();
            let (w, h) = dimensions.get();
            let width = px(w).min(viewport.width - px(40.)).max(px(1.));
            let height = px(h).min(viewport.height - px(152.)).max(px(1.));
            let resize = dimensions.clone();
            let search = search.clone();
            let _watch = &watch;
            let owner = owner.clone();
            dialog
                .title(t!("Forwarding manager"))
                .width(width)
                .content(move |content, _, cx| {
                    let resize = resize.clone();
                    let body = owner
                        .update(cx, |this, cx| {
                            this.forwarding_manager(&this.forwarding.selected, &search, cx)
                        })
                        .ok();
                    content.child(
                        v_flex()
                            .relative()
                            .w_full()
                            .h(height)
                            .children(body)
                            .child(
                                div()
                                    .id("forward-resize")
                                    .absolute()
                                    .bottom_0()
                                    .right_0()
                                    .size(px(16.))
                                    .cursor(gpui_kit::CursorStyle::ResizeUpLeftDownRight)
                                    .child(Icon::new(IconName::Grip).xsmall())
                                    .on_drag(ForwardResize, |_, _, _, cx| {
                                        cx.new(|_| gpui_kit::Empty)
                                    }),
                            )
                            .on_drag_move(
                                move |event: &gpui_kit::DragMoveEvent<ForwardResize>, window, _| {
                                    let pos = event.event.position;
                                    let viewport = window.viewport_size();
                                    resize.set((
                                        (2. * pos.x.as_f32() - viewport.width.as_f32() + 48.)
                                            .max(580.),
                                        (height + pos.y - event.bounds.bottom()).as_f32().max(240.),
                                    ));
                                    window.refresh();
                                },
                            ),
                    )
                })
        });
    }

    fn forwarding_manager(
        &self,
        id: &str,
        search: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut hosts = self.store.hosts().unwrap_or_default();
        let query = search.read(cx).value().trim().to_lowercase();
        let matches_host = |h: &Host| {
            h.name.to_lowercase().contains(&query) || h.address.to_lowercase().contains(&query)
        };
        let mut matches = HashMap::<String, BTreeSet<String>>::new();
        if !query.is_empty() {
            for (host, rule) in self
                .store
                .matching_forward_rules(&query)
                .unwrap_or_default()
            {
                matches.entry(host).or_default().insert(rule);
            }
            hosts.retain(|h| matches_host(h) || matches.contains_key(&h.id));
        }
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
                        this.forwarding.selected = key.clone();
                        cx.notify();
                    })),
            );
        }
        let content = if let Some(host) = selected {
            let filter = if matches_host(host) {
                None
            } else {
                matches.get(&host.id)
            };
            self.render_forwarding_panel(host, None, filter, cx)
        } else if !query.is_empty() {
            div()
                .p_3()
                .text_sm()
                .child(t!("No matching hosts or rules"))
                .into_any_element()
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
        let hint = t!(
            "Closing this dialog keeps forwarding active. Stop rules here or close the main window."
        );
        v_flex()
            .id("forward-manager")
            .test_support()
            .flex_1()
            .min_h_0()
            .w_full()
            .child(
                div()
                    .px_3()
                    .pb_2()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(hint),
            )
            .child(tool_search(search, "forward-search", cx))
            .child(
                h_flex()
                    .mt_2()
                    .flex_1()
                    .min_h_0()
                    .child(sidebar)
                    .child(div().flex_1().min_w_0().h_full().child(content)),
            )
            .into_any_element()
    }
}
