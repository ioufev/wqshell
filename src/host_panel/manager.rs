use super::*;
use gpui_kit::component::button::ButtonVariants as _;
use wqshell_hosts::AuthMethod;

#[derive(Clone)]
struct ColumnDrag(usize);
const HOSTS_WIDTHS: [f32; 8] = [214., 155., 68., 112., 140., 135., 118., 152.];
const KEYS_WIDTHS: [f32; 5] = [225., 156., 143., 125., 158.];

pub(super) struct Manager {
    pub(super) grid: bool,
    pub(super) columns: u16,
    widths: [Vec<f32>; 2],
    sort: [Option<(usize, bool)>; 2],
    recent: HashMap<String, i64>,
    algorithms: HashMap<String, String>,
    probe: Option<Task<()>>,
    pub(super) usage: Option<String>,
}

impl HostPanel {
    pub(crate) fn enable_manager(&mut self, cx: &mut Context<Self>) {
        self.manager = Some(Manager {
            grid: false,
            columns: 3,
            widths: [
                crate::columns::load("hosts", HOSTS_WIDTHS).to_vec(),
                crate::columns::load("keys", KEYS_WIDTHS).to_vec(),
            ],
            sort: [None, None],
            recent: HashMap::new(),
            algorithms: HashMap::new(),
            probe: None,
            usage: None,
        });
        self.refresh_manager(cx);
    }

    pub(super) fn refresh_manager(&mut self, cx: &mut Context<Self>) {
        let Some(m) = &mut self.manager else { return };
        m.recent = self.store.last_connections().unwrap_or_default();
        if m.usage
            .as_ref()
            .is_some_and(|id| !self.credentials.iter().any(|c| &c.id == id))
        {
            m.usage = None;
        }
        if self.page != PanelPage::Credentials {
            return;
        }
        let keys = self
            .credentials
            .iter()
            .filter_map(|c| match &c.kind {
                CredentialKind::Key { path } if !path.is_empty() => {
                    Some((c.id.clone(), path.clone()))
                }
                _ => None,
            })
            .collect::<Vec<_>>();
        m.algorithms.clear();
        m.probe = Some(cx.spawn(async move |panel, cx| {
            let algorithms = cx
                .background_executor()
                .spawn(async move {
                    keys.into_iter()
                        .filter_map(|(id, path)| {
                            // Only inspect the public companion. Never prompt to unlock keys for a list.
                            let file = std::fs::File::open(format!("{path}.pub")).ok()?;
                            if !file.metadata().ok()?.is_file() {
                                return None;
                            }
                            let mut text = String::new();
                            file.take(16384).read_to_string(&mut text).ok()?;
                            let alg = match text.split_whitespace().next()? {
                                "ssh-ed25519" => "Ed25519",
                                "ssh-rsa" => "RSA",
                                v if v.starts_with("ecdsa-") => "ECDSA",
                                _ => return None,
                            };
                            Some((id, alg.to_owned()))
                        })
                        .collect()
                })
                .await;
            let _ = panel.update(cx, |panel, cx| {
                if let Some(m) = &mut panel.manager {
                    m.algorithms = algorithms;
                    cx.notify();
                }
            });
        }));
    }

    fn page_index(&self) -> usize {
        usize::from(self.page == PanelPage::Credentials)
    }
    pub(super) fn col_width(&self, i: usize) -> f32 {
        self.manager
            .as_ref()
            .map_or(0., |m| m.widths[self.page_index()][i])
    }
    pub(super) fn sorted(&self) -> Option<(usize, bool)> {
        self.manager.as_ref()?.sort[self.page_index()]
    }
    pub(super) fn usage(&self) -> Option<&str> {
        self.manager.as_ref()?.usage.as_deref()
    }
    fn uses(h: &Host, id: &str) -> bool {
        matches!(&h.auth,AuthMethod::Credential{id:k}|AuthMethod::PendingSyncedKey{id:k} if k==id)
    }
    pub(super) fn included(&self, h: &Host) -> bool {
        self.usage().is_none_or(|id| Self::uses(h, id))
    }
    fn host_value(&self, h: &Host, i: usize) -> String {
        match i {
            0 => h.name.clone(),
            1 => h.address.clone(),
            2 => h.port.to_string(),
            3 => h.username.clone(),
            4 => match &h.auth {
                AuthMethod::Password => t!("Password"),
                AuthMethod::None => t!("No password"),
                AuthMethod::Key { .. } => t!("Private key file"),
                AuthMethod::Credential { .. } => t!("Shared credential"),
                _ => t!("Pending setup"),
            }
            .into_owned(),
            5 => match &h.auth {
                AuthMethod::Credential { id } | AuthMethod::PendingSyncedKey { id } => self
                    .credentials
                    .iter()
                    .find(|c| &c.id == id)
                    .map(|c| c.name.clone())
                    .unwrap_or_default(),
                AuthMethod::PendingSharedKey { name, .. } => name.clone(),
                _ => String::new(),
            },
            6 => h
                .jump_host_id
                .as_ref()
                .and_then(|id| self.saved_host(id))
                .map(|h| h.name.clone())
                .unwrap_or_default(),
            _ => self
                .manager
                .as_ref()
                .and_then(|m| m.recent.get(&h.id))
                .and_then(|v| chrono::DateTime::from_timestamp(*v, 0))
                .map(|v| {
                    v.with_timezone(&chrono::Local)
                        .format("%Y-%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default(),
        }
    }
    pub(super) fn sort_hosts<'a>(&self, mut hosts: Vec<&'a Host>) -> Vec<&'a Host> {
        if let Some((i, desc)) = self.sorted() {
            hosts.sort_by_cached_key(|h| {
                if i == 2 {
                    format!("{:05}", h.port)
                } else {
                    self.host_value(h, i).to_lowercase()
                }
            });
            if desc {
                hosts.reverse();
            }
        }
        hosts
    }
    fn key_value(&self, c: &Credential, i: usize) -> String {
        match i {
            0 => c.name.clone(),
            1 => match c.kind {
                CredentialKind::Password => t!("Password"),
                CredentialKind::Agent => t!("SSH agent"),
                CredentialKind::Key { .. } => t!("Private key file"),
            }
            .into_owned(),
            2 => self
                .manager
                .as_ref()
                .and_then(|m| m.algorithms.get(&c.id))
                .cloned()
                .unwrap_or_default(),
            3 => self
                .hosts
                .iter()
                .filter(|h| Self::uses(h, &c.id))
                .count()
                .to_string(),
            _ => if matches!(&c.kind,CredentialKind::Key{path} if path.is_empty()) {
                t!("Pending setup")
            } else {
                t!("Configured")
            }
            .into_owned(),
        }
    }
    pub(super) fn sort_keys(&self, keys: &mut Vec<&Credential>) {
        if let Some((i, desc)) = self.sorted() {
            keys.sort_by_cached_key(|c| {
                if i == 3 {
                    format!("{:0>10}", self.key_value(c, i))
                } else {
                    self.key_value(c, i).to_lowercase()
                }
            });
            if desc {
                keys.reverse();
            }
        }
    }
    fn cell(&self, i: usize, value: String) -> impl IntoElement {
        let value = if value.is_empty() {
            "—".to_owned()
        } else {
            value
        };
        div()
            .id(("manager-cell", i))
            .flex_none()
            .w(px(self.col_width(i)))
            .px_2()
            .truncate()
            .text_sm()
            .child(value.clone())
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(value.clone())).into())
    }
    pub(super) fn host_cells(&self, h: &Host) -> impl IntoElement {
        h_flex().flex_none().children(
            (1..8)
                .map(|i| self.cell(i, self.host_value(h, i)))
                .collect::<Vec<_>>(),
        )
    }
    pub(super) fn key_cells(&self, c: &Credential, cx: &mut Context<Self>) -> impl IntoElement {
        let id = c.id.clone();
        let count = self.key_value(c, 3);
        let usage = Button::new(SharedString::from(format!("key-usage-{id}")))
            .small()
            .ghost()
            .label(count)
            .tooltip(t!("Show linked hosts"))
            .on_click(cx.listener(move |this, _, window, cx| {
                this.select_page(PanelPage::Hosts, window, cx);
                if let Some(m) = &mut this.manager {
                    m.usage = Some(id.clone());
                }
            }));
        if self.grid_mode() {
            return h_flex().flex_none().child(usage);
        }
        h_flex()
            .flex_none()
            .child(self.cell(1, self.key_value(c, 1)))
            .child(self.cell(2, self.key_value(c, 2)))
            .child(div().w(px(self.col_width(3))).flex_none().child(usage))
            .child(
                div()
                    .when(
                        matches!(&c.kind,CredentialKind::Key{path} if path.is_empty()),
                        |d| d.text_color(cx.theme().warning),
                    )
                    .child(self.cell(4, self.key_value(c, 4))),
            )
    }
    pub(super) fn manager_header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let page = self.page_index();
        let labels = if page == 0 {
            vec![
                t!("Name"),
                t!("Address"),
                t!("Port"),
                t!("Username"),
                t!("Authentication method"),
                t!("Shared credential"),
                t!("Jump host"),
                t!("Last connection"),
            ]
        } else {
            vec![
                t!("Name"),
                t!("Type"),
                t!("Algorithm"),
                t!("Linked hosts"),
                t!("Status"),
            ]
        };
        let mut bar = h_flex()
            .id("manager-columns")
            .test_support()
            .h(px(34.))
            .flex_none()
            .bg(visual::canvas(cx));
        for (i, label) in labels.into_iter().enumerate() {
            let arrow = match self.sorted() {
                Some((n, desc)) if n == i => {
                    if desc {
                        " ↓"
                    } else {
                        " ↑"
                    }
                }
                _ => "",
            };
            bar = bar.child(
                h_flex()
                    .id(("manager-heading", i))
                    .test_support()
                    .flex_none()
                    .w(px(self.col_width(i)))
                    .items_center()
                    .child(
                        div()
                            .id(("manager-sort", i))
                            .test_support()
                            .pl_2()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .cursor_pointer()
                            .child(format!("{label}{arrow}"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if let Some(m) = &mut this.manager {
                                    m.sort[page] = match m.sort[page] {
                                        Some((n, true)) if n == i => None,
                                        Some((n, false)) if n == i => Some((i, true)),
                                        _ => Some((i, false)),
                                    };
                                    cx.notify();
                                }
                            })),
                    )
                    .on_drag_move(cx.listener(
                        move |this, ev: &DragMoveEvent<ColumnDrag>, _, cx| {
                            if ev.drag(cx).0 == i
                                && let Some(m) = &mut this.manager
                            {
                                m.widths[page][i] = (ev.event.position.x - ev.bounds.left())
                                    .as_f32()
                                    .clamp(if i == 0 { 150. } else { 60. }, 900.);
                                crate::columns::save(
                                    ["hosts", "keys"][page],
                                    m.widths[page].clone(),
                                );
                                cx.notify();
                            }
                        },
                    ))
                    .child(
                        div()
                            .id(("manager-divider", i))
                            .test_support()
                            .cursor(CursorStyle::ResizeLeftRight)
                            .w(px(8.))
                            .h(px(18.))
                            .on_click(cx.listener(move |this, ev: &ClickEvent, _, cx| {
                                if ev.click_count() == 2
                                    && let Some(m) = &mut this.manager
                                {
                                    m.widths[page][i] = if page == 0 {
                                        HOSTS_WIDTHS[i]
                                    } else {
                                        KEYS_WIDTHS[i]
                                    };
                                    crate::columns::save(
                                        ["hosts", "keys"][page],
                                        m.widths[page].clone(),
                                    );
                                    cx.notify();
                                }
                            }))
                            .on_drag(ColumnDrag(i), |_, _, _, cx| cx.new(|_| Empty))
                            .child(div().ml(px(3.)).h_full().w(px(1.)).bg(visual::divider(cx))),
                    ),
            );
        }
        bar
    }
    pub(super) fn grid_mode(&self) -> bool {
        self.manager.as_ref().is_some_and(|m| m.grid)
    }

    pub(super) fn item_layout(&self) -> Div {
        if let Some(manager) = self.manager.as_ref().filter(|m| m.grid) {
            div()
                .grid()
                .grid_cols(manager.columns)
                .gap_2()
                .w_full()
                .py_1()
        } else {
            v_flex().w_full()
        }
    }

    pub(super) fn manager_actions(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let mut actions = gpui_kit::component::toolbar::Toolbar::new("manager-tools").small();
        for (id, grid, label) in [
            ("manager-list", false, t!("List view")),
            ("manager-grid", true, t!("Grid view")),
        ] {
            actions = actions.child(
                Button::new(id)
                    .small()
                    .outline()
                    .label(label)
                    .toggled(self.grid_mode() == grid)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        if let Some(manager) = &mut this.manager {
                            manager.grid = grid;
                            cx.notify();
                        }
                    })),
            );
        }
        if self.page == PanelPage::Hosts {
            let panel = cx.entity();
            let group = panel.clone();
            let new = panel.clone();
            if let Some(id) = self.usage() {
                let name = self
                    .credentials
                    .iter()
                    .find(|c| c.id == id)
                    .map(|c| c.name.clone())
                    .unwrap_or_default();
                actions = actions.child(
                    Button::new("clear-usage")
                        .small()
                        .outline()
                        .icon(IconName::X)
                        .label(name)
                        .on_click(cx.listener(|this, _, _, cx| {
                            if let Some(m) = &mut this.manager {
                                m.usage = None;
                            }
                            this.clear_selection(cx);
                            cx.notify();
                        })),
                );
            }
            actions = actions
                .child(
                    Button::new("manager-import")
                        .small()
                        .ghost()
                        .icon(IconName::FileInput)
                        .label(t!("Import"))
                        .on_click(move |_, w, cx| {
                            import_dialog::choose_source(panel.clone(), None, w, cx)
                        }),
                )
                .child(
                    Button::new("manager-export")
                        .small()
                        .ghost()
                        .icon(IconName::Download)
                        .label(if self.selected.is_empty() {
                            t!("Export")
                        } else {
                            t!("Export selected")
                        })
                        .on_click(cx.listener(|this, _, w, cx| {
                            let scope = if this.selected.is_empty() {
                                BackupScope::All
                            } else {
                                BackupScope::Selected(this.selected.clone())
                            };
                            this.export_connections(scope, w, cx);
                        })),
                )
                .child(
                    Button::new("manager-group")
                        .small()
                        .outline()
                        .label(t!("New group"))
                        .on_click(move |_, w, cx| {
                            group_dialog::open_new(None, w, cx, group.clone())
                        }),
                )
                .child(
                    Button::new("manager-new")
                        .small()
                        .primary()
                        .icon(IconName::Plus)
                        .label(t!("New host"))
                        .on_click(move |_, w, cx| host_dialog::open_new(w, cx, new.clone())),
                );
        } else {
            actions = actions
                .child(
                    Button::new("manager-generate")
                        .small()
                        .outline()
                        .label(t!("Generate SSH key pair"))
                        .on_click(cx.listener(|this, _, w, cx| this.open_key_generator(w, cx))),
                )
                .child(
                    Button::new("manager-new-key")
                        .small()
                        .primary()
                        .icon(IconName::Plus)
                        .label(t!("New key"))
                        .on_click(cx.listener(|this, _, w, cx| this.open_new_key(w, cx))),
                );
        }
        h_flex()
            .id("manager-actions")
            .test_support()
            .flex_none()
            .overflow_x_scroll()
            .child(actions)
    }
    pub(super) fn table_width(&self) -> f32 {
        self.manager.as_ref().map_or(0., |m| {
            m.widths[self.page_index()].iter().sum::<f32>()
                + if self.page == PanelPage::Hosts {
                    8.
                } else {
                    108.
                }
        })
    }
}
