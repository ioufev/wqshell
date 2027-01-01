mod export;
mod manager;
use crate::visual::ToolbarButton as _;
use std::collections::{HashMap, HashSet};
use std::io::{Read as _, Write as _};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Sizable, WindowExt,
    button::Button,
    dialog::DialogButtonProps,
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wqshell_hosts::{
    ConnectionBackup, Credential, CredentialKind, Group, Host, SecretStore, Store,
    host_key_passphrase_key, host_password_key,
};

use crate::settings::{HostIconStyle, HostIcons, HostMark};
use crate::{credential_dialog, group_dialog, host_dialog, i18n::t, import_dialog, visual};

const CONNECTION_BACKUP_LIMIT: u64 = 4 * 1024 * 1024;

pub enum HostPanelEvent {
    SwitchSession(usize),
    Details(Host),
    Connect(Host),
    ConnectGroup(Vec<Host>),
    GroupTask(String, Vec<Host>, crate::group_task::Operation),
    Settings,
    Manager,
    Changed,
}

impl EventEmitter<HostPanelEvent> for HostPanel {}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum PanelPage {
    Hosts,
    Credentials,
}

#[derive(Clone)]
enum ConnectionNode {
    Host(String),
    Group(String),
}

#[derive(Clone)]
struct ConnectionDrag {
    node: ConnectionNode,
    name: String,
}

#[derive(Clone)]
struct CredentialDrag {
    id: String,
    name: String,
}

impl Render for CredentialDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(visual::divider(cx))
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .text_sm()
            .child(Icon::new(IconName::KeyRound).small())
            .child(self.name.clone())
    }
}

impl Render for ConnectionDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(visual::divider(cx))
            .bg(cx.theme().popover)
            .text_color(cx.theme().popover_foreground)
            .text_sm()
            .child(
                Icon::new(match self.node {
                    ConnectionNode::Host(_) => IconName::Server,
                    ConnectionNode::Group(_) => IconName::Folder,
                })
                .small(),
            )
            .child(self.name.clone())
    }
}

fn host_system_icon(family: &str) -> Option<Arc<RenderImage>> {
    use std::sync::OnceLock;

    if family != "linux" {
        return None;
    }
    static LINUX: OnceLock<Arc<RenderImage>> = OnceLock::new();
    let cached = &LINUX;
    let bytes = include_bytes!("../assets/host-icons/linux.png");
    Some(
        cached
            .get_or_init(|| {
                let mut pixels =
                    image::load_from_memory_with_format(bytes, image::ImageFormat::Png)
                        .expect("valid embedded host system icon")
                        .into_rgba8();
                for pixel in pixels.pixels_mut() {
                    pixel.0.swap(0, 2);
                }
                Arc::new(RenderImage::new([image::Frame::new(pixels)]))
            })
            .clone(),
    )
}

fn host_mark_size(family: &str, interface_size: f32) -> Pixels {
    let base = match family {
        "ubuntu" | "debian" => 18.,
        _ => 17.,
    };
    px(base + (interface_size.round().clamp(13., 16.) - 14.) * 0.5)
}

mod ubuntu;
pub(crate) use ubuntu::ubuntu_host_icon;

pub(crate) struct SystemIcons(pub HostIconStyle, pub HostIcons);
impl gpui_kit::Global for SystemIcons {}

pub(crate) fn system_icon(family: &str, mark: HostMark, size: Pixels, cx: &App) -> AnyElement {
    use HostMark::*;
    if family == "ubuntu" && mark != Mono {
        return ubuntu_host_icon(mark, size, cx).into_any_element();
    }
    if mark == Mark
        && let Some(image) = host_system_icon(family)
    {
        return img(image)
            .size(size)
            .object_fit(ObjectFit::Contain)
            .into_any_element();
    }
    let (file, color): (&[u8], Option<u32>) = match family {
        "ubuntu" => (
            include_bytes!("../assets/host-icons/ubuntu.svg"),
            Some(0xe95420),
        ),
        "debian" => (
            include_bytes!("../assets/host-icons/debian-compact.svg"),
            Some(if cx.theme().is_dark() {
                0xff6385
            } else {
                0xc60043
            }),
        ),
        "linux" => (include_bytes!("../assets/host-icons/linux-mono.svg"), None),
        "fedora" => (
            include_bytes!("../assets/host-icons/fedora.svg"),
            Some(0x51a2da),
        ),
        "rhel" => (
            include_bytes!("../assets/host-icons/redhat.svg"),
            Some(0xee0000),
        ),
        "centos" => (
            include_bytes!("../assets/host-icons/centos.svg"),
            Some(0x7753a4),
        ),
        "rocky" => (
            include_bytes!("../assets/host-icons/rockylinux.svg"),
            Some(0x10b981),
        ),
        "almalinux" => (
            include_bytes!("../assets/host-icons/almalinux.svg"),
            Some(0x008c89),
        ),
        "arch" => (
            include_bytes!("../assets/host-icons/archlinux.svg"),
            Some(0x1793d1),
        ),
        "alpine" => (
            include_bytes!("../assets/host-icons/alpinelinux.svg"),
            Some(0x2584ad),
        ),
        "suse" => (
            include_bytes!("../assets/host-icons/opensuse.svg"),
            Some(0x599a22),
        ),
        "gentoo" => (
            include_bytes!("../assets/host-icons/gentoo.svg"),
            Some(0x7c6f9b),
        ),
        "kali" => (
            include_bytes!("../assets/host-icons/kalilinux.svg"),
            Some(0x557c94),
        ),
        "manjaro" => (
            include_bytes!("../assets/host-icons/manjaro.svg"),
            Some(0x28a882),
        ),
        "raspbian" => (
            include_bytes!("../assets/host-icons/raspberrypi.svg"),
            Some(0xbc2251),
        ),
        "macos" => (
            include_bytes!("../assets/host-icons/apple.svg"),
            Some(0x738398),
        ),
        "windows" => (
            include_bytes!("../assets/host-icons/windows.svg"),
            Some(0x0078d4),
        ),
        "freebsd" => (
            include_bytes!("../assets/host-icons/freebsd.svg"),
            Some(0xab2b28),
        ),
        "openbsd" => (
            include_bytes!("../assets/host-icons/openbsd.svg"),
            Some(0xc98511),
        ),
        "netbsd" => (
            include_bytes!("../assets/host-icons/netbsd.svg"),
            Some(0xdf6700),
        ),
        "oracle" => (
            include_bytes!("../assets/host-icons/oracle.svg"),
            Some(0xd83228),
        ),
        "amazon" => (
            include_bytes!("../assets/host-icons/amazon.svg"),
            Some(0xdf8200),
        ),
        "openeuler" => (
            include_bytes!("../assets/host-icons/openeuler.svg"),
            Some(0x2367d6),
        ),
        "kylin" => (
            include_bytes!("../assets/host-icons/kylin.svg"),
            Some(0xc84128),
        ),
        "uos" => (
            include_bytes!("../assets/host-icons/uos.svg"),
            Some(0x1564dc),
        ),
        "deepin" => (
            include_bytes!("../assets/host-icons/deepin.svg"),
            Some(0x087ebb),
        ),
        "anolis" => (
            include_bytes!("../assets/host-icons/anolis.svg"),
            Some(0x008e83),
        ),
        "alinux" => (
            include_bytes!("../assets/host-icons/alinux.svg"),
            Some(0xea6200),
        ),
        "tencentos" => (
            include_bytes!("../assets/host-icons/tencentos.svg"),
            Some(0x1678dd),
        ),
        "opencloudos" => (
            include_bytes!("../assets/host-icons/opencloudos.svg"),
            Some(0x4262db),
        ),
        "openkylin" => (
            include_bytes!("../assets/host-icons/openkylin.svg"),
            Some(0xdb5822),
        ),
        "euleros" => (
            include_bytes!("../assets/host-icons/euleros.svg"),
            Some(0xce2233),
        ),
        "neokylin" => (
            include_bytes!("../assets/host-icons/neokylin.svg"),
            Some(0xb93229),
        ),
        "nfs" => (
            include_bytes!("../assets/host-icons/nfs.svg"),
            Some(0x215ba7),
        ),
        "fnos" => (
            include_bytes!("../assets/host-icons/fnos.svg"),
            Some(0x2471ee),
        ),
        "dsm" => (
            include_bytes!("../assets/host-icons/dsm.svg"),
            Some(0x687488),
        ),
        "qts" => (
            include_bytes!("../assets/host-icons/qts.svg"),
            Some(0x167e9b),
        ),
        "ugos" => (
            include_bytes!("../assets/host-icons/ugos.svg"),
            Some(0x008659),
        ),
        "tos" => (
            include_bytes!("../assets/host-icons/tos.svg"),
            Some(0x377bba),
        ),
        "bsd" => (
            include_bytes!("../assets/host-icons/dragonfly.svg"),
            Some(0xc33f47),
        ),
        _ => {
            return Icon::new(IconName::Server)
                .size(size)
                .text_color(visual::icon(cx))
                .into_any_element();
        }
    };
    let brand: Hsla = rgb(color.unwrap_or(0x526580)).into();
    let ink = if mark == Mono || color.is_none() {
        cx.theme().foreground
    } else if cx.theme().is_dark() {
        Hsla {
            l: brand.l.max(0.65),
            ..brand
        }
    } else {
        brand
    };
    let mut badge = h_flex()
        .size(size)
        .flex_none()
        .items_center()
        .justify_center();
    let (scale, tint) = match mark {
        Circle | Square => {
            badge = badge
                .rounded(size * if mark == Circle { 0.5 } else { 0.24 })
                .bg(brand);
            (0.71, rgb(0xffffff).into())
        }
        Soft => {
            badge = badge.rounded(size * 0.25).bg(ink.opacity(0.15));
            (0.80, ink)
        }
        _ => (1., ink),
    };
    badge
        .child(
            Icon::default()
                .data(file)
                .size(px((size.as_f32() * scale).round()))
                .text_color(tint),
        )
        .into_any_element()
}

#[derive(Clone)]
enum BackupScope {
    Selected(HashSet<String>),
    All,
    Group(String),
    Host(String),
}

pub struct HostPanel {
    manager: Option<manager::Manager>,
    pub(crate) store: Store,
    pub(crate) secrets: Arc<dyn SecretStore>,
    pub(crate) probe_runtime: Option<tokio::runtime::Handle>,
    groups: Vec<Group>,
    hosts: Vec<Host>,
    host_systems: HashMap<String, (String, String)>,
    pub(crate) sidebar_layout: wqshell_hosts::SidebarLayout,
    pub(crate) toggle_section: Option<Rc<dyn Fn(bool, &mut Window, &mut App)>>,
    pub(crate) show_host_address: bool,
    pub(crate) host_icons: HostIcons,
    pub(crate) host_icon_style: HostIconStyle,
    credentials: Vec<Credential>,
    page: PanelPage,
    expanded: HashSet<String>,
    selected: HashSet<String>,
    selected_credential: Option<String>,
    anchor: Option<String>,
    tree_focus: FocusHandle,
    hover_group: Option<(String, Task<()>)>,
    sessions: HashMap<String, Vec<(usize, String)>>,
    session_host_id: Option<String>,
    before_filter: Option<Point<Pixels>>,
    host_scroll: ScrollHandle,
    reveal: Option<String>,
    flash: Option<(String, f32, Task<()>)>,
    search: Entity<InputState>,
    _subscriptions: Vec<Subscription>,
}

impl HostPanel {
    pub fn new(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search hosts")));
        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe_in(&search, window, |this: &mut Self, _, event, _, cx| {
                if matches!(event, InputEvent::Change) {
                    if this.search.read(cx).value().is_empty() {
                        if let Some(offset) = this.before_filter.take() {
                            this.host_scroll.set_offset(offset);
                        }
                    } else {
                        this.before_filter
                            .get_or_insert_with(|| this.host_scroll.offset());
                        this.host_scroll.set_offset(Default::default());
                    }
                    this.clear_selection(cx);
                    cx.notify();
                }
            }),
        );

        let groups = store.groups().unwrap_or_default();
        let hosts = store.hosts().unwrap_or_default();
        let host_systems = store.host_systems().unwrap_or_default();
        let credentials = store.credentials().unwrap_or_default();
        let expanded = groups.iter().map(|g| g.id.clone()).collect();
        Self {
            store,
            secrets,
            probe_runtime: None,
            manager: None,
            groups,
            hosts,
            host_systems,
            sidebar_layout: Default::default(),
            toggle_section: None,
            show_host_address: false,
            host_icons: HostIcons::default(),
            host_icon_style: HostIconStyle::default(),
            credentials,
            page: PanelPage::Hosts,
            expanded,
            selected: HashSet::new(),
            selected_credential: None,
            anchor: None,
            tree_focus: cx.focus_handle(),
            hover_group: None,
            sessions: HashMap::new(),
            session_host_id: None,
            before_filter: None,
            host_scroll: ScrollHandle::new(),
            reveal: None,
            flash: None,
            search,
            _subscriptions: subscriptions,
        }
    }

    pub(crate) fn set_session_host(
        &mut self,
        sessions: HashMap<String, Vec<(usize, String)>>,
        host_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        if self.sessions != sessions || self.session_host_id.as_deref() != host_id {
            self.sessions = sessions;
            self.session_host_id = host_id.map(str::to_owned);
            cx.notify();
        }
    }

    pub(crate) fn locate_host(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(host) = self.saved_host(id) else {
            return;
        };
        let mut parent = host.group_id.clone();
        for _ in 0..self.groups.len() {
            let Some(group) = parent.take() else { break };
            parent = self
                .groups
                .iter()
                .find(|g| g.id == group)
                .and_then(|g| g.parent_id.clone());
            self.expanded.insert(group);
        }
        if self.page != PanelPage::Hosts || !self.search.read(cx).value().is_empty() {
            self.select_page(PanelPage::Hosts, window, cx);
        }
        // InputEvent::Change clears old selections after resetting the search.
        let id = id.to_owned();
        let panel = cx.entity().downgrade();
        cx.defer(move |cx| {
            let _ = panel.update(cx, move |this, cx| {
                this.selected = HashSet::from([id.clone()]);
                this.anchor = Some(id.clone());
                this.reveal = Some(id.clone());
                let task = cx.spawn(async move |panel, cx| {
                    for step in (0..16).rev() {
                        cx.background_executor()
                            .timer(std::time::Duration::from_millis(50))
                            .await;
                        if panel
                            .update(cx, |this, cx| {
                                if let Some((_, intensity, _)) = &mut this.flash {
                                    *intensity = step as f32 / 16.;
                                }
                                cx.notify();
                            })
                            .is_err()
                        {
                            break;
                        }
                    }
                });
                this.flash = Some((id, 1., task));
                cx.notify();
            });
        });
    }

    pub(crate) fn remember_system(
        &mut self,
        host: &Host,
        family: &str,
        label: &str,
        cx: &mut Context<Self>,
    ) {
        if self
            .host_systems
            .get(&host.id)
            .is_some_and(|(saved_family, saved_label)| {
                saved_family == family && saved_label == label
            })
        {
            return;
        }
        match self.store.remember_host_system(host, family, label) {
            Ok(true) => {
                self.host_systems
                    .insert(host.id.clone(), (family.into(), label.into()));
                cx.emit(HostPanelEvent::Changed);
                cx.notify();
            }
            Ok(false) => {}
            Err(error) => eprintln!("wqshell: cannot save host system: {error:#}"),
        }
    }

    pub(crate) fn recent_host_icon(&self, host: &Host, cx: &App) -> AnyElement {
        self.render_host_icon(self.saved_host(&host.id).unwrap_or(host), "recent-os", cx)
    }

    fn resolved_icon<'a>(&'a self, host: &Host) -> Option<(&'a str, &'a str)> {
        host.icon_override
            .as_deref()
            .and_then(crate::system_icons::lookup)
            .or_else(|| {
                self.host_systems
                    .get(&host.id)
                    .map(|(id, name)| (id.as_str(), name.as_str()))
            })
    }

    pub(crate) fn detail_icon(&self, host: &Host, cx: &App) -> AnyElement {
        if self.host_icon_style == HostIconStyle::Brand
            && let Some((family, _)) = self.resolved_icon(self.saved_host(&host.id).unwrap_or(host))
        {
            let mark = self.host_icons.get(family).copied().unwrap_or_default();
            return system_icon(family, mark, px(32.), cx);
        }
        Icon::new(IconName::Server)
            .large()
            .text_color(visual::icon(cx))
            .into_any_element()
    }

    fn host_icon(&self, host: &Host, cx: &App) -> AnyElement {
        self.render_host_icon(host, "host-os", cx)
    }

    fn render_host_icon(&self, host: &Host, prefix: &str, cx: &App) -> AnyElement {
        let interface_size = cx.theme().font_size.as_f32() * 0.875;
        let tint = visual::icon(cx);
        let fallback = || {
            Icon::new(IconName::Server)
                .size(host_mark_size("", interface_size))
                .text_color(tint)
        };
        let Some((family, label)) = self
            .resolved_icon(host)
            .filter(|_| self.host_icon_style != HostIconStyle::Generic)
        else {
            return h_flex()
                .justify_center()
                .size(px(20.))
                .flex_none()
                .child(fallback())
                .into_any_element();
        };
        let size = host_mark_size(family, interface_size);
        let mark = self.host_icons.get(family).copied().unwrap_or_default();
        let content = system_icon(family, mark, size, cx);
        let label = label.to_owned();
        h_flex()
            .id(SharedString::from(format!("{prefix}-{}", host.id)))
            .test_support()
            .aria_label(label.clone())
            .justify_center()
            .size(px(20.))
            .flex_none()
            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(label.clone())).into())
            .child(content)
            .into_any_element()
    }

    fn session_marker(id: String, cx: &App) -> impl IntoElement {
        div()
            .id(ElementId::Name(id.into()))
            .test_support()
            .flex_none()
            .size(px(6.))
            .rounded_full()
            .bg(visual::icon(cx))
            .aria_label(t!("Current session host"))
            .tooltip(|_, cx| {
                cx.new(|_| Tooltip::new(t!("Current session host").into_owned()))
                    .into()
            })
    }

    pub(crate) fn quick_hosts(&self) -> &[Host] {
        &self.hosts
    }
    pub(crate) fn saved_host(&self, id: &str) -> Option<&Host> {
        self.hosts.iter().find(|h| h.id == id)
    }

    pub(crate) fn clear_selection(&mut self, cx: &mut Context<Self>) {
        self.anchor = None;
        if self.selected_credential.take().is_some() || !self.selected.is_empty() {
            self.selected.clear();
            cx.notify();
        }
    }

    fn visible_hosts(&self, cx: &App) -> Vec<&Host> {
        fn visit<'a>(panel: &'a HostPanel, parent: Option<&str>, out: &mut Vec<&'a Host>) {
            for group in panel.child_groups(parent) {
                if panel.expanded.contains(&group.id) {
                    visit(panel, Some(&group.id), out);
                }
            }
            out.extend(panel.hosts_in(parent));
        }
        let query = self.query(cx);
        if !query.is_empty() || self.usage().is_some() {
            return self.sort_hosts(
                self.hosts
                    .iter()
                    .filter(|h| {
                        self.included(h) && host_match(&h.name, &h.address, &h.username, &query)
                    })
                    .collect(),
            );
        }
        let mut out = Vec::new();
        visit(self, None, &mut out);
        out
    }

    fn chosen(&self, cx: &App) -> Vec<Host> {
        self.visible_hosts(cx)
            .into_iter()
            .filter(|h| self.selected.contains(&h.id))
            .cloned()
            .collect()
    }

    fn select_host(&mut self, id: &str, modifiers: Modifiers, cx: &mut Context<Self>) {
        let additive = modifiers.control || modifiers.platform;
        if modifiers.shift
            && let Some(anchor) = &self.anchor
        {
            let visible = self.visible_hosts(cx);
            if let (Some(a), Some(b)) = (
                visible.iter().position(|h| &h.id == anchor),
                visible.iter().position(|h| h.id == id),
            ) {
                let range = visible[a.min(b)..=a.max(b)]
                    .iter()
                    .map(|h| h.id.clone())
                    .collect::<Vec<_>>();
                if !additive {
                    self.selected.clear();
                }
                self.selected.extend(range);
                cx.notify();
                return;
            }
        }
        let toggle = self.selected.contains(id) && (additive || self.selected.len() == 1);
        if !additive {
            self.selected.clear();
        }
        if toggle {
            self.selected.remove(id);
        } else {
            self.selected.insert(id.to_owned());
        }
        self.anchor = Some(id.to_owned());
        cx.notify();
    }

    fn batch_menu(menu: PopupMenu, panel: Entity<Self>) -> PopupMenu {
        let connect = panel.clone();
        let edit = panel.clone();
        menu.item(
            PopupMenuItem::new(t!("Connect selected hosts"))
                .icon(Icon::new(IconName::Play))
                .on_click(move |_, _, cx| {
                    connect.update(cx, |p, cx| {
                        cx.emit(HostPanelEvent::ConnectGroup(p.chosen(cx)))
                    })
                }),
        )
        .item(
            PopupMenuItem::new(t!("Move to group…"))
                .icon(Icon::new(IconName::Folder))
                .on_click(move |_, window, cx| {
                    let hosts = edit.read(cx).chosen(cx);
                    host_dialog::open_move_hosts(&hosts, window, cx, edit.clone());
                }),
        )
        .item(
            PopupMenuItem::new(t!("Clear selection"))
                .on_click(move |_, _, cx| panel.update(cx, |p, cx| p.clear_selection(cx))),
        )
    }

    pub fn reload(&mut self, cx: &mut Context<Self>) {
        self.refresh_data(cx);
        cx.emit(HostPanelEvent::Changed);
    }

    pub(crate) fn refresh_data(&mut self, cx: &mut Context<Self>) {
        let old_groups = self
            .groups
            .iter()
            .map(|g| g.id.clone())
            .collect::<HashSet<_>>();
        self.groups = self.store.groups().unwrap_or_default();
        self.hosts = self.store.hosts().unwrap_or_default();
        self.host_systems = self.store.host_systems().unwrap_or_default();
        self.credentials = self.store.credentials().unwrap_or_default();
        self.selected_credential = self
            .selected_credential
            .take()
            .filter(|id| self.credentials.iter().any(|c| &c.id == id));
        for group in &self.groups {
            if !old_groups.contains(&group.id) {
                self.expanded.insert(group.id.clone());
            }
        }
        self.selected
            .retain(|id| self.hosts.iter().any(|h| &h.id == id));
        self.refresh_manager(cx);
        cx.notify();
    }

    fn export_native(&self, scope: BackupScope, window: &mut Window, cx: &mut Context<Self>) {
        let directory = dirs::download_dir()
            .or_else(dirs::home_dir)
            .unwrap_or_default();
        let filename = match scope {
            BackupScope::All | BackupScope::Selected(_) => "wqshell-connections.toml",
            BackupScope::Group(_) => "wqshell-group.toml",
            BackupScope::Host(_) => "wqshell-connection.toml",
        };
        let prompt = cx.prompt_for_new_path(&directory, Some(filename));
        let store = self.store.clone();
        window
            .spawn(cx, async move |cx| {
                let prompt_result = prompt
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                let result = || -> anyhow::Result<bool> {
                    let Some(path) = prompt_result? else {
                        return Ok(false);
                    };
                    let backup = match &scope {
                        BackupScope::All => store.connection_backup()?,
                        BackupScope::Selected(ids) => store.selected_backup(ids)?,
                        BackupScope::Group(id) => store.group_backup(id)?,
                        BackupScope::Host(id) => store.host_backup(id)?,
                    };
                    let contents = toml::to_string_pretty(&backup)?;
                    anyhow::ensure!(
                        contents.len() as u64 <= CONNECTION_BACKUP_LIMIT,
                        "connection backup is larger than 4 MiB"
                    );
                    let directory = path
                        .parent()
                        .filter(|path| !path.as_os_str().is_empty())
                        .unwrap_or_else(|| std::path::Path::new("."));
                    let mut file = tempfile::NamedTempFile::new_in(directory)?;
                    file.write_all(contents.as_bytes())?;
                    file.persist(path)?;
                    Ok(true)
                };
                let _ = cx.update(|window, cx| match result() {
                    Ok(true) => window.push_notification(t!("Connections exported."), cx),
                    Ok(false) => {}
                    Err(error) => window.push_notification(
                        t!("Could not export connections: {error}", error = error),
                        cx,
                    ),
                });
            })
            .detach();
    }

    pub(crate) fn import_connections(
        &self,
        destination: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("Import connections…").into()),
        });
        let store = self.store.clone();
        let panel = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let prompt_result = prompt
                    .await
                    .map_err(anyhow::Error::from)
                    .and_then(|result| result);
                let result = || -> anyhow::Result<Option<ConnectionBackup>> {
                    let Some(path) = prompt_result?.and_then(|paths| paths.into_iter().next())
                    else {
                        return Ok(None);
                    };
                    let mut contents = String::new();
                    std::fs::File::open(path)?
                        .take(CONNECTION_BACKUP_LIMIT + 1)
                        .read_to_string(&mut contents)?;
                    anyhow::ensure!(
                        contents.len() as u64 <= CONNECTION_BACKUP_LIMIT,
                        "connection backup is larger than 4 MiB"
                    );
                    let backup: ConnectionBackup = toml::from_str(&contents)?;
                    Ok(Some(backup))
                };
                let _ = cx.update(|window, cx| match result() {
                    Ok(Some(backup)) => {
                        if let Some(panel) = panel.upgrade() {
                            import_dialog::restore(backup, destination, store, panel, window, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => window.push_notification(
                        t!("Could not import connections: {error}", error = error),
                        cx,
                    ),
                });
            })
            .detach();
    }

    fn query<'a>(&self, cx: &'a App) -> std::borrow::Cow<'a, str> {
        self.search.read(cx).value().to_lowercase().into()
    }

    fn child_groups(&self, parent_id: Option<&str>) -> Vec<&Group> {
        self.groups
            .iter()
            .filter(|g| g.parent_id.as_deref() == parent_id)
            .collect()
    }

    fn hosts_in(&self, group_id: Option<&str>) -> Vec<&Host> {
        self.sort_hosts(
            self.hosts
                .iter()
                .filter(|h| h.group_id.as_deref() == group_id)
                .collect(),
        )
    }

    fn hosts_in_group_tree(&self, group_id: &str) -> Vec<Host> {
        let mut group_ids = HashSet::from([group_id]);
        let mut pending = vec![group_id];
        while let Some(parent_id) = pending.pop() {
            for child in self.child_groups(Some(parent_id)) {
                if group_ids.insert(child.id.as_str()) {
                    pending.push(&child.id);
                }
            }
        }
        self.hosts
            .iter()
            .filter(|host| {
                host.group_id
                    .as_deref()
                    .is_some_and(|id| group_ids.contains(id))
            })
            .cloned()
            .collect()
    }

    fn can_move(&self, node: &ConnectionNode, destination: Option<&str>) -> bool {
        match node {
            ConnectionNode::Host(id) => self.hosts.iter().any(|h| {
                (h.id == *id || (self.selected.contains(id) && self.selected.contains(&h.id)))
                    && h.group_id.as_deref() != destination
            }),
            ConnectionNode::Group(id) => {
                let Some(group) = self.groups.iter().find(|group| group.id == *id) else {
                    return false;
                };
                if group.parent_id.as_deref() == destination {
                    return false;
                }
                let mut parent = destination;
                while let Some(candidate) = parent {
                    if candidate == id {
                        return false;
                    }
                    parent = self
                        .groups
                        .iter()
                        .find(|group| group.id == candidate)
                        .and_then(|group| group.parent_id.as_deref());
                }
                true
            }
        }
    }

    fn connection_drop_target<E: InteractiveElement>(
        row: E,
        destination: Option<String>,
        cx: &mut Context<Self>,
    ) -> E {
        let panel = cx.entity();
        let hover_destination = destination.clone();
        row.drag_over::<ConnectionDrag>(move |style, drag, _, cx| {
            if panel
                .read(cx)
                .can_move(&drag.node, hover_destination.as_deref())
            {
                style.bg(visual::selected(cx))
            } else {
                style
            }
        })
        .on_drop(cx.listener(move |this, drag: &ConnectionDrag, window, cx| {
            cx.stop_propagation();
            this.hover_group = None;
            let target = destination.as_deref();
            if !this.can_move(&drag.node, target) {
                return;
            }
            let result = match &drag.node {
                ConnectionNode::Host(id)
                    if this.selected.len() > 1 && this.selected.contains(id) =>
                {
                    let ids = this
                        .chosen(cx)
                        .into_iter()
                        .map(|h| h.id)
                        .collect::<Vec<_>>();
                    this.store
                        .move_hosts(&ids, target, None)
                        .map(|_| this.clear_selection(cx))
                }
                ConnectionNode::Host(id) => this.store.move_host(id, target),
                ConnectionNode::Group(id) => this.store.move_group(id, target),
            };
            match result {
                Ok(()) => {
                    let mut expanded = this.expanded.clone();
                    expanded.extend(destination.iter().cloned());
                    this.reload(cx);
                    this.expanded = expanded;
                }
                Err(error) => window.push_notification(
                    t!(
                        "Could not move {name}: {error}",
                        name = &drag.name,
                        error = error
                    ),
                    cx,
                ),
            }
        }))
    }

    fn reorder_zone(
        anchor: ConnectionNode,
        after: bool,
        inset: Pixels,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let panel = cx.entity();
        let allowed = move |source: &ConnectionNode, target: &ConnectionNode, cx: &App| match (
            source, target,
        ) {
            (ConnectionNode::Host(id), ConnectionNode::Host(anchor)) => {
                let p = panel.read(cx);
                id != anchor && !(p.selected.len() > 1 && p.selected.contains(id))
            }
            (ConnectionNode::Group(id), ConnectionNode::Group(anchor)) if id != anchor => {
                let panel = panel.read(cx);
                let parent = panel
                    .groups
                    .iter()
                    .find(|g| g.id == *anchor)
                    .and_then(|g| g.parent_id.as_deref());
                panel
                    .groups
                    .iter()
                    .any(|group| group.id == *id && group.parent_id.as_deref() == parent)
                    || panel.can_move(source, parent)
            }
            _ => false,
        };
        let hover_allowed = allowed.clone();
        let hover_anchor = anchor.clone();
        let drop_anchor = anchor.clone();
        let height = if matches!(anchor, ConnectionNode::Group(_)) {
            0.25
        } else {
            0.5
        };
        div()
            .absolute()
            .left(inset)
            .right_2()
            .h(relative(height))
            .border_color(gpui_kit::transparent_black())
            .when(after, |zone| zone.bottom_0().border_b_2())
            .when(!after, |zone| zone.top_0().border_t_2())
            .drag_over::<ConnectionDrag>(move |style, drag, _, cx| {
                if hover_allowed(&drag.node, &hover_anchor, cx) {
                    style.border_color(cx.theme().primary)
                } else {
                    style
                }
            })
            .can_drop(move |value, _, cx| {
                value
                    .downcast_ref::<ConnectionDrag>()
                    .is_some_and(|drag| allowed(&drag.node, &anchor, cx))
            })
            .on_drop(cx.listener(move |this, drag: &ConnectionDrag, window, cx| {
                cx.stop_propagation();
                let result = match (&drag.node, &drop_anchor) {
                    (ConnectionNode::Host(id), ConnectionNode::Host(anchor)) => {
                        this.store.place_host(id, anchor, after)
                    }
                    (ConnectionNode::Group(id), ConnectionNode::Group(anchor)) => {
                        this.store.place_group(id, anchor, after)
                    }
                    _ => return,
                };
                match result {
                    Ok(()) => {
                        let expanded = this.expanded.clone();
                        this.reload(cx);
                        this.expanded = expanded;
                    }
                    Err(error) => window.push_notification(
                        t!(
                            "Could not move {name}: {error}",
                            name = &drag.name,
                            error = error
                        ),
                        cx,
                    ),
                }
            }))
    }

    fn toggle_group(&mut self, id: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(id) {
            self.expanded.insert(id.to_string());
        }
        let visible: HashSet<_> = self
            .visible_hosts(cx)
            .into_iter()
            .map(|h| h.id.clone())
            .collect();
        self.selected.retain(|id| visible.contains(id));
        cx.notify();
    }

    fn delete_host(&mut self, host: &Host, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let secrets = Arc::clone(&self.secrets);
        let panel = cx.entity().clone();
        let id = host.id.clone();
        let name = host.name.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let store = store.clone();
            let secrets = Arc::clone(&secrets);
            let panel = panel.clone();
            let id = id.clone();
            alert
                .title(t!("Delete host {name}?", name = name))
                .description(t!(
                    "The saved password or key passphrase is removed from encrypted vault."
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            if let Err(err) = store.delete_host(&id) {
                                log_error(err, cx);
                                return false;
                            }
                            let _ = secrets.delete(&host_password_key(&id));
                            let _ = secrets.delete(&host_key_passphrase_key(&id));
                            panel.update(cx, |panel, cx| panel.reload(cx));
                            true
                        }),
                )
        });
    }

    fn delete_group(&mut self, group: &Group, window: &mut Window, cx: &mut Context<Self>) {
        let store = self.store.clone();
        let panel = cx.entity().clone();
        let id = group.id.clone();
        let name = group.name.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let store = store.clone();
            let panel = panel.clone();
            let id = id.clone();
            alert
                .title(t!("Delete group {name}?", name = name))
                .description(t!(
                    "Subgroups are deleted too; hosts inside move to the top level."
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(t!("Delete"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            if let Err(err) = store.delete_group(&id) {
                                log_error(err, cx);
                                return false;
                            }
                            panel.update(cx, |panel, cx| panel.reload(cx));
                            true
                        }),
                )
        });
    }

    fn render_host_row(
        &self,
        host: &Host,
        depth: usize,
        draggable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected = self.selected.contains(&host.id);
        let multi = selected && self.selected.len() > 1;
        let count = self.selected.len();
        let session_panel = cx.entity().clone();
        let session_host = host.clone();
        let has_session = self.session_host_id.as_deref() == Some(host.id.as_str());
        let host_row = host.clone();
        let full_name = format!(
            "{} · {}@{}:{}",
            host.name, host.username, host.address, host.port
        );
        let host_menu = host.clone();
        let host_edit = host.clone();
        let host_delete = host.clone();
        let panel = cx.entity().clone();
        let panel_edit = cx.entity().clone();
        let panel_delete = cx.entity().clone();

        // Group headers spend one indent step on their chevron and icon gap.
        let tree_indent = depth as f32 * 16.;
        let grouped_host_inset = if depth > 0 { 12. } else { 0. };

        h_flex()
            .id(ElementId::Name(format!("{}host-{}", if self.manager.is_some() { "manager-" } else { "" }, host.id).into()))
            .test_support()
            .w_full()
            .when(self.manager.is_none(),|r|r.gap_2())
            .px_2()
            .py_1()
            .pl(px(8. + tree_indent + grouped_host_inset))
            .rounded_md()
            .cursor_pointer()
            .map(|row|visual::list_row(row,selected,cx))
            .when_some(self.flash.as_ref().filter(|(id, k, _)| selected && id == &host.id && *k > 0.), |row, (_, k, _)| {
                row.bg(visual::selected(cx).blend(cx.theme().primary.opacity(0.18 * *k)))
            })
            .when(self.reveal.as_ref() == Some(&host.id), |row| {
                let panel = cx.entity().downgrade();
                let id = host.id.clone();
                row.relative().child(canvas(move |bounds, window, cx| {
                    window.defer(cx, move |_, cx| {
                        let _ = panel.update(cx, |this, cx| {
                            if this.reveal.as_ref() != Some(&id) { return; }
                            this.reveal = None;
                            let scroll = &this.host_scroll;
                            let delta = scroll.bounds().center().y - bounds.center().y;
                            let y = (scroll.offset().y + delta).max(-scroll.max_offset().y).min(px(0.));
                            scroll.set_offset(point(px(0.), y));
                            cx.notify();
                        });
                    });
                }, |_, _, _, _| {}).absolute().inset_0())
            })
            .when(self.manager.is_some() && !self.grid_mode(), |row|row.h(px(34.)).pl_0())
            .when(self.grid_mode(), |r| r.min_w_0().h(px(68.)).px_3()
                .border_1().border_color(visual::divider(cx)).rounded_lg()
                .when(!selected, |r| r.bg(visual::surface(cx))))
            .child(h_flex().gap_2().overflow_hidden()
                .map(|r|if self.manager.is_some() && !self.grid_mode(){r.flex_none().w(px(self.col_width(0))).pl(px((8.+tree_indent+grouped_host_inset).min(self.col_width(0)-76.)))}else{r.flex_1().min_w_0()})
            .child(self.host_icon(host, cx))
            .child(
                h_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_2()
                    .when(self.grid_mode(), |r| r.flex_col().items_start().gap_1())
                    .overflow_hidden()
                    .child(
                        div()
                            .id("host-row-name")
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .tooltip(move |_, cx| cx.new(|_| Tooltip::new(full_name.clone())).into())
                            .child(host.name.clone()),
                    )
                    .when(self.grid_mode(), |r| r.child(div().w_full().truncate().text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(format!("{}@{}:{}", host.username, host.address, host.port))))
                    .when(self.manager.is_none() && self.show_host_address, |row| {
                        row.child(
                            div()
                                .id(ElementId::Name(format!("host-address-{}", host.id).into()))
                                .test_support()
                                .aria_label(host.address.clone())
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(host.address.clone()),
                        )
                    }),
            )
            .when_some(self.sessions.get(&host.id), |row,sessions|{
                let sessions=sessions.clone();
                let button=Button::new(ElementId::Name(format!("switch-host-{}",host.id).into())).auxiliary_tool().xsmall()
                .tooltip(crate::monitor::detail::tr("切换已打开的终端","Switch open terminal"))
                .when(sessions.len()>1,|b|b.label(sessions.len().to_string()))
                .when(sessions.len()==1,|b|b.child(div().size(px(6.)).rounded_full().bg(if has_session{visual::icon(cx)}else{cx.theme().muted_foreground})))
                .dropdown_menu_with_anchor(Anchor::TopRight,move|mut menu,_,_|{
                    for (id,label) in sessions.iter().cloned(){
                        let panel=session_panel.clone();
                        menu=menu.item(PopupMenuItem::new(label).on_click(move|_,_,cx|panel.update(cx,|_,cx|cx.emit(HostPanelEvent::SwitchSession(id)))));
                    }
                    let panel=session_panel.clone();let host=session_host.clone();
                    menu.separator().item(PopupMenuItem::new(t!("New session to this host")).on_click(move|_,_,cx|panel.update(cx,|_,cx|cx.emit(HostPanelEvent::Connect(host.clone())))))
                });
                row.child(div().id(ElementId::Name(format!("{}-host-{}",if has_session{"session"}else{"open"},host.id).into())).test_support().when(has_session,|d|d.rounded_md().bg(visual::selected(cx))).child(button))
            })
            )
            .when(self.manager.is_some() && !self.grid_mode(),|row|row.child(self.host_cells(host)))
            .when(draggable, |row| {
                let node = ConnectionNode::Host(host.id.clone());
                let inset = px(8. + tree_indent + grouped_host_inset);
                row.relative()
                    .child(Self::reorder_zone(node.clone(), false, inset, cx))
                    .child(Self::reorder_zone(node.clone(), true, inset, cx))
                    .on_drag(ConnectionDrag {
                    node,
                    name: if multi {format!("{} + {}",host.name,count-1)}else{host.name.clone()},
                }, |drag, _, _, cx| cx.new(|_| drag.clone()))
            })
            .on_click(cx.listener(move |this,event:&ClickEvent,window,cx|{
                this.tree_focus.focus(window,cx);
                let m=event.modifiers();
                if visual::opens_row(event) {
                    this.selected=HashSet::from([host_row.id.clone()]);
                    this.anchor=Some(host_row.id.clone());
                    cx.emit(HostPanelEvent::Connect(host_row.clone()));
                    cx.notify();
                }else{this.select_host(&host_row.id,m,cx);}
            }))
            .context_menu(move |menu, _, cx| {
                if !selected{
                    panel.update(cx,|this,cx|{
                        this.selected=HashSet::from([host_menu.id.clone()]);
                        this.anchor=Some(host_menu.id.clone());cx.notify();
                    });
                }
                if multi {return Self::batch_menu(menu,panel.clone());}
                let details = host_menu.clone();
                let details_panel = panel.clone();
                let activate = host_menu.clone();
                let edit = host_edit.clone();
                let delete = host_delete.clone();
                let copy = host_edit.clone();
                let copy_panel = panel_edit.clone();
                let panel_activate = panel.clone();
                let panel_edit = panel_edit.clone();
                let panel_delete = panel_delete.clone();
                menu.item(
                    PopupMenuItem::new(t!("Connect"))
                        .icon(Icon::new(IconName::Play))
                        .on_click(move |_, _, cx| {
                            panel_activate.update(cx, |_, cx| {
                                cx.emit(HostPanelEvent::Connect(activate.clone()))
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Host details"))
                        .icon(Icon::new(IconName::Server))
                        .on_click(move |_, _, cx| {
                            details_panel.update(cx, |_, cx| cx.emit(HostPanelEvent::Details(details.clone())));
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Edit…"))
                        .icon(Icon::new(IconName::Pencil))
                        .on_click(move |_, window, cx| {
                            host_dialog::open_for_edit(&edit, window, cx, panel_edit.clone());
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Duplicate connection"))
                        .icon(Icon::new(IconName::Copy))
                        .on_click(move |_, window, cx| {
                            copy_panel.update(cx, |panel, cx| {
                                let suffix = t!("{name} (copy)", name = "");
                                let name: String = copy.name.chars()
                                    .take(host_dialog::HOST_NAME_LIMIT.saturating_sub(suffix.chars().count()))
                                    .collect();
                                let name = t!("{name} (copy)", name = name.trim_end());
                                match panel.store.duplicate_connection(&copy.id, &name) {
                                    Ok(_) => {
                                        panel.reload(cx);
                                        window.push_notification(t!("Connection copied. Set its login credentials before connecting."), cx);
                                    }
                                    Err(error) => window.push_notification(error.to_string(), cx),
                                }
                            });
                        }),
                )
                .item(
                    PopupMenuItem::new(t!("Move to group…"))
                        .icon(Icon::new(IconName::FolderInput))
                        .on_click({
                            let host = host_edit.clone();
                            let panel = panel.clone();
                            move |_, window, cx| host_dialog::open_move(&host, window, cx, panel.clone())
                        }),
                )
                .separator()
                .item(PopupMenuItem::new(t!("Export this connection…")).icon(Icon::new(IconName::Download))
                    .on_click({
                        let panel = panel.clone();
                        let id = host_menu.id.clone();
                        move |_, window, cx| panel.update(cx, |this, cx| this.export_connections(BackupScope::Host(id.clone()), window, cx))
                    }))
                .separator()
                .item(
                    PopupMenuItem::new(t!("Delete…"))
                        .icon(Icon::new(IconName::Trash))
                        .on_click(move |_, window, cx| {
                            panel_delete
                                .update(cx, |panel, cx| panel.delete_host(&delete, window, cx));
                        }),
                )
            })
            .into_any_element()
    }

    fn render_group(&self, group: &Group, depth: usize, cx: &mut Context<Self>) -> AnyElement {
        let expanded = self.expanded.contains(&group.id);
        let contains_session = !expanded
            && self.session_host_id.as_ref().is_some_and(|id| {
                self.hosts_in_group_tree(&group.id)
                    .iter()
                    .any(|host| &host.id == id)
            });
        let child_groups = self.child_groups(Some(&group.id));
        let hosts = self.hosts_in(Some(&group.id));

        let hover_id = group.id.clone();
        let group_toggle = group.clone();
        let group_rename = group.clone();
        let group_delete = group.clone();
        let group_subgroup = group.clone();
        let panel_rename = cx.entity().clone();
        let panel_delete = cx.entity().clone();
        let panel_subgroup = cx.entity().clone();

        let mut children = Vec::new();
        if expanded {
            for child in child_groups {
                children.push(self.render_group(child, depth + 1, cx));
            }
            for host in hosts {
                children.push(self.render_host_row(host, depth + 1, true, cx));
            }
        }

        v_flex()
            .w_full()
            .when(self.grid_mode(), |group| group.col_span_full())
            .child(
                h_flex()
                    .id(ElementId::Name(format!("group-{}", group.id).into()))
                    .test_support()
                    .w_full()
                    .gap_1()
                    .px_2()
                    .py_1()
                    .pl(px(8. + depth as f32 * 16.))
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|this| this.bg(visual::hover(cx)))
                    .child(
                        Icon::new(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .xsmall(),
                    )
                    .child(
                        Icon::new(if expanded {
                            IconName::FolderOpen
                        } else {
                            IconName::Folder
                        })
                        .small()
                        .text_color(visual::folder_icon(cx)),
                    )
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .text_sm()
                            .truncate()
                            .child(group.name.clone()),
                    )
                    .when(self.manager.is_some(), |row| {
                        row.bg(visual::canvas(cx)).child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(self.hosts_in_group_tree(&group.id).len().to_string()),
                        )
                    })
                    .when(contains_session, |row| {
                        row.child(Self::session_marker(
                            format!("session-group-{}", group.id),
                            cx,
                        ))
                    })
                    .on_drag(
                        ConnectionDrag {
                            node: ConnectionNode::Group(group.id.clone()),
                            name: group.name.clone(),
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.tree_focus.focus(window, cx);
                        this.toggle_group(&group_toggle.id, cx);
                    }))
                    .relative()
                    .child(Self::reorder_zone(
                        ConnectionNode::Group(group.id.clone()),
                        false,
                        px(8. + depth as f32 * 16.),
                        cx,
                    ))
                    .child(Self::reorder_zone(
                        ConnectionNode::Group(group.id.clone()),
                        true,
                        px(8. + depth as f32 * 16.),
                        cx,
                    ))
                    .on_drag_move(cx.listener(
                        move |this, ev: &DragMoveEvent<ConnectionDrag>, window, cx| {
                            if !ev.bounds.contains(&ev.event.position) {
                                if this
                                    .hover_group
                                    .as_ref()
                                    .is_some_and(|(id, _)| id == &hover_id)
                                {
                                    this.hover_group = None;
                                }
                                return;
                            }
                            if expanded
                                || !matches!(ev.drag(cx).node, ConnectionNode::Host(_))
                                || this
                                    .hover_group
                                    .as_ref()
                                    .is_some_and(|(id, _)| id == &hover_id)
                            {
                                return;
                            }
                            let id = hover_id.clone();
                            let bounds = ev.bounds;
                            let task = cx.spawn_in(window, async move |panel, cx| {
                                cx.background_executor()
                                    .timer(std::time::Duration::from_millis(550))
                                    .await;
                                let _ = panel.update_in(cx, |p, window, cx| {
                                    if cx.has_active_drag()
                                        && bounds.contains(&window.mouse_position())
                                    {
                                        p.expanded.insert(id);
                                        cx.notify();
                                    }
                                    p.hover_group = None;
                                });
                            });
                            this.hover_group = Some((hover_id.clone(), task));
                        },
                    ))
                    .map(|row| Self::connection_drop_target(row, Some(group.id.clone()), cx))
                    .context_menu(move |menu, _, cx| {
                        let subgroup = group_subgroup.clone();
                        let rename = group_rename.clone();
                        let delete = group_delete.clone();
                        let panel_subgroup = panel_subgroup.clone();
                        let panel_rename = panel_rename.clone();
                        let panel_delete = panel_delete.clone();
                        let create_panel = panel_subgroup.clone();
                        let group_id = subgroup.id.clone();
                        let subgroup_id = group_id.clone();
                        let panel_subgroup_for_backup = panel_subgroup.clone();
                        let hosts = panel_subgroup.read(cx).hosts_in_group_tree(&group_id);
                        let connect_panel = panel_subgroup.clone();
                        let task_hosts = hosts.clone();
                        let menu = if hosts.is_empty() {
                            menu
                        } else {
                            menu.item(
                                PopupMenuItem::new(t!("Connect all in group"))
                                    .icon(Icon::new(IconName::Terminal))
                                    .on_click(move |_, _, cx| {
                                        connect_panel.update(cx, |_, cx| {
                                            cx.emit(HostPanelEvent::ConnectGroup(hosts.clone()));
                                        });
                                    }),
                            )
                            .map(|menu| {
                                [
                                    crate::group_task::Operation::Script,
                                    crate::group_task::Operation::Upload,
                                ]
                                .into_iter()
                                .fold(menu, |menu, operation| {
                                    let panel = panel_subgroup.clone();
                                    let hosts = task_hosts.clone();
                                    let name = subgroup.name.clone();
                                    menu.item(
                                        PopupMenuItem::new(operation.title())
                                            .icon(Icon::new(operation.icon()))
                                            .on_click(move |_, _, cx| {
                                                panel.update(cx, |_, cx| {
                                                    cx.emit(HostPanelEvent::GroupTask(
                                                        name.clone(),
                                                        hosts.clone(),
                                                        operation,
                                                    ));
                                                });
                                            }),
                                    )
                                })
                            })
                            .separator()
                        };
                        menu.item(
                            PopupMenuItem::new(t!("New host in this group…"))
                                .icon(Icon::new(IconName::Plus))
                                .on_click(move |_, window, cx| {
                                    host_dialog::open_new_in_group(
                                        &group_id,
                                        window,
                                        cx,
                                        create_panel.clone(),
                                    );
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("New subgroup…"))
                                .icon(Icon::new(IconName::FolderPlus))
                                .on_click(move |_, window, cx| {
                                    group_dialog::open_new(
                                        Some(&subgroup.id),
                                        window,
                                        cx,
                                        panel_subgroup.clone(),
                                    );
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("Rename…"))
                                .icon(Icon::new(IconName::Pencil))
                                .on_click(move |_, window, cx| {
                                    group_dialog::open_rename(
                                        &rename,
                                        window,
                                        cx,
                                        panel_rename.clone(),
                                    );
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(t!("Import into this group…"))
                                .icon(Icon::new(IconName::FileInput))
                                .on_click({
                                    let panel = panel_subgroup_for_backup.clone();
                                    let id = subgroup_id.clone();
                                    move |_, window, cx| {
                                        import_dialog::choose_source(
                                            panel.clone(),
                                            Some(id.clone()),
                                            window,
                                            cx,
                                        )
                                    }
                                }),
                        )
                        .item(
                            PopupMenuItem::new(t!("Export this group…"))
                                .icon(Icon::new(IconName::Download))
                                .on_click(move |_, window, cx| {
                                    panel_subgroup_for_backup.update(cx, |this, cx| {
                                        this.export_connections(
                                            BackupScope::Group(subgroup_id.clone()),
                                            window,
                                            cx,
                                        )
                                    })
                                }),
                        )
                        .separator()
                        .item(
                            PopupMenuItem::new(t!("Delete…"))
                                .icon(Icon::new(IconName::Trash))
                                .on_click(move |_, window, cx| {
                                    panel_delete.update(cx, |panel, cx| {
                                        panel.delete_group(&delete, window, cx)
                                    });
                                }),
                        )
                    }),
            )
            .map(|group| {
                if self.grid_mode() && !children.is_empty() {
                    group.child(self.item_layout().children(children))
                } else {
                    group.children(children)
                }
            })
            .into_any_element()
    }

    fn select_page(&mut self, page: PanelPage, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_selection(cx);
        self.page = page;
        if let Some(m) = &mut self.manager {
            m.usage = None;
        }
        self.search.update(cx, |search, cx| {
            search.set_value("", window, cx);
            search.set_placeholder(
                if page == PanelPage::Hosts {
                    t!("Search hosts")
                } else {
                    t!("Search credentials")
                },
                window,
                cx,
            );
        });
        if page == PanelPage::Credentials {
            self.credentials = self.store.credentials().unwrap_or_default();
            self.selected_credential = self
                .selected_credential
                .take()
                .filter(|id| self.credentials.iter().any(|c| &c.id == id));
        }
        self.refresh_manager(cx);
        cx.notify();
    }

    fn open_new_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let panel = cx.entity().clone();
        credential_dialog::open_new_key(
            self.store.clone(),
            Arc::clone(&self.secrets),
            window,
            cx,
            Some(Rc::new(move |cx| {
                panel.update(cx, |panel, cx| panel.reload(cx));
            })),
        );
    }

    fn open_key_generator(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = crate::key_generation::open("".into(), cx) {
            window.push_notification(error.to_string(), cx);
        }
    }

    fn credential_drop_zone(id: String, after: bool, cx: &mut Context<Self>) -> impl IntoElement {
        let drop_id = id.clone();
        div()
            .absolute()
            .left_2()
            .right_2()
            .h(relative(0.5))
            .border_color(gpui_kit::transparent_black())
            .when(after, |zone| zone.bottom_0().border_b_2())
            .when(!after, |zone| zone.top_0().border_t_2())
            .can_drop(move |value, _, _| {
                value
                    .downcast_ref::<CredentialDrag>()
                    .is_some_and(|drag| drag.id != id)
            })
            .drag_over::<CredentialDrag>(|style, _, _, cx| style.border_color(cx.theme().primary))
            .on_drop(cx.listener(move |this, drag: &CredentialDrag, window, cx| {
                cx.stop_propagation();
                match this.store.place_credential(&drag.id, &drop_id, after) {
                    Ok(()) => this.reload(cx),
                    Err(error) => window.push_notification(
                        t!(
                            "Could not move {name}: {error}",
                            name = &drag.name,
                            error = error
                        ),
                        cx,
                    ),
                }
            }))
    }

    fn render_credential_row(
        &self,
        credential: &Credential,
        draggable: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let clicked = credential.clone();
        let right = credential.id.clone();
        let selected = self.selected_credential.as_ref() == Some(&right);
        let edit_credential = credential.clone();
        let delete_credential = credential.clone();
        let delete_panel = cx.entity().downgrade();
        let store = self.store.clone();
        let secrets = self.secrets.clone();
        let panel = cx.entity().clone();
        let pending_key =
            matches!(&credential.kind, CredentialKind::Key { path } if path.is_empty());
        let subtitle = match &credential.kind {
            CredentialKind::Password => t!("Password").into_owned(),
            CredentialKind::Key { path } if path.is_empty() => {
                t!("Select a local private key file").into_owned()
            }
            CredentialKind::Key { .. } => t!("Private key configured").into_owned(),
            CredentialKind::Agent => t!("SSH agent").into_owned(),
        };
        h_flex()
            .id(ElementId::Name(
                format!("credential-row-{}", credential.id).into(),
            ))
            .test_support()
            .w_full()
            .items_center()
            .gap_2()
            .px_2()
            .py_1p5()
            .rounded_md()
            .cursor_pointer()
            .when(self.grid_mode(), |row| {
                row.min_w_0()
                    .h(px(68.))
                    .px_3()
                    .rounded_lg()
                    .bg(visual::surface(cx))
                    .border_1()
                    .border_color(visual::divider(cx))
            })
            .map(|row| visual::list_row(row, selected, cx))
            .on_mouse_down(
                gpui_kit::MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.selected_credential = Some(right.clone());
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, event: &ClickEvent, w, cx| {
                if !event.standard_click() {
                    return;
                }
                this.selected_credential = Some(clicked.id.clone());
                if visual::opens_row(event) {
                    this.open_credential_dialog(&clicked, w, cx);
                }
                cx.notify();
            }))
            .when(draggable, |row| {
                row.relative()
                    .child(Self::credential_drop_zone(credential.id.clone(), false, cx))
                    .child(Self::credential_drop_zone(credential.id.clone(), true, cx))
                    .on_drag(
                        CredentialDrag {
                            id: credential.id.clone(),
                            name: credential.name.clone(),
                        },
                        |drag, _, _, cx| cx.new(|_| drag.clone()),
                    )
            })
            .when(self.manager.is_some() && !self.grid_mode(), |row| {
                row.gap_0().pl_0()
            })
            .child(
                h_flex()
                    .gap_2()
                    .map(|r| {
                        if self.manager.is_some() && !self.grid_mode() {
                            r.flex_none().w(px(self.col_width(0))).pl_2()
                        } else {
                            r.flex_1().min_w_0()
                        }
                    })
                    .child(
                        Icon::new(IconName::KeyRound)
                            .small()
                            .text_color(visual::icon(cx)),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap_0p5()
                            .child(
                                div()
                                    .text_sm()
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .child(credential.name.clone()),
                            )
                            .when(self.manager.is_none() || self.grid_mode(), |r| {
                                r.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(subtitle),
                                )
                            }),
                    ),
            )
            .when(self.manager.is_some(), |row| {
                row.child(self.key_cells(credential, cx))
            })
            .when_some(
                match &credential.kind {
                    CredentialKind::Key { path } => Some(path.clone()),
                    _ => None,
                },
                |row, path| {
                    row.child(
                        Button::new(SharedString::from(format!(
                            "copy-credential-public-{}",
                            credential.id
                        )))
                        .tool()
                        .xsmall()
                        .icon(IconName::Copy)
                        .accessibility_label(t!("Copy public key"))
                        .tooltip(t!("Copy public key"))
                        .on_click(move |_, window, cx| {
                            crate::key_generation::copy_public_key(
                                wqshell_ssh::generated_key::read_public_key(std::path::Path::new(
                                    &path,
                                )),
                                window,
                                cx,
                            );
                        }),
                    )
                },
            )
            .child(
                Button::new(ElementId::Name(
                    format!("edit-credential-{}", credential.id).into(),
                ))
                .tool()
                .xsmall()
                .map(|button| {
                    if pending_key {
                        button.label(t!("Configure"))
                    } else {
                        button.icon(IconName::Pencil).tooltip(t!("Edit…"))
                    }
                })
                .on_click(move |_, window, cx| {
                    panel.update(cx, |panel, cx| {
                        panel.open_credential_dialog(&edit_credential, window, cx)
                    });
                }),
            )
            .context_menu(move |menu, _, _| {
                let credential = delete_credential.clone();
                let store = store.clone();
                let secrets = secrets.clone();
                let panel = delete_panel.clone();
                menu.item(
                    PopupMenuItem::new(t!("Delete"))
                        .icon(Icon::new(IconName::Trash))
                        .on_click(move |_, window, cx| {
                            let panel = panel.clone();
                            credential_dialog::confirm_delete(
                                store.clone(),
                                secrets.clone(),
                                credential.clone(),
                                window,
                                cx,
                                Rc::new(move |cx| {
                                    let _ = panel.update(cx, |panel, cx| panel.reload(cx));
                                }),
                            );
                        }),
                )
            })
            .into_any_element()
    }

    fn open_credential_dialog(
        &mut self,
        credential: &Credential,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let panel = cx.entity().clone();
        credential_dialog::open_editing(
            self.store.clone(),
            Arc::clone(&self.secrets),
            credential.clone(),
            window,
            cx,
            Some(Rc::new(move |cx| {
                panel.update(cx, |panel, cx| panel.reload(cx));
            })),
        );
    }

    fn render_credentials(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.query(cx).to_string();
        let mut matches: Vec<_> = self
            .credentials
            .iter()
            .filter(|credential| {
                query.is_empty() || credential.name.to_lowercase().contains(&query)
            })
            .collect();
        self.sort_keys(&mut matches);
        if matches.is_empty() {
            return div()
                .p_4()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(if query.is_empty() {
                    t!("No shared credentials yet.")
                } else {
                    t!("No matching credentials.")
                })
                .into_any_element();
        }
        self.item_layout()
            .children(
                matches
                    .into_iter()
                    .map(|credential| self.render_credential_row(credential, query.is_empty(), cx)),
            )
            .into_any_element()
    }

    fn render_tree(&self, cx: &mut Context<Self>) -> AnyElement {
        let query = self.query(cx).to_string();
        if !query.is_empty() || self.usage().is_some() {
            let matches = self.visible_hosts(cx);
            if matches.is_empty() {
                return div()
                    .p_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("No matching hosts."))
                    .into_any_element();
            }
            return self
                .item_layout()
                .children(
                    matches
                        .into_iter()
                        .map(|h| self.render_host_row(h, 0, false, cx)),
                )
                .into_any_element();
        }

        let mut rows = Vec::new();
        for group in self.child_groups(None) {
            rows.push(self.render_group(group, 0, cx));
        }
        for host in self.hosts_in(None) {
            rows.push(self.render_host_row(host, 0, true, cx));
        }
        if rows.is_empty() {
            return div()
                .p_4()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(t!("No hosts yet. Click “New host” to add one."))
                .into_any_element();
        }
        self.item_layout().children(rows).into_any_element()
    }
}

fn host_creation_items(menu: PopupMenu, panel: Entity<HostPanel>) -> PopupMenu {
    let host_panel = panel.clone();
    menu.item(
        PopupMenuItem::new(t!("New host"))
            .icon(Icon::new(IconName::Plus))
            .on_click(move |_, window, cx| host_dialog::open_new(window, cx, host_panel.clone())),
    )
    .item(
        PopupMenuItem::new(t!("New group"))
            .icon(Icon::new(IconName::FolderPlus))
            .on_click(move |_, window, cx| group_dialog::open_new(None, window, cx, panel.clone())),
    )
}

fn host_list_items(menu: PopupMenu, panel: Entity<HostPanel>, managing: bool) -> PopupMenu {
    let menu = host_creation_items(menu, panel.clone());
    if managing {
        return menu;
    }
    menu.separator().item(
        PopupMenuItem::new(t!("Connection manager"))
            .icon(Icon::new(IconName::Server))
            .on_click(move |_, _, cx| panel.update(cx, |_, cx| cx.emit(HostPanelEvent::Manager))),
    )
}

fn host_management_menu(
    managing: bool,
    menu: PopupMenu,
    store: Store,
    secrets: Arc<dyn SecretStore>,
    panel: Entity<HostPanel>,
) -> PopupMenu {
    let import_panel = panel.clone();
    host_list_items(menu, panel, managing)
        .separator()
        .item(
            PopupMenuItem::new(t!("Shared credentials"))
                .icon(Icon::new(IconName::KeyRound))
                .on_click({
                    let store = store.clone();
                    let secrets = secrets.clone();
                    move |_, window, cx| {
                        credential_dialog::open(store.clone(), secrets.clone(), window, cx)
                    }
                }),
        )
        .separator()
        .item(
            PopupMenuItem::new(t!("Settings"))
                .icon(Icon::new(IconName::Settings))
                .on_click({
                    let panel = import_panel.clone();
                    move |_, _, cx| panel.update(cx, |_, cx| cx.emit(HostPanelEvent::Settings))
                }),
        )
}

fn log_error(err: anyhow::Error, _cx: &mut App) {
    eprintln!("wqshell: {err:#}");
}

impl HostPanel {
    fn render_page_tab(
        &self,
        page: PanelPage,
        label: std::borrow::Cow<'static, str>,
        icon: IconName,
        id: &'static str,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = self.page == page;
        let restore = self
            .sidebar_layout
            .hosts_hidden
            .then(|| self.toggle_section.clone())
            .flatten();
        let panel = cx.entity();
        let compact = self.manager.is_none() && self.sidebar_layout.width < 270;
        visual::work_tab(active, cx)
            .when(self.sidebar_layout.hosts_hidden, |tab| tab.h(px(24.)))
            .when(compact, |tab| tab.px_1())
            .id(id)
            .test_support()
            .aria_label(label.clone())
            .when(!compact, |tab| {
                tab.child(Icon::new(icon).xsmall().text_color(if active {
                    visual::icon(cx)
                } else {
                    cx.theme().muted_foreground
                }))
            })
            .child(div().whitespace_nowrap().child(label))
            .on_click(move |_, window, cx| {
                if let Some(restore) = &restore {
                    restore(false, window, cx);
                }
                panel.update(cx, |this, cx| this.select_page(page, window, cx));
            })
            .into_any_element()
    }
}

impl Render for HostPanel {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let create_panel = cx.entity().clone();
        let panel_hosts = cx.entity().clone();
        let management_store = self.store.clone();
        let management_secrets = Arc::clone(&self.secrets);
        let hosts_active = self.page == PanelPage::Hosts;
        let can_locate = hosts_active
            && self.manager.is_none()
            && self
                .session_host_id
                .as_deref()
                .is_some_and(|id| self.saved_host(id).is_some());
        let blank_panel = cx.entity().clone();

        let managing = self.manager.is_some();
        if let Some(manager) = &mut self.manager {
            manager.columns = if _window.viewport_size().width < px(930.) {
                2
            } else {
                3
            };
        }
        let table = managing && !self.grid_mode();
        let collapsed = self.sidebar_layout.hosts_hidden;
        let monitor_hidden = self.sidebar_layout.monitor_hidden;
        let toggle = |monitor: bool| {
            let (id, icon, label) = match (monitor, collapsed, monitor_hidden) {
                (true, _, true) => (
                    "monitor-panel-toggle",
                    IconName::ChevronDown,
                    t!("Show system monitor"),
                ),
                (true, _, _) => (
                    "monitor-panel-toggle",
                    IconName::ChevronUp,
                    t!("Hide system monitor"),
                ),
                (false, true, _) => (
                    "connections-panel-toggle",
                    IconName::ChevronUp,
                    t!("Show host panel"),
                ),
                _ => (
                    "connections-panel-toggle",
                    IconName::ChevronDown,
                    t!("Hide host panel"),
                ),
            };
            let action = self.toggle_section.clone();
            Button::new(id)
                .small()
                .auxiliary_tool()
                .size(px(24.))
                .icon(icon)
                .tooltip(label.clone())
                .accessibility_label(label)
                .on_click(move |_, window, cx| {
                    if let Some(action) = &action {
                        action(monitor, window, cx);
                    }
                })
        };
        let toolbar = h_flex()
            .h(px(36.))
            .flex_none()
            .items_end()
            .gap_1()
            .px_1()
            .bg(visual::canvas(cx))
            .when(!collapsed, |bar| {
                bar.border_b_1().border_color(visual::divider(cx))
            })
            .when(collapsed, |bar| bar.h(px(24.)).w_full())
            .child(
                h_flex()
                    .items_end()
                    .gap_1()
                    .flex_1()
                    .min_w_0()
                    .id("host-page-tabs")
                    .overflow_x_scroll()
                    .child(
                        h_flex()
                            .id("host-management-menu")
                            .test_support()
                            .flex_none()
                            .child(self.render_page_tab(
                                PanelPage::Hosts,
                                t!("Hosts"),
                                IconName::Server,
                                if managing {
                                    "manager-hosts-tab"
                                } else {
                                    "hosts-panel-tab"
                                },
                                cx,
                            ))
                            .context_menu({
                                let store = management_store.clone();
                                let secrets = management_secrets.clone();
                                let panel = panel_hosts.clone();
                                move |menu, _, _| {
                                    host_management_menu(
                                        managing,
                                        menu,
                                        store.clone(),
                                        secrets.clone(),
                                        panel.clone(),
                                    )
                                }
                            }),
                    )
                    .child(self.render_page_tab(
                        PanelPage::Credentials,
                        t!("Credentials"),
                        IconName::KeyRound,
                        if managing {
                            "manager-keys-tab"
                        } else {
                            "credentials-panel-tab"
                        },
                        cx,
                    )),
            )
            .when(!managing, |bar| {
                bar.child(
                    h_flex()
                        .flex_none()
                        .items_center()
                        .gap_1()
                        .when(!collapsed, |actions| actions.pb_0p5())
                        .when(self.sidebar_layout.width < 270, |actions| actions.gap_0())
                        .child(
                            Button::new("settings")
                                .tool()
                                .small()
                                .size(px(24.))
                                .icon(IconName::Settings)
                                .when(crate::update::ui::available(cx), |b| {
                                    b.relative().child(
                                        div()
                                            .absolute()
                                            .top(px(1.))
                                            .right(px(1.))
                                            .size(px(6.))
                                            .rounded_full()
                                            .bg(gpui_kit::rgb(0x317afa)),
                                    )
                                })
                                .accessibility_label(t!("Settings"))
                                .tooltip(t!("Settings"))
                                .on_click(cx.listener(|_, _, _, cx| {
                                    cx.emit(HostPanelEvent::Settings);
                                })),
                        )
                        .child(if hosts_active {
                            Button::new("new-host")
                                .frequent_tool(cx)
                                .small()
                                .size(px(24.))
                                .icon(IconName::Plus)
                                .accessibility_label(t!("New host or group"))
                                .tooltip(t!("New host or group"))
                                .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, _| {
                                    host_creation_items(menu, create_panel.clone())
                                })
                                .into_any_element()
                        } else {
                            Button::new("new-credential")
                                .frequent_tool(cx)
                                .small()
                                .size(px(24.))
                                .icon(IconName::Plus)
                                .accessibility_label(t!("Add credential"))
                                .tooltip(t!("Add credential"))
                                .on_click(move |_, window, cx| {
                                    create_panel
                                        .update(cx, |panel, cx| panel.open_new_key(window, cx));
                                })
                                .into_any_element()
                        })
                        .child(div().w(px(1.)).h(px(14.)).bg(visual::divider(cx)))
                        .when(!collapsed, |actions| actions.child(toggle(true)))
                        .when(!monitor_hidden, |actions| actions.child(toggle(false))),
                )
            })
            .when(managing, |bar| bar.child(self.manager_actions(cx)));
        if collapsed {
            return visual::status_bar(cx)
                .id("collapsed-host-bar")
                .test_support()
                .px_2()
                .mb(px(1.))
                .child(toolbar)
                .into_any_element();
        }
        v_flex()
            .size_full()
            .gap_2()
            .p_2()
            .bg(visual::sidebar(cx))
            .when(managing, |p| p.p_4().bg(visual::surface(cx)))
            .child(toolbar)
            .child(
                h_flex()
                    .items_center()
                    .gap_1()
                    .when(managing, |r| r.max_w(px(380.)))
                    .child(
                        div().flex_1().min_w_0().child(
                            crate::dialog_input::field_input(
                                &self.search,
                                cx,
                                Input::new(&self.search)
                                    .id("host-search")
                                    .small()
                                    .cleanable(true)
                                    .prefix(
                                        Icon::new(IconName::Search)
                                            .small()
                                            .text_color(visual::icon(cx)),
                                    ),
                            )
                            .capture_key_down(cx.listener(
                                |this, event: &KeyDownEvent, w, cx| {
                                    if this.page != PanelPage::Hosts
                                        || this.query(cx).trim().is_empty()
                                    {
                                        return;
                                    }
                                    let key = event.keystroke.key.as_str();
                                    match key {
                                        "escape" => {
                                            this.search.update(cx, |s, cx| s.set_value("", w, cx))
                                        }
                                        "up" | "down" | "enter" => {
                                            let rows = this.visible_hosts(cx);
                                            if rows.is_empty() {
                                                return;
                                            }
                                            let pos = rows
                                                .iter()
                                                .position(|h| this.selected.contains(&h.id));
                                            let idx = match key {
                                                "up" => pos.map_or(rows.len() - 1, |i| {
                                                    i.saturating_sub(1)
                                                }),
                                                "down" => {
                                                    pos.map_or(0, |i| (i + 1).min(rows.len() - 1))
                                                }
                                                _ => pos.unwrap_or(0),
                                            };
                                            let host = rows[idx].clone();
                                            if key == "enter" {
                                                cx.emit(HostPanelEvent::Connect(host))
                                            } else {
                                                this.selected = HashSet::from([host.id.clone()]);
                                                this.anchor = Some(host.id.clone());
                                                this.reveal = Some(host.id);
                                                cx.notify();
                                            }
                                        }
                                        _ => return,
                                    }
                                    w.prevent_default();
                                    cx.stop_propagation();
                                },
                            )),
                        ),
                    )
                    .when(can_locate, |row| {
                        row.child(
                            Button::new("locate-current-host")
                                .small()
                                .tool()
                                .size(px(26.))
                                .flex_none()
                                .icon(Icon::new(IconName::LocateFixed).size(px(16.)))
                                .tooltip(t!("Locate current connection"))
                                .accessibility_label(t!("Locate current connection"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    if let Some(id) = this.session_host_id.clone() {
                                        this.locate_host(&id, window, cx);
                                    }
                                })),
                        )
                    })
                    .when(hosts_active && !managing, |row| {
                        row.child(
                            Button::new("host-search-manager")
                                .small()
                                .tool()
                                .size(px(26.))
                                .flex_none()
                                .icon(Icon::new(IconName::LayoutGrid).size(px(16.)))
                                .tooltip(t!("Connection manager"))
                                .accessibility_label(t!("Connection manager"))
                                .on_click(
                                    cx.listener(|_, _, _, cx| cx.emit(HostPanelEvent::Manager)),
                                ),
                        )
                    }),
            )
            .when(hosts_active && self.selected.len() > 1, |body| {
                body.child(
                    h_flex()
                        .items_center()
                        .gap_1()
                        .px_1()
                        .rounded_md()
                        .bg(visual::selected(cx))
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .child(t!("Selected {count} hosts", count = self.selected.len())),
                        )
                        .when(managing, |r| {
                            r.child(
                                Button::new("manager-connect-selected")
                                    .small()
                                    .tool()
                                    .label(t!("Connect selected hosts"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        cx.emit(HostPanelEvent::ConnectGroup(this.chosen(cx)))
                                    })),
                            )
                        })
                        .child(
                            Button::new("move-selected")
                                .small()
                                .tool()
                                .label(t!("Move"))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let panel = cx.entity();
                                    let hosts = this.chosen(cx);
                                    window.defer(cx, move |w, cx| {
                                        host_dialog::open_move_hosts(&hosts, w, cx, panel)
                                    });
                                })),
                        )
                        .child(
                            Button::new("clear-selected")
                                .small()
                                .tool()
                                .icon(IconName::X)
                                .tooltip(t!("Clear selection"))
                                .on_click(cx.listener(|this, _, _, cx| this.clear_selection(cx))),
                        ),
                )
            })
            .child(
                div()
                    .id(if managing {
                        "manager-table"
                    } else {
                        "sidebar-table"
                    })
                    .flex_1()
                    .min_h_0()
                    .when(table, |d| d.overflow_x_scroll().restrict_scroll_to_axis())
                    .child(
                        v_flex()
                            .size_full()
                            .when(table, |d| {
                                d.min_w(px(self.table_width()))
                                    .child(self.manager_header(cx))
                            })
                            .child(
                                div()
                                    .id(if hosts_active {
                                        "host-tree"
                                    } else {
                                        "credential-tree"
                                    })
                                    .test_support()
                                    .when(hosts_active, |tree| {
                                        tree.track_focus(&self.tree_focus).on_key_down(cx.listener(
                                            |this, event: &KeyDownEvent, window, cx| {
                                                let key = &event.keystroke;
                                                if this.manager.is_some()
                                                    && matches!(key.key.as_str(), "enter" | "f2")
                                                {
                                                    let selected = this.chosen(cx);
                                                    if let [host] = selected.as_slice() {
                                                        if key.key == "enter" {
                                                            cx.emit(HostPanelEvent::Connect(
                                                                host.clone(),
                                                            ));
                                                        } else {
                                                            let panel = cx.entity();
                                                            let host = host.clone();
                                                            window.defer(cx, move |w, cx| {
                                                                host_dialog::open_for_edit(
                                                                    &host, w, cx, panel,
                                                                )
                                                            });
                                                        }
                                                        cx.stop_propagation();
                                                    }
                                                    return;
                                                }
                                                if key.key == "a"
                                                    && (key.modifiers.platform
                                                        || key.modifiers.control)
                                                {
                                                    this.selected = this
                                                        .visible_hosts(cx)
                                                        .into_iter()
                                                        .map(|h| h.id.clone())
                                                        .collect();
                                                    this.anchor = None;
                                                    cx.stop_propagation();
                                                    cx.notify();
                                                } else if key.key == "escape" {
                                                    this.clear_selection(cx);
                                                }
                                            },
                                        ))
                                    })
                                    .flex_1()
                                    .min_h_0()
                                    .when(hosts_active && !managing, |tree| {
                                        tree.track_scroll(&self.host_scroll)
                                    })
                                    .overflow_y_scroll()
                                    .child(if hosts_active {
                                        v_flex()
                                            .w_full()
                                            .min_h(relative(1.))
                                            .child(self.render_tree(cx))
                                            .child(
                                                div()
                                                    .id("host-tree-blank")
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        this.clear_selection(cx)
                                                    }))
                                                    .test_support()
                                                    .w_full()
                                                    .flex_1()
                                                    .min_h(px(24.))
                                                    .when(self.query(cx).is_empty(), |blank| {
                                                        let hint =
                                                            cx.has_active_drag().then(|| {
                                                                div()
                                                .px_2()
                                                .py_1()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(t!("Drop here to move to the top level"))
                                                            });
                                                        Self::connection_drop_target(
                                                            blank.children(hint),
                                                            None,
                                                            cx,
                                                        )
                                                    })
                                                    .context_menu(move |menu, _, _| {
                                                        host_list_items(
                                                            menu,
                                                            blank_panel.clone(),
                                                            managing,
                                                        )
                                                    }),
                                            )
                                            .into_any_element()
                                    } else {
                                        v_flex()
                                            .w_full()
                                            .min_h(relative(1.))
                                            .child(self.render_credentials(cx))
                                            .child(
                                                div()
                                                    .id("credential-tree-blank")
                                                    .test_support()
                                                    .w_full()
                                                    .flex_1()
                                                    .min_h(px(24.))
                                                    .context_menu(move |menu, _, _| {
                                                        let panel = blank_panel.downgrade();
                                                        let create = panel.clone();
                                                        menu.item(
                                                            PopupMenuItem::new(t!("New key"))
                                                                .icon(Icon::new(IconName::Plus))
                                                                .on_click(move |_, window, cx| {
                                                                    let _ = create.update(
                                                                        cx,
                                                                        |panel, cx| {
                                                                            panel.open_new_key(
                                                                                window, cx,
                                                                            )
                                                                        },
                                                                    );
                                                                }),
                                                        )
                                                        .item(
                                                            PopupMenuItem::new(t!(
                                                                "Generate SSH key pair"
                                                            ))
                                                            .icon(Icon::new(IconName::KeyRound))
                                                            .on_click(move |_, window, cx| {
                                                                let _ = panel.update(
                                                                    cx,
                                                                    |panel, cx| {
                                                                        panel.open_key_generator(
                                                                            window, cx,
                                                                        )
                                                                    },
                                                                );
                                                            }),
                                                        )
                                                    }),
                                            )
                                            .into_any_element()
                                    }),
                            ),
                    ),
            )
            .when(managing, |p| {
                p.child(
                    visual::status_bar(cx)
                        .px_2()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(if hosts_active {
                            t!(
                                "{count} hosts · {groups} groups",
                                count = self.hosts.len(),
                                groups = self.groups.len()
                            )
                        } else {
                            t!("{count} credentials", count = self.credentials.len())
                        }),
                )
            })
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use wqshell_hosts::{AuthMethod, Credential, CredentialKind, Host, Store};

    #[test]
    fn host_marks_balance_round_and_narrow_shapes_with_interface_size() {
        use super::{host_mark_size, px};

        assert_eq!(host_mark_size("ubuntu", 14.), px(18.));
        assert_eq!(host_mark_size("debian", 14.), px(18.));
        assert_eq!(host_mark_size("ubuntu", 16.), px(19.));
        assert_eq!(host_mark_size("debian", 16.), px(19.));
    }

    #[gpui_kit::test]
    fn cancelling_sidebar_key_edit_closes_the_dialog(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{
            AppContext as _, Context, Entity, IntoElement, ParentElement, Render, Window, div, px,
            size,
        };
        use std::sync::Arc;
        use wqshell_hosts::MemorySecretStore;

        struct TestPanel(Entity<super::HostPanel>);
        impl Render for TestPanel {
            fn render(
                &mut self,
                _window: &mut Window,
                _cx: &mut Context<Self>,
            ) -> impl IntoElement {
                div().child(self.0.clone())
            }
        }

        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let key = Credential {
            id: "key".into(),
            name: "Deploy".into(),
            kind: CredentialKind::Key {
                path: String::new(),
            },
        };
        store.save_credential(&key).unwrap();
        let mut panel = None;
        let handle = cx.open_window(size(px(650.), px(540.)), |window, cx| {
            let view = cx.new(|cx| {
                super::HostPanel::new(store, Arc::new(MemorySecretStore::default()), window, cx)
            });
            panel = Some(view.clone());
            let content = cx.new(|_| TestPanel(view));
            Root::new(content, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            panel.unwrap().update(cx, |panel, cx| {
                panel.open_credential_dialog(&key, window, cx)
            });
            window.render_frame(cx);
            assert!(window.try_find("cancel-edit").is_some());
            window.click("cancel-edit", cx);
            window.render_frame(cx);
            assert!(window.try_find("credential-form").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn detected_hosts_render_embedded_icons_at_a_consistent_size(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, ElementId, px, size};
        use std::sync::Arc;
        use wqshell_hosts::MemorySecretStore;

        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let hosts: Vec<_> = [
            ("ubuntu", "Ubuntu"),
            ("debian", "Debian"),
            ("linux", "Linux"),
            ("rocky", "Rocky Linux"),
            ("freebsd", "FreeBSD"),
            ("windows", "Windows"),
        ]
        .into_iter()
        .map(|(family, label)| {
            let host = Host::new(label, format!("{family}.test"), "user");
            store.save_host(&host).unwrap();
            assert!(store.remember_host_system(&host, family, label).unwrap());
            (host, label)
        })
        .collect();

        let mut panel_check = None;
        let handle = cx.open_window(size(px(420.), px(540.)), |window, cx| {
            let panel = cx.new(|cx| {
                super::HostPanel::new(store, Arc::new(MemorySecretStore::default()), window, cx)
            });
            panel_check = Some(panel.clone());
            Root::new(panel, window, cx)
        });
        let panel = panel_check.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            for (host, label) in &hosts {
                let icon = window.find(ElementId::Name(format!("host-os-{}", host.id).into()));
                assert_eq!(icon.label(), Some(*label));
                assert_eq!(icon.bounds().size, size(px(20.), px(20.)));
            }
            panel.update(cx, |panel, cx| {
                let mut manual = hosts[1].0.clone();
                manual.icon_override = Some("fnos".into());
                assert_eq!(panel.resolved_icon(&manual).unwrap().0, "fnos");
                manual.icon_override = None;
                assert_eq!(panel.resolved_icon(&manual).unwrap().0, "debian");
                panel
                    .host_icons
                    .insert("debian".into(), super::HostMark::Circle);
                cx.notify();
            });
            window.render_frame(cx);
            for (host, label) in &hosts {
                let badge = ElementId::Name(format!("host-os-{}", host.id).into());
                assert_eq!(window.find(badge).label(), Some(*label));
            }
            for (host, _) in &hosts {
                let address = ElementId::Name(format!("host-address-{}", host.id).into());
                assert!(window.try_find(address).is_none());
            }
            panel.update(cx, |panel, cx| {
                panel.show_host_address = true;
                panel.host_icon_style = super::HostIconStyle::Generic;
                cx.notify();
            });
            window.render_frame(cx);
            for (host, _) in &hosts {
                let badge = ElementId::Name(format!("host-os-{}", host.id).into());
                let row = ElementId::Name(format!("host-{}", host.id).into());
                assert!(
                    window
                        .find(ElementId::Name(format!("host-address-{}", host.id).into()))
                        .visible()
                );
                assert!(window.try_find(badge).is_none());
                assert!(window.find(row).visible());
            }
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn select_all_and_drag_batch(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, ElementId, px, size};
        use std::sync::Arc;
        use wqshell_hosts::MemorySecretStore;

        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();

        let destination = store.create_group("Destination", None).unwrap();
        let host = Host::new("web", "example.test", "user");
        store.save_host(&host).unwrap();
        store
            .save_host(&Host::new("web2", "example2.test", "user"))
            .unwrap();

        let handle = cx.open_window(size(px(420.), px(540.)), |window, cx| {
            let panel = cx.new(|cx| {
                super::HostPanel::new(
                    store.clone(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            Root::new(panel, window, cx)
        });
        let row_id = |kind: &str, id: &str| ElementId::Name(format!("{kind}-{id}").into());
        let host_id = row_id("host", &host.id);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(host_id.clone(), cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-a"
                } else {
                    "ctrl-a"
                },
                cx,
            );
            window.render_frame(cx);
            assert!(window.try_find("move-selected").is_some());
            window.drag_to(host_id, row_id("group", &destination.id), cx);
            assert!(
                store
                    .hosts()
                    .unwrap()
                    .iter()
                    .all(|h| h.group_id.as_ref() == Some(&destination.id))
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn drag_moves_connections_and_groups_between_tree_levels(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, ElementId, px, size};
        use std::sync::Arc;
        use wqshell_hosts::MemorySecretStore;

        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let source = store.create_group("Source", None).unwrap();
        let child = store.create_group("Child", Some(&source.id)).unwrap();
        let destination = store.create_group("Destination", None).unwrap();
        let host = Host::new("web", "example.test", "user");
        store.save_host(&host).unwrap();

        let handle = cx.open_window(size(px(420.), px(540.)), |window, cx| {
            let panel = cx.new(|cx| {
                super::HostPanel::new(
                    store.clone(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            Root::new(panel, window, cx)
        });
        let row_id = |kind: &str, id: &str| ElementId::Name(format!("{kind}-{id}").into());
        let host_id = row_id("host", &host.id);
        let source_id = row_id("group", &source.id);
        let destination_id = row_id("group", &destination.id);
        let child_id = row_id("group", &child.id);

        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click(destination_id.clone(), cx); // Drop still works on a collapsed group.
            window.drag_to(host_id.clone(), destination_id.clone(), cx);
            assert_eq!(
                store.host(&host.id).unwrap().unwrap().group_id.as_deref(),
                Some(destination.id.as_str())
            );

            window.drag_to(source_id.clone(), child_id.clone(), cx);
            assert!(store.groups().unwrap().contains(&source));
            window.drag_to(source_id.clone(), destination_id.clone(), cx);
            let groups = store.groups().unwrap();
            assert!(groups.contains(&child));
            assert!(groups.iter().any(|group| group.id == source.id
                && group.parent_id.as_deref() == Some(destination.id.as_str())));

            window.drag_to(source_id, "host-tree-blank", cx);
            window.drag_to(host_id, "host-tree-blank", cx);
            assert!(
                store
                    .groups()
                    .unwrap()
                    .iter()
                    .any(|group| group.id == source.id && group.parent_id.is_none())
            );
            assert!(store.host(&host.id).unwrap().unwrap().group_id.is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn backup_exports_one_connection_and_imports_into_its_group(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, px, size};
        use std::sync::Arc;

        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let group = store.create_group("Lab", None).unwrap();
        let mut host = Host::new("server", "example.test", "user");
        host.group_id = Some(group.id.clone());
        let host_id = host.id.clone();
        store.save_host(&host).unwrap();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("connections.toml");
        let mut panel_handle = None;
        let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
            let panel = cx.new(|cx| {
                crate::workspace::Workspace::new(
                    store.clone(),
                    Arc::new(wqshell_hosts::MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            panel_handle = Some(panel.read(cx).host_panel());
            Root::new(panel, window, cx)
        });
        let panel = panel_handle.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("connection-backup").is_none());
            panel.update(cx, |panel, cx| {
                panel.export_connections(super::BackupScope::Host(host_id), window, cx)
            });
            window.render_frame(cx);
            window.click("export-WqShell", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.did_prompt_for_new_path());
        cx.simulate_new_path_selection(|_| Some(path.clone()));
        cx.run_until_parked();
        assert!(path.is_file());

        cx.update_window(handle.into(), |_, window, cx| {
            panel.update(cx, |panel, cx| {
                panel.import_connections(Some(group.id.clone()), window, cx)
            });
        })
        .unwrap();
        cx.run_until_parked();
        assert!(cx.did_prompt_for_paths());
        cx.simulate_path_prompt_response(|_| Some(vec![path.clone()]));
        cx.run_until_parked();
        assert_eq!(store.hosts().unwrap().len(), 1);
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("restore-backup", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert_eq!(store.groups().unwrap().len(), 1);
        let hosts = store.hosts().unwrap();
        assert_eq!(hosts.len(), 2);
        assert!(
            hosts
                .iter()
                .all(|host| host.group_id.as_deref() == Some(group.id.as_str()))
        );
    }

    #[test]
    fn connection_toml_round_trips_without_key_references() {
        let source = Store::open_in_memory().unwrap();
        let mut host = Host::new("SSH server", "server.example", "deploy");
        host.auth = AuthMethod::Key {
            path: "/private/key-file".into(),
        };
        source.save_host(&host).unwrap();
        let credential = Credential {
            id: "private-credential-id".into(),
            name: "Private key".into(),
            kind: CredentialKind::Key {
                path: "/private/another-key".into(),
            },
        };
        source.save_credential(&credential).unwrap();
        host.id = wqshell_hosts::new_id();
        host.auth = AuthMethod::Credential { id: credential.id };
        source.save_host(&host).unwrap();

        source
            .add_directory_bookmark(&host.id, "/srv/deploy logs")
            .unwrap();
        let serialized = toml::to_string_pretty(&source.connection_backup().unwrap()).unwrap();
        for private in ["/private/", "private-credential-id", "Private key"] {
            assert!(!serialized.contains(private));
        }
        let target = Store::open_in_memory().unwrap();
        assert_eq!(
            target
                .import_connections(toml::from_str(&serialized).unwrap())
                .unwrap(),
            2
        );
        assert!(
            target.hosts().unwrap().iter().any(|host| {
                target.directory_bookmarks(&host.id).unwrap() == ["/srv/deploy logs"]
            })
        );
        assert!(target.credentials().unwrap().is_empty());
        assert!(
            target
                .hosts()
                .unwrap()
                .iter()
                .all(|host| host.auth == AuthMethod::Password)
        );
    }
}

pub(crate) fn host_match(name: &str, address: &str, user: &str, query: &str) -> bool {
    use pinyin::ToPinyin;
    let text = format!("{name} {address} {user}").to_lowercase();
    let mut full = String::new();
    let mut initials = String::new();
    for c in name.to_lowercase().chars() {
        if let Some(p) = c.to_pinyin() {
            full.push_str(p.plain());
            initials.push_str(&p.plain()[..1]);
        } else if c.is_alphanumeric() {
            full.push(c);
            initials.push(c);
        }
    }
    query
        .split_whitespace()
        .all(|word| text.contains(word) || full.contains(word) || initials.contains(word))
}
#[core::prelude::v1::test]
fn search_host_terms() {
    assert!(host_match("腾讯云", "192.168.2.1", "root", "txy 168.2 roo"));
    assert!(host_match("飞牛", "", "", "feiniu fn"));
    assert!(host_match(
        "腾讯云北京 构建",
        "10.0.0.1",
        "ubuntu",
        "txy gj ubuntu 10.0"
    ));
    assert!(!host_match("飞牛", "", "", "fn root"));
}
