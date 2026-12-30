use super::*;
use wqshell_hosts::ForwardRule;

#[derive(Default)]
pub(super) struct Manager {
    selected: Scope,
    newest: Option<String>,
    collapsed: BTreeSet<String>,
    entries: HashMap<String, Entry>,
}

#[derive(Clone)]
struct ForwardResize;

struct Entry {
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
        let ids: BTreeSet<_> = self
            .forwarding
            .entries
            .keys()
            .chain(
                self.tool_states
                    .values()
                    .flat_map(|tool| tool.tunnels.keys()),
            )
            .collect();
        let mut running = 0;
        let mut errors = 0;
        for id in ids {
            match self.rule_state(None, id) {
                TunnelState::Listening { .. } => running += 1,
                TunnelState::Error(_) => errors += 1,
                _ => {}
            }
        }
        let label = t!(
            "Port forwarding · {running} running · {failed} failed",
            running = running,
            failed = errors
        );
        div()
            .relative()
            .child(
                Button::new("global-forwarding")
                    .small()
                    .tool()
                    .icon(Icon::new(IconName::ArrowLeftRight).size(px(16.)))
                    .tooltip(label.clone())
                    .accessibility_label(label)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.open_forwarding_manager(String::new(), window, cx);
                    })),
            )
            .when(errors > 0 || running > 0, |view| {
                view.child(
                    div()
                        .absolute()
                        .bottom(px(2.))
                        .right(px(2.))
                        .size(px(6.))
                        .rounded_full()
                        .bg(rgb(if errors > 0 { 0xf59e0b } else { 0x22c55e })),
                )
            })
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
        if let Some(entry) = self.forwarding.entries.get(id)
            && (entry.state.active()
                || (tab.is_none() && matches!(entry.state, TunnelState::Error(_))))
        {
            return &entry.state;
        }
        if let Some(tab) = tab {
            return self
                .tool_states
                .get(&tab)
                .and_then(|t| t.tunnels.get(id))
                .unwrap_or(&TunnelState::Stopped);
        }
        self.tool_states
            .values()
            .filter_map(|t| t.tunnels.get(id))
            .find(|s| matches!(s, TunnelState::Error(_)))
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
        self.forwarding.newest = None;
        self.forwarding.selected = if id.is_empty() {
            Scope::All
        } else {
            Scope::Host(id)
        };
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
            let dialog = crate::overlay::panel(dialog);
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
                        .update(cx, |this, cx| this.forwarding_manager(&search, cx))
                        .ok();
                    content.child(
                        v_flex()
                            .relative()
                            .w_full()
                            .h(height)
                            .children(body)
                            .child(
                                crate::visual::resize_corner(cx)
                                    .id("forward-resize")
                                    .absolute()
                                    .bottom_0()
                                    .right_0()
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
        search: &Entity<InputState>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let (hosts, groups, rules) = match self.forwarding_data() {
            Ok(data) => data,
            Err(err) => {
                return div()
                    .p_3()
                    .text_color(cx.theme().danger)
                    .child(err)
                    .into_any_element();
            }
        };
        let query = search.read(cx).value().trim().to_lowercase();
        let mut by_host: HashMap<&str, Vec<&ForwardRule>> = HashMap::new();
        for rule in &rules {
            by_host.entry(&rule.host_id).or_default().push(rule);
        }
        let scoped_host = match &self.forwarding.selected {
            Scope::Host(id) => hosts.iter().find(|h| &h.id == id),
            _ => None,
        };
        let default_host = scoped_host
            .or_else(|| {
                let tab = self.tabs.get(self.active_tab?)?;
                hosts.iter().find(|h| h.id == tab.host.id)
            })
            .or_else(|| {
                if hosts.len() == 1 {
                    hosts.first()
                } else {
                    None
                }
            })
            .cloned();
        let panel = self.host_panel.clone();
        let empty = hosts.is_empty();
        let search_input = search.clone();
        let create = Button::new("new-forward-rule")
            .small()
            .primary()
            .icon(IconName::Plus)
            .label(if empty {
                t!("New host")
            } else {
                t!("New forwarding rule")
            })
            .on_click(cx.listener(move |this, _, window, cx| {
                if empty {
                    crate::host_dialog::open_new(window, cx, panel.clone());
                    return;
                }
                let weak = cx.entity().downgrade();
                let input = search_input.clone();
                crate::forward_dialog::open_manager_rule(
                    default_host.as_ref(),
                    this.store.clone(),
                    window,
                    cx,
                    Rc::new(move |id, window, cx| {
                        input.update(cx, |i, cx| i.set_value("", window, cx));
                        let _ = weak.update(cx, |ws, cx| {
                            if let Some(rule) = ws
                                .store
                                .all_forward_rules()
                                .unwrap_or_default()
                                .into_iter()
                                .find(|r| r.id == id)
                            {
                                ws.forwarding.selected = Scope::Host(rule.host_id);
                                ws.forwarding.newest = Some(id);
                                ws.forwarding.collapsed.clear();
                            }
                            cx.notify();
                        });
                    }),
                );
            }));
        let body = v_flex()
            .id("forward-manager")
            .test_support()
            .size_full()
            .min_h_0();
        if rules.is_empty() {
            return body
                .items_center()
                .justify_center()
                .gap_3()
                .child(
                    Icon::new(IconName::ArrowLeftRight)
                        .large()
                        .text_color(visual::icon(cx)),
                )
                .child(
                    div()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!("No forwarding rules yet.")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Access remote services securely over SSH.")),
                )
                .child(create)
                .into_any_element();
        }
        let mut sections = Vec::new();
        let mut running = 0;
        let mut failed = 0;
        let mut stopped = 0;
        let mut counts = vec![0usize; groups.len()];
        for host in &hosts {
            let Some(host_rules) = by_host.get(host.id.as_str()) else {
                continue;
            };
            let path = group_path(host, &groups);
            let matches_host = query.is_empty()
                || [&host.name, &host.address]
                    .iter()
                    .any(|s| s.to_lowercase().contains(&query))
                || path
                    .iter()
                    .any(|&i| groups[i].name.to_lowercase().contains(&query));
            let visible: Vec<_> = host_rules
                .iter()
                .copied()
                .filter(|r| {
                    let state = self.rule_state(None, &r.id);
                    matches_host || rule_matches(r, host, state, http_mapping_port(cx), &query)
                })
                .collect();
            if visible.is_empty() {
                continue;
            }
            for rule in &visible {
                match self.rule_state(None, &rule.id) {
                    TunnelState::Listening { .. } => running += 1,
                    TunnelState::Error(_) => failed += 1,
                    TunnelState::Stopped => stopped += 1,
                    _ => {}
                }
            }
            for &i in &path {
                counts[i] += visible.len();
            }
            sections.push((path, host, visible));
        }
        sections.sort_by(|a, b| a.0.cmp(&b.0));
        let total: usize = sections.iter().map(|s| s.2.len()).sum();
        let scope = match &self.forwarding.selected {
            Scope::Host(id) if !sections.iter().any(|(_, h, _)| &h.id == id) => &Scope::All,
            Scope::Group(i)
                if !groups
                    .iter()
                    .enumerate()
                    .any(|(n, g)| &g.id == i && counts[n] > 0) =>
            {
                &Scope::All
            }
            Scope::Failed if failed == 0 => &Scope::All,
            s => s,
        };
        let mut sidebar = v_flex()
            .id("forward-hosts")
            .w(px(208.))
            .flex_none()
            .h_full()
            .overflow_y_scroll()
            .gap_1()
            .pr_2()
            .border_r_1()
            .border_color(visual::divider(cx));
        for (key, label, count, icon) in [
            (Scope::All, t!("All rules"), total, IconName::ArrowLeftRight),
            (Scope::Running, t!("Running"), running, IconName::Play),
            (
                Scope::Failed,
                t!("Forwarding errors"),
                failed,
                IconName::TriangleAlert,
            ),
        ] {
            if key == Scope::Failed && failed == 0 {
                continue;
            }
            sidebar = sidebar.child(
                self.forward_nav(
                    scope,
                    key,
                    label.into_owned(),
                    count,
                    0,
                    Icon::new(icon)
                        .small()
                        .text_color(visual::icon(cx))
                        .into_any_element(),
                    cx,
                ),
            );
        }
        let mut shown = BTreeSet::new();
        let mut list = v_flex()
            .id(ElementId::Name(
                format!(
                    "manager-{}-{}",
                    scope.element_id(),
                    self.forwarding.newest.as_deref().unwrap_or_default()
                )
                .into(),
            ))
            .test_support()
            .flex_1()
            .min_w_0()
            .h_full()
            .overflow_y_scroll();
        let mut index = 0;
        for (path, host, mut visible) in sections {
            let mut hidden = false;
            for (depth, &n) in path.iter().enumerate() {
                let group = &groups[n];
                let folded = self.forwarding.collapsed.contains(&group.id);
                if shown.insert(n) {
                    let id = group.id.clone();
                    let arrow = Button::new(("forward-collapse", n))
                        .ghost()
                        .xsmall()
                        .icon(if folded {
                            IconName::ChevronRight
                        } else {
                            IconName::ChevronDown
                        })
                        .on_click(cx.listener(move |this, _, _, cx| {
                            cx.stop_propagation();
                            if !this.forwarding.collapsed.remove(&id) {
                                this.forwarding.collapsed.insert(id.clone());
                            }
                            cx.notify();
                        }));
                    sidebar = sidebar.child(
                        self.forward_nav(
                            scope,
                            Scope::Group(group.id.clone()),
                            group.name.clone(),
                            counts[n],
                            depth,
                            h_flex()
                                .gap_1()
                                .child(arrow)
                                .child(Icon::new(IconName::Folder).xsmall())
                                .into_any_element(),
                            cx,
                        ),
                    );
                }
                if folded {
                    hidden = true;
                    break;
                }
            }
            if !hidden {
                sidebar = sidebar.child(self.forward_nav(
                    scope,
                    Scope::Host(host.id.clone()),
                    host.name.clone(),
                    visible.len(),
                    path.len(),
                    self.host_panel.read(cx).recent_host_icon(host, cx),
                    cx,
                ));
            }
            match scope {
                Scope::Host(id) if *id != host.id => continue,
                Scope::Group(id) if !path.iter().any(|&n| groups[n].id == *id) => continue,
                Scope::Running => visible.retain(|r| {
                    matches!(self.rule_state(None, &r.id), TunnelState::Listening { .. })
                }),
                Scope::Failed => visible
                    .retain(|r| matches!(self.rule_state(None, &r.id), TunnelState::Error(_))),
                _ => {}
            }
            if visible.is_empty() {
                continue;
            }
            list = list.child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .px_3()
                    .py_1p5()
                    .bg(visual::chrome(cx))
                    .child(
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(host.name.clone()),
                    )
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(host.address.clone()),
                    )
                    .child(div().flex_1())
                    .child(div().text_xs().child(visible.len().to_string())),
            );
            if let Some(id) = &self.forwarding.newest {
                visible.sort_by_key(|rule| rule.id != *id);
            }
            for rule in visible {
                list = list.child(self.forward_row(
                    host,
                    host.http_alias.as_deref(),
                    rule,
                    None,
                    index,
                    cx,
                ));
                index += 1;
            }
        }
        if index == 0 {
            list = list.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(if *scope == Scope::Running {
                        t!("No forwarding rules are running.")
                    } else {
                        t!("No matching hosts or rules")
                    }),
            );
        }
        body.gap_3()
            .child(
                h_flex()
                    .gap_3()
                    .flex_none()
                    .child(div().flex_1().min_w_0().child(tool_search(
                        search,
                        "forward-search",
                        cx,
                    )))
                    .child(create),
            )
            .child(
                h_flex()
                    .flex_1()
                    .min_h_0()
                    .gap_2()
                    .child(sidebar)
                    .child(list),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_3()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(format!("{} {running}", t!("Running")))
                    .child(format!("{} {stopped}", t!("Stopped")))
                    .child(format!("{} {failed}", t!("Forwarding errors")))
                    .pr(px(crate::visual::RESIZE_INSET))
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(t!("Closing this dialog keeps forwarding active.")),
                    ),
            )
            .into_any_element()
    }

    fn forwarding_data(
        &self,
    ) -> Result<(Vec<Host>, Vec<wqshell_hosts::Group>, Vec<ForwardRule>), String> {
        Ok((
            self.store.hosts().map_err(|e| e.to_string())?,
            self.store.groups().map_err(|e| e.to_string())?,
            self.store.all_forward_rules().map_err(|e| e.to_string())?,
        ))
    }

    fn forward_nav(
        &self,
        selected: &Scope,
        key: Scope,
        label: String,
        count: usize,
        depth: usize,
        icon: AnyElement,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        h_flex()
            .id(ElementId::Name(key.element_id().into()))
            .test_support()
            .flex_none()
            .cursor_pointer()
            .rounded_md()
            .gap_1p5()
            .pl(px(8. + (depth.min(6) * 12) as f32))
            .pr_2()
            .h(px(30.))
            .when(&key == selected, |row| {
                row.bg(visual::selected(cx)).text_color(visual::icon(cx))
            })
            .hover(|row| row.bg(visual::hover(cx)))
            .child(icon)
            .child(div().min_w_0().flex_1().truncate().text_sm().child(label))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(count.to_string()),
            )
            .on_click(cx.listener(move |this, _, _, cx| {
                this.forwarding.selected = key.clone();
                cx.notify();
            }))
    }
}

#[derive(Clone, Default, PartialEq, Eq)]
enum Scope {
    #[default]
    All,
    Running,
    Failed,
    Group(String),
    Host(String),
}
impl Scope {
    fn element_id(&self) -> String {
        match self {
            Self::All => "forward-all".into(),
            Self::Running => "forward-running".into(),
            Self::Failed => "forward-failed".into(),
            Self::Group(id) => format!("forward-group-{id}"),
            Self::Host(id) => format!("forward-host-{id}"),
        }
    }
}

fn group_path(host: &Host, groups: &[wqshell_hosts::Group]) -> Vec<usize> {
    let mut path = vec![];
    let mut parent = host.group_id.as_ref();
    while let Some(n) = parent.and_then(|id| groups.iter().position(|g| g.id == *id)) {
        if path.contains(&n) {
            break;
        }
        path.push(n);
        parent = groups[n].parent_id.as_ref();
    }
    path.reverse();
    path
}

fn rule_matches(
    rule: &ForwardRule,
    host: &Host,
    state: &TunnelState,
    shared_port: u16,
    query: &str,
) -> bool {
    let domain = if rule.direction == ForwardDirection::Http {
        crate::forward_dialog::effective_http_domain(&rule.listen_host, host.http_alias.as_deref())
    } else {
        String::new()
    };
    let (port, live) = match state {
        TunnelState::Listening {
            port, http_domain, ..
        } => (*port, http_domain.as_deref().unwrap_or_default()),
        _ => (
            if domain.is_empty() {
                rule.listen_port
            } else {
                shared_port
            },
            "",
        ),
    };
    format!(
        "{} {} {}:{} {}:{} {domain}:{port} {live}",
        rule.name,
        forward_rule_label(rule),
        rule.listen_host,
        port,
        rule.target_host,
        rule.target_port
    )
    .to_lowercase()
    .contains(query)
}

impl Workspace {
    pub(crate) fn update_activity(&self, cx: &gpui_kit::App) -> (usize, usize) {
        (
            self.tabs
                .iter()
                .filter(|tab| match &tab.state {
                    TabState::Failed(_) => false,
                    TabState::Open(v) => v.read(cx).terminal.read(cx).is_connected(),
                    _ => true,
                })
                .count(),
            self.forwarding
                .entries
                .values()
                .filter(|e| e.state.active())
                .count(),
        )
    }
    pub(crate) fn update_blocked(&self, cx: &gpui_kit::App) -> bool {
        self.tool_states.values().any(|s| {
            s.transfers
                .as_ref()
                .is_some_and(|t| t.read(cx).update_busy())
        }) || cx.windows().iter().any(|w| {
            w.window_id() != self.window_handle.window_id()
                && self
                    .settings_window
                    .as_ref()
                    .is_none_or(|(h, _)| h.window_id() != w.window_id())
        })
    }
}
