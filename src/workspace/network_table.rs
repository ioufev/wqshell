use super::*;
use gpui_kit::component::table::{Column, TableDelegate, TableEvent, TableState};

pub(super) type State = TableState<Network>;
// Keep the PID text width when replacing the small table’s 6px inset.
const WIDTHS: [f32; 9] = [
    104. + visual::TOOL_CONTENT_LEFT - 6.,
    116.,
    136.,
    72.,
    104.,
    104.,
    104.,
    104.,
    108.,
];
pub(super) struct Network {
    pub rows: Vec<NetworkGroup>,
    forward: crate::forward_target::Open,
    owner: WeakEntity<Workspace>,
    tab: usize,
    widths: [f32; 9],
}

pub(super) fn create(
    forward: crate::forward_target::Open,
    owner: WeakEntity<Workspace>,
    tab: usize,
    window: &mut Window,
    cx: &mut App,
) -> Entity<State> {
    let table = cx.new(|cx| {
        TableState::new(
            Network {
                rows: Vec::new(),
                forward,
                owner,
                tab,
                widths: crate::columns::load("network", WIDTHS),
            },
            window,
            cx,
        )
        .col_resizable(true)
        .row_header(false)
    });
    window
        .subscribe(&table, cx, |table, event, window, cx| {
            if let TableEvent::DoubleClickedRow(row) = event {
                let model = table.read(cx).delegate();
                if let Some(g) = model.rows.get(*row) {
                    network_detail::open(
                        model.owner.clone(),
                        model.tab,
                        g.clone(),
                        model.forward.clone(),
                        window,
                        cx,
                    );
                }
            }
            if let TableEvent::ColumnWidthsChanged(widths) = event {
                crate::columns::save("network", widths.iter().map(|w| w.as_f32()).collect());
            }
        })
        .detach();
    table
}

impl TableDelegate for Network {
    fn columns_count(&self, _: &App) -> usize {
        WIDTHS.len()
    }
    fn rows_count(&self, _: &App) -> usize {
        self.rows.len()
    }
    fn column(&self, col: usize, _: &App) -> Column {
        Column::new(format!("network-{col}"), "")
            .width(px(self.widths[col]))
            .min_width(px(60.))
            .movable(false)
            .when(col == 0, |column| {
                let mut padding = gpui_kit::component::Size::Small.table_cell_padding();
                padding.left = px(visual::TOOL_CONTENT_LEFT);
                column.paddings(padding)
            })
    }
    fn render_th(
        &mut self,
        col: usize,
        _: &mut Window,
        _: &mut Context<State>,
    ) -> impl IntoElement {
        let columns = [
            ("network-pid-header", t!("PID")),
            ("network-name-header", t!("Name")),
            ("network-address-header", t!("Listen IP")),
            ("network-port-header", t!("Port")),
            ("network-protocol-header", t!("Protocol")),
            ("network-remote-ips-header", t!("Remote IPs")),
            ("network-connections-header", t!("Connections")),
            ("network-uploaded-header", t!("Uploaded")),
            ("network-downloaded-header", t!("Downloaded")),
        ];

        let (id, label) = columns[col].clone();
        div().id(id).test_support().w_full().truncate().child(label)
    }
    fn render_td(
        &mut self,
        row: usize,
        col: usize,
        _: &mut Window,
        cx: &mut Context<State>,
    ) -> impl IntoElement {
        let g = &self.rows[row];
        if col == 1 && !g.bindings.is_empty() {
            let b = g.bindings[0].clone();
            let owner = self.owner.clone();
            let tab = self.tab;
            let names = g
                .bindings
                .iter()
                .map(|b| b.name.as_str())
                .collect::<BTreeSet<_>>()
                .into_iter()
                .collect::<Vec<_>>()
                .join(", ");
            let group = g.clone();
            let forward = self.forward.clone();
            let multiple = g
                .bindings
                .iter()
                .any(|v| v.id != b.id || v.instance != b.instance);
            return h_flex()
                .id(ElementId::Name(format!("network-row-{row}-{col}").into()))
                .test_support()
                .gap_1()
                .items_center()
                .overflow_hidden()
                .child(
                    div()
                        .id(("network-container", row))
                        .test_support()
                        .cursor_pointer()
                        .text_color(cx.theme().primary)
                        .truncate()
                        .child(names)
                        .on_click(move |_, w, cx| {
                            cx.stop_propagation();
                            if multiple {
                                network_detail::open(
                                    owner.clone(),
                                    tab,
                                    group.clone(),
                                    forward.clone(),
                                    w,
                                    cx,
                                );
                            } else {
                                network_docker::inspect(&owner, tab, &b, false, w, cx);
                            }
                        }),
                )
                .when(!g.process.is_empty(), |d| {
                    d.child(
                        div()
                            .text_xs()
                            .truncate()
                            .text_color(cx.theme().muted_foreground)
                            .child(g.process.clone()),
                    )
                })
                .into_any_element();
        }
        let value = match col {
            5 | 6 if g.published_only => "—".to_string(),
            0 if g.pid != 0 => g.pid.to_string(),
            1 if !g.process.is_empty() => g.process.clone(),
            2 => socket_host(&g.local).to_string(),
            3 => socket_port(&g.local).to_string(),
            4 => g.protocol.to_uppercase(),
            5 => g.remote_hosts.len().to_string(),
            6 => g.connections.to_string(),
            7 if g.sent > 0 => format_bytes(g.sent),
            8 if g.received > 0 => format_bytes(g.received),
            _ => "—".to_owned(),
        };
        div()
            .id(ElementId::Name(format!("network-row-{row}-{col}").into()))
            .test_support()
            .truncate()
            .when(matches!(col, 2 | 3), |d| {
                d.font(font(cx.theme().mono_font_family.clone()))
            })
            .when(col == 5, |d| d.text_color(cx.theme().muted_foreground))
            .child(value)
            .into_any_element()
    }
    fn context_menu(
        &mut self,
        row: usize,
        mut menu: PopupMenu,
        _: &mut Window,
        _: &mut Context<State>,
    ) -> PopupMenu {
        let Some(g) = self.rows.get(row) else {
            return menu;
        };
        let owner = self.owner.clone();
        let tab = self.tab;
        let group = g.clone();
        let forward = self.forward.clone();
        menu = menu
            .item(
                PopupMenuItem::new(t!("Network details")).on_click(move |_, window, cx| {
                    network_detail::open(
                        owner.clone(),
                        tab,
                        group.clone(),
                        forward.clone(),
                        window,
                        cx,
                    );
                }),
            )
            .separator();
        let targets = g.targets();
        menu = crate::forward_target::menu(menu, &targets, &self.forward);
        for (label, value) in [
            (t!("Copy local address"), g.local.clone()),
            (
                t!("Copy remote address"),
                g.remote_hosts
                    .iter()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", "),
            ),
            (t!("Copy process"), g.process.clone()),
        ] {
            menu = menu.item(
                PopupMenuItem::new(label)
                    .icon(Icon::new(IconName::Copy))
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(value.clone()))
                    }),
            );
        }
        menu
    }
}
