use super::*;
use gpui_kit::component::table::{
    Column, ColumnSort, DataTable, TableDelegate, TableEvent, TableState,
};

type State = TableState<Rows>;
#[derive(Clone, PartialEq, Default)]
struct Row {
    remote: String,
    local: String,
    state: String,
    count: u64,
    sent: Option<u64>,
    received: Option<u64>,
    metrics: SocketMetrics,
}
fn peer(addr: &str) -> &str {
    socket_host(addr)
}
fn known(n: u64, known: bool) -> Option<u64> {
    (known || n != 0).then_some(n)
}
fn add(total: &mut Option<u64>, n: Option<u64>) {
    if let Some(n) = n {
        *total = Some(total.unwrap_or(0).saturating_add(n));
    }
}
fn rows(sockets: &[&SocketInfo], summary: bool, query: &str, exact: bool) -> Vec<Row> {
    let mut result = Vec::new();
    let mut hosts = BTreeMap::<&str, Row>::new();
    for s in sockets {
        let ip = peer(&s.remote);
        if exact && ip != query || !exact && !query.is_empty() && !ip.to_lowercase().contains(query)
        {
            continue;
        }
        let sent = known(s.sent, s.metrics.sent_known);
        let received = known(s.received, s.metrics.received_known);
        if summary {
            if matches!(ip, "*" | "0.0.0.0" | "::")
                || matches!(s.state.as_str(), "UNCONN" | "LISTEN")
            {
                continue;
            }
            let row = hosts.entry(ip).or_insert_with(|| Row {
                remote: ip.into(),
                ..Default::default()
            });
            row.count += 1;
            add(&mut row.sent, sent);
            add(&mut row.received, received);
        } else {
            result.push(Row {
                remote: s.remote.clone(),
                local: s.local.clone(),
                state: s.state.clone(),
                sent,
                received,
                metrics: s.metrics.clone(),
                ..Default::default()
            });
        }
    }
    if summary {
        result = hosts.into_values().collect();
        result.sort_by_key(|r| std::cmp::Reverse(r.count));
    }
    result
}
fn status(raw: &str) -> String {
    match raw {
        "LISTEN" => t!("Listening"),
        "UNCONN" => t!("Unconnected"),
        "ESTAB" | "ESTABLISHED" => t!("Established"),
        "SYN-SENT" | "SYN_SENT" => t!("Connecting"),
        "SYN-RECV" | "SYN_RECV" | "SYN_RECEIVED" => t!("Awaiting acknowledgement"),
        "TIME-WAIT" | "TIME_WAIT" => t!("Time wait"),
        "CLOSE-WAIT" | "CLOSE_WAIT" => t!("Close wait"),
        "FIN-WAIT-1" | "FIN-WAIT-2" | "FIN_WAIT_1" | "FIN_WAIT_2" | "FIN_WAIT1" | "FIN_WAIT2"
        | "CLOSING" => t!("Closing"),
        "LAST_ACK" | "LAST-ACK" => t!("Last acknowledgement"),
        "CLOSED" | "CLOSE" => t!("Closed"),
        _ => return raw.to_owned(),
    }
    .into_owned()
}
fn bytes(value: Option<u64>) -> String {
    value.map(format_bytes).unwrap_or_else(|| "—".into())
}
fn number(value: Option<u64>) -> String {
    value.map(|v| v.to_string()).unwrap_or_else(|| "—".into())
}
fn labels(summary: bool) -> Vec<String> {
    let values = if summary {
        vec![
            t!("Remote IP"),
            t!("Connections"),
            t!("Uploaded"),
            t!("Downloaded"),
        ]
    } else {
        vec![
            t!("Remote address"),
            t!("Local address"),
            t!("State"),
            t!("Uploaded"),
            t!("Downloaded"),
            t!("RTT"),
            t!("Retransmissions"),
            t!("Recv-Q"),
            t!("Send-Q"),
        ]
    };
    values.into_iter().map(|v| v.into_owned()).collect()
}
impl Row {
    fn value(&self, col: usize, summary: bool) -> String {
        if summary {
            return match col {
                0 => self.remote.clone(),
                1 => self.count.to_string(),
                2 => bytes(self.sent),
                _ => bytes(self.received),
            };
        }
        match col {
            0 => self.remote.clone(),
            1 => self.local.clone(),
            2 => status(&self.state),
            3 => bytes(self.sent),
            4 => bytes(self.received),
            5 => self
                .metrics
                .rtt_us
                .map(|v| format!("{:.3} ms", v as f64 / 1000.))
                .unwrap_or_else(|| "—".into()),
            6 => number(self.metrics.retrans),
            7 => number(self.metrics.recv_q),
            _ => number(self.metrics.send_q),
        }
    }
    fn compare(&self, b: &Self, col: usize, summary: bool) -> Ordering {
        if summary {
            return match col {
                0 => self.remote.cmp(&b.remote),
                1 => self.count.cmp(&b.count),
                2 => self.sent.cmp(&b.sent),
                _ => self.received.cmp(&b.received),
            };
        }
        match col {
            0 => self.remote.cmp(&b.remote),
            1 => self.local.cmp(&b.local),
            2 => self.state.cmp(&b.state),
            3 => self.sent.cmp(&b.sent),
            4 => self.received.cmp(&b.received),
            5 => self.metrics.rtt_us.cmp(&b.metrics.rtt_us),
            6 => self.metrics.retrans.cmp(&b.metrics.retrans),
            7 => self.metrics.recv_q.cmp(&b.metrics.recv_q),
            _ => self.metrics.send_q.cmp(&b.metrics.send_q),
        }
    }
}
struct Rows {
    runtime: Arc<tokio::runtime::Runtime>,
    items: Vec<Row>,
    summary: bool,
    sort: Option<(usize, bool)>,
    widths: Vec<f32>,
}
impl Rows {
    fn sorted(&self, items: &mut [Row]) {
        if let Some((col, desc)) = self.sort {
            items.sort_by(|a, b| {
                let cmp = a.compare(b, col, self.summary);
                if desc { cmp.reverse() } else { cmp }
            });
        }
    }
    fn table(
        summary: bool,
        runtime: Arc<tokio::runtime::Runtime>,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<State> {
        let key = if summary {
            "network-peers"
        } else {
            "network-connections"
        };
        let widths = if summary {
            crate::columns::load(key, [260., 160., 160., 160.]).to_vec()
        } else {
            crate::columns::load(key, [153., 146., 90., 86., 86., 94., 75., 83., 83.]).to_vec()
        };
        let table = cx.new(|cx| {
            TableState::new(
                Self {
                    summary,
                    runtime,
                    items: vec![],
                    sort: None,
                    widths,
                },
                window,
                cx,
            )
            .row_header(false)
            .col_resizable(true)
        });
        cx.subscribe(&table, move |_, event, _| {
            if let TableEvent::ColumnWidthsChanged(widths) = event {
                crate::columns::save(key, widths.iter().map(|v| v.as_f32()).collect());
            }
        })
        .detach();
        table
    }
}
fn copy_item(menu: PopupMenu, label: String, text: String) -> PopupMenu {
    menu.item(
        PopupMenuItem::new(label).on_click(move |_, _, cx| {
            cx.write_to_clipboard(ClipboardItem::new_string(text.clone()))
        }),
    )
}
impl TableDelegate for Rows {
    fn columns_count(&self, _: &App) -> usize {
        self.widths.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.items.len()
    }
    fn column(&self, col: usize, _: &App) -> Column {
        Column::new(format!("socket-{col}"), labels(self.summary)[col].clone())
            .width(px(self.widths[col]))
            .min_width(px(60.))
            .movable(false)
            .sortable()
    }
    fn perform_sort(
        &mut self,
        col: usize,
        sort: ColumnSort,
        _: &mut Window,
        cx: &mut Context<State>,
    ) {
        self.sort = match sort {
            ColumnSort::Default => None,
            ColumnSort::Descending => Some((col, true)),
            _ => Some((col, false)),
        };
        let mut items = std::mem::take(&mut self.items);
        self.sorted(&mut items);
        if self.sort.is_none() && self.summary {
            items.sort_by_key(|r| std::cmp::Reverse(r.count));
        }
        self.items = items;
        cx.notify();
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<State>,
    ) -> impl IntoElement {
        let r = &self.items[row];
        let value = r.value(col, self.summary);
        let tip = if !self.summary && col == 2 {
            r.state.clone()
        } else {
            value.clone()
        };
        div()
            .id(("socket-cell", row * 10 + col))
            .test_support()
            .truncate()
            .child(value)
            .when(!self.summary && col == 2, |d| {
                d.text_color(match r.state.as_str() {
                    "ESTAB" | "ESTABLISHED" | "LISTEN" => cx.theme().success,
                    "UNCONN" => cx.theme().muted_foreground,
                    _ => cx.theme().warning,
                })
            })
            .tooltip(move |w, cx| Tooltip::new(tip.clone()).build(w, cx))
    }
    fn context_menu(
        &mut self,
        row: usize,
        mut menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<State>,
    ) -> PopupMenu {
        let Some(r) = self.items.get(row) else {
            return menu;
        };
        let addr = if self.summary {
            r.remote.as_str()
        } else {
            peer(&r.remote)
        };
        if let Ok(ip) = addr.parse::<std::net::IpAddr>()
            && !ip.is_unspecified()
            && !ip.is_multicast()
        {
            let runtime = self.runtime.clone();
            menu = menu
                .item(
                    PopupMenuItem::new(t!("Route trace"))
                        .icon(Icon::new(IconName::Route))
                        .on_click(move |_, window, cx| {
                            let trace = cx.new(|cx| {
                                RouteTraceView::new(
                                    ip.to_string(),
                                    None,
                                    runtime.clone(),
                                    window,
                                    cx,
                                )
                            });
                            window.open_dialog(cx, move |dialog, w, _| {
                                let trace = trace.clone();
                                let size = w.viewport_size();
                                crate::overlay::panel(dialog)
                                    .title(t!("Route trace"))
                                    .width((size.width - px(48.)).min(px(860.)))
                                    .content(move |body, _, _| {
                                        body.child(
                                            div()
                                                .w_full()
                                                .h((size.height - px(160.))
                                                    .clamp(px(128.), px(500.)))
                                                .child(trace.clone()),
                                        )
                                    })
                            });
                        }),
                )
                .separator();
        }
        if self.summary {
            return copy_item(menu, t!("Copy remote IP").into_owned(), r.remote.clone());
        }
        if !matches!(peer(&r.remote), "*" | "::" | "0.0.0.0") {
            menu = copy_item(
                menu,
                t!("Copy remote IP").into_owned(),
                peer(&r.remote).into(),
            );
            menu = copy_item(
                menu,
                t!("Copy remote port").into_owned(),
                socket_port(&r.remote).into(),
            );
            menu = copy_item(
                menu,
                t!("Copy remote address").into_owned(),
                r.remote.clone(),
            )
            .separator();
        }
        menu = copy_item(
            menu,
            t!("Copy local IP").into_owned(),
            socket_host(&r.local).into(),
        );
        menu = copy_item(
            menu,
            t!("Copy local port").into_owned(),
            socket_port(&r.local).into(),
        );
        copy_item(menu, t!("Copy local address").into_owned(), r.local.clone())
    }
}

struct Detail {
    owner: WeakEntity<Workspace>,
    tab: usize,
    group: NetworkGroup,
    forward: crate::forward_target::Open,
    tables: [Entity<State>; 2],
    summary: bool,
    search: Entity<InputState>,
    exact: Option<String>,
    process: Option<ProcessInfo>,
    size: Size<Pixels>,
    _subscriptions: Vec<Subscription>,
}
#[derive(Clone)]
struct Resize;
fn scope(addr: &str) -> String {
    let ip = socket_host(addr).split('%').next().unwrap_or("");
    match ip {
        "0.0.0.0" => t!("All IPv4 interfaces"),
        "::" => t!("All IPv6 interfaces"),
        "*" => t!("All interfaces"),
        _ if ip
            .parse::<std::net::IpAddr>()
            .is_ok_and(|ip| ip.is_loopback()) =>
        {
            t!("Loopback only")
        }
        _ => t!("Specific address"),
    }
    .into_owned()
}
pub(super) fn open(
    owner: WeakEntity<Workspace>,
    tab: usize,
    group: NetworkGroup,
    forward: crate::forward_target::Open,
    window: &mut Window,
    cx: &mut App,
) {
    let Some(workspace) = owner.upgrade() else {
        return;
    };
    workspace.update(cx, |ws, cx| ws.refresh_published(tab, false, cx));
    let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search remote IP")));
    let tables = [
        Rows::table(false, workspace.read(cx).runtime.clone(), window, cx),
        Rows::table(true, workspace.read(cx).runtime.clone(), window, cx),
    ];
    let pid = group.pid;
    let detail = cx.new(|cx: &mut Context<Detail>| {
        let change = cx.subscribe(&search, |this, _, event, cx| {
            if matches!(event, InputEvent::Change) {
                if this.exact.as_deref() != Some(this.search.read(cx).value().as_ref()) {
                    this.exact = None;
                }
                cx.notify();
            }
        });
        let drill = cx.subscribe_in(&tables[1], window, |this, table, event, window, cx| {
            if let TableEvent::DoubleClickedRow(row) = event
                && let Some(item) = table.read(cx).delegate().items.get(*row)
            {
                let ip = item.remote.clone();
                this.summary = false;
                this.exact = Some(ip.clone());
                this.search.update(cx, |s, cx| s.set_value(ip, window, cx));
                cx.notify();
            }
        });
        // Terminal output triggers workspace notifications too. Rebuild the large
        // table only when the network request actually changes.
        let mut previous = None;
        let observe = cx.observe(&workspace, move |_, workspace, cx| {
            let next = workspace.read(cx).tool_states.get(&tab).map(|s| {
                (
                    s.network.request,
                    s.network.loading,
                    s.network_snapshot.sockets.len(),
                    s.published.revision,
                    s.network.error.clone(),
                )
            });
            if previous != next {
                previous = next;
                cx.notify();
            }
        });
        Detail {
            owner,
            tab,
            group,
            forward,
            tables,
            summary: false,
            search,
            exact: None,
            process: None,
            size: size(px(896.), px(470.)),
            _subscriptions: vec![change, drill, observe],
        }
    });
    if pid != 0 {
        let query = workspace
            .read(cx)
            .tool_states
            .get(&tab)
            .and_then(|s| s.terminal.clone())
            .and_then(|term| {
                let command = process_snapshot_command(Some(pid));
                term.update(cx, |t, _| t.exec(command))
            });
        if let Some(query) = query {
            let weak = detail.downgrade();
            let timer = cx.background_executor().timer(Duration::from_secs(10));
            cx.spawn(async move |cx| {
                if let Ok(text) = await_remote_output(query, timer).await {
                    let process = parse_processes(&text).into_iter().find(|p| p.pid == pid);
                    let _ = weak.update(cx, |this, cx| {
                        this.process = process;
                        cx.notify();
                    });
                }
            })
            .detach();
        }
    }
    window.open_dialog(cx, move |dialog, window, cx| {
        let dialog = crate::overlay::panel(dialog);
        let dim = detail.read(cx).size;
        let width = dim
            .width
            .min((window.viewport_size().width - px(44.)).max(px(100.)));
        let height = dim
            .height
            .min((window.viewport_size().height - px(140.)).max(px(140.)));
        let view = detail.clone();
        dialog
            .title(t!("Network details"))
            .centered()
            .width(width)
            .bg(visual::detail_canvas(cx))
            .content(move |body, _, _| body.h(height).child(view.clone()))
    });
}
impl Render for Detail {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let Some(owner) = self.owner.upgrade() else {
            return div().into_any_element();
        };
        let ws = owner.read(cx);
        let tab = self.tab;
        let Some(state) = ws.tool_states.get(&tab) else {
            return div().child(t!("Disconnected")).into_any_element();
        };
        // The first network snapshot may arrive after a Docker shortcut opened this dialog.
        let resolved = if self.group.from_container {
            let mut groups =
                group_network_sockets(state.network_snapshot.sockets.iter().filter(|s| {
                    s.protocol == self.group.protocol
                        && socket_port(&s.local) == socket_port(&self.group.local)
                }));
            network_docker::attach(&mut groups, &self.group.bindings);
            groups.into_iter().find(|g| !g.bindings.is_empty())
        } else {
            None
        };
        let g = resolved.as_ref().unwrap_or(&self.group);
        let sockets = state
            .network_snapshot
            .sockets
            .iter()
            .filter(|s| {
                !g.published_only
                    && s.protocol == g.protocol
                    && s.pid == g.pid
                    && s.process == g.process
                    && socket_port(&s.local) == socket_port(&g.local)
            })
            .collect::<Vec<_>>();
        let mut groups = group_network_sockets(sockets.iter().copied());
        network_docker::attach(
            &mut groups,
            if self.group.from_container {
                &self.group.bindings
            } else {
                &state.published.bindings
            },
        );
        let current = groups
            .into_iter()
            .find(|row| {
                if g.published_only {
                    row.published_only
                        && row.local == g.local
                        && row.protocol == g.protocol
                        && row.bindings.iter().any(|b| {
                            g.bindings
                                .iter()
                                .any(|old| old.id == b.id && old.instance == b.instance)
                        })
                } else {
                    !row.published_only
                }
            })
            .unwrap_or_default();
        let summary = self.summary;
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut items = rows(&sockets, summary, &query, self.exact.is_some());
        let table = self.tables[summary as usize].clone();
        let empty = items.is_empty();
        let addresses = sockets
            .iter()
            .filter(|s| !current.listening || matches!(s.state.as_str(), "LISTEN" | "UNCONN"))
            .map(|s| s.local.clone())
            .collect::<BTreeSet<_>>();
        let targets = current.targets();
        let forward = self.forward.clone();
        let process = self.process.clone().or_else(|| {
            state
                .process_rows
                .iter()
                .find(|p| p.pid == g.pid && p.name() == g.process)
                .cloned()
        });
        let process = process.filter(|_| !sockets.is_empty());
        let who = if g.published_only {
            t!("Docker published port").into_owned()
        } else if g.pid == 0 {
            t!("Process unavailable").into_owned()
        } else {
            format!(
                "{}  ·  PID {}  ·  {}",
                g.process,
                g.pid,
                process.as_ref().map_or("—", |p| p.user.as_str())
            )
        };
        let root = ws.network_is_root(tab, cx);
        let metrics = [
            (
                t!("Remote IPs"),
                current.remote_hosts.len().to_string(),
                0x4386ed,
            ),
            (t!("Connections"), current.connections.to_string(), 0x936ae8),
            (
                t!("Uploaded"),
                bytes(known(
                    current.sent,
                    sockets.iter().any(|s| s.metrics.sent_known),
                )),
                0x18a477,
            ),
            (
                t!("Downloaded"),
                bytes(known(
                    current.received,
                    sockets.iter().any(|s| s.metrics.received_known),
                )),
                0x179ec1,
            ),
        ];
        let address_label = if current.listening && g.protocol == "tcp" {
            t!("Listening addresses")
        } else {
            t!("Local address")
        };
        let line = if current.listening && g.protocol == "tcp" {
            t!("Listening").into_owned()
        } else if sockets.len() == 1 {
            status(&sockets[0].state)
        } else {
            String::new()
        };
        let truncated = state.network_snapshot.truncated;
        let loading = state.network.loading;
        let error = state.network.error.clone();
        table.update(cx, |state, cx| {
            state.delegate().sorted(&mut items);
            if state.delegate().items != items {
                state.delegate_mut().items = items;
                cx.notify();
            }
        });
        let title = format!(
            "{}  ·  {}",
            g.protocol.to_uppercase(),
            socket_port(&g.local)
        );
        let caption = format!("{title}  {line}  {who}");
        let header = h_flex()
            .items_center()
            .gap_2()
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(div().text_color(cx.theme().primary).child(line))
            .child(div().flex_1().truncate().child(who))
            .when_some(process, |d, p| {
                d.child(
                    Button::new("socket-process")
                        .small()
                        .outline()
                        .label(t!("Process details"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            if let Some(owner) = this.owner.upgrade() {
                                owner.update(cx, |ws, cx| {
                                    ws.open_process_detail(tab, p.clone(), window, cx)
                                });
                            }
                        })),
                )
            })
            .when(g.pid == 0 && !root && !g.published_only, |d| {
                d.child(
                    Button::new("socket-sudo")
                        .small()
                        .outline()
                        .label(t!("Switch network view to root"))
                        .on_click(cx.listener(move |this, _, window, cx| {
                            window.close_dialog(cx);
                            let _ = this
                                .owner
                                .update(cx, |ws, cx| ws.refresh_network_as_root(tab, None, cx));
                        })),
                )
            });
        let stats = h_flex()
            .gap_2()
            .children(metrics.into_iter().map(|(label, value, color)| {
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .rounded_lg()
                    .p_2()
                    .bg(rgb(color).opacity(0.10))
                    .child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(label),
                    )
                    .child(
                        div()
                            .font_weight(FontWeight::SEMIBOLD)
                            .truncate()
                            .child(value),
                    )
            }));
        let tools = h_flex()
            .items_center()
            .gap_1()
            .children(
                [(false, t!("Connection list")), (true, t!("By remote IP"))]
                    .into_iter()
                    .map(|(mode, label)| {
                        Button::new(if mode {
                            "socket-peers"
                        } else {
                            "socket-connections"
                        })
                        .small()
                        .outline()
                        .label(label)
                        .when(mode == summary, |b| {
                            b.bg(visual::selected(cx)).text_color(cx.theme().primary)
                        })
                        .on_click(cx.listener(
                            move |this, _, window, cx| {
                                this.summary = mode;
                                if this.exact.take().is_some() {
                                    this.search.update(cx, |s, cx| s.set_value("", window, cx));
                                }
                                cx.notify();
                            },
                        ))
                    }),
            )
            .child(div().flex_1())
            .child(tool_search(&self.search, "socket-search", cx).w(px(205.)))
            .child(
                Button::new("socket-refresh")
                    .small()
                    .tool()
                    .icon(IconName::RefreshCw)
                    .tooltip(t!("Refresh"))
                    .disabled(loading)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        let _ = this.owner.update(cx, |ws, cx| {
                            ws.refresh_published(tab, true, cx);
                            ws.refresh_remote_tool(tab, ToolKind::Network, cx)
                        });
                    })),
            );
        let copy_table = table.clone();
        let mapping_text = current
            .bindings
            .iter()
            .map(|b| {
                format!(
                    "{}\t{}\t{} → {}/{}",
                    b.name, b.image, b.host, b.inner, b.protocol
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        let footer = h_flex()
            .items_center()
            .gap_2()
            .pr(px(crate::visual::RESIZE_INSET))
            .child(
                Button::new("copy-sockets")
                    .small()
                    .outline()
                    .label(t!("Copy details"))
                    .on_click(move |_, _, cx| {
                        let mut text = caption.clone();
                        if !mapping_text.is_empty() {
                            text.push('\n');
                            text.push_str(&mapping_text);
                        }
                        if !copy_table.read(cx).delegate().items.is_empty() {
                            text.push('\n');
                            text.push_str(&labels(summary).join("\t"));
                        }
                        for r in &copy_table.read(cx).delegate().items {
                            text.push('\n');
                            text.push_str(
                                &(0..if summary { 4 } else { 9 })
                                    .map(|c| r.value(c, summary))
                                    .collect::<Vec<_>>()
                                    .join("\t"),
                            );
                        }
                        cx.write_to_clipboard(ClipboardItem::new_string(text))
                    }),
            )
            .child(div().flex_1())
            .when(!targets.is_empty(), |d| {
                d.child(
                    Button::new("socket-forward")
                        .small()
                        .outline()
                        .label(t!("Port forwarding"))
                        .icon(IconName::ChevronDown)
                        .dropdown_menu(move |menu, _, _| {
                            crate::forward_target::menu(menu, &targets, &forward)
                        }),
                )
            })
            .child(
                Button::new("close-network-details")
                    .small()
                    .outline()
                    .label(t!("Close"))
                    .on_click(|_, window, cx| window.close_dialog(cx)),
            );
        v_flex()
            .id("network-details")
            .test_support()
            .relative()
            .size_full()
            .gap_2()
            .text_sm()
            .child(header)
            .when(!addresses.is_empty(), |d| {
                d.child(
                    h_flex()
                        .gap_3()
                        .items_start()
                        .child(
                            div()
                                .text_color(cx.theme().muted_foreground)
                                .child(address_label),
                        )
                        .child(
                            v_flex()
                                .id("socket-addresses")
                                .max_h(px(66.))
                                .overflow_y_scroll()
                                .flex_1()
                                .children(addresses.into_iter().map(|addr| {
                                    h_flex()
                                        .gap_2()
                                        .child(
                                            div()
                                                .font(font(cx.theme().mono_font_family.clone()))
                                                .child(addr.clone()),
                                        )
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(scope(&addr)),
                                        )
                                })),
                        ),
                )
            })
            .when(!current.bindings.is_empty(), |d| {
                d.child(
                    div()
                        .id("network-docker-card")
                        .test_support()
                        .max_h(px(125.))
                        .overflow_y_scroll()
                        .child(network_docker::card(
                            self.owner.clone(),
                            tab,
                            &current.bindings,
                            cx,
                        )),
                )
            })
            .when(!g.published_only, |d| d.child(stats))
            .when(truncated, |d| {
                d.child(div().text_color(cx.theme().warning).child(t!(
                    "Partial network snapshot. Totals include displayed sockets only."
                )))
            })
            .when_some(error, |d, e| {
                d.child(div().truncate().text_color(cx.theme().danger).child(e))
            })
            .when(!g.published_only, |d| d.child(tools))
            .child(div().flex_1().min_h_0().child(if empty {
                div()
                    .p_3()
                    .child(if g.published_only {
                        t!("Docker published port without a visible listening socket.")
                    } else {
                        t!("No matching connections.")
                    })
                    .into_any_element()
            } else {
                DataTable::new(&table)
                    .small()
                    .bordered(false)
                    .into_any_element()
            }))
            .child(footer)
            .child(
                crate::visual::resize_corner(cx)
                    .id("network-resize")
                    .absolute()
                    .bottom_0()
                    .right_0()
                    .on_drag(Resize, |_, _, _, cx| cx.new(|_| Empty)),
            )
            .on_drag_move(
                cx.listener(|this, event: &DragMoveEvent<Resize>, window, cx| {
                    let point = event.event.position;
                    let viewport = window.viewport_size();
                    this.size = size(
                        (point.x * 2. - viewport.width + px(40.))
                            .max(px(620.))
                            .min(viewport.width),
                        (point.y * 2. - viewport.height)
                            .max(px(330.))
                            .min(viewport.height),
                    );
                    window.refresh();
                    cx.notify();
                }),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{parse_network_snapshot, parse_ss_sockets, rows};
    #[test]
    fn tcp_details_aggregate_and_drill_into_exact_ip() {
        let sockets = parse_ss_sockets(concat!(
            "tcp LISTEN 1 128 [::]:443 [::]:*\n",
            "tcp ESTAB 12 34 10.1.1.1:443 10.0.0.1:4000\n",
            "  rtt:3.125/0.111 retrans:0/7 bytes_sent:103 bytes_acked:42 bytes_received:20\n",
            "tcp ESTAB 0 0 10.1.1.1:443 10.0.0.10:4001\n",
            "tcp ESTAB 0 0 10.1.1.1:443 10.0.0.1:4002\n",
            "  bytes_sent:2 bytes_received:30\n"
        ));
        let refs = sockets.iter().collect::<Vec<_>>();
        let peers = rows(&refs, true, "", false);
        assert_eq!(peers.len(), 2);
        assert_eq!(peers[0].count, 2);
        assert_eq!(peers[0].sent, Some(105));
        assert_eq!(peers[0].received, Some(50));
        let details = rows(&refs, false, "10.0.0.1", true);
        assert_eq!(details.len(), 2);
        assert_eq!(details[0].metrics.rtt_us, Some(3125));
        assert_eq!(details[0].metrics.retrans, Some(7));
        assert_eq!(details[0].metrics.recv_q, Some(12));
        assert_eq!(details[0].metrics.send_q, Some(34));
        assert_eq!(details[1].metrics.rtt_us, None);
    }

    #[test]
    fn snapshot_limit_is_explicit() {
        let line = "tcp ESTAB 0 0 [::1]:22 [::1]:443\n  rtt:1/0\n";
        let snapshot = parse_network_snapshot(&format!("---WQSHELL-SS---\n{}", line.repeat(1800)));
        assert_eq!(snapshot.sockets.len(), 1800);
        assert!(!snapshot.truncated);
        let snapshot = parse_network_snapshot(&format!("---WQSHELL-SS---\n{}", line.repeat(20001)));
        assert_eq!(snapshot.sockets.len(), 20000);
        assert!(snapshot.truncated);
    }
}
