mod commands;
mod quick_controls;
mod recovery;
mod reopen;
mod schedules;
mod services;
mod tmux;
use crate::terminal::view::ReconnectAction;
mod forwarding;
pub(crate) mod home;
mod layout;
mod network_detail;
pub(crate) mod network_docker;
mod network_table;
mod quick_picker;
mod tab_picker;

use crate::visual::ToolbarButton as _;
use std::{
    cell::{Cell, RefCell},
    cmp::Ordering,
    collections::{BTreeMap, BTreeSet, HashMap},
    rc::Rc,
    sync::Arc,
    time::Duration,
};

use anyhow::{Context as _, bail};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Root, Sizable, TitleBar, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::DialogButtonProps,
    h_flex, h_resizable,
    input::{InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    resizable::ResizableState,
    resizable_panel,
    tooltip::Tooltip,
    v_flex, v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wqshell_hosts::{
    AuthMethod, CredentialKind, ForwardDirection, Host, SecretStore, Store,
    credential_passphrase_key, credential_password_key, host_key_passphrase_key, host_password_key,
    saved_key_passphrase,
};
use wqshell_ssh::{Auth, ConnectionFailure, ConnectionStage, HostKeyChallenge};

use crate::command_store::CommandLibrary;
use crate::dialog_input::tool_search;
use crate::host_panel::{HostPanel, HostPanelEvent};
use crate::i18n::{Language, t};
use crate::monitor::{MonitorPanel, format_bytes};
use crate::route_trace::RouteTraceView;
use crate::settings::{Appearance, CursorStyle, HighlightSettings, Settings, TerminalVisuals};
use crate::settings_dialog;
use crate::sftp::{SftpView, TransferLog};
use crate::shortcuts::{
    CloseTab, CommandHistory, NextTab, OpenHttpForwardSettings, OpenSettings, PreviousTab,
    ToggleTerminalFullscreen, ToggleTerminalSplit, WORKSPACE_CONTEXT,
};
use crate::terminal::theme::{TerminalScheme, to_hsla};
use crate::terminal::{Terminal, TerminalStatus, TerminalView};
use crate::terminal::{background, highlight::HighlightSet};
use crate::visual;

const TERMINAL_OUTER_INSET: f32 = 8.;
const TERMINAL_PANEL_GAP: f32 = 1.;
const TOOL_BAR_HEIGHT: f32 = visual::WORK_TAB_HEIGHT + 4.;
const TAB_TOP_INSET: f32 = 6.;
const TOP_BAR_HEIGHT: f32 = visual::WORK_TAB_HEIGHT + TAB_TOP_INSET;
const WINDOWS_CAPTION_BUTTON_WIDTH: f32 = 46.;
const WINDOWS_CAPTION_DRAG_WIDTH: f32 = 32.;

fn windows_caption_controls(window: &Window, cx: &App) -> impl IntoElement {
    let supported = window.window_controls();
    let maximized = window.is_maximized();
    let button = |id, area, icon, label, close| {
        div()
            .id(id)
            .test_support()
            .aria_label(label)
            .window_control_area(area)
            .w(px(WINDOWS_CAPTION_BUTTON_WIDTH))
            .h_full()
            .flex_none()
            .flex()
            .items_center()
            .justify_center()
            .hover(|style| {
                if close {
                    style
                        .bg(cx.theme().danger)
                        .text_color(cx.theme().danger_foreground)
                } else {
                    style.bg(visual::hover(cx))
                }
            })
            .child(Icon::new(icon).small())
    };
    h_flex()
        .id("windows-caption-controls")
        .test_support()
        .flex_none()
        .h(px(TOP_BAR_HEIGHT))
        .when(supported.minimize, |row| {
            row.child(button(
                "window-minimize",
                WindowControlArea::Min,
                IconName::WindowMinimize,
                t!("Minimize window"),
                false,
            ))
        })
        .when(supported.maximize, |row| {
            let (icon, label) = if maximized {
                (IconName::WindowRestore, t!("Restore window"))
            } else {
                (IconName::WindowMaximize, t!("Maximize window"))
            };
            row.child(button(
                "window-maximize",
                WindowControlArea::Max,
                icon,
                label,
                false,
            ))
        })
        .child(button(
            "window-close",
            WindowControlArea::Close,
            IconName::WindowClose,
            t!("Close window"),
            true,
        ))
}

pub struct Workspace {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    runtime: Arc<tokio::runtime::Runtime>,
    host_panel: Entity<HostPanel>,
    settings_window: Option<(
        WindowHandle<Root>,
        Rc<Cell<settings_dialog::SettingsSection>>,
    )>,
    window_handle: AnyWindowHandle,
    monitor: Entity<MonitorPanel>,
    recent_hosts: Vec<String>,
    forwarding: forwarding::Manager,
    show_forwarding_button: bool,
    home_tab_open: bool,
    manager_panel: Entity<HostPanel>,
    home_return: Option<usize>,
    session: layout::SessionHistory,
    home_focus: FocusHandle,
    tabs: Vec<Tab>,
    active_tab: Option<usize>,
    quick: quick_controls::QuickControls,
    tab_picker: Option<tab_picker::Picker>,
    terminal_fullscreen: bool,
    macos_top_bar: bool,
    workspace_split: Entity<ResizableState>,
    workspace_sidebar_width: Pixels,
    sidebar_layout: wqshell_hosts::SidebarLayout,
    sidebar_split: Entity<ResizableState>,
    tool_states: HashMap<usize, ToolState>,
    terminal_splits: Vec<TerminalSplit>,
    command_library: CommandLibrary,
    favorites: wqshell_hosts::sync::Favorites,
    closed: std::collections::VecDeque<reopen::Closed>,
    next_tab_id: usize,
    dragged_tab: Rc<Cell<Option<usize>>>,
    tab_drop_layout: Rc<RefCell<TabDropLayout>>,
    pending_focus: Option<usize>,
    language: Language,
    appearance: Appearance,
    terminal_scheme: TerminalScheme,
    terminal_font: String,
    terminal_cjk_font: Option<String>,
    terminal_font_size: u32,
    terminal_line_height: u32,
    terminal_visuals: TerminalVisuals,
    terminal_background_image: Option<Arc<RenderImage>>,
    download_directory: std::path::PathBuf,
    ask_download_destination: bool,
    transfer_mode: crate::settings::TransferMode,
    file_icon_theme: crate::file_icons::FileIconTheme,
    hidden_tool_tabs: BTreeSet<String>,
    cursor_style: CursorStyle,
    cursor_blinking: bool,
    preview_paste: bool,
    shell_integration: bool,
    restore_last_session: bool,
    highlights: HighlightSettings,
    terminal_highlights: Rc<HighlightSet>,
    shortcut_overrides: BTreeMap<String, Option<String>>,
    disabled_shortcut_keys: BTreeMap<String, String>,
    _subscriptions: Vec<Subscription>,
}

struct HttpMappingPort(u16);

impl Global for HttpMappingPort {}

struct SessionScheme(TerminalScheme);
impl Global for SessionScheme {}

struct HiddenToolTabs(BTreeSet<String>);
impl gpui_kit::Global for HiddenToolTabs {}

struct MinimizeOnClose(bool);
impl gpui_kit::Global for MinimizeOnClose {}

pub(crate) fn http_mapping_port(cx: &App) -> u16 {
    cx.try_global::<HttpMappingPort>()
        .map_or(wqshell_ssh::DEFAULT_HTTP_FORWARD_PORT, |value| value.0)
}

struct TerminalSplit {
    initial_ratio: f32,
    tabs: [usize; 2],
    divider: Entity<ResizableState>,
    right_offset: Rc<Cell<Option<Pixels>>>,
}

struct Tab {
    number: usize,
    alias: Option<String>,
    tmux: Option<tmux::Session>,
    id: usize,
    host: Host,
    kind: TabKind,
    state: TabState,
    connection_task: Option<tokio::task::AbortHandle>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabKind {
    Terminal,
    Sftp { terminal_id: usize },
}

impl Tab {
    fn label(&self) -> String {
        if let Some(name) = &self.alias {
            return name.clone();
        }
        self.default_label()
    }

    fn default_label(&self) -> String {
        match &self.tmux {
            Some(session) => format!("{} · tmux · {}", session.name, self.host.name),
            None if self.number > 1 => format!("{} · {}", self.host.name, self.number),
            None => self.host.name.clone(),
        }
    }
    fn connection_failed(&mut self, error: anyhow::Error, cx: &mut App) {
        let reason = format!("{error:#}");
        let phase = ConnectionFailure::from_error(&error);
        if let TabState::Open(view) = &self.state {
            let terminal = view.read(cx).terminal.clone();
            terminal.update(cx, |terminal, cx| {
                terminal.status = TerminalStatus::Disconnected {
                    reason: Some(reason),
                };
                cx.notify();
            });
        } else {
            self.state = TabState::Failed(RecordedFailure { reason, phase });
        }
    }
}

#[derive(Clone)]
struct RecordedFailure {
    reason: String,
    phase: Option<ConnectionFailure>,
}

impl RecordedFailure {
    fn phase_message(&self) -> Option<String> {
        let failure = self.phase.as_ref()?;
        let endpoint = endpoint_label(&failure.host, failure.port);
        let hint = match failure.stage {
            ConnectionStage::Configuration => {
                t!("Check the SSH connection and jump host settings.")
            }
            ConnectionStage::Credentials => t!("Check the saved login credentials for this host."),
            ConnectionStage::PasswordMissing => t!(
                "No password is saved for this host. Edit the host or its shared credential to add one."
            ),
            ConnectionStage::Dns => t!("Check the hostname and local DNS settings."),
            ConnectionStage::Tcp => {
                t!("Could not connect to the TCP port. Check the port and firewall.")
            }
            ConnectionStage::JumpChannel => t!(
                "The jump host could not open a channel to this endpoint. Check reachability and SSH forwarding permissions."
            ),
            ConnectionStage::Handshake => t!(
                "TCP connected, but the SSH handshake failed. Check that the endpoint runs an SSH service."
            ),
            ConnectionStage::HostKeyUntrusted => {
                t!("The SSH host fingerprint has not been trusted.")
            }
            ConnectionStage::HostKeyChanged => {
                t!("The SSH host fingerprint changed. Verify it with the server administrator.")
            }
            ConnectionStage::PrivateKey => t!(
                "SSH handshake succeeded, but the private key could not be loaded. Check the key file and passphrase."
            ),
            ConnectionStage::Authentication => {
                t!("SSH handshake succeeded, but authentication could not complete.")
            }
            ConnectionStage::PasswordRejected => {
                t!("SSH handshake succeeded, but the server rejected password authentication.")
            }
            ConnectionStage::KeyRejected => {
                t!("SSH handshake succeeded, but the server rejected public-key authentication.")
            }
            ConnectionStage::AgentRejected => t!(
                "SSH handshake succeeded, but authentication with the agent or default keys was unsuccessful."
            ),
            ConnectionStage::Shell => {
                t!("Authentication succeeded, but the server did not open the terminal session.")
            }
        };
        Some(
            t!(
                "Last failure at {endpoint}: {hint}",
                endpoint = endpoint,
                hint = hint
            )
            .into_owned(),
        )
    }
}

fn endpoint_label(address: &str, port: u16) -> String {
    if address.contains(':') {
        format!("[{address}]:{port}")
    } else {
        format!("{address}:{port}")
    }
}

enum TabState {
    Connecting,
    Failed(RecordedFailure),
    Open(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
}

enum ConnectOutcome {
    Shell(wqshell_ssh::Session),
    Files(wqshell_sftp::Sftp),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub(crate) enum ToolKind {
    #[default]
    Files,
    Transfers,
    Forwarding,
    Processes,
    Services,
    Schedules,
    Network,
    RouteTrace,
    ContainerFiles,
    Docker,
    Command,
}

fn tool_groups(
    available: &[ToolKind],
    shown: &[ToolKind],
    hidden: &BTreeSet<String>,
) -> (Vec<ToolKind>, Vec<ToolKind>) {
    available
        .iter()
        .copied()
        .filter(|k| !shown.contains(k))
        .partition(|k| !k.hidden(hidden))
}
#[cfg(test)]
#[core::prelude::v1::test]
fn overflow_and_unpinned_are_disjoint() {
    use ToolKind::*;
    let hidden = BTreeSet::from(["network".into(), "forwarding".into(), "files".into()]);
    assert_eq!(
        tool_groups(
            &[Files, Network, Docker, Forwarding, Processes],
            &[Network],
            &hidden
        ),
        (vec![Files, Docker, Processes], vec![Forwarding])
    );
}
fn fit_tools(widths: &[(ToolKind, f32)], active: ToolKind, space: f32) -> Vec<ToolKind> {
    let mut left = space
        - widths
            .iter()
            .find(|(k, _)| *k == active)
            .map_or(0., |(_, w)| *w);
    widths
        .iter()
        .filter_map(|&(k, w)| {
            if k == active {
                Some(k)
            } else if w <= left {
                left -= w;
                Some(k)
            } else {
                None
            }
        })
        .collect()
}
#[core::prelude::v1::test]
fn tool_overflow_preserves_active_and_restores_order() {
    use ToolKind::*;
    let widths = [(Files, 50.), (Transfers, 60.), (Docker, 70.)];
    assert_eq!(fit_tools(&widths, Docker, 120.), vec![Files, Docker]);
    assert_eq!(fit_tools(&widths, Docker, 40.), vec![Docker]);
    assert_eq!(
        fit_tools(&widths, Docker, 180.),
        vec![Files, Transfers, Docker]
    );
}
impl ToolKind {
    pub(crate) const ALL: [Self; 11] = [
        Self::Files,
        Self::Transfers,
        Self::Command,
        Self::Processes,
        Self::Network,
        Self::Services,
        Self::Docker,
        Self::Forwarding,
        Self::Schedules,
        Self::RouteTrace,
        Self::ContainerFiles,
    ];

    pub(crate) fn optional(self) -> bool {
        !matches!(self, Self::Files | Self::Transfers | Self::Processes)
    }

    fn hidden(self, preferences: &BTreeSet<String>) -> bool {
        self.optional() && preferences.contains(self.id())
    }

    pub(crate) fn id(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::ContainerFiles => "container-files",
            Self::Docker => "docker",
            Self::Transfers => "transfers",
            Self::Forwarding => "forwarding",
            Self::Processes => "processes",
            Self::Services => "services",
            Self::Schedules => "schedules",
            Self::Network => "network",
            Self::RouteTrace => "route-trace",
            Self::Command => "command",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Files => IconName::Folder,
            Self::ContainerFiles => IconName::Package,
            Self::Docker => IconName::Boxes,
            Self::Transfers => IconName::ArrowDownUp,
            Self::Forwarding => IconName::ArrowLeftRight,
            Self::Processes => IconName::Activity,
            Self::Services => IconName::Settings,
            Self::Schedules => IconName::Clock,
            Self::Network => IconName::Network,
            Self::RouteTrace => IconName::Route,
            Self::Command => IconName::Terminal,
        }
    }

    pub(crate) fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Files => t!("Files"),
            Self::ContainerFiles => t!("Container files"),
            Self::Docker => t!("Containers"),
            Self::Transfers => t!("Transfers"),
            Self::Forwarding => t!("Port forwarding"),
            Self::Processes => t!("Processes"),
            Self::Services => t!("Services"),
            Self::Schedules => t!("Scheduled tasks"),
            Self::Network => t!("Network"),
            Self::RouteTrace => t!("Route trace"),
            Self::Command => t!("Command history"),
        }
    }

    fn output_mut(self, state: &mut ToolState) -> &mut RemoteToolOutput {
        match self {
            Self::Processes => &mut state.processes,
            Self::Network => &mut state.network,
            Self::Command => &mut state.command,
            _ => unreachable!("only remote tools have command output"),
        }
    }

    fn output(self, state: &ToolState) -> &RemoteToolOutput {
        match self {
            Self::Processes => &state.processes,
            Self::Network => &state.network,
            Self::Command => &state.command,
            _ => unreachable!("only remote tools have command output"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ProcessSort {
    Pid,
    User,
    #[default]
    Memory,
    Cpu,
    Command,
}

struct ProcessSortState {
    column: ProcessSort,
    descending: bool,
}

impl Default for ProcessSortState {
    fn default() -> Self {
        Self {
            column: ProcessSort::Memory,
            descending: true,
        }
    }
}

impl ProcessSort {
    const COLUMNS: [Self; 5] = [
        Self::Command,
        Self::Cpu,
        Self::Memory,
        Self::Pid,
        Self::User,
    ];

    fn minimum_width(self) -> Pixels {
        px(match self {
            Self::Command => 96.,
            Self::Cpu => 52.,
            Self::Memory => 110.,
            Self::Pid => 48.,
            Self::User => 56.,
        })
    }

    fn default_width(self) -> Pixels {
        px(match self {
            Self::Command => 0.,
            Self::Cpu => 72.,
            Self::Memory => 140.,
            Self::Pid => 64.,
            Self::User => 88.,
        })
    }

    fn cell(self, cell: Div, widths: &[Option<Pixels>; 5]) -> Div {
        let index = Self::COLUMNS
            .iter()
            .position(|column| *column == self)
            .unwrap();
        let cell = cell.min_w(self.minimum_width());
        match widths[index] {
            Some(width) => cell.w(width).flex_none(),
            None if self == Self::Command => cell.w(relative(0.45)),
            None => cell.w(self.default_width()).flex_none(),
        }
    }

    fn id(self) -> &'static str {
        match self {
            Self::Pid => "pid",
            Self::User => "user",
            Self::Memory => "memory",
            Self::Cpu => "cpu",
            Self::Command => "command",
        }
    }

    fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Pid => t!("PID"),
            Self::User => t!("User"),
            Self::Memory => t!("Memory"),
            Self::Cpu => t!("CPU %"),
            Self::Command => t!("Name"),
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProcessUids {
    effective: Option<u32>,
    namespace: Option<u32>,
    mapped_root: Option<u32>,
}

impl ProcessUids {
    pub(crate) fn parse(field: &str) -> (&str, Self) {
        let mut parts = field.split(':');
        let name = parts.next().unwrap_or_default();
        let mut number = || parts.next().and_then(|s| s.parse().ok());
        (
            name,
            Self {
                effective: number(),
                namespace: number(),
                mapped_root: number(),
            },
        )
    }

    fn matches(self, query: &str) -> bool {
        query.as_bytes().first().is_some_and(u8::is_ascii_digit)
            && [self.effective, self.namespace, self.mapped_root]
                .into_iter()
                .flatten()
                .any(|uid| uid.to_string().contains(query))
    }
}

#[derive(Clone, Debug)]
pub(crate) struct ProcessInfo {
    pub(crate) docker_id: Option<String>,
    pub(crate) pressure: crate::monitor::Pressure,
    pub(crate) pid: u32,
    pub(crate) user: String,
    pub(crate) uids: ProcessUids,
    pub(crate) memory: u64,
    pub(crate) memory_percent: f32,
    pub(crate) cpu: f32,
    pub(crate) started: String,
    pub(crate) system_name: Option<String>,
    pub(crate) command: String,
}

impl ProcessInfo {
    fn bracketed_name(&self) -> Option<&str> {
        self.command.trim().strip_prefix('[')?.strip_suffix(']')
    }

    fn name(&self) -> &str {
        if let Some(name) = self.bracketed_name() {
            return name;
        }
        let executable = self
            .command
            .split_whitespace()
            .next()
            .unwrap_or(&self.command);
        let basename = executable
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or(executable)
            .trim_end_matches(':');
        match self.system_name.as_deref() {
            Some(name) if name.len() == 15 && basename.starts_with(name) => basename,
            Some(name) => name,
            None => basename,
        }
    }

    fn command_summary(&self) -> Option<String> {
        if self.bracketed_name().is_some() {
            return None;
        }
        let (_, arguments) = self.command.trim().split_once(char::is_whitespace)?;
        let arguments = arguments.trim_start();
        if arguments.is_empty() {
            return None;
        }
        let first = arguments.split_whitespace().next().unwrap_or(arguments);
        if first.starts_with('/')
            && [".py", ".sh", ".js", ".rb", ".pl"]
                .iter()
                .any(|ext| first.ends_with(ext))
        {
            let filename = first.rsplit('/').next().unwrap_or(first);
            return Some(format!("{filename}{}", &arguments[first.len()..]));
        }
        Some(arguments.to_owned())
    }
}

#[derive(Default)]
struct RemoteToolOutput {
    show_progress: bool,
    text: String,
    loading: bool,
    error: Option<String>,
    request: u64,
    started: bool,
}

#[derive(Clone, Debug)]
enum TunnelState {
    Stopped,
    Starting,
    Listening {
        id: u64,
        port: u16,
        http_domain: Option<String>,
    },
    Stopping,
    Error(String),
}

impl TunnelState {
    fn active(&self) -> bool {
        !matches!(self, Self::Stopped | Self::Error(_))
    }

    fn busy(&self) -> bool {
        matches!(self, Self::Starting | Self::Stopping)
    }
}

#[derive(Clone, Debug, Default)]
struct NetworkSnapshot {
    sockets: Vec<SocketInfo>,
    truncated: bool,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct SocketMetrics {
    recv_q: Option<u64>,
    send_q: Option<u64>,
    rtt_us: Option<u64>,
    retrans: Option<u64>,
    sent_known: bool,
    received_known: bool,
}

#[derive(Clone, Debug, PartialEq)]
struct SocketInfo {
    metrics: SocketMetrics,
    protocol: String,
    local: String,
    remote: String,
    state: String,
    pid: u32,
    process: String,
    sent: u64,
    received: u64,
}

#[derive(Clone, Default, PartialEq)]
struct NetworkGroup {
    bindings: Vec<Rc<network_docker::Binding>>,
    published_only: bool,
    from_container: bool,
    bound: BTreeSet<String>,
    protocol: String,
    pid: u32,
    process: String,
    local: String,
    listening: bool,
    listeners: BTreeSet<String>,
    remote_hosts: BTreeSet<String>,
    connections: usize,
    sent: u64,
    received: u64,
}

impl NetworkGroup {
    fn same_endpoint(&self, other: &Self) -> bool {
        self.protocol == other.protocol
            && self.local == other.local
            && self.pid == other.pid
            && self.process == other.process
            && self.listening == other.listening
            && self.published_only == other.published_only
    }
}

struct ProcessWidths([Option<Pixels>; 5]);

impl ProcessWidths {
    fn save(&self) {
        crate::columns::save(
            "processes",
            self.0
                .iter()
                .map(|w| w.unwrap_or_default().as_f32())
                .collect(),
        );
    }
}

impl Default for ProcessWidths {
    fn default() -> Self {
        Self(crate::columns::load("processes", [0.; 5]).map(|w| (w > 0.).then_some(px(w))))
    }
}

#[derive(Default)]
struct ToolState {
    restore_directory: Option<String>,
    split_directory: Option<tokio::sync::oneshot::Receiver<anyhow::Result<String>>>,
    services: Option<Entity<services::Panel>>,
    service_scope: Option<bool>,
    cron: bool,
    schedules: Option<Entity<schedules::Panel>>,
    command_updates: Option<Subscription>,
    // A moved SSH session is still running on the source workspace runtime.
    session_runtime: Option<Arc<tokio::runtime::Runtime>>,
    tools_hidden: bool,
    session_split: Option<Entity<ResizableState>>,
    active: ToolKind,
    transfers: Option<Entity<TransferLog>>,
    transfer_watch: Option<Subscription>,
    terminal: Option<Entity<Terminal>>,
    processes: RemoteToolOutput,
    network: RemoteToolOutput,
    command: RemoteToolOutput,
    favorites_only: bool,
    history_filter: Option<Entity<InputState>>,
    history_subscription: Option<Subscription>,
    process_rows: Vec<ProcessInfo>,
    process_sort: ProcessSortState,
    process_column_widths: ProcessWidths,
    network_table: Option<Entity<network_table::State>>,
    process_filter: Option<Entity<InputState>>,
    process_filter_subscription: Option<Subscription>,
    process_refresh: Option<Task<()>>,
    process_paused: bool,
    process_overview_visible: bool,
    process_scroll: gpui_kit::ScrollHandle,
    process_hold: Option<(String, ProcessOrder)>,
    selected_process: Option<(u32, String)>,
    network_filter: Option<Entity<InputState>>,
    network_filter_subscription: Option<Subscription>,
    network_snapshot: NetworkSnapshot,
    published: network_docker::Cache,
    network_root_generation: Option<u64>,
    route_trace: Option<Entity<RouteTraceView>>,
    container_files: Option<Entity<crate::container_files::ContainerFiles>>,
    docker: Option<Entity<crate::docker_overview::DockerOverview>>,
    docker_access: Option<Entity<crate::docker::DockerAccess>>,
    tunnels: HashMap<String, TunnelState>,
    reconnect_tunnels: Option<BTreeSet<String>>,
    reconnect_files_path: Option<String>,
    pending_reveal: Option<(String, Option<(bool, AnyWindowHandle)>)>,
    resume_file_transfer: bool,
}

struct ProcessColumnDrag(usize);

#[derive(Clone)]
struct SessionTabDrag {
    source: WeakEntity<Workspace>,
    id: usize,
    label: String,
}

impl Render for SessionTabDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .px_2()
            .py_1()
            .rounded_md()
            .bg(visual::selected(cx))
            .text_sm()
            .child(self.label.clone())
    }
}

#[derive(Default)]
struct TabDropLayout {
    bar: Option<Bounds<Pixels>>,
    tabs: Vec<(usize, Bounds<Pixels>)>,
}

impl TabDropLayout {
    // The outer option distinguishes a rejected drop from appending a tab.
    fn insertion_at(&self, point: Point<Pixels>) -> Option<Option<usize>> {
        self.bar.filter(|bar| bar.contains(&point))?;
        let before = self.tabs.iter().find(|(_, tab)| {
            point.y < tab.top() || (point.y < tab.bottom() && point.x < tab.center().x)
        });
        Some(before.map(|(id, _)| *id))
    }
}

const TAB_MIN_WIDTH: f32 = 96.;
const TAB_GAP: f32 = 4.;

type TabRows = Vec<Vec<(usize, Pixels)>>;

// Pack in tab order. Only the inactive titles share a width ceiling.
fn pack_tabs(
    tabs: &[(usize, f32)],
    active: Option<usize>,
    available: f32,
    limit: usize,
    cap: f32,
) -> Option<TabRows> {
    let mut rows = TabRows::new();
    let mut remaining = 0.;
    for &(index, natural) in tabs {
        let width = if Some(index) == active {
            natural
        } else {
            natural.min(cap)
        }
        .min(available);
        if width > remaining {
            if rows.len() == limit {
                return None;
            }
            rows.push(Vec::new());
            remaining = available;
        }
        rows.last_mut().unwrap().push((index, px(width)));
        remaining -= width + TAB_GAP;
    }
    Some(rows)
}

fn terminal_tab_rows(
    tabs: &[(usize, f32)],
    active: Option<usize>,
    available: f32,
    limit: usize,
) -> Option<TabRows> {
    let pack = |cap| pack_tabs(tabs, active, available, limit, cap);
    if let Some(rows) = pack(available) {
        return Some(rows);
    }
    // Find the largest common cap that fits. Short names keep their natural width.
    let mut low = TAB_MIN_WIDTH;
    let mut high = available.ceil();
    let mut best = pack(low)?;
    while high - low > 1. {
        let mid = ((high + low) / 2.).floor();
        if let Some(rows) = pack(mid) {
            low = mid;
            best = rows;
        } else {
            high = mid;
        }
    }
    Some(best)
}

struct MovedSession {
    terminal: Tab,
    files: Option<Tab>,
    tools: ToolState,
}

impl Workspace {
    pub fn new(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_appearance(store, secrets, Appearance::System, window, cx)
    }

    pub fn new_with_appearance(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        Self::new_with_settings(
            store,
            secrets,
            Settings {
                appearance,
                ..Settings::default()
            },
            window,
            cx,
        )
    }

    pub fn new_with_settings(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        settings: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let mut settings = settings;
        if cx.try_global::<HttpMappingPort>().is_none() {
            cx.set_global(HttpMappingPort(settings.http_forward_port));
        }
        let primary = cx.try_global::<MinimizeOnClose>().is_none();
        if primary {
            cx.set_global(MinimizeOnClose(settings.minimize_on_close));
            cx.set_global(crate::host_panel::SystemIcons(
                settings.host_icon_style,
                settings.host_icons.clone(),
            ));
        }
        let close_owner = cx.entity().downgrade();
        window.on_window_should_close(cx, move |window, cx| {
            if cx.global::<MinimizeOnClose>().0 {
                #[cfg(windows)]
                {
                    if !primary {
                        return close_owner
                            .update(cx, |this, cx| this.allow_close_window(window, cx))
                            .unwrap_or(true);
                    }
                    if crate::windows_tray::hide(window, cx) {
                        return false;
                    }
                }
                window.minimize_window();
                return false;
            }
            close_owner
                .update(cx, |this, cx| this.allow_close_window(window, cx))
                .unwrap_or(true)
        });
        if cx.try_global::<HiddenToolTabs>().is_none() {
            cx.set_global(HiddenToolTabs(settings.hidden_tool_tabs.clone()));
        }
        if let Some(current) = cx.try_global::<SessionScheme>() {
            settings.terminal_scheme = current.0;
        } else {
            cx.set_global(SessionScheme(settings.terminal_scheme));
        }
        let hidden_tool_tabs = cx.global::<HiddenToolTabs>().0.clone();
        crate::shortcuts::apply(&settings.shortcut_overrides, cx);
        settings.appearance.apply(window, cx);
        gpui_kit::component::theme::Theme::global_mut(cx).font_size =
            px(settings.interface_font_size as f32 / 0.875);
        settings.normalize_terminal_font(cx);
        let monitor = cx.new(MonitorPanel::new);
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("cannot start the SSH runtime");
        let owner = cx.entity().downgrade();
        let sidebar_layout = store.sidebar_layout().unwrap_or_default();
        let host_panel = cx.new(|cx| {
            let mut panel = HostPanel::new(store.clone(), secrets.clone(), window, cx);
            panel.probe_runtime = Some(runtime.handle().clone());
            panel.sidebar_layout = sidebar_layout;
            panel.toggle_section = Some(Rc::new(move |monitor, window, cx| {
                let _ = owner.update(cx, |this, cx| {
                    let layout = &mut this.sidebar_layout;
                    if layout.monitor_hidden || layout.hosts_hidden {
                        layout.monitor_hidden = false;
                        layout.hosts_hidden = false;
                    } else {
                        layout.monitor_hidden = monitor;
                        layout.hosts_hidden = !monitor;
                    }
                    this.host_panel.update(cx, |panel, cx| {
                        panel.sidebar_layout = *layout;
                        cx.notify();
                    });
                    this.save_sidebar_layout(window, cx);
                    cx.notify();
                });
            }));
            panel.show_host_address = settings.show_host_address;
            panel.host_icons = settings.host_icons.clone();
            panel.host_icon_style = settings.host_icon_style;
            panel
        });
        let manager_panel = cx.new(|cx| {
            let mut panel = HostPanel::new(store.clone(), secrets.clone(), window, cx);
            panel.probe_runtime = Some(runtime.handle().clone());
            panel.host_icons = settings.host_icons.clone();
            panel.host_icon_style = settings.host_icon_style;
            panel.enable_manager(cx);
            panel
        });
        let mut subscriptions = Vec::new();
        for source in [&host_panel, &manager_panel] {
            subscriptions.push(cx.subscribe_in(
                source,
                window,
                |this, source, event, window, cx| match event {
                    HostPanelEvent::Details(host) => {
                        let host = host.clone();
                        let workspace = cx.entity().downgrade();
                        window.open_dialog(cx, move |dialog, _, _| {
                            let dialog = crate::overlay::panel(dialog);
                            let workspace = workspace.clone();
                            let host = host.clone();
                            dialog.title(t!("Host details")).width(px(540.)).content(
                                move |body, _, cx| {
                                    body.children(
                                        workspace
                                            .update(cx, |this, cx| {
                                                this.render_host_detail(&host, cx)
                                            })
                                            .ok(),
                                    )
                                },
                            )
                        });
                    }
                    HostPanelEvent::SwitchSession(id) => {
                        if let Some(i) = this.terminal_index_by_id(*id) {
                            this.activate_tab(i, cx);
                        }
                    }
                    HostPanelEvent::Connect(host) => {
                        if source == &this.manager_panel {
                            window.close_dialog(cx);
                        }
                        this.open_terminal(host.clone(), cx);
                    }
                    HostPanelEvent::ConnectGroup(hosts) => {
                        if source == &this.manager_panel {
                            window.close_dialog(cx);
                        }
                        this.open_group_terminals(hosts, cx);
                    }
                    HostPanelEvent::GroupTask(name, hosts, operation) => {
                        let store = this.store.clone();
                        let secrets = this.secrets.clone();
                        let prepare = Rc::new(move |host: &Host| {
                            Self::prepare_connection(&store, &*secrets, host)
                        });
                        if let Err(error) = crate::group_task::open(
                            name,
                            hosts,
                            *operation,
                            this.runtime.clone(),
                            prepare,
                            Rc::new(Self::batch_terminal_target),
                            cx,
                        ) {
                            window.push_notification(error.to_string(), cx);
                        }
                    }
                    HostPanelEvent::Manager => this.open_manager(window, cx),
                    HostPanelEvent::Settings => this.open_settings(window, cx),
                    HostPanelEvent::Changed => {
                        let other = if source == &this.host_panel {
                            &this.manager_panel
                        } else {
                            &this.host_panel
                        };
                        other.update(cx, |panel, cx| panel.refresh_data(cx));
                        let panel = this.host_panel.read(cx);
                        for tab in &mut this.tabs {
                            if let Some(saved) = panel.saved_host(&tab.host.id) {
                                tab.host.icon_override.clone_from(&saved.icon_override);
                            }
                        }
                        this.monitor.update(cx, |monitor, cx| {
                            monitor.refresh_icon(this.host_panel.read(cx));
                            cx.notify();
                        });
                        cx.notify();
                    }
                },
            ));
        }
        let workspace = cx.entity().downgrade();
        let system_host_panel = host_panel.downgrade();
        monitor.update(cx, |monitor, _| {
            monitor.set_system_detected(move |host, family, label, cx| {
                let _ = system_host_panel.update(cx, |panel, cx| {
                    panel.remember_system(host, family, label, cx);
                });
            });
            monitor.sidebar_width = sidebar_layout.width as f32;
            monitor.set_open_processes(
                sidebar_layout.process_sort_cpu,
                move |action, window, cx| {
                    use crate::monitor::ProcessAction;
                    let _ = workspace.update(cx, |this, cx| match action {
                        ProcessAction::Reconnect => {
                            if let Some(id) = this.active_terminal_id() {
                                this.confirm_terminal_reconnect(id, window, cx);
                            }
                        }
                        ProcessAction::SortByCpu(cpu) => {
                            this.sidebar_layout.process_sort_cpu = cpu;
                            this.save_sidebar_layout(window, cx);
                        }
                        ProcessAction::MonitorPid(id, pid, started) => {
                            if let Some(tab) = this.active_terminal_id()
                                && let Some(term) = this
                                    .tool_states
                                    .get(&tab)
                                    .and_then(|s| s.terminal.clone())
                                    .filter(|term| term.entity_id() == id)
                            {
                                services::show_pid(
                                    cx.weak_entity(),
                                    tab,
                                    term,
                                    pid,
                                    started,
                                    window,
                                    cx,
                                )
                            }
                        }
                        ProcessAction::Detail(process, terminal) => {
                            if let Some(tab_id) = this.active_terminal_id() {
                                let current = this
                                    .tool_states
                                    .get(&tab_id)
                                    .and_then(|s| s.terminal.as_ref());
                                if terminal.is_some() && current.map(Entity::entity_id) == terminal
                                {
                                    this.open_process_detail(false, tab_id, process, window, cx);
                                }
                            }
                        }
                        ProcessAction::TerminalDir(id, path) => {
                            if let Some(tab) = this.active_terminal_id()
                                && this
                                    .tool_states
                                    .get(&tab)
                                    .and_then(|s| s.terminal.as_ref())
                                    .map(Entity::entity_id)
                                    == Some(id)
                            {
                                this.use_history_command(
                                    tab,
                                    &terminal_directory_command(&path),
                                    true,
                                    window,
                                    cx,
                                );
                            }
                        }
                        ProcessAction::DiskFile(id, path, download) => {
                            if let Some(tab) = this.active_terminal_id()
                                && this
                                    .tool_states
                                    .get(&tab)
                                    .and_then(|state| state.terminal.as_ref())
                                    .map(Entity::entity_id)
                                    == Some(id)
                            {
                                this.reveal_host_entry(
                                    tab,
                                    path,
                                    Some((download, window.window_handle())),
                                    window,
                                    cx,
                                );
                            }
                        }
                        ProcessAction::Files(id, path) => {
                            if let Some(tab) = this.active_terminal_id()
                                && this
                                    .tool_states
                                    .get(&tab)
                                    .and_then(|state| state.terminal.as_ref())
                                    .map(Entity::entity_id)
                                    == Some(id)
                            {
                                this.reveal_host_path(tab, path, window, cx);
                            }
                        }
                        ProcessAction::List => {
                            if let Some(tab_id) = this.active_terminal_id() {
                                this.tool_states.entry(tab_id).or_default().tools_hidden = false;
                                this.activate_tool(tab_id, ToolKind::Processes, window, cx);
                            }
                        }
                    });
                },
            );
        });
        subscriptions.push(
            cx.observe_window_visibility(window, |this, visibility, _, cx| {
                this.schedule_sessions(visibility.is_visible(), cx);
                cx.notify();
            }),
        );
        subscriptions.push(cx.observe_window_appearance(window, |this, window, cx| {
            if this.appearance == Appearance::System {
                this.appearance.apply(window, cx);
                this.refresh_terminal_palettes(cx);
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe(&monitor, |this, _, cx| {
            if this
                .active_terminal_id()
                .and_then(|id| this.tool_states.get(&id))
                .is_some_and(|state| {
                    !this.terminal_fullscreen
                        && !state.tools_hidden
                        && (state.active == ToolKind::Processes
                            || this.sidebar_layout.sidebar_hidden
                            || this.sidebar_layout.monitor_hidden)
                })
            {
                cx.notify();
            }
        }));
        subscriptions.push(
            cx.observe_global::<gpui_kit::component::theme::Theme>(|this, cx| {
                this.monitor.update(cx, |_, cx| cx.notify());
                this.host_panel.update(cx, |_, cx| cx.notify());
            }),
        );
        subscriptions.push(cx.observe_global::<SessionScheme>(|this, cx| {
            let scheme = cx.global::<SessionScheme>().0;
            if this.terminal_scheme != scheme {
                this.terminal_scheme = scheme;
                this.refresh_terminal_palettes(cx);
                cx.notify();
            }
        }));
        subscriptions.push(cx.observe_global::<HiddenToolTabs>(|this, cx| {
            let next = cx.global::<HiddenToolTabs>().0.clone();
            let previous = std::mem::replace(&mut this.hidden_tool_tabs, next);
            let mut open_files = None;
            let active_terminal = this.active_terminal_id();
            for (&tab_id, state) in &mut this.tool_states {
                if state.active.hidden(&this.hidden_tool_tabs) && !state.active.hidden(&previous) {
                    state.active = ToolKind::Files;
                    if active_terminal == Some(tab_id) && !state.tools_hidden {
                        open_files = Some(tab_id);
                    }
                }
            }
            if let Some(tab_id) = open_files {
                this.ensure_files_tab(tab_id, cx);
            }
            cx.notify();
        }));
        subscriptions.push(
            cx.observe_global::<crate::sync::ConnectionsChanged>(|this, cx| {
                this.host_panel.update(cx, |panel, cx| panel.reload(cx));
                if let Ok(f) = this.store.favorites() {
                    this.favorites = f;
                }
                cx.notify();
            }),
        );
        let workspace_split = cx.new(|_| ResizableState::default());
        subscriptions.push(cx.observe(&workspace_split, |this, split, cx| {
            if let Some(&width) = split.read(cx).sizes().first()
                && width != this.workspace_sidebar_width
            {
                this.workspace_sidebar_width = width;
                this.monitor.update(cx, |monitor, cx| {
                    monitor.sidebar_width = width.as_f32();
                    cx.notify();
                });
                this.host_panel.update(cx, |panel, cx| {
                    panel.sidebar_layout.width = width.as_f32().round() as u32;
                    cx.notify();
                });
                cx.notify();
            }
        }));
        let download_directory = settings.effective_download_directory();
        Self {
            favorites: store.favorites().unwrap_or_default(),
            recent_hosts: store.recent_host_ids().unwrap_or_default(),
            forwarding: Default::default(),
            show_forwarding_button: settings.show_forwarding_button,
            home_tab_open: false,
            manager_panel,
            store,
            secrets,
            runtime: Arc::new(runtime),
            host_panel,
            settings_window: None,
            window_handle: window.window_handle(),
            monitor,
            home_return: None,
            session: Default::default(),
            home_focus: cx.focus_handle(),
            tabs: Vec::new(),
            active_tab: None,
            quick: quick_controls::QuickControls::default(),
            tab_picker: None,
            terminal_fullscreen: false,
            macos_top_bar: false,
            workspace_split,
            workspace_sidebar_width: px(sidebar_layout.width as f32),
            sidebar_layout,
            sidebar_split: cx.new(|_| ResizableState::default()),
            tool_states: HashMap::new(),
            terminal_splits: Vec::new(),
            command_library: CommandLibrary::load(),
            closed: Default::default(),
            next_tab_id: 0,
            dragged_tab: Rc::default(),
            tab_drop_layout: Rc::default(),
            pending_focus: None,
            language: settings.language,
            appearance: settings.appearance,
            terminal_scheme: settings.terminal_scheme,
            terminal_font: settings.terminal_font,
            terminal_cjk_font: settings.terminal_cjk_font,
            terminal_font_size: settings.terminal_font_size,
            terminal_line_height: settings.terminal_line_height,
            terminal_background_image: settings
                .terminal_visuals
                .image
                .as_deref()
                .and_then(|name| background::load(name).ok()),
            terminal_visuals: settings.terminal_visuals,
            download_directory,
            ask_download_destination: settings.ask_download_destination,
            transfer_mode: settings.transfer_mode,
            file_icon_theme: settings.file_icon_theme,
            hidden_tool_tabs,
            cursor_style: settings.cursor_style,
            cursor_blinking: settings.cursor_blinking,
            preview_paste: settings.preview_paste,
            shell_integration: settings.shell_integration,
            restore_last_session: settings.restore_last_session,
            terminal_highlights: Rc::new(HighlightSet::from_settings(
                &settings.highlights,
                settings.language,
            )),
            highlights: settings.highlights,
            shortcut_overrides: settings.shortcut_overrides,
            disabled_shortcut_keys: settings.disabled_shortcut_keys,
            _subscriptions: subscriptions,
        }
    }

    pub fn host_panel(&self) -> Entity<HostPanel> {
        self.host_panel.clone()
    }

    fn current_settings(&self, cx: &App) -> Settings {
        Settings {
            language: self.language,
            appearance: self.appearance,
            interface_font_size: (cx.theme().font_size.as_f32() * 0.875).round() as u32,
            minimize_on_close: cx.global::<MinimizeOnClose>().0,
            show_forwarding_button: self.show_forwarding_button,
            show_host_address: self.host_panel.read(cx).show_host_address,
            host_icons: self.host_panel.read(cx).host_icons.clone(),
            host_icon_style: self.host_panel.read(cx).host_icon_style,
            terminal_scheme: self.terminal_scheme,
            terminal_font: self.terminal_font.clone(),
            terminal_cjk_font: self.terminal_cjk_font.clone(),
            terminal_font_size: self.terminal_font_size,
            terminal_line_height: self.terminal_line_height,
            terminal_visuals: self.terminal_visuals.clone(),
            download_directory: self.download_directory.clone(),
            ask_download_destination: self.ask_download_destination,
            transfer_mode: self.transfer_mode,
            http_forward_port: cx.global::<HttpMappingPort>().0,
            file_icon_theme: self.file_icon_theme,
            hidden_tool_tabs: cx.global::<HiddenToolTabs>().0.clone(),
            cursor_style: self.cursor_style,
            cursor_blinking: self.cursor_blinking,
            preview_paste: self.preview_paste,
            shell_integration: self.shell_integration,
            restore_last_session: self.restore_last_session,
            highlights: self.highlights.clone(),
            shortcut_overrides: self.shortcut_overrides.clone(),
            disabled_shortcut_keys: self.disabled_shortcut_keys.clone(),
        }
    }

    pub fn window_options() -> WindowOptions {
        if cfg!(target_os = "macos") {
            return TitleBar::window_options();
        }
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some("WqShell".into()),
                appears_transparent: cfg!(target_os = "windows"),
                ..Default::default()
            }),
            ..Default::default()
        }
    }

    #[cfg(target_os = "macos")]
    pub fn enable_macos_top_bar(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.macos_top_bar = true;
        let workspace = cx.entity().downgrade();
        let handle = window.window_handle();
        App::on_action(cx, move |_: &OpenSettings, cx| {
            let workspace = workspace.clone();
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    let _ =
                        workspace.update(cx, |workspace, cx| workspace.open_settings(window, cx));
                });
            });
        });
    }

    fn save_settings(&self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if let Err(err) = self.current_settings(cx).save() {
            window.push_notification(format!("{err:#}"), cx);
            return false;
        }
        true
    }

    fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut Context<Self>) {
        self.language = language;
        language.apply();
        #[cfg(target_os = "macos")]
        crate::macos_menu::refresh(cx);
        self.save_settings(window, cx);
        cx.notify();
    }

    fn set_appearance(
        &mut self,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        appearance.apply(window, cx);
        self.refresh_terminal_palettes(cx);
        self.save_settings(window, cx);
        cx.notify();
    }

    fn set_terminal_scheme(
        &mut self,
        scheme: TerminalScheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.apply_terminal_scheme(scheme, cx);
        self.save_settings(window, cx);
    }

    fn apply_terminal_scheme(&mut self, scheme: TerminalScheme, cx: &mut Context<Self>) {
        self.terminal_scheme = scheme;
        cx.set_global(SessionScheme(scheme));
        self.refresh_terminal_palettes(cx);
        cx.notify();
    }

    fn set_terminal_font(
        &mut self,
        family: String,
        size: u32,
        line_height: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.terminal_font = family;
        self.terminal_font_size = size;
        self.terminal_line_height = line_height;
        self.refresh_terminal_fonts(cx);
        self.save_settings(window, cx);
        cx.notify();
    }

    fn refresh_terminal_fonts(&mut self, cx: &mut Context<Self>) {
        let family = self.terminal_font.clone();
        let size = self.terminal_font_size;
        let line_height = self.terminal_line_height;
        for tab in &self.tabs {
            if let TabState::Open(view) = &tab.state {
                view.update(cx, |view, cx| {
                    view.set_terminal_font(family.clone(), size, line_height, cx);
                    view.set_terminal_cjk_font(self.terminal_cjk_font.as_deref(), cx);
                });
            }
        }
    }

    fn refresh_terminal_interaction(&mut self, cx: &mut Context<Self>) {
        let style = self.cursor_style;
        let blinking = self.cursor_blinking;
        let highlights = self.terminal_highlights.clone();
        for tab in &self.tabs {
            if let TabState::Open(view) = &tab.state {
                view.update(cx, |view, cx| {
                    view.set_terminal_interaction(
                        style,
                        blinking,
                        self.preview_paste,
                        highlights.clone(),
                        cx,
                    );
                });
            }
        }
    }

    fn refresh_terminal_palettes(&mut self, cx: &mut Context<Self>) {
        let palette = self.terminal_scheme.palette();
        for tab in &self.tabs {
            if let TabState::Open(view) = &tab.state {
                view.update(cx, |view, cx| {
                    view.set_palette(palette, cx);
                });
            }
        }
        for state in self.tool_states.values() {
            if let Some(terminal) = &state.terminal {
                terminal.update(cx, |terminal, cx| {
                    terminal.set_palette(palette);
                    cx.notify();
                });
            }
        }
    }

    fn apply_extended_settings(
        &mut self,
        next: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let old_image = self.apply_extended_preferences(next, window, cx);
        if self.save_settings(window, cx)
            && let Some(name) = old_image
        {
            background::remove(&name);
        }
        cx.notify();
    }

    fn apply_extended_preferences(
        &mut self,
        next: Settings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Option<String> {
        self.show_forwarding_button = next.show_forwarding_button;
        gpui_kit::component::theme::Theme::global_mut(cx).font_size =
            px(next.interface_font_size as f32 / 0.875);
        self.host_panel.update(cx, |panel, cx| {
            if panel.show_host_address != next.show_host_address
                || panel.host_icons != next.host_icons
                || panel.host_icon_style != next.host_icon_style
            {
                panel.show_host_address = next.show_host_address;
                panel.host_icons = next.host_icons.clone();
                panel.host_icon_style = next.host_icon_style;
                cx.notify();
            }
        });
        self.manager_panel.update(cx, |panel, cx| {
            panel.host_icons = next.host_icons.clone();
            panel.host_icon_style = next.host_icon_style;
            cx.notify();
        });
        cx.set_global(MinimizeOnClose(next.minimize_on_close));
        cx.set_global(crate::host_panel::SystemIcons(
            next.host_icon_style,
            next.host_icons.clone(),
        ));
        if cx.global::<HiddenToolTabs>().0 != next.hidden_tool_tabs {
            cx.set_global(HiddenToolTabs(next.hidden_tool_tabs.clone()));
        }
        if self.terminal_cjk_font != next.terminal_cjk_font {
            self.terminal_cjk_font = next.terminal_cjk_font;
            self.refresh_terminal_fonts(cx);
        }
        let image_changed = self.terminal_visuals.image != next.terminal_visuals.image;
        let old_image = image_changed
            .then(|| self.terminal_visuals.image.clone())
            .flatten();
        if image_changed {
            if let Some(image) = self.terminal_background_image.take() {
                cx.drop_image(image, Some(window));
            }
            self.terminal_background_image = next
                .terminal_visuals
                .image
                .as_deref()
                .and_then(|name| background::load(name).ok());
        }
        if self.terminal_visuals != next.terminal_visuals {
            self.terminal_visuals = next.terminal_visuals;
            for tab in &self.tabs {
                if let TabState::Open(view) = &tab.state {
                    view.update(cx, |view, cx| {
                        view.set_terminal_visuals(
                            self.terminal_visuals.clone(),
                            self.terminal_background_image.clone(),
                            cx,
                        )
                    });
                }
            }
        }
        self.download_directory = if next.download_directory.as_os_str().is_empty() {
            Settings::default().download_directory
        } else {
            next.download_directory
        };
        self.ask_download_destination = next.ask_download_destination;
        self.transfer_mode = next.transfer_mode;
        self.file_icon_theme = next.file_icon_theme;
        for state in self.tool_states.values() {
            if let Some(view) = &state.container_files {
                view.update(cx, |view, cx| {
                    view.set_icon_theme(next.file_icon_theme);
                    cx.notify();
                });
            }
        }
        self.cursor_style = next.cursor_style;
        self.cursor_blinking = next.cursor_blinking;
        self.preview_paste = next.preview_paste;
        self.shell_integration = next.shell_integration;
        self.restore_last_session = next.restore_last_session;
        self.highlights = next.highlights;
        self.terminal_highlights =
            Rc::new(HighlightSet::from_settings(&self.highlights, self.language));
        self.shortcut_overrides = next.shortcut_overrides;
        self.disabled_shortcut_keys = next.disabled_shortcut_keys;
        self.refresh_terminal_interaction(cx);
        for tab in &self.tabs {
            if let TabState::Sftp(view) = &tab.state {
                view.update(cx, |view, cx| {
                    view.set_file_preferences(
                        self.download_directory.clone(),
                        self.ask_download_destination,
                        self.transfer_mode,
                        self.file_icon_theme,
                        cx,
                    );
                });
            }
        }
        old_image
    }

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_settings_section(None, window, cx);
    }

    fn open_settings_section(
        &mut self,
        section: Option<settings_dialog::SettingsSection>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some((handle, current_section)) = &self.settings_window
            && handle
                .update(cx, |_, window, cx| {
                    if let Some(section) = section {
                        current_section.set(section);
                        cx.refresh_windows();
                    }
                    window.activate_window();
                })
                .is_ok()
        {
            return;
        }
        let section = Rc::new(Cell::new(
            section.unwrap_or(settings_dialog::SettingsSection::General),
        ));
        let language_workspace = cx.entity().clone();
        let appearance_workspace = cx.entity().clone();
        let scheme_workspace = cx.entity().clone();
        let font_workspace = cx.entity().clone();
        let extended_workspace = cx.entity().clone();
        let forwarding_workspace = cx.entity().clone();
        let manager_workspace = cx.entity().downgrade();
        let main_window = self.window_handle;
        let sync_store = self.store.clone();
        let sync_secrets = self.secrets.clone();
        let settings = self.current_settings(cx);
        self.quick.updates.take();
        match settings_dialog::open_window(
            cx,
            settings,
            settings_dialog::SettingsCallbacks {
                sync: Some(Rc::new(crate::sync::dialog::page(
                    sync_store,
                    sync_secrets,
                    Rc::new(|cx| cx.set_global(crate::sync::ConnectionsChanged)),
                ))),
                language: Rc::new(move |language, window, cx| {
                    language_workspace.update(cx, |workspace, cx| {
                        workspace.set_language(language, window, cx);
                    });
                    cx.refresh_windows();
                }),
                appearance: Rc::new(move |appearance, window, cx| {
                    appearance_workspace.update(cx, |workspace, cx| {
                        workspace.set_appearance(appearance, window, cx);
                    });
                }),
                scheme: Rc::new(move |scheme, window, cx| {
                    scheme_workspace.update(cx, |workspace, cx| {
                        workspace.set_terminal_scheme(scheme, window, cx);
                    });
                }),
                font: Rc::new(move |family, size, line_height, window, cx| {
                    font_workspace.update(cx, |workspace, cx| {
                        workspace.set_terminal_font(family, size, line_height, window, cx);
                    });
                    cx.refresh_windows();
                }),
                open_forwarding: Rc::new(move |cx| {
                    let _ = main_window.update(cx, |_, window, cx| {
                        window.activate_window();
                        let _ = manager_workspace.update(cx, |this, cx| {
                            this.open_forwarding_manager(String::new(), window, cx);
                        });
                    });
                }),
                http_forward_port: Rc::new(move |port, window, cx| {
                    forwarding_workspace.update(cx, |workspace, cx| {
                        let mut settings = workspace.current_settings(cx);
                        settings.http_forward_port = port;
                        match settings.save() {
                            Ok(()) => {
                                cx.set_global(HttpMappingPort(port));
                                true
                            }
                            Err(error) => {
                                window.push_notification(format!("{error:#}"), cx);
                                false
                            }
                        }
                    })
                }),
                extended: Rc::new(move |next, window, cx| {
                    extended_workspace.update(cx, |workspace, cx| {
                        workspace.apply_extended_settings(next, window, cx);
                    });
                }),
            },
            section.clone(),
            self.quick.updates.clone(),
        ) {
            Ok(handle) => self.settings_window = Some((handle, section)),
            Err(error) => window.push_notification(error.to_string(), cx),
        }
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn apply_language_for_layout_test(&mut self, language: Language, cx: &mut Context<Self>) {
        self.language = language;
        language.apply();
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn language_for_layout_test(&self) -> Language {
        self.language
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn apply_appearance_for_layout_test(
        &mut self,
        appearance: Appearance,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.appearance = appearance;
        appearance.apply(window, cx);
        self.refresh_terminal_palettes(cx);
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn appearance_for_layout_test(&self) -> Appearance {
        self.appearance
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn terminal_scheme_for_layout_test(&self) -> TerminalScheme {
        self.terminal_scheme
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn apply_terminal_scheme_for_layout_test(
        &mut self,
        scheme: TerminalScheme,
        cx: &mut Context<Self>,
    ) {
        self.apply_terminal_scheme(scheme, cx);
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn apply_terminal_font_for_layout_test(
        &mut self,
        family: String,
        size: u32,
        line_height: u32,
        cx: &mut Context<Self>,
    ) {
        self.terminal_font = family;
        self.terminal_font_size = size;
        self.terminal_line_height = line_height;
        self.refresh_terminal_fonts(cx);
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn terminal_font_for_layout_test(&self) -> (&str, u32, u32) {
        (
            &self.terminal_font,
            self.terminal_font_size,
            self.terminal_line_height,
        )
    }

    #[cfg(any(test, debug_assertions))]
    #[doc(hidden)]
    pub fn insert_terminal_for_layout_test(
        &mut self,
        host: Host,
        view: Entity<TerminalView>,
        cx: &mut Context<Self>,
    ) {
        let terminal = view.read(cx).terminal.clone();
        let family = self.terminal_font.clone();
        let size = self.terminal_font_size;
        let line_height = self.terminal_line_height;
        view.update(cx, |view, cx| {
            view.set_terminal_font(family, size, line_height, cx);
            view.set_terminal_cjk_font(self.terminal_cjk_font.as_deref(), cx);
            view.set_terminal_visuals(
                self.terminal_visuals.clone(),
                self.terminal_background_image.clone(),
                cx,
            );
            view.set_terminal_interaction(
                self.cursor_style,
                self.cursor_blinking,
                self.preview_paste,
                self.terminal_highlights.clone(),
                cx,
            );
        });
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let state = self.tool_states.entry(id).or_default();
        if state.terminal.as_ref().map(Entity::entity_id) != Some(terminal.entity_id()) {
            *state = ToolState::default();
            state.terminal = Some(terminal);
        }
        self.tabs.push(Tab {
            number: self.next_number(&host),
            alias: None,
            tmux: None,
            id,
            host,
            kind: TabKind::Terminal,
            state: TabState::Open(view),
            connection_task: None,
        });
        self.active_tab = Some(self.tabs.len() - 1);
        self.pending_focus = Some(id);
        self.sync_monitor(cx);
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_monitor_output_for_layout_test(&mut self, output: &str, cx: &mut Context<Self>) {
        self.monitor.update(cx, |monitor, cx| {
            monitor.insert_monitor_output_for_layout_test(output, cx);
        });
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_tool_tab_for_layout_test(&mut self, host: Host, cx: &mut Context<Self>) {
        let index = self.terminal_tab_for_host(&host.id).unwrap();
        let terminal_id = self.tabs[index].id;
        self.push_connecting_tab(host, TabKind::Sftp { terminal_id });
        self.tool_states.entry(terminal_id).or_default().active = ToolKind::Files;
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn replace_command_history_for_layout_test(
        &mut self,
        host_id: &str,
        commands: &[&str],
        cx: &mut Context<Self>,
    ) {
        let library = &mut self.command_library;
        library.history.clear();
        for command in commands {
            library.record(host_id, command);
        }
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_process_output_for_layout_test(
        &mut self,
        host_id: &str,
        output: &str,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .filter(|tab| tab.kind == TabKind::Terminal && tab.host.id == host_id)
            .map(|tab| tab.id)
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|tab| tab.kind == TabKind::Terminal && tab.host.id == host_id)
                    .map(|tab| tab.id)
            });
        if let Some(tab_id) = tab_id
            && let Some(state) = self.tool_states.get_mut(&tab_id)
        {
            state.active = ToolKind::Processes;
            state.process_rows = parse_processes(output);
            state.processes.loading = false;
            state.processes.error = None;
        }
        cx.notify();
    }

    #[cfg(debug_assertions)]
    #[doc(hidden)]
    pub fn insert_network_output_for_layout_test(
        &mut self,
        host_id: &str,
        output: &str,
        cx: &mut Context<Self>,
    ) {
        let tab_id = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .filter(|tab| tab.kind == TabKind::Terminal && tab.host.id == host_id)
            .map(|tab| tab.id)
            .or_else(|| {
                self.tabs
                    .iter()
                    .find(|tab| tab.kind == TabKind::Terminal && tab.host.id == host_id)
                    .map(|tab| tab.id)
            });
        if let Some(tab_id) = tab_id
            && let Some(state) = self.tool_states.get_mut(&tab_id)
        {
            if let Some((_, published)) = output.split_once("---WQSHELL-DOCKER---\n") {
                state.published.bindings = network_docker::parse(published, false);
                state.published.revision += 1;
            }
            let snapshot = parse_network_snapshot(output);
            state.active = ToolKind::Network;
            state.network_snapshot = snapshot;
            state.network.loading = false;
            state.network.error = None;
        }
        cx.notify();
    }

    fn terminal_tab_for_host(&self, host_id: &str) -> Option<usize> {
        self.active_tab
            .filter(|index| {
                self.tabs
                    .get(*index)
                    .is_some_and(|tab| tab.kind == TabKind::Terminal && tab.host.id == host_id)
            })
            .or_else(|| {
                self.tabs
                    .iter()
                    .position(|tab| tab.kind == TabKind::Terminal && tab.host.id == host_id)
            })
    }

    fn cycle_tab(&mut self, offset: isize, cx: &mut Context<Self>) {
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| (tab.kind == TabKind::Terminal).then_some(index))
            .collect::<Vec<_>>();
        if self.home_tab_open && !tabs.is_empty() {
            if self.active_tab.is_none() {
                self.activate_tab(
                    if offset > 0 {
                        tabs[0]
                    } else {
                        *tabs.last().unwrap()
                    },
                    cx,
                );
                return;
            }
            if self.active_tab
                == (if offset > 0 {
                    tabs.last()
                } else {
                    tabs.first()
                })
                .copied()
            {
                self.enter_home(cx);
                return;
            }
        }
        let Some(position) = self
            .active_tab
            .and_then(|active| tabs.iter().position(|index| *index == active))
        else {
            return;
        };
        let next = tabs[(position as isize + offset).rem_euclid(tabs.len() as isize) as usize];
        self.activate_tab(next, cx);
    }

    fn batch_terminal_target(host: &Host, cx: &mut App) -> Option<Entity<TerminalView>> {
        cx.windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<Root>())
            .filter_map(|handle| handle.read(cx).ok()?.view().clone().downcast::<Self>().ok())
            .filter_map(|workspace| {
                workspace
                    .read(cx)
                    .tabs
                    .iter()
                    .filter_map(|tab| {
                        if tab.kind == TabKind::Terminal
                            && tab.host.id == host.id
                            && let TabState::Open(view) = &tab.state
                            && view.read(cx).terminal.read(cx).is_connected()
                        {
                            return Some(view.clone());
                        }
                        None
                    })
                    .max_by_key(|view| view.read(cx).last_activated)
            })
            .max_by_key(|view| view.read(cx).last_activated)
    }

    fn activate_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.kind != TabKind::Terminal {
            return;
        }
        let tab_id = tab.id;
        let terminal = match &tab.state {
            TabState::Open(view) => Some(view.update(cx, |view, _| {
                view.last_activated = std::time::Instant::now();
                view.terminal.clone()
            })),
            _ => None,
        };
        self.active_tab = Some(index);
        self.pending_focus = Some(tab_id);
        let state = self.tool_states.entry(tab_id).or_default();
        if state.terminal.as_ref().map(Entity::entity_id)
            != terminal.as_ref().map(Entity::entity_id)
        {
            state.terminal = terminal;
            state.processes = RemoteToolOutput::default();
            state.network = RemoteToolOutput::default();
            state.network_root_generation = None;
            state.network_snapshot = NetworkSnapshot::default();
            state.published = Default::default();
            state.command = RemoteToolOutput::default();
            state.process_hold = None;
            state.selected_process = None;
            state.process_rows.clear();
        }
        self.sync_monitor(cx);
        cx.notify();
    }

    fn reveal_host_path(
        &mut self,
        tab: usize,
        path: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.reveal_host_entry(tab, path, None, window, cx);
    }
    fn reveal_host_entry(
        &mut self,
        tab: usize,
        path: String,
        action: Option<(bool, AnyWindowHandle)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.activate_tool(tab, ToolKind::Files, window, cx);
        if let Some(index) = self.files_tab_index(tab)
            && let TabState::Sftp(view) = &self.tabs[index].state
        {
            view.update(cx, |view, cx| view.reveal_path(path, action, cx));
        } else {
            self.tool_states.entry(tab).or_default().pending_reveal = Some((path, action));
        }
    }

    fn container_files_action(
        workspace: WeakEntity<Self>,
        tab_id: usize,
    ) -> crate::docker_overview::OpenFiles {
        use crate::docker_overview::Destination;
        Rc::new(
            move |engine, instance, container, destination, window, cx| {
                let owner = workspace.clone();
                let _ = workspace.update(cx, |this, cx| {
                    if !this.tabs.iter().any(|tab| tab.id == tab_id) {
                        return;
                    }
                    match destination {
                        Destination::Host(path) => this.reveal_host_path(tab_id, path, window, cx),
                        Destination::Container(path) => {
                            this.activate_tool(tab_id, ToolKind::ContainerFiles, window, cx);
                            if let Some(view) = this
                                .tool_states
                                .get(&tab_id)
                                .and_then(|state| state.container_files.clone())
                            {
                                view.update(cx, |view, cx| {
                                    view.open_container(
                                        engine, instance, container, path, window, cx,
                                    )
                                });
                            }
                        }
                        Destination::Network(binding) => {
                            let forward = Self::forwarding_shortcut(tab_id, cx);
                            if !this
                                .tool_states
                                .get(&tab_id)
                                .is_some_and(|s| s.network.loading)
                            {
                                this.refresh_remote_tool(tab_id, ToolKind::Network, cx);
                            }
                            let mut groups = Vec::new();
                            network_docker::attach(&mut groups, &[Rc::new(binding)]);
                            let mut group = groups.remove(0);
                            group.from_container = true;
                            window.defer(cx, move |window, cx| {
                                network_detail::open(owner, tab_id, group, forward, window, cx)
                            });
                        }
                    }
                });
            },
        )
    }

    fn activate_tool(
        &mut self,
        tab_id: usize,
        kind: ToolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if kind == ToolKind::Files {
            self.tool_states.entry(tab_id).or_default().active = ToolKind::Files;
            self.ensure_files_tab(tab_id, cx);
            cx.notify();
            return;
        }
        let direct_root = self.login_is_root(tab_id);
        if kind == ToolKind::Schedules
            && let Some(state) = self.tool_states.get_mut(&tab_id)
            && let Some(term) = state.terminal.clone()
        {
            let panel = state.schedules.get_or_insert_with(|| {
                schedules::create(
                    term,
                    direct_root,
                    state.cron,
                    state.service_scope,
                    window,
                    cx,
                )
            });
            panel.update(cx, |p, cx| p.load(cx));
        }
        if kind == ToolKind::Services
            && let Some(state) = self.tool_states.get_mut(&tab_id)
            && let (Some(term), Some(user)) = (state.terminal.clone(), state.service_scope)
        {
            let owner = cx.weak_entity();
            let panel = state.services.get_or_insert_with(|| {
                services::create(owner, tab_id, term, direct_root, user, window, cx)
            });
            panel.update(cx, |p, cx| p.load(cx));
        }
        if kind == ToolKind::RouteTrace
            && self
                .tool_states
                .get(&tab_id)
                .is_none_or(|state| state.route_trace.is_none())
        {
            match self.create_route_trace(tab_id, window, cx) {
                Ok(view) => self.tool_states.entry(tab_id).or_default().route_trace = Some(view),
                Err(error) => {
                    window.push_notification(format!("{error:#}"), cx);
                    return;
                }
            }
        }
        let terminal = self.tabs.iter().find_map(|tab| {
            if tab.id == tab_id
                && let TabState::Open(view) = &tab.state
            {
                Some(view.read(cx).terminal.clone())
            } else {
                None
            }
        });
        let docker_host = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .map(|tab| tab.host.clone());
        let refresh = {
            let state = self.tool_states.entry(tab_id).or_default();
            state.process_hold = None;
            state.active = kind;
            if matches!(
                kind,
                ToolKind::ContainerFiles | ToolKind::Docker | ToolKind::Network
            ) && let Some(terminal) = terminal.clone()
            {
                state.docker_access.get_or_insert_with(|| {
                    cx.new(|cx| {
                        crate::docker::DockerAccess::new(
                            terminal,
                            docker_host
                                .as_ref()
                                .is_some_and(|host| host.username == "root"),
                            cx,
                        )
                    })
                });
            }
            if kind == ToolKind::ContainerFiles
                && state.container_files.is_none()
                && let Some(terminal) = terminal.clone()
                && let Some(access) = state.docker_access.clone()
            {
                let workspace = cx.entity().downgrade();
                let open_host_directory =
                    Rc::new(move |path: String, window: &mut Window, cx: &mut App| {
                        let _ = workspace.update(cx, |this, cx| {
                            this.reveal_host_path(tab_id, path, window, cx);
                        });
                    });
                state.container_files = Some(cx.new(|cx| {
                    crate::container_files::ContainerFiles::new(
                        terminal,
                        access,
                        self.runtime.clone(),
                        self.file_icon_theme,
                        open_host_directory,
                        window,
                        cx,
                    )
                }));
            }
            if kind == ToolKind::Docker
                && state.docker.is_none()
                && let Some(host) = docker_host
                && let Some(terminal) = terminal.clone()
                && let Some(access) = state.docker_access.clone()
            {
                let open_files = Self::container_files_action(cx.entity().downgrade(), tab_id);
                let workspace = cx.entity().downgrade();
                let reveal = Rc::new(move |path: String, window: &mut Window, cx: &mut App| {
                    let _ = workspace.update(cx, |this, cx| {
                        if !this.tabs.iter().any(|tab| tab.id == tab_id) {
                            return;
                        }
                        this.reveal_host_path(tab_id, path, window, cx);
                    });
                });
                let forward = Self::forwarding_shortcut(tab_id, cx);
                state.docker = Some(cx.new(|cx| {
                    let mut view = crate::docker_overview::DockerOverview::new(
                        terminal,
                        access,
                        host,
                        self.store.clone(),
                        open_files,
                        reveal,
                        window,
                        cx,
                    );
                    view.forward = Some(forward);
                    view
                }));
            }
            if kind == ToolKind::Transfers {
                state
                    .transfers
                    .get_or_insert_with(|| cx.new(|_| TransferLog::default()));
            }
            if state.transfer_watch.is_none()
                && let Some(log) = &state.transfers
            {
                state.transfer_watch = Some(cx.observe(log, |_, _, cx| cx.notify()));
            }
            if kind != ToolKind::Processes {
                state.process_refresh = None;
            }
            if state.terminal.as_ref().map(Entity::entity_id)
                != terminal.as_ref().map(Entity::entity_id)
            {
                state.terminal = terminal;
                state.processes = RemoteToolOutput::default();
                state.network = RemoteToolOutput::default();
                state.network_root_generation = None;
                state.network_snapshot = NetworkSnapshot::default();
                state.published = Default::default();
                state.command = RemoteToolOutput::default();
                state.process_hold = None;
                state.selected_process = None;
                state.process_rows.clear();
            }
            if kind == ToolKind::Processes && state.process_filter.is_none() {
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("Search PID, user or command"))
                });
                state.process_filter_subscription =
                    Some(
                        cx.subscribe_in(&input, window, |_, _, _: &InputEvent, _, cx| cx.notify()),
                    );
                state.process_filter = Some(input);
            }
            if kind == ToolKind::Network && state.network_filter.is_none() {
                let input = cx.new(|cx| {
                    InputState::new(window, cx)
                        .placeholder(t!("Search address, port, process or state"))
                });
                state.network_filter_subscription =
                    Some(
                        cx.subscribe_in(&input, window, |_, _, _: &InputEvent, _, cx| cx.notify()),
                    );
                state.network_filter = Some(input);
            }
            if kind == ToolKind::Command
                && let Ok(items) = self.store.favorites()
            {
                self.favorites = items;
            }
            if kind == ToolKind::Command && state.history_filter.is_none() {
                let input = cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("Search names or commands"))
                });
                state.history_subscription =
                    Some(
                        cx.subscribe_in(&input, window, |_, _, _: &InputEvent, _, cx| cx.notify()),
                    );
                state.history_filter = Some(input);
            }
            matches!(
                kind,
                ToolKind::Processes | ToolKind::Network | ToolKind::Command
            ) && !kind.output(state).started
        };
        if kind == ToolKind::Network {
            self.refresh_published(tab_id, false, cx);
        }
        if refresh {
            self.refresh_remote_tool(tab_id, kind, cx);
        }
        cx.notify();
    }

    fn delay_progress(tab: usize, kind: ToolKind, request: u64, cx: &mut Context<Self>) {
        let timer = cx.background_executor().timer(Duration::from_millis(180));
        cx.spawn(async move |owner, cx| {
            timer.await;
            let _ = owner.update(cx, |this, cx| {
                if let Some(state) = this.tool_states.get_mut(&tab) {
                    let output = kind.output_mut(state);
                    if output.loading && output.request == request {
                        output.show_progress = true;
                        cx.notify();
                    }
                }
            });
        })
        .detach();
    }

    fn refresh_remote_tool(&mut self, tab_id: usize, kind: ToolKind, cx: &mut Context<Self>) {
        if kind == ToolKind::Network {
            if self.network_elevated(tab_id, cx) {
                self.refresh_network_as_root(tab_id, None, cx);
                return;
            }
            if let Some(state) = self.tool_states.get_mut(&tab_id) {
                if state.network_root_generation.take().is_some() {
                    state.network_snapshot = NetworkSnapshot::default();
                }
            }
        }
        self.start_remote_command(tab_id, kind, remote_tool_command(kind), cx);
    }

    fn login_is_root(&self, tab_id: usize) -> bool {
        self.tabs
            .iter()
            .any(|tab| tab.id == tab_id && tab.host.username == "root")
    }

    fn network_is_root(&self, tab_id: usize, cx: &App) -> bool {
        self.login_is_root(tab_id) || self.network_elevated(tab_id, cx)
    }

    fn network_elevated(&self, tab_id: usize, cx: &App) -> bool {
        self.tool_states.get(&tab_id).is_some_and(|state| {
            state.terminal.as_ref().is_some_and(|terminal| {
                let terminal = terminal.read(cx);
                terminal.is_connected()
                    && state.network_root_generation == Some(terminal.session_generation())
            })
        })
    }

    fn refresh_network_as_root(
        &mut self,
        tab_id: usize,
        password: Option<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.tool_states.get_mut(&tab_id) else {
            return;
        };
        let Some(terminal) = state.terminal.clone() else {
            return;
        };
        let generation = terminal.read(cx).session_generation();
        let Some(writer) = terminal.read(cx).session_writer() else {
            return;
        };
        let command = format!(
            "exec sudo -S -p {} -u root -- /bin/sh -c {}",
            shell_quote(wqshell_ssh::SUDO_PROMPT),
            shell_quote(&remote_tool_command(ToolKind::Network)),
        );
        let receiver = match writer.exec_sudo(command, password) {
            Ok(receiver) => receiver,
            Err(error) => {
                state.network.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        state.network.show_progress = false;
        state.network.loading = true;
        state.network.error = None;
        state.network.request += 1;
        let request = state.network.request;
        Self::delay_progress(tab_id, ToolKind::Network, request, cx);
        cx.notify();
        let window_handle = self.window_handle;
        let timer = cx.background_executor().timer(Duration::from_secs(13));
        cx.spawn(async move |workspace, cx| {
            let result = await_remote_output(receiver, timer).await;
            let prompt = workspace
                .update(cx, |this, cx| {
                    let Some(state) = this.tool_states.get_mut(&tab_id) else {
                        return false;
                    };
                    if state.network.request != request
                        || state.terminal.as_ref() != Some(&terminal)
                    {
                        return false;
                    }
                    state.network.loading = false;
                    if !terminal.read(cx).is_connected()
                        || terminal.read(cx).session_generation() != generation
                    {
                        state.network_root_generation = None;
                        state.network_snapshot = NetworkSnapshot::default();
                        cx.notify();
                        return false;
                    }
                    let prompt = match result {
                        Ok(text) => {
                            state.network_snapshot = parse_network_snapshot(&text);
                            state.network_root_generation = Some(generation);
                            state.network.started = true;
                            false
                        }
                        Err(error) if error.is::<wqshell_ssh::SudoPasswordRequired>() => true,
                        Err(error) => {
                            state.network.error = Some(error.to_string());
                            false
                        }
                    };
                    cx.notify();
                    prompt && this.active_terminal_id() == Some(tab_id)
                })
                .unwrap_or(false);
            if prompt {
                let _ = cx.update(|cx| {
                    let _ = window_handle.update(cx, |_, window, cx| {
                        Self::prompt_network_sudo(
                            tab_id,
                            generation,
                            request,
                            workspace.clone(),
                            window,
                            cx,
                        );
                    });
                });
            }
        })
        .detach();
    }

    fn prompt_network_sudo(
        tab_id: usize,
        generation: u64,
        request: u64,
        workspace: WeakEntity<Self>,
        window: &mut Window,
        cx: &mut App,
    ) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Remote sudo password")));
        let focus = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::form(dialog);
            let field = input.clone();
            let input = input.clone();
            let workspace = workspace.clone();
            dialog
                .title(t!("Switch network view to root"))
                .width(px(400.))
                .content(move |content, window, cx| {
                    content.child(crate::dialog_input::form_input(
                        &field,
                        window,
                        cx,
                        |input| {
                            input.id("network-sudo-password").content_type(
                                gpui_kit::component::input::InputContentType::Password,
                            )
                        },
                    ))
                })
                .footer(
                    gpui_kit::component::dialog::DialogFooter::new()
                        .child(
                            gpui_kit::component::dialog::DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            gpui_kit::component::dialog::DialogAction::new().child(
                                Button::new("network-sudo-submit")
                                    .primary()
                                    .label(t!("Switch to root")),
                            ),
                        ),
                )
                .button_props(DialogButtonProps::default().on_ok(move |_, window, cx| {
                    let password = input.read(cx).value().to_string();
                    if password.is_empty() {
                        return false;
                    }
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    let _ = workspace.update(cx, |this, cx| {
                        if this.active_terminal_id() == Some(tab_id)
                            && this.tool_states.get(&tab_id).is_some_and(|state| {
                                state.network.request == request
                                    && state.terminal.as_ref().is_some_and(|terminal| {
                                        terminal.read(cx).is_connected()
                                            && terminal.read(cx).session_generation() == generation
                                    })
                            })
                        {
                            this.refresh_network_as_root(tab_id, Some(password), cx);
                        }
                    });
                    true
                }))
        });
        crate::dialog_input::focus_name_on_open(&focus, None, window, cx);
    }

    fn show_command_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(id) = self.active_terminal_id() {
            self.quick_picker(Some(id), window, cx);
        }
    }

    fn use_history_command(
        &mut self,
        tab_id: usize,
        command: &str,
        run: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(tab) = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .filter(|tab| tab.id == tab_id)
        else {
            return;
        };
        let TabState::Open(view) = &tab.state else {
            return;
        };
        let result = view.update(cx, |view, cx| {
            view.enter_history_command(command, run, window, cx)
        });
        match result {
            Ok(true) if !crate::command_store::sensitive(command) => {
                self.command_library.record(&tab.host.id, command);
                if let Err(err) = self.command_library.save() {
                    crate::logging::warn("commands", format!("cannot save history: {err:#}"));
                }
                cx.notify();
            }
            Ok(_) => {}
            Err(message) => window.push_notification(message, cx),
        }
    }

    fn sort_processes(&mut self, tab_id: usize, column: ProcessSort, cx: &mut Context<Self>) {
        if let Some(state) = self.tool_states.get_mut(&tab_id) {
            state.process_hold = None;
            if state.process_sort.column == column {
                state.process_sort.descending = !state.process_sort.descending;
            } else {
                state.process_sort.column = column;
                state.process_sort.descending =
                    matches!(column, ProcessSort::Memory | ProcessSort::Cpu);
            }
        }
        cx.notify();
    }

    fn start_remote_command(
        &mut self,
        tab_id: usize,
        kind: ToolKind,
        command: String,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.tool_states.get_mut(&tab_id) else {
            return;
        };
        let terminal = state.terminal.clone();
        let output = kind.output_mut(state);
        output.request += 1;
        let request = output.request;
        output.show_progress = false;
        output.loading = true;
        output.error = None;
        output.started = true;
        Self::delay_progress(tab_id, kind, request, cx);
        let Some(terminal) = terminal else {
            output.loading = false;
            output.error = Some(t!("Connect a terminal to use this tool.").into_owned());
            cx.notify();
            return;
        };
        if !terminal.read(cx).is_connected() {
            output.loading = false;
            output.error = Some(t!("Connect a terminal to use this tool.").into_owned());
            cx.notify();
            return;
        }
        let Some(receiver) = terminal.update(cx, |terminal, _| terminal.exec(command)) else {
            output.loading = false;
            output.error = Some(t!("Connect a terminal to use this tool.").into_owned());
            cx.notify();
            return;
        };
        let terminal_id = terminal.entity_id();
        let generation = terminal.read(cx).session_generation();
        cx.notify();
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |this, cx| {
            let result = await_remote_output(receiver, timer).await;
            let _ = this.update(cx, |this, cx| {
                let process_samples = (kind == ToolKind::Processes && result.is_ok()).then(|| {
                    this.monitor
                        .read(cx)
                        .process_samples(terminal_id, generation)
                });
                if let Some(state) = this.tool_states.get_mut(&tab_id)
                    && terminal.read(cx).session_generation() == generation
                    && kind.output(state).request == request
                    && state.terminal.as_ref().map(Entity::entity_id) == Some(terminal_id)
                {
                    let process_rows = match &result {
                        Ok(text) if kind == ToolKind::Processes => Some(parse_processes(text)),
                        _ => None,
                    };
                    let network_snapshot = match &result {
                        Ok(text) if kind == ToolKind::Network => Some(parse_network_snapshot(text)),
                        _ => None,
                    };
                    if let Some(snapshot) = network_snapshot {
                        state.network_snapshot = snapshot;
                    }
                    let output = kind.output_mut(state);
                    output.loading = false;
                    match result {
                        Ok(text) => {
                            output.text = text.chars().take(131_072).collect();
                            output.error = None;
                        }
                        Err(err) => output.error = Some(format!("{err:#}")),
                    }
                    if let Some(mut rows) = process_rows {
                        if let Some(samples) = process_samples {
                            let total = parse_process_memory(
                                output
                                    .text
                                    .lines()
                                    .find(|line| line.starts_with("---WQSHELL-MEM---")),
                            );
                            for process in &mut rows {
                                if let Ok(start) = process.started.parse::<u64>()
                                    && let Some(&(cpu, memory, pressure)) =
                                        samples.get(&(process.pid, start))
                                {
                                    if cpu.is_finite() {
                                        process.cpu = cpu;
                                    }
                                    process.memory = memory;
                                    process.pressure = pressure;
                                    if total > 0 {
                                        process.memory_percent =
                                            100. * memory as f32 / total as f32;
                                    }
                                }
                            }
                        }
                        let discover = rows.iter().any(|r| r.docker_id.is_some());
                        state.selected_process =
                            state.selected_process.take().filter(|(pid, start)| {
                                rows.iter().any(|p| p.pid == *pid && p.started == *start)
                            });
                        state.process_rows = rows;
                        if discover {
                            this.refresh_published(tab_id, false, cx);
                        }
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn schedule_sessions(&mut self, visible: bool, cx: &mut Context<Self>) {
        use crate::monitor::Sampling;
        let active = self.active_terminal_id().filter(|_| visible);
        let partner = active.and_then(|id| self.split_partner(id));
        for tab in &self.tabs {
            if let TabState::Open(view) = &tab.state {
                let show = Some(tab.id) == active || Some(tab.id) == partner;
                if view.read(cx).needs_schedule(show, cx) {
                    view.update(cx, |v, cx| v.schedule(show, cx));
                }
            }
        }
        let tools = active.filter(|id| {
            !self.terminal_fullscreen && self.tool_states.get(id).is_some_and(|s| !s.tools_hidden)
        });
        let process = tools.filter(|id| {
            self.tool_states.get(id).is_some_and(|s| {
                s.active == ToolKind::Processes
                    && !s.process_paused
                    && s.terminal
                        .as_ref()
                        .is_some_and(|t| t.read(cx).is_connected())
            })
        });
        let sampling = if active.is_none() {
            Sampling::Paused
        } else if (self.sidebar_visible() && !self.sidebar_layout.monitor_hidden)
            || process.is_some()
        {
            Sampling::Full
        } else if tools.is_some() {
            Sampling::Summary
        } else {
            Sampling::Paused
        };
        if self.monitor.read(cx).sampling != sampling {
            self.monitor
                .update(cx, |m, cx| m.set_sampling(sampling, cx));
        }
        for (&id, state) in &mut self.tool_states {
            if Some(id) != process {
                state.process_refresh = None;
                continue;
            }
            if state.process_refresh.is_some() {
                continue;
            }
            // A returning process pane may have been hidden for hours.
            // Debounce rapid tab changes without delaying a fresh initial request.
            let mut delay = if state.processes.loading {
                Duration::from_secs(5)
            } else {
                Duration::from_millis(150)
            };
            state.process_refresh = Some(cx.spawn(async move |this, cx| {
                loop {
                    cx.background_executor().timer(delay).await;
                    delay = Duration::from_secs(5);
                    if this
                        .update(cx, |this, cx| {
                            if this.active_terminal_id() == Some(id)
                                && !this.terminal_fullscreen
                                && this.tool_states.get(&id).is_some_and(|s| {
                                    !s.tools_hidden
                                        && s.active == ToolKind::Processes
                                        && !s.process_paused
                                        && !s.processes.loading
                                        && s.terminal
                                            .as_ref()
                                            .is_some_and(|t| t.read(cx).is_connected())
                                })
                            {
                                this.refresh_remote_tool(id, ToolKind::Processes, cx);
                            }
                        })
                        .is_err()
                    {
                        break;
                    }
                }
            }));
        }
    }

    fn sync_monitor(&mut self, cx: &mut Context<Self>) {
        let active_tab = self.active_tab.and_then(|index| self.tabs.get(index));
        let active_host = active_tab.map(|tab| tab.host.clone());
        let host_id = active_host.as_ref().map(|host| host.id.as_str());
        let mut sessions = std::collections::HashMap::<String, Vec<_>>::new();
        for tab in self.tabs.iter().filter(|t| t.kind == TabKind::Terminal) {
            let label = format!(
                "{}{} · {}",
                if Some(tab.id) == active_tab.map(|a| a.id) {
                    "✓ "
                } else {
                    ""
                },
                tab.label(),
                tab.host.username
            );
            sessions
                .entry(tab.host.id.clone())
                .or_default()
                .push((tab.id, label));
        }
        self.host_panel.update(cx, |panel, cx| {
            panel.set_session_host(sessions, host_id, cx)
        });
        let terminal = active_tab.and_then(|tab| match &tab.state {
            TabState::Open(view) => {
                let terminal = &view.read(cx).terminal;
                terminal.read(cx).is_connected().then(|| terminal.clone())
            }
            _ => None,
        });
        let connecting=active_tab.is_some_and(|t|matches!(t.state,TabState::Connecting) || matches!(&t.state,TabState::Open(v) if v.read(cx).terminal.read(cx).status==TerminalStatus::Reconnecting));
        self.monitor.update(cx, |monitor, cx| {
            if monitor.connecting != connecting {
                monitor.connecting = connecting;
                cx.notify();
            }
            monitor.set_host(active_host, terminal, cx);
        });
    }

    fn browse_host_files(&mut self, host: Host, cx: &mut Context<Self>) {
        let Some(index) = self.terminal_tab_for_host(&host.id) else {
            self.open_terminal(host, cx);
            return;
        };
        self.activate_tab(index, cx);
        let terminal_id = self.tabs[index].id;
        self.tool_states.entry(terminal_id).or_default().active = ToolKind::Files;
        self.ensure_files_tab(terminal_id, cx);
    }

    fn files_tab_index(&self, terminal_id: usize) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.kind == TabKind::Sftp { terminal_id })
    }

    fn ensure_files_tab(&mut self, terminal_id: usize, cx: &mut Context<Self>) {
        if self.files_tab_index(terminal_id).is_some() {
            return;
        }
        let Some(terminal) = self
            .tabs
            .iter()
            .find(|tab| tab.id == terminal_id && tab.kind == TabKind::Terminal)
        else {
            return;
        };
        if terminal.connection_task.is_some() || matches!(terminal.state, TabState::Connecting) {
            return;
        }
        let id = self.push_connecting_tab(terminal.host.clone(), TabKind::Sftp { terminal_id });
        self.start_connect(id, cx);
    }

    fn push_connecting_tab(&mut self, host: Host, kind: TabKind) -> usize {
        self.session.opened |= kind == TabKind::Terminal;
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(Tab {
            number: self.next_number(&host),
            alias: None,
            tmux: None,
            id,
            host,
            kind,
            state: TabState::Connecting,
            connection_task: None,
        });
        id
    }

    fn open_terminal(&mut self, host: Host, cx: &mut Context<Self>) {
        let id = self.push_connecting_tab(host, TabKind::Terminal);
        self.active_tab = Some(self.tabs.len() - 1);
        self.tool_states.entry(id).or_default();
        self.start_connect(id, cx);
        self.sync_monitor(cx);
        cx.notify();
    }

    fn open_group_terminals(&mut self, hosts: &[Host], cx: &mut Context<Self>) {
        for host in hosts {
            let existing = self
                .tabs
                .iter()
                .enumerate()
                .filter(|(_, tab)| tab.kind == TabKind::Terminal && tab.host.id == host.id)
                .min_by_key(|(_, tab)| matches!(tab.state, TabState::Failed(_)));
            match existing {
                Some((index, tab)) if matches!(tab.state, TabState::Failed(_)) => {
                    let id = tab.id;
                    self.tabs[index].host = host.clone();
                    self.start_connect(id, cx);
                    self.activate_tab(index, cx);
                }
                Some(_) => {}
                None => self.open_terminal(host.clone(), cx),
            }
        }
    }

    fn resolve_auth(store: &Store, secrets: &dyn SecretStore, host: &Host) -> anyhow::Result<Auth> {
        Self::resolve_auth_inner(store, secrets, host).map_err(|error| {
            if ConnectionFailure::from_error(&error).is_some() {
                error
            } else {
                error.context(ConnectionFailure::new(
                    ConnectionStage::Credentials,
                    &host.address,
                    host.port,
                ))
            }
        })
    }

    fn resolve_auth_inner(
        store: &Store,
        secrets: &dyn SecretStore,
        host: &Host,
    ) -> anyhow::Result<Auth> {
        let missing = || {
            anyhow::anyhow!(t!("no secret stored for this host; edit it first")).context(
                ConnectionFailure::new(ConnectionStage::PasswordMissing, &host.address, host.port),
            )
        };
        match &host.auth {
            AuthMethod::Password => {
                let password = secrets
                    .get(&host_password_key(&host.id))?
                    .ok_or_else(missing)?;
                Ok(Auth::Password(password))
            }
            AuthMethod::None => Ok(Auth::Agent),
            AuthMethod::Key { path } => {
                let passphrase =
                    saved_key_passphrase(secrets, path, Some(&host_key_passphrase_key(&host.id)))?;
                Ok(Auth::Key {
                    path: path.into(),
                    passphrase,
                })
            }
            AuthMethod::PendingSyncedKey { .. } => Err(anyhow::anyhow!(t!(
                "This connection changed. Select its shared key in Edit Host."
            ))),
            AuthMethod::PendingSharedKey {
                name,
                allow_auto_bind,
            } => Err(anyhow::anyhow!(if *allow_auto_bind {
                t!(
                    "Add a unique shared key named {name} in Credentials.",
                    name = name
                )
            } else {
                t!(
                    "This connection changed. Select the shared key {name} in Edit Host.",
                    name = name
                )
            })),
            AuthMethod::Credential { id } => {
                let credential = store
                    .credentials()?
                    .into_iter()
                    .find(|c| &c.id == id)
                    .ok_or_else(|| {
                        anyhow::anyhow!(t!("the referenced credential no longer exists"))
                    })?;
                match credential.kind {
                    CredentialKind::Password => {
                        let password = secrets
                            .get(&credential_password_key(&credential.id))?
                            .ok_or_else(missing)?;
                        Ok(Auth::Password(password))
                    }
                    CredentialKind::Key { path } => {
                        if path.is_empty() {
                            anyhow::bail!(
                                "{}",
                                t!(
                                    "Select the local private key for {name} in Credentials.",
                                    name = credential.name
                                )
                            );
                        }
                        let passphrase = saved_key_passphrase(
                            secrets,
                            &path,
                            Some(&credential_passphrase_key(&credential.id)),
                        )?;
                        if let Some(key_id) = store.credential_sync_key_id(&credential.id)? {
                            let actual = wqshell_ssh::generated_key::shared_key_id(
                                std::path::Path::new(&path), passphrase.as_deref(),
                            ).map_err(|_| anyhow::anyhow!(t!("Could not read the key fingerprint. Check the private key and its passphrase.")))?;
                            if actual != key_id {
                                anyhow::bail!(
                                    "{}",
                                    t!("This file does not match the shared key fingerprint.")
                                );
                            }
                        }
                        Ok(Auth::Key {
                            path: path.into(),
                            passphrase,
                        })
                    }
                    CredentialKind::Agent => Ok(Auth::Agent),
                }
            }
        }
    }

    fn start_connect(&mut self, tab_id: usize, cx: &mut Context<Self>) {
        self.start_connect_with_trust(tab_id, None, false, cx);
    }

    fn start_connect_with_trust(
        &mut self,
        tab_id: usize,
        trust: Option<HostKeyChallenge>,
        automatic: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        if self.tabs[index].connection_task.is_some() {
            return;
        }
        let host = self.tabs[index].host.clone();
        let kind = self.tabs[index].kind;
        let target = self.tabs[index]
            .tmux
            .as_ref()
            .map(|s| wqshell_ssh::TerminalStart::Tmux(s.target))
            .or_else(|| {
                self.tool_states
                    .get_mut(&tab_id)?
                    .restore_directory
                    .take()
                    .map(wqshell_ssh::TerminalStart::Directory)
            });
        let directory = self
            .tool_states
            .get_mut(&tab_id)
            .and_then(|state| state.split_directory.take());
        crate::logging::info(
            "workspace",
            format!(
                "connecting tab={tab_id} kind={kind:?} target={}@{}:{}",
                host.username, host.address, host.port
            ),
        );
        if let TabState::Open(view) = &self.tabs[index].state {
            let terminal = view.read(cx).terminal.clone();
            terminal.update(cx, |terminal, cx| {
                terminal.close();
                terminal.status = TerminalStatus::Reconnecting;
                cx.notify();
            });
        } else {
            self.tabs[index].state = TabState::Connecting;
        }
        self.sync_monitor(cx);
        // The parent tab identifies one authenticated route, including the
        // actual credential and every jump. Never look up a lease by address.
        let shared = match kind {
            TabKind::Sftp { terminal_id } if trust.is_none() => self
                .tabs
                .iter()
                .find(|parent| parent.id == terminal_id && parent.host == host)
                .and_then(|parent| match &parent.state {
                    TabState::Open(view) => view
                        .read(cx)
                        .terminal
                        .read(cx)
                        .session_writer()?
                        .transport(),
                    _ => None,
                }),
            _ => None,
        };
        let prepared = if shared.is_some() {
            None
        } else {
            match Self::prepare_connection(&self.store, &*self.secrets, &host) {
                Ok(route) => Some(route),
                Err(error) => {
                    self.tabs[index].connection_failed(error, cx);
                    cx.notify();
                    return;
                }
            }
        };
        let store = self.store.clone();
        let secrets = self.secrets.clone();
        let (tx, rx) = tokio::sync::oneshot::channel();
        let task = self.runtime.spawn(async move {
            let started = std::time::Instant::now();
            crate::logging::debug("workspace", format!("connection task started tab={tab_id}"));
            let result = async {
                if let Some(key) = trust {
                    key.remember()?;
                }
                if let Some(transport) = shared {
                    match wqshell_sftp::connect_shared(transport).await {
                        Ok(files) => return Ok(ConnectOutcome::Files(files)),
                        Err(err) => {
                            // Some servers permit only one channel per login.
                            crate::logging::warn(
                                "workspace",
                                format!("shared SFTP unavailable, retrying separately: {err:#}"),
                            );
                        }
                    }
                }
                let (auth, jumps) = match prepared {
                    Some(route) => route,
                    None => Self::prepare_connection(&store, &*secrets, &host)?,
                };
                if automatic {
                    return recovery::reconnect(tab_id, || {
                        connect_host(&host, auth.clone(), &jumps, kind, target.clone())
                    })
                    .await;
                }
                let target = match (target, directory) {
                    (None, Some(rx)) => tokio::time::timeout(Duration::from_secs(2), rx)
                        .await
                        .ok()
                        .and_then(Result::ok)
                        .and_then(Result::ok)
                        .as_deref()
                        .and_then(split_directory)
                        .map(wqshell_ssh::TerminalStart::Directory),
                    (target, _) => target,
                };
                connect_host(&host, auth, &jumps, kind, target).await
            }
            .await;
            match &result {
                Ok(_) => crate::logging::info(
                    "workspace",
                    format!(
                        "connection task succeeded tab={tab_id} elapsed_ms={}",
                        started.elapsed().as_millis()
                    ),
                ),
                Err(err) => crate::logging::error(
                    "workspace",
                    format!(
                        "connection task failed tab={tab_id} elapsed_ms={} error={err:#}",
                        started.elapsed().as_millis()
                    ),
                ),
            }
            let _ = tx.send(result);
        });
        let attempt = task.id();
        if let Some(previous) = self.tabs[index]
            .connection_task
            .replace(task.abort_handle())
        {
            previous.abort();
        }
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("the connection attempt was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| {
                let Some(tab) = this.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
                    return;
                };
                if tab
                    .connection_task
                    .as_ref()
                    .is_none_or(|task| task.id() != attempt)
                {
                    return;
                }
                tab.connection_task = None;
                if let Some(key) = result
                    .as_ref()
                    .err()
                    .and_then(|error| error.downcast_ref::<HostKeyChallenge>())
                {
                    this.confirm_ssh_host_key(tab_id, key.clone(), cx);
                } else {
                    this.finish_connect(tab_id, result, cx);
                }
            });
        })
        .detach();
    }

    fn confirm_ssh_host_key(
        &mut self,
        tab_id: usize,
        key: HostKeyChallenge,
        cx: &mut Context<Self>,
    ) {
        self.verify_route_key(
            key,
            move |this| this.tabs.iter().any(|tab| tab.id == tab_id),
            move |this, result, cx| match result {
                Ok(key) => this.start_connect_with_trust(tab_id, Some(key), false, cx),
                Err(error) => this.finish_connect(tab_id, Err(error), cx),
            },
            cx,
        );
    }

    fn verify_route_key(
        &mut self,
        key: HostKeyChallenge,
        valid: impl Fn(&Self) -> bool + 'static,
        resolve: impl Fn(&mut Self, anyhow::Result<HostKeyChallenge>, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        if !valid(self) {
            return;
        }
        let resolve = Rc::new(resolve);
        let window_handle = self.window_handle;
        let workspace = cx.entity().downgrade();
        let changed = !key.previous_fingerprints().is_empty();
        let host = key.host().to_owned();
        let port = key.port();
        let algorithm = key.algorithm();
        let fingerprint = key.fingerprint();
        let previous = key.previous_fingerprints().join("\n");
        let details = t!(
            "Host: {host}:{port}\nAlgorithm: {algorithm}\nSHA-256 fingerprint: {fingerprint}",
            host = host,
            port = port,
            algorithm = algorithm,
            fingerprint = fingerprint
        )
        .into_owned();
        let render_details = move || {
            div()
                .id("ssh-host-key-details")
                .w_full()
                .min_w_0()
                .overflow_x_scroll()
                .child(
                    v_flex().items_start().children(
                        details
                            .lines()
                            .map(|line| div().whitespace_nowrap().child(line.to_owned())),
                    ),
                )
        };
        if changed {
            resolve(
                self,
                Err(anyhow::Error::new(key.clone())
                    .context(t!("SSH host key changed. Connection blocked.").into_owned())),
                cx,
            );
        }
        cx.defer(move |cx| {
            let _ = window_handle.update(cx, |_, window, cx| {
                if !workspace.upgrade().is_some_and(|workspace| {
                    valid(workspace.read(cx))
                }) {
                    return;
                }
                let width = px(620.).min(window.viewport_size().width - px(32.));
                if changed {
                    let query = if key.previous_fingerprints().len() == 1 {
                        key.previous_fingerprints()[0].clone()
                    } else if key.port() == 22 {
                        key.host().to_owned()
                    } else {
                        format!("[{}]:{}", key.host(), key.port())
                    };
                    window.open_alert_dialog(cx, move |alert, _, _| {
                        let alert = crate::overlay::alert(alert);
                        let query = query.clone();
                        alert.width(width).title(t!("SSH host key changed"))
                            .description(v_flex().gap_3()
                                .child(t!("Connection blocked. Verify the new key with the server administrator before updating known_hosts."))
                                .child(render_details())
                                .child(t!("Previously trusted fingerprints:\n{fingerprints}", fingerprints = previous))
                                .child(Button::new("review-host-keys").outline().small()
                                    .label(t!("Host fingerprints"))
                                    .on_click(move |_, window, cx| crate::settings_dialog::host_keys::open(window, cx, query.clone()))))
                            .button_props(DialogButtonProps::default().show_cancel(false).ok_text(t!("Close")))
                    });
                    return;
                }
                let accepted = Rc::new(Cell::new(false));
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let alert = crate::overlay::alert(alert);
                    let cancel_workspace = workspace.clone();
                    let accept = resolve.clone();
                    let reject = resolve.clone();
                    let trust_workspace = workspace.clone();
                    let accepted_for_ok = accepted.clone();
                    let accepted_for_close = accepted.clone();
                    let rejected_key = key.clone();
                    let key = key.clone();
                    alert.width(width).title(t!("Verify SSH host fingerprint"))
                        .description(v_flex().gap_3()
                            .child(t!("Compare this fingerprint with a trusted source before connecting."))
                            .child(render_details()))
                        .button_props(DialogButtonProps::default()
                            .show_cancel(true)
                            .ok_text(t!("Trust and connect"))
                            .on_ok(move |_, _, cx| {
                                accepted_for_ok.set(true);
                                let _ = trust_workspace.update(cx, |this, cx| {
                                    accept(this, Ok(key.clone()), cx);
                                });
                                true
                            }))
                        .on_close(move |_, _, cx| {
                            if !accepted_for_close.get() {
                                let _ = cancel_workspace.update(cx, |this, cx| {
                                    reject(
                                        this,
                                        Err(anyhow::Error::new(rejected_key.clone()).context(t!("SSH host key was not trusted.").into_owned())),
                                        cx,
                                    );
                                });
                            }
                        })
                });
            });
        });
    }

    fn jump_chain(&self, host: &Host) -> anyhow::Result<Vec<Host>> {
        Self::read_jump_chain(&self.store, host)
    }

    fn read_jump_chain(store: &Store, host: &Host) -> anyhow::Result<Vec<Host>> {
        let mut chain: Vec<Host> = Vec::new();
        let mut visited = std::collections::HashSet::from([host.id.clone()]);
        let mut current = host.clone();
        while let Some(jump_id) = current.jump_host_id.clone() {
            if !visited.insert(jump_id.clone()) {
                anyhow::bail!(t!("the jump host chain contains a cycle"));
            }
            let jump = store.host(&jump_id)?.ok_or_else(|| {
                anyhow::anyhow!(t!("the jump host no longer exists; edit this host"))
            })?;
            chain.push(jump.clone());
            current = jump;
        }
        Ok(chain)
    }

    fn create_route_trace(
        &self,
        tab_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> anyhow::Result<Entity<RouteTraceView>> {
        let tab = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .ok_or_else(|| anyhow::anyhow!(t!("Connect a terminal to use this tool.")))?;
        let chain = self.jump_chain(&tab.host)?;
        let target = chain.last().unwrap_or(&tab.host);
        Ok(cx.new(|cx| {
            RouteTraceView::new(
                target.address.clone(),
                chain.last().map(|host| host.name.clone()),
                self.runtime.clone(),
                window,
                cx,
            )
        }))
    }

    pub(crate) fn prepare_connection(
        store: &Store,
        secrets: &dyn SecretStore,
        host: &Host,
    ) -> anyhow::Result<(Auth, Vec<wqshell_ssh::JumpHop>)> {
        // A disconnected tab may still hold the host from before its key was linked.
        let refreshed = if matches!(
            host.auth,
            AuthMethod::PendingSharedKey { .. } | AuthMethod::PendingSyncedKey { .. }
        ) {
            store.host(&host.id)?.filter(|saved| {
                saved.address == host.address
                    && saved.port == host.port
                    && saved.username == host.username
                    && saved.jump_host_id == host.jump_host_id
            })
        } else {
            None
        };
        let auth = Self::resolve_auth(store, secrets, refreshed.as_ref().unwrap_or(host))?;
        let chain = Self::read_jump_chain(store, host).with_context(|| {
            ConnectionFailure::new(ConnectionStage::Configuration, &host.address, host.port)
        })?;
        // JumpHop order is client-outward: the farthest jump connects first.
        let jumps = chain
            .iter()
            .rev()
            .map(|jump| {
                Ok(wqshell_ssh::JumpHop {
                    host: jump.address.clone(),
                    port: jump.port,
                    username: jump.username.clone(),
                    auth: Self::resolve_auth(store, secrets, jump)?,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        Ok((auth, jumps))
    }

    fn finish_connect(
        &mut self,
        tab_id: usize,
        result: anyhow::Result<ConnectOutcome>,
        cx: &mut Context<Self>,
    ) {
        let activate = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .is_some_and(|active| active.id == tab_id);
        let terminal_font = (
            self.terminal_font.clone(),
            self.terminal_font_size,
            self.terminal_line_height,
        );
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        let tab_host = tab.host.clone();
        crate::logging::debug(
            "workspace",
            format!(
                "applying connection result tab={tab_id} success={}",
                result.is_ok()
            ),
        );
        if result.is_ok() {
            if self.store.record_recent_host(&tab_host.id).is_ok() {
                self.recent_hosts = self.store.recent_host_ids().unwrap_or_default();
            }
        }
        match result {
            Ok(ConnectOutcome::Shell(session)) => {
                let retained_view = match &tab.state {
                    TabState::Open(view) => Some(view.clone()),
                    _ => None,
                };
                let terminal = if let Some(view) = &retained_view {
                    let terminal = view.read(cx).terminal.clone();
                    terminal.update(cx, |terminal, _| terminal.prepare_reconnected_output());
                    view.update(cx, |view, _| view.reset_session_input());
                    terminal
                } else {
                    cx.new(|_| {
                        let mut terminal = Terminal::new(80, 24);
                        terminal.set_palette(self.terminal_scheme.palette());
                        terminal
                    })
                };
                Terminal::attach(&terminal, session, cx);
                let host = tab.host.clone();
                let terminal_tab_id = tab.id;
                let state = self.tool_states.entry(terminal_tab_id).or_default();
                if matches!(state.active, ToolKind::Services | ToolKind::Schedules) {
                    state.active = ToolKind::Files;
                }
                let previous_tunnels = state.reconnect_tunnels.take();
                *state = ToolState {
                    terminal: Some(terminal.clone()),
                    active: state.active,
                    tools_hidden: state.tools_hidden,
                    session_split: state.session_split.take(),
                    transfers: state.transfers.take(),
                    transfer_watch: state.transfer_watch.take(),
                    favorites_only: state.favorites_only,
                    history_filter: state.history_filter.take(),
                    history_subscription: state.history_subscription.take(),
                    route_trace: state.route_trace.take(),
                    container_files: state.container_files.take().map(|view| {
                        view.update(cx, |view, _| view.replace_terminal(terminal.clone()));
                        view
                    }),
                    docker: state.docker.take().map(|view| {
                        view.update(cx, |view, _| view.replace_terminal(terminal.clone()));
                        view
                    }),
                    docker_access: state.docker_access.take().map(|access| {
                        access.update(cx, |access, cx| {
                            access.replace_terminal(terminal.clone(), cx)
                        });
                        access
                    }),
                    process_filter: state.process_filter.take(),
                    process_filter_subscription: state.process_filter_subscription.take(),
                    network_filter: state.network_filter.take(),
                    network_filter_subscription: state.network_filter_subscription.take(),
                    process_refresh: state.process_refresh.take(),
                    process_paused: state.process_paused,
                    process_column_widths: std::mem::take(&mut state.process_column_widths),
                    process_sort: std::mem::take(&mut state.process_sort),
                    resume_file_transfer: state.resume_file_transfer,
                    reconnect_files_path: state.reconnect_files_path.take(),
                    ..ToolState::default()
                };
                services::probe(terminal_tab_id, &terminal, cx);
                let is_reconnect = retained_view.is_some();
                let view = retained_view.unwrap_or_else(|| {
                    let workspace = cx.entity().downgrade();
                    cx.new(|cx| {
                        let mut view = TerminalView::new(host.clone(), terminal, cx);
                        view.set_reconnect(Rc::new(move |action, cx| {
                            let _ = workspace.update(cx, |workspace, cx| {
                                workspace.handle_reconnect(terminal_tab_id, action, cx);
                            });
                        }));
                        view
                    })
                });
                view.update(cx, |view, cx| {
                    view.integrate_on_open = self.shell_integration && tab.tmux.is_none();
                    view.set_terminal_font(
                        terminal_font.0.clone(),
                        terminal_font.1,
                        terminal_font.2,
                        cx,
                    );
                    view.set_terminal_cjk_font(self.terminal_cjk_font.as_deref(), cx);
                    view.set_terminal_visuals(
                        self.terminal_visuals.clone(),
                        self.terminal_background_image.clone(),
                        cx,
                    );
                    view.set_terminal_interaction(
                        self.cursor_style,
                        self.cursor_blinking,
                        self.preview_paste,
                        self.terminal_highlights.clone(),
                        cx,
                    );
                });
                state.command_updates = Some(Self::watch_commands(&view, terminal_tab_id, cx));
                tab.state = TabState::Open(view);
                let active = state.active;
                if matches!(
                    active,
                    ToolKind::Network | ToolKind::Command | ToolKind::Processes
                ) && !(active == ToolKind::Processes && state.process_paused)
                {
                    if active == ToolKind::Network {
                        self.refresh_published(terminal_tab_id, true, cx);
                    }
                    self.refresh_remote_tool(terminal_tab_id, active, cx);
                }
                if activate && !is_reconnect {
                    self.pending_focus = Some(terminal_tab_id);
                }
                self.ensure_files_tab(terminal_tab_id, cx);
                let enabled_rules = self
                    .store
                    .forward_rules(&host.id)
                    .unwrap_or_default()
                    .into_iter()
                    .filter(|rule| {
                        previous_tunnels
                            .as_ref()
                            .map_or(rule.enabled, |running| running.contains(&rule.id))
                    })
                    .collect::<Vec<_>>();
                for rule in enabled_rules {
                    self.start_tunnel(tab_id, &host, rule.id.clone(), cx);
                }
            }
            Ok(ConnectOutcome::Files(sftp)) => {
                let host = tab_host.clone();
                let runtime = self.runtime.clone();
                let TabKind::Sftp { terminal_id } = tab.kind else {
                    return;
                };
                let state = self.tool_states.entry(terminal_id).or_default();
                let transfers = state
                    .transfers
                    .get_or_insert_with(|| cx.new(|_| TransferLog::default()))
                    .clone();
                if state.transfer_watch.is_none()
                    && let Some(log) = &state.transfers
                {
                    state.transfer_watch = Some(cx.observe(log, |_, _, cx| cx.notify()));
                }
                let previous_path = state.reconnect_files_path.take();
                let reveal = state.pending_reveal.take();
                let resume = std::mem::take(&mut state.resume_file_transfer);
                let view = cx.new(|cx| {
                    SftpView::new(
                        host.clone(),
                        self.store.clone(),
                        sftp,
                        runtime,
                        transfers,
                        previous_path,
                        cx,
                    )
                });
                view.update(cx, |view, cx| {
                    view.set_file_preferences(
                        self.download_directory.clone(),
                        self.ask_download_destination,
                        self.transfer_mode,
                        self.file_icon_theme,
                        cx,
                    );
                });
                if let Some((path, action)) = reveal {
                    view.update(cx, |view, cx| view.reveal_path(path, action, cx));
                }
                Self::bind_files_workspace(&view, terminal_id, cx.entity().downgrade(), cx);
                tab.state = TabState::Sftp(view.clone());
                if resume {
                    view.update(cx, SftpView::resume_pending_file);
                }
            }
            Err(err) => {
                crate::logging::error(
                    "workspace",
                    format!(
                        "connection failed tab={tab_id} target={}@{}:{} error={err:#}",
                        tab_host.username, tab_host.address, tab_host.port
                    ),
                );
                if let TabKind::Sftp { terminal_id } = tab.kind
                    && let Some(state) = self.tool_states.get_mut(&terminal_id)
                    && std::mem::take(&mut state.resume_file_transfer)
                    && let Some(log) = &state.transfers
                {
                    log.update(cx, TransferLog::reconnect_failed);
                }
                tab.connection_failed(err, cx);
            }
        }
        self.sync_monitor(cx);
        cx.notify();
    }

    fn bind_files_workspace(
        view: &Entity<SftpView>,
        terminal_id: usize,
        workspace: WeakEntity<Self>,
        cx: &mut App,
    ) {
        view.update(cx, |view, _| {
            let locate = workspace.clone();
            view.locate_upload = Some(Rc::new(move |path, w, cx| {
                let _ = locate.update(cx, |ws, cx| ws.reveal_host_path(terminal_id, path, w, cx));
            }));
            let reconnect_workspace = workspace.clone();
            view.set_reconnect_files(Rc::new(move |cx| {
                let _ = reconnect_workspace.update(cx, |this, cx| {
                    let Some(index) = this.files_tab_index(terminal_id) else {
                        return;
                    };
                    let TabState::Sftp(view) = &this.tabs[index].state else {
                        return;
                    };
                    let state = this.tool_states.entry(terminal_id).or_default();
                    state.reconnect_files_path =
                        view.read(cx).current_directory().map(str::to_owned);
                    state.resume_file_transfer = true;
                    this.close_tab(index, cx);
                    this.ensure_files_tab(terminal_id, cx);
                });
            }));
            let source = workspace.clone();
            let logs = workspace.clone();
            view.log_terminal = Some(Rc::new(move |cx| {
                logs.upgrade()?
                    .read(cx)
                    .tool_states
                    .get(&terminal_id)?
                    .terminal
                    .clone()
            }));
            view.directory_query = Some(Rc::new(move |cx| {
                let owner = source.upgrade()?;
                let state = owner.read(cx);
                let tab = state.tabs.get(state.active_tab?)?;
                if tab.id != terminal_id {
                    return None;
                }
                let TabState::Open(terminal) = &tab.state else {
                    return None;
                };
                terminal.read(cx).directory_query(cx)
            }));
            let terminal_workspace = workspace.clone();
            let transfer_owner = workspace.clone();
            view.show_transfers = Some(Arc::new(move |w, cx| {
                let _ = transfer_owner.update(cx, |ws, cx| {
                    ws.activate_tool(terminal_id, ToolKind::Transfers, w, cx)
                });
            }));
            view.set_open_folder_in_terminal_callback(Arc::new(move |path, window, cx| {
                let _ = terminal_workspace.update(cx, |workspace, cx| {
                    let command = terminal_directory_command(path);
                    workspace.use_history_command(terminal_id, &command, true, window, cx);
                });
            }));
            view.set_change_download_directory(Arc::new(move |path, window, cx| {
                let _ = workspace.update(cx, |workspace, cx| {
                    let mut settings = workspace.current_settings(cx);
                    settings.download_directory = path;
                    workspace.apply_extended_settings(settings, window, cx);
                });
            }));
        });
    }

    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let tab_id = tab.id;
        let closing_terminal = tab.kind == TabKind::Terminal;
        self.remember_closed(index, cx);
        let active_id = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.id);
        let active_removed = active_id == Some(tab_id);
        let removed_ids: Vec<usize> = self
            .tabs
            .iter()
            .filter(|candidate| {
                candidate.id == tab_id
                    || (closing_terminal
                        && candidate.kind
                            == TabKind::Sftp {
                                terminal_id: tab_id,
                            })
            })
            .map(|candidate| candidate.id)
            .collect();
        for tab in &self.tabs {
            if !removed_ids.contains(&tab.id) {
                continue;
            }
            if let Some(task) = &tab.connection_task {
                task.abort();
            }
            match &tab.state {
                TabState::Open(view) => {
                    let terminal = view.read(cx).terminal.clone();
                    terminal.update(cx, |terminal, _| terminal.close());
                }
                TabState::Sftp(view) => {
                    let view = view.clone();
                    view.update(cx, |view, cx| view.close(cx));
                }
                _ => {}
            }
        }
        let partner = self.split_partner(tab_id);
        self.terminal_splits
            .retain(|split| !split.tabs.contains(&tab_id));
        self.tabs.retain(|tab| !removed_ids.contains(&tab.id));
        self.active_tab = match active_id {
            Some(id) if !removed_ids.contains(&id) => self
                .tabs
                .iter()
                .position(|tab| tab.id == id && tab.kind == TabKind::Terminal),
            _ => partner
                .and_then(|id| self.terminal_index_by_id(id))
                .or_else(|| {
                    (index..self.tabs.len())
                        .find(|index| self.tabs[*index].kind == TabKind::Terminal)
                        .or_else(|| {
                            (0..index.min(self.tabs.len()))
                                .rev()
                                .find(|index| self.tabs[*index].kind == TabKind::Terminal)
                        })
                }),
        };
        if closing_terminal {
            self.tool_states.remove(&tab_id);
        }
        if !self.tabs.iter().any(|t| t.kind == TabKind::Terminal) {
            self.reset_home(cx);
        } else if active_id.is_none() && self.home_tab_open {
            self.active_tab = None;
        }
        if self.active_tab.is_none() {
            self.terminal_fullscreen = false;
            self.pending_focus = None;
        } else if active_removed {
            self.pending_focus = self
                .active_tab
                .and_then(|index| self.tabs.get(index))
                .map(|tab| tab.id);
        }
        self.sync_monitor(cx);
        cx.notify();
    }

    fn terminal_index_by_id(&self, tab_id: usize) -> Option<usize> {
        self.tabs
            .iter()
            .position(|tab| tab.id == tab_id && tab.kind == TabKind::Terminal)
    }

    fn handle_reconnect(&mut self, tab_id: usize, action: ReconnectAction, cx: &mut Context<Self>) {
        let Some(index) = self.terminal_index_by_id(tab_id) else {
            return;
        };
        let tab = &mut self.tabs[index];
        let TabState::Open(view) = &tab.state else {
            return;
        };
        let terminal = view.read(cx).terminal.clone();
        let generation = terminal.read(cx).session_generation();
        match action {
            ReconnectAction::Cancel(id) => {
                if generation == id
                    && terminal.read(cx).status == TerminalStatus::Reconnecting
                    && let Some(task) = tab.connection_task.take()
                {
                    task.abort();
                    terminal.update(cx, |terminal, cx| {
                        terminal.close();
                        cx.notify();
                    });
                    cx.notify();
                }
            }
            ReconnectAction::Automatic(id) | ReconnectAction::Manual(id) => {
                if generation == id
                    && matches!(
                        terminal.read(cx).status,
                        TerminalStatus::Disconnected { .. }
                    )
                {
                    self.reconnect_terminal_inner(
                        tab_id,
                        matches!(action, ReconnectAction::Automatic(_)),
                        cx,
                    );
                }
            }
        }
    }

    fn reconnect_terminal(&mut self, tab_id: usize, cx: &mut Context<Self>) {
        self.reconnect_terminal_inner(tab_id, false, cx);
    }

    fn reconnect_terminal_inner(&mut self, tab_id: usize, automatic: bool, cx: &mut Context<Self>) {
        let Some(index) = self.terminal_index_by_id(tab_id) else {
            return;
        };
        match &self.tabs[index].state {
            TabState::Connecting => return,
            TabState::Open(view)
                if view.read(cx).terminal.read(cx).status == TerminalStatus::Reconnecting =>
            {
                return;
            }
            _ => {}
        }
        let files_tab = self.files_tab_index(tab_id);
        let state = self.tool_states.entry(tab_id).or_default();
        state.reconnect_tunnels.get_or_insert_with(|| {
            state
                .tunnels
                .iter()
                .filter(|(_, tunnel)| {
                    matches!(
                        tunnel,
                        TunnelState::Listening { .. } | TunnelState::Starting
                    )
                })
                .map(|(id, _)| id.clone())
                .collect()
        });
        if let Some(files) = files_tab {
            if let TabState::Sftp(view) = &self.tabs[files].state {
                state.reconnect_files_path = view.read(cx).current_directory().map(str::to_owned);
            }
            self.close_tab(files, cx);
        }
        self.start_connect_with_trust(tab_id, None, automatic, cx);
        if !automatic && let Some(index) = self.terminal_index_by_id(tab_id) {
            self.activate_tab(index, cx);
        }
    }

    fn diagnose_connection(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let TabState::Failed(reason) = &tab.state else {
            return;
        };
        let reason = reason.clone();
        let host = tab.host.clone();
        let jumps = match self.jump_chain(&host) {
            Ok(jumps) => jumps,
            Err(error) => {
                window.push_notification(format!("{error:#}"), cx);
                return;
            }
        };
        let target = jumps.last().unwrap_or(&host).clone();
        self.show_tcp_probe(&target, Some(reason), !jumps.is_empty(), window, cx);
    }

    fn show_tcp_probe(
        &self,
        target: &Host,
        previous_error: Option<RecordedFailure>,
        through_jump: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let address = target.address.clone();
        let port = target.port;
        let endpoint = endpoint_label(&address, port);
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let _ = tx.send(wqshell_ssh::probe_tcp(&address, port).await);
        });
        window.push_notification(t!("Testing TCP connection…"), cx);
        window.spawn(cx, async move |cx| {
            let Ok(result) = rx.await else { return; };
            let _ = cx.update(|window, cx| window.open_alert_dialog(cx, move |dialog, _, _| {
                let dialog = crate::overlay::alert(dialog);
                let title = if previous_error.is_some() {
                    t!("SSH connection diagnostics")
                } else {
                    t!("Test TCP port")
                };
                let summary = crate::i18n::tcp_probe_summary(&result);
                let scope = if through_jump {
                    t!("Only the first jump host was tested from this computer: {endpoint}", endpoint = &endpoint)
                } else {
                    t!("Tested from this computer: {endpoint}", endpoint = &endpoint)
                };
                let description = match &previous_error {
                    Some(error) => {
                        let previous = t!("Last SSH error: {error}", error = &error.reason);
                        if let Some(phase) = error.phase_message() {
                            format!("{scope}\n{summary}\n\n{phase}\n{previous}")
                        } else {
                            format!("{scope}\n{summary}\n\n{previous}")
                        }
                    }
                    None => format!("{scope}\n{summary}"),
                };
                dialog.title(title)
                    .description(description)
                    .button_props(DialogButtonProps::default().ok_text(t!("Close")))
            }));
        }).detach();
    }

    fn interrupted(&self, ids: &[usize], cx: &App) -> Option<String> {
        let mut names = Vec::new();
        let (mut active, mut waiting) = (0, 0);
        for tab in &self.tabs {
            if !ids.contains(&tab.id) {
                continue;
            }
            let Some(log) = self
                .tool_states
                .get(&tab.id)
                .and_then(|s| s.transfers.as_ref())
            else {
                continue;
            };
            let (a, w) = log.read(cx).interrupt_counts();
            if a + w > 0 {
                names.push(tab.label());
                active += a;
                waiting += w;
            }
        }
        if names.is_empty() {
            return None;
        }
        let mut hosts = names[..names.len().min(3)].join(", ");
        if names.len() > 3 {
            hosts.push_str(" …")
        }
        Some(if rust_i18n::locale().starts_with("zh") {
            format!("{hosts} 正在传输 {active} 项，等待 {waiting} 项。继续将中断传输并停止队列。")
        } else {
            format!(
                "{hosts} — {active} active, {waiting} queued. Continuing will interrupt transfers and stop the queue."
            )
        })
    }

    fn allow_close_window(&self, w: &mut Window, cx: &mut Context<Self>) -> bool {
        let ids = self.tool_states.keys().copied().collect::<Vec<_>>();
        let Some(msg) = self.interrupted(&ids, cx) else {
            return true;
        };
        Self::warn_close(msg, w, cx, |w, _| w.remove_window());
        false
    }

    fn warn_close(
        msg: String,
        w: &mut Window,
        cx: &mut App,
        ok: impl Fn(&mut Window, &mut App) + 'static + Clone,
    ) {
        use crate::monitor::detail::tr;
        w.open_alert_dialog(cx, move |alert, _, _| {
            let ok = ok.clone();
            crate::overlay::alert(alert)
                .title(tr("停止传输并关闭？", "Stop transfers and close?"))
                .description(msg.clone())
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .cancel_text(tr("返回", "Back"))
                        .ok_text(tr("停止传输并关闭", "Stop transfers and close"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, w, cx| {
                            ok(w, cx);
                            true
                        }),
                )
        });
    }

    fn request_close(&mut self, index: usize, w: &mut Window, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let id = tab.id;
        let Some(msg) = self.interrupted(&[id], cx) else {
            return self.close_tab(index, cx);
        };
        let owner = cx.entity().downgrade();
        Self::warn_close(msg, w, cx, move |_, cx| {
            let _ = owner.update(cx, |this, cx| {
                if let Some(i) = this.terminal_index_by_id(id) {
                    this.close_tab(i, cx);
                }
            });
        });
    }

    fn confirm_terminal_reconnect(
        &mut self,
        tab_id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.terminal_index_by_id(tab_id) else {
            return;
        };
        let tab = &self.tabs[index];
        if !matches!(&tab.state, TabState::Open(view) if view.read(cx).terminal.read(cx).is_connected())
        {
            self.reconnect_terminal(tab_id, cx);
            return;
        }
        let name = tab.label();
        let warning = self.interrupted(&[tab_id], cx);
        let workspace = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let workspace = workspace.clone();
            alert
                .title(t!("Reconnect to {name}?", name = name))
                .description(warning.clone().unwrap_or_else(|| {
                    t!("Reconnecting will end the current SSH session.").into_owned()
                }))
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .ok_text(if warning.is_some() {
                            crate::monitor::detail::tr(
                                "停止传输并重连",
                                "Stop transfers and reconnect",
                            )
                            .to_owned()
                        } else {
                            t!("Reconnect").into_owned()
                        })
                        .on_ok(move |_, _, cx| {
                            let _ = workspace
                                .update(cx, |this, cx| this.reconnect_terminal(tab_id, cx));
                            true
                        }),
                )
        });
    }

    fn confirm_close_terminal_tabs(
        &self,
        tab_id: usize,
        following_only: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(index) = self.terminal_index_by_id(tab_id) else {
            return;
        };
        let to_close: Vec<_> = self
            .tabs
            .iter()
            .enumerate()
            .filter(|(position, tab)| {
                tab.kind == TabKind::Terminal
                    && *position != index
                    && (!following_only || *position > index)
            })
            .map(|(_, tab)| tab.id)
            .collect();
        let warning = self.interrupted(&to_close, cx);
        if to_close.is_empty() {
            return;
        }
        let workspace = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let workspace = workspace.clone();
            let count = to_close.len();
            let to_close = to_close.clone();
            alert
                .title(t!("Close session tabs?"))
                .description(format!(
                    "{} {}",
                    t!(
                        "Sessions to close: {count}. Running commands may be interrupted.",
                        count = count
                    ),
                    warning.as_deref().unwrap_or_default()
                ))
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .ok_text(if warning.is_some() {
                            crate::monitor::detail::tr("停止传输并关闭", "Stop transfers and close")
                                .to_owned()
                        } else {
                            t!("Close").into_owned()
                        })
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            let _ = workspace.update(cx, |this, cx| {
                                let Some(index) = this.terminal_index_by_id(tab_id) else {
                                    return;
                                };
                                this.activate_tab(index, cx);
                                for &id in &to_close {
                                    if let Some(index) = this.terminal_index_by_id(id) {
                                        this.close_tab(index, cx);
                                    }
                                }
                            });
                            true
                        }),
                )
        });
    }

    fn can_move_session(&self, id: usize, cx: &App) -> bool {
        let Some(index) = self.terminal_index_by_id(id) else {
            return false;
        };
        !matches!(self.tabs[index].state, TabState::Connecting)
            && !matches!(&self.tabs[index].state, TabState::Open(view)
                if view.read(cx).terminal.read(cx).status == TerminalStatus::Reconnecting)
            && !self
                .files_tab_index(id)
                .is_some_and(|index| matches!(self.tabs[index].state, TabState::Connecting))
            && !self
                .tool_states
                .get(&id)
                .is_some_and(|state| state.tunnels.values().any(TunnelState::busy))
    }

    fn take_session(&mut self, id: usize, cx: &mut Context<Self>) -> Option<MovedSession> {
        if !self.can_move_session(id, cx) {
            return None;
        }
        self.dragged_tab.set(None);
        let old_active = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.id);
        let files = self
            .files_tab_index(id)
            .map(|index| self.tabs.remove(index));
        let index = self.terminal_index_by_id(id)?;
        let partner = self.split_partner(id);
        self.terminal_splits
            .retain(|split| !split.tabs.contains(&id));
        let terminal = self.tabs.remove(index);
        let mut tools = self.tool_states.remove(&id).unwrap_or_default();
        tools
            .session_runtime
            .get_or_insert_with(|| self.runtime.clone());
        let next = old_active
            .and_then(|id| self.terminal_index_by_id(id))
            .or_else(|| partner.and_then(|id| self.terminal_index_by_id(id)))
            .or_else(|| {
                (index..self.tabs.len())
                    .chain((0..index).rev())
                    .find(|&index| self.tabs[index].kind == TabKind::Terminal)
            });
        if let Some(next) = next {
            self.activate_tab(next, cx);
        } else {
            self.reset_home(cx);
            self.active_tab = None;
            self.pending_focus = None;
            self.terminal_fullscreen = false;
            self.sync_monitor(cx);
            cx.notify();
        }
        Some(MovedSession {
            terminal,
            files,
            tools,
        })
    }

    fn receive_session(
        &mut self,
        mut session: MovedSession,
        before: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        session.terminal.id = id;
        let destination = cx.entity().downgrade();
        if let TabState::Open(view) = &session.terminal.state {
            let destination = destination.clone();
            session.tools.command_updates = Some(Self::watch_commands(view, id, cx));
            view.update(cx, |view, _| {
                view.set_reconnect(Rc::new(move |action, cx| {
                    let _ = destination.update(cx, |workspace, cx| {
                        workspace.handle_reconnect(id, action, cx);
                    });
                }));
            });
        }
        let index = before
            .and_then(|id| self.terminal_index_by_id(id))
            .unwrap_or(self.tabs.len());
        session.terminal.number = self.next_number(&session.terminal.host);
        self.tabs.insert(index, session.terminal);
        if let Some(mut files) = session.files {
            files.id = self.next_tab_id;
            self.next_tab_id += 1;
            files.kind = TabKind::Sftp { terminal_id: id };
            if let TabState::Sftp(view) = &files.state {
                Self::bind_files_workspace(view, id, destination, cx);
            }
            self.tabs.push(files);
        }

        let tools = &mut session.tools;
        tools.process_refresh = None;
        for output in [&mut tools.processes, &mut tools.network, &mut tools.command] {
            if output.loading {
                output.loading = false;
                output.started = false;
            }
        }
        for (input, subscription) in [
            (
                &tools.process_filter,
                &mut tools.process_filter_subscription,
            ),
            (
                &tools.network_filter,
                &mut tools.network_filter_subscription,
            ),
            (&tools.history_filter, &mut tools.history_subscription),
        ] {
            *subscription = input.as_ref().map(|input| {
                cx.subscribe_in(input, window, |_, _, _: &InputEvent, _, cx| cx.notify())
            });
        }
        let active = tools.active;
        self.tool_states.insert(id, session.tools);
        self.activate_tab(index, cx);
        if matches!(
            active,
            ToolKind::Processes | ToolKind::Network | ToolKind::Command
        ) {
            self.activate_tool(id, active, window, cx);
        }
    }

    fn drop_session(
        &mut self,
        drag: &SessionTabDrag,
        before: Option<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(source) = drag.source.upgrade() else {
            return;
        };
        if source.entity_id() == cx.entity().entity_id() {
            self.dragged_tab.set(None);
            let Some(from) = self.terminal_index_by_id(drag.id) else {
                return;
            };
            if before == Some(drag.id) {
                return;
            }
            if let Some(target) = before
                && let Some(split) = self
                    .terminal_splits
                    .iter_mut()
                    .find(|split| split.tabs.contains(&drag.id) && split.tabs.contains(&target))
            {
                split.tabs.swap(0, 1);
                cx.notify();
                return;
            }
            let tab = self.tabs.remove(from);
            let to = before
                .and_then(|id| self.terminal_index_by_id(id))
                .unwrap_or(self.tabs.len());
            self.tabs.insert(to, tab);
            self.activate_tab(to, cx);
        } else if let Some(session) =
            source.update(cx, |source, cx| source.take_session(drag.id, cx))
        {
            self.receive_session(session, before, window, cx);
        }
    }

    fn finish_tab_drag_outside(
        &mut self,
        event: &MouseUpEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let viewport = Bounds::new(point(px(0.), px(0.)), window.viewport_size());
        if viewport.contains(&event.position) || !cx.has_active_drag() {
            return;
        }
        let Some(id) = self.dragged_tab.take() else {
            return;
        };
        if !self.can_move_session(id, cx) {
            return;
        }
        let Some(display) = window.display(cx) else {
            return;
        };
        let position = window.bounds().origin + event.position;
        // Some platform backends express window origins relative to their
        // display, so only compare windows in the same coordinate space.
        if !display.bounds().contains(&position) {
            return;
        }
        let display_id = display.id();
        let source_window = window.window_handle();
        let source = cx.entity().downgrade();
        let drag = SessionTabDrag {
            source: source.clone(),
            id,
            label: String::new(),
        };
        cx.stop_active_drag(window);
        cx.stop_propagation();
        window.defer(cx, move |window, cx| {
            for handle in cx.windows() {
                if handle == source_window {
                    continue;
                }
                let hit = cx
                    .update_window(handle, |root, target_window, cx| {
                        if target_window
                            .display(cx)
                            .is_none_or(|display| display.id() != display_id)
                        {
                            return false;
                        }
                        let bounds = target_window.bounds();
                        if !bounds.contains(&position) {
                            return false;
                        }
                        if let Ok(root) = root.downcast::<Root>()
                            && let Ok(target) = root.read(cx).view().clone().downcast::<Self>()
                        {
                            let insertion = target
                                .read(cx)
                                .tab_drop_layout
                                .borrow()
                                .insertion_at(position - bounds.origin);
                            if let Some(before) = insertion {
                                target.update(cx, |target, cx| {
                                    target.drop_session(&drag, before, target_window, cx)
                                });
                                target_window.activate_window();
                            }
                        }
                        // Dropping on a window outside its tab bar cancels the move.
                        true
                    })
                    .unwrap_or(false);
                if hit {
                    return;
                }
            }
            let _ = source.update(cx, |source, cx| {
                source.move_session_to_new_window(id, window, cx)
            });
        });
    }

    fn move_session_to_new_window(
        &mut self,
        id: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_move_session(id, cx) {
            return;
        }
        let source = cx.entity().downgrade();
        let store = self.store.clone();
        let secrets = self.secrets.clone();
        let settings = self.current_settings(cx);
        let result = cx.open_window_sync(
            WindowOptions {
                window_min_size: Some(size(px(720.), px(480.))),
                ..Self::window_options()
            },
            |window, cx| {
                let workspace = cx.new(|cx| {
                    let workspace = Self::new_with_settings(store, secrets, settings, window, cx);
                    #[cfg(target_os = "macos")]
                    let workspace = {
                        let mut workspace = workspace;
                        workspace.enable_macos_top_bar(window, cx);
                        workspace
                    };
                    workspace
                });
                let destination = workspace.downgrade();
                window.defer(cx, move |window, cx| {
                    let session = source
                        .update(cx, |source, cx| source.take_session(id, cx))
                        .ok()
                        .flatten();
                    if let Some(session) = session {
                        let _ = destination.update(cx, |destination, cx| {
                            destination.receive_session(session, None, window, cx);
                        });
                    } else {
                        window.remove_window();
                    }
                });
                cx.new(|cx| Root::new(workspace, window, cx))
            },
        );
        if let Err(error) = result {
            window.push_notification(error.to_string(), cx);
        }
    }

    fn can_toggle_split(&self, cx: &App) -> bool {
        let Some(id) = self.active_terminal_id() else {
            return false;
        };
        if let Some(other) = self.split_partner(id) {
            return !self
                .tabs
                .iter()
                .any(|t| (t.id == id || t.id == other) && matches!(t.state, TabState::Connecting));
        }
        self.active_tab.is_some_and(|i|matches!(&self.tabs[i].state,TabState::Open(view) if view.read(cx).terminal.read(cx).is_connected()))
    }

    fn toggle_terminal_split(&mut self, cx: &mut Context<Self>) {
        if !self.can_toggle_split(cx) {
            return;
        }
        let Some(index) = self.active_tab else { return };
        let tab = &self.tabs[index];
        let id = tab.id;
        if self.split_partner(id).is_some() {
            self.terminal_splits
                .retain(|split| !split.tabs.contains(&id));
            self.pending_focus = Some(id);
            cx.notify();
            return;
        }
        let TabState::Open(view) = &tab.state else {
            return;
        };
        let directory = if tab.tmux.is_none() {
            view.read(cx)
                .directory_query(cx)
                .and_then(|(_, _, cmd, term)| term.read(cx).exec(cmd))
        } else {
            None
        };
        let hidden = self.tool_states.get(&id).is_some_and(|s| s.tools_hidden);
        let right = self.push_connecting_tab(tab.host.clone(), TabKind::Terminal);
        let state = self.tool_states.entry(right).or_default();
        state.tools_hidden = hidden;
        state.split_directory = directory;
        self.split_terminal_with(right, cx);
        self.active_tab = Some(self.tabs.len() - 1);
        self.start_connect(right, cx);
        self.sync_monitor(cx);
        cx.notify();
    }

    fn split_terminal_with(&mut self, tab_id: usize, cx: &mut Context<Self>) {
        let Some(active) = self.active_terminal_id().filter(|active| *active != tab_id) else {
            return;
        };
        if self.terminal_index_by_id(tab_id).is_none() {
            return;
        }
        self.terminal_splits
            .retain(|split| !split.tabs.contains(&active) && !split.tabs.contains(&tab_id));
        self.terminal_splits.push(TerminalSplit {
            initial_ratio: 0.5,
            tabs: [active, tab_id],
            divider: cx.new(|_| ResizableState::default()),
            right_offset: Rc::new(Cell::new(None)),
        });
        cx.notify();
    }

    fn split_partner(&self, id: usize) -> Option<usize> {
        self.terminal_splits.iter().find_map(|split| {
            let [left, right] = split.tabs;
            if id == left {
                Some(right)
            } else {
                (id == right).then_some(left)
            }
        })
    }

    fn rename_session(&self, id: usize, w: &mut Window, cx: &mut Context<Self>) {
        use crate::monitor::detail::tr;
        use gpui_kit::component::dialog::{DialogAction, DialogClose, DialogFooter};
        let Some(i) = self.terminal_index_by_id(id) else {
            return;
        };
        let tab = &self.tabs[i];
        let input = cx.new(|cx| {
            InputState::new(w, cx)
                .placeholder(tab.default_label())
                .default_value(tab.alias.clone().unwrap_or_default())
        });
        let focus = input.clone();
        let ws = cx.entity().downgrade();
        w.open_dialog(cx, move |d, _, _| {
            let field = input.clone();
            let input = input.clone();
            let ws = ws.clone();
            crate::overlay::form(d)
                .title(tr("重命名标签", "Rename tab"))
                .width(px(380.))
                .content(move |body, w, cx| {
                    body.child(crate::dialog_input::form_input(&field, w, cx, |i| {
                        i.id("session-name")
                    }))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(tr(
                                "仅本次会话生效，留空恢复默认名称。",
                                "Only this session. Clear to restore the default name.",
                            )),
                    )
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            DialogAction::new()
                                .child(Button::new("ok").primary().label(t!("Save"))),
                        ),
                )
                .button_props(DialogButtonProps::default().on_ok(move |_, _, cx| {
                    let name: String = input
                        .read(cx)
                        .value()
                        .trim()
                        .chars()
                        .filter(|c| !c.is_control())
                        .take(64)
                        .collect();
                    let _ = ws.update(cx, |this, cx| {
                        if let Some(i) = this.terminal_index_by_id(id) {
                            this.tabs[i].alias = (!name.is_empty()).then_some(name);
                            this.sync_monitor(cx);
                            cx.notify();
                        }
                    });
                    true
                }))
        });
        crate::dialog_input::focus_name_on_open(&focus, None, w, cx);
    }

    fn terminal_tab_menu(
        &self,
        index: usize,
        menu: PopupMenu,
        workspace: WeakEntity<Self>,
        cx: &App,
    ) -> impl FnOnce(&mut Window, &mut Context<PopupMenu>) -> PopupMenu + use<> {
        let tab_id = self.tabs[index].id;
        let tab = &self.tabs[index];
        let has_others = self
            .tabs
            .iter()
            .any(|item| item.kind == TabKind::Terminal && item.id != tab_id);
        let has_following = self.tabs[index + 1..]
            .iter()
            .any(|item| item.kind == TabKind::Terminal);
        let locate = workspace.clone();
        let host_id = tab.host.id.clone();
        let reopen = workspace.clone();
        let can_reopen = !self.closed.is_empty();
        let transfers = workspace.clone();
        let has_transfer = self
            .tool_states
            .get(&tab_id)
            .and_then(|state| state.transfers.as_ref())
            .is_some_and(|log| !log.read(cx).tab_suffix().is_empty());
        let reconnect = workspace.clone();
        let tmux_manager = workspace.clone();
        let move_session = workspace.clone();
        let new_session = workspace.clone();
        let close = workspace.clone();
        let close_others = workspace.clone();
        let can_move = self.can_move_session(tab_id, cx);
        let destinations = cx
            .windows()
            .into_iter()
            .filter_map(|handle| handle.downcast::<Root>())
            .filter_map(|handle| {
                let target = handle
                    .read(cx)
                    .ok()?
                    .view()
                    .clone()
                    .downcast::<Self>()
                    .ok()?;
                if workspace.upgrade().as_ref() == Some(&target) {
                    return None;
                }
                let target_workspace = target.read(cx);
                let name = target_workspace
                    .active_tab
                    .and_then(|index| target_workspace.tabs.get(index))
                    .map(|tab| tab.label())
                    .unwrap_or_else(|| t!("Hosts").into_owned());
                Some((handle, target.downgrade(), name))
            })
            .collect::<Vec<_>>();
        let drag = SessionTabDrag {
            source: workspace.clone(),
            id: tab_id,
            label: tab.label(),
        };
        let split_workspace = workspace.clone();
        let can_split = self
            .active_terminal_id()
            .is_some_and(|active| active != tab_id)
            && self.split_partner(tab_id) != self.active_terminal_id();
        let paired = self.split_partner(tab_id).is_some();
        let connected = matches!(&tab.state, TabState::Open(view) if view.read(cx).terminal.read(cx).is_connected());

        let reconnect_item=PopupMenuItem::new(t!("Reconnect"))
                .icon(Icon::new(IconName::RefreshCw))
                .disabled(matches!(tab.state, TabState::Connecting)
                    || matches!(&tab.state, TabState::Open(view) if view.read(cx).terminal.read(cx).status == TerminalStatus::Reconnecting))
                .on_click(move |_, window, cx| {
                    let _ = reconnect.update(cx, |this, cx| {
                        this.confirm_terminal_reconnect(tab_id, window, cx)
                    });
                });
        let new_item = PopupMenuItem::new(t!("New session to this host"))
            .icon(Icon::new(IconName::Plus))
            .on_click(move |_, _, cx| {
                let _ = new_session.update(cx, |this, cx| {
                    if let Some(index) = this.terminal_index_by_id(tab_id) {
                        this.open_terminal(this.tabs[index].host.clone(), cx);
                    }
                });
            });
        let menu = if connected || matches!(tab.state, TabState::Connecting) {
            menu.item(new_item).item(reconnect_item)
        } else {
            menu.item(reconnect_item).item(new_item)
        };
        let menu = menu
            .when(has_transfer, |m| {
                m.item(
                    PopupMenuItem::new(t!("Transfers")).on_click(move |_, window, cx| {
                        let _ = transfers.update(cx, |ws, cx| {
                            let Some(index) = ws.tabs.iter().position(|tab| tab.id == tab_id)
                            else {
                                return;
                            };
                            ws.activate_tab(index, cx);
                            ws.terminal_fullscreen = false;
                            ws.tool_states.entry(tab_id).or_default().tools_hidden = false;
                            ws.activate_tool(tab_id, ToolKind::Transfers, window, cx);
                        });
                    }),
                )
            })
            .when(can_reopen, |m| {
                m.item(PopupMenuItem::new(t!("Reopen closed terminal")).on_click(
                    move |_, w, cx| {
                        let _ = reopen.update(cx, |ws, cx| ws.reopen(w, cx));
                    },
                ))
            })
            .item(
                PopupMenuItem::new(t!("Locate in host list"))
                    .icon(Icon::new(IconName::LocateFixed))
                    .disabled(self.host_panel.read(cx).saved_host(&host_id).is_none())
                    .on_click(move |_, window, cx| {
                        let _ = locate.update(cx, |this, cx| {
                            this.terminal_fullscreen = false;
                            if this.sidebar_layout.sidebar_hidden
                                || this.sidebar_layout.hosts_hidden
                            {
                                this.sidebar_layout.sidebar_hidden = false;
                                this.sidebar_layout.hosts_hidden = false;
                                this.save_sidebar_layout(window, cx);
                            }
                            this.host_panel.update(cx, |panel, cx| {
                                panel.sidebar_layout = this.sidebar_layout;
                                panel.locate_host(&host_id, window, cx);
                            });
                            cx.notify();
                        });
                    }),
            )
            .separator();
        let menu = if paired {
            let separate_workspace = workspace.clone();
            menu.item(PopupMenuItem::new(t!("Separate split terminals")).on_click(
                move |_, _, cx| {
                    let _ = separate_workspace.update(cx, |this, cx| {
                        this.terminal_splits
                            .retain(|split| !split.tabs.contains(&tab_id));
                        cx.notify();
                    });
                },
            ))
        } else {
            menu
        };
        let menu = if can_split {
            menu.item(
                PopupMenuItem::new(t!("Split with current terminal")).on_click(move |_, _, cx| {
                    let _ =
                        split_workspace.update(cx, |this, cx| this.split_terminal_with(tab_id, cx));
                }),
            )
        } else {
            menu
        };
        let menu = menu.item(
            PopupMenuItem::new(t!("Persistent terminal"))
                .icon(Icon::new(IconName::Terminal))
                .disabled(!connected)
                .on_click(move |_, w, cx| {
                    let _ = tmux_manager.update(cx, |ws, cx| ws.open_tmux_manager(tab_id, w, cx));
                }),
        );
        let menu = menu.separator().item(
            PopupMenuItem::new(t!("Move to new window"))
                .icon(Icon::new(IconName::ExternalLink))
                .disabled(!can_move)
                .on_click(move |_, window, cx| {
                    let _ = move_session.update(cx, |this, cx| {
                        this.move_session_to_new_window(tab_id, window, cx)
                    });
                }),
        );
        let rename = workspace.clone();
        let persistent = tab.tmux.is_some();
        move |window, cx| {
            let menu = if destinations.is_empty() {
                menu
            } else {
                menu.submenu(
                    crate::monitor::detail::tr("移动到其他窗口", "Move to another window"),
                    window,
                    cx,
                    move |menu, _, _| {
                        destinations.iter().cloned().enumerate().fold(
                            menu,
                            |menu, (index, (handle, target, name))| {
                                let drag = drag.clone();
                                menu.item(
                                    PopupMenuItem::new(t!(
                                        "Move to window {number}: {name}",
                                        number = index + 1,
                                        name = name
                                    ))
                                    .disabled(!can_move)
                                    .on_click(
                                        move |_, source_window, cx| {
                                            let target = target.clone();
                                            let drag = drag.clone();
                                            source_window.defer(cx, move |_, cx| {
                                                let _ = handle.update(cx, |_, window, cx| {
                                                    let _ = target.update(cx, |target, cx| {
                                                        target
                                                            .drop_session(&drag, None, window, cx);
                                                        window.activate_window();
                                                    });
                                                });
                                            });
                                        },
                                    ),
                                )
                            },
                        )
                    },
                )
            };
            menu.item(
                PopupMenuItem::new(crate::monitor::detail::tr("重命名标签", "Rename tab"))
                    .on_click(move |_, w, cx| {
                        let _ = rename.update(cx, |this, cx| this.rename_session(tab_id, w, cx));
                    }),
            )
            .separator()
            .item(
                PopupMenuItem::new(if persistent {
                    t!("Detach and close tab")
                } else {
                    t!("Close tab")
                })
                .icon(Icon::new(IconName::X))
                .on_click(move |_, w, cx| {
                    let _ = close.update(cx, |this, cx| {
                        if let Some(index) = this.terminal_index_by_id(tab_id) {
                            this.request_close(index, w, cx);
                        }
                    });
                }),
            )
            .item(
                PopupMenuItem::new(t!("Close other tabs"))
                    .disabled(!has_others)
                    .on_click(move |_, window, cx| {
                        let _ = close_others.update(cx, |this, cx| {
                            this.confirm_close_terminal_tabs(tab_id, false, window, cx)
                        });
                    }),
            )
            .item(
                PopupMenuItem::new(t!("Close following tabs"))
                    .disabled(!has_following)
                    .on_click(move |_, window, cx| {
                        let _ = workspace.update(cx, |this, cx| {
                            this.confirm_close_terminal_tabs(tab_id, true, window, cx)
                        });
                    }),
            )
        }
    }
    fn active_terminal_id(&self) -> Option<usize> {
        self.active_tab
            .and_then(|index| self.tabs.get(index))
            .filter(|tab| tab.kind == TabKind::Terminal)
            .map(|tab| tab.id)
    }

    fn toggle_terminal_fullscreen(&mut self, cx: &mut Context<Self>) {
        if let Some(tab_id) = self.active_terminal_id() {
            self.terminal_fullscreen = !self.terminal_fullscreen;
            self.pending_focus = Some(tab_id);
            cx.notify();
        }
    }

    fn toggle_terminal_tools(&mut self, cx: &mut Context<Self>) {
        if !self.terminal_fullscreen
            && let Some(tab_id) = self.active_terminal_id()
        {
            let state = self.tool_states.entry(tab_id).or_default();
            state.tools_hidden = !state.tools_hidden;
            self.pending_focus = Some(tab_id);
            cx.notify();
        }
    }

    fn terminal_left_inset(&self) -> f32 {
        if self.sidebar_visible() {
            TERMINAL_PANEL_GAP
        } else {
            TERMINAL_OUTER_INSET
        }
    }

    fn sidebar_visible(&self) -> bool {
        !self.terminal_fullscreen && !self.sidebar_layout.sidebar_hidden
    }

    fn save_sidebar_layout(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(error) = self.store.save_sidebar_layout(self.sidebar_layout) {
            window.push_notification(error.to_string(), cx);
        }
    }

    fn sidebar_toggle(&self, cx: &mut Context<Self>) -> Button {
        let hidden = self.sidebar_layout.sidebar_hidden;
        let label = if hidden {
            t!("Show sidebar")
        } else {
            t!("Hide sidebar")
        };
        Button::new("connection-sidebar-toggle")
            .small()
            .tool()
            .icon(if hidden {
                IconName::ChevronRight
            } else {
                IconName::ChevronLeft
            })
            .tooltip(label.clone())
            .accessibility_label(label)
            .on_click(cx.listener(|this, _, window, cx| {
                this.sidebar_layout.sidebar_hidden = !this.sidebar_layout.sidebar_hidden;
                this.save_sidebar_layout(window, cx);
                cx.notify();
            }))
    }

    fn render_terminal_layout_controls(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let fullscreen = self.terminal_fullscreen;
        let tools_hidden = self
            .active_terminal_id()
            .and_then(|id| self.tool_states.get(&id))
            .is_some_and(|state| state.tools_hidden);
        let tools_label = if tools_hidden {
            t!("Show bottom panel")
        } else {
            t!("Hide bottom panel")
        };
        let fullscreen_label = if fullscreen {
            t!("Restore terminal layout")
        } else {
            t!("Terminal fullscreen")
        };
        let paired = self
            .active_terminal_id()
            .and_then(|id| self.split_partner(id))
            .is_some();
        let os = cx.platform_info().os;
        let hint = |id: &str, label: &str| {
            crate::shortcuts::SHORTCUTS
                .iter()
                .find(|s| s.id == id)
                .and_then(|s| s.keys(&self.shortcut_overrides))
                .and_then(|keys| gpui_kit::Keystroke::parse_with_os(&keys, os).ok())
                .map_or_else(
                    || label.to_string(),
                    |k| format!("{label}  {}", gpui_kit::component::kbd::Kbd::format(&k)),
                )
        };
        let split_label = if paired {
            t!("Unsplit terminal")
        } else {
            t!("Split terminal side by side")
        };
        h_flex()
            .w_full()
            .justify_end()
            .flex_none()
            .gap_0p5()
            .px_2()
            .when(!fullscreen, |toolbar| {
                toolbar
                    .when(self.show_forwarding_button, |bar| {
                        bar.child(self.forwarding_button(cx))
                    })
                    .child(self.quick_popover(cx))
                    .child(div().w(px(1.)).h(px(14.)).mx_1().bg(visual::divider(cx)))
            })
            .when(self.active_terminal_id().is_some(), |bar| {
                bar.child(
                    Button::new("terminal-split-toggle")
                        .tool()
                        .small()
                        .icon(IconName::Columns2)
                        .when(paired, |b| {
                            b.bg(visual::selected(cx)).text_color(cx.theme().primary)
                        })
                        .tooltip(hint("terminal-split", &split_label))
                        .accessibility_label(split_label)
                        .disabled(!self.can_toggle_split(cx))
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_terminal_split(cx))),
                )
            })
            .when(!fullscreen, |toolbar| {
                toolbar.child(
                    Button::new("terminal-tools-toggle")
                        .tool()
                        .small()
                        .icon(if tools_hidden {
                            IconName::PanelBottomOpen
                        } else {
                            IconName::PanelBottom
                        })
                        .tooltip(tools_label.clone())
                        .accessibility_label(tools_label)
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_terminal_tools(cx))),
                )
            })
            .child(
                Button::new("terminal-fullscreen-toggle")
                    .tool()
                    .small()
                    .icon(if fullscreen {
                        IconName::Minimize
                    } else {
                        IconName::Maximize
                    })
                    .tooltip(hint("terminal-fullscreen", &fullscreen_label))
                    .accessibility_label(fullscreen_label)
                    .on_click(cx.listener(|this, _, _, cx| this.toggle_terminal_fullscreen(cx))),
            )
    }

    fn open_terminal_path(
        &mut self,
        id: usize,
        view: Entity<TerminalView>,
        path: String,
        w: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.active_terminal_id() != Some(id) {
            return;
        }
        let Some(snapshot) = view.read(cx).directory_query(cx) else {
            return;
        };
        if path.starts_with('/') && snapshot.0.read(cx).reported_directory().is_none() {
            self.reveal_host_entry(id, path, Some((false, w.window_handle())), w, cx);
            return;
        }
        let reply = snapshot.3.read(cx).exec(snapshot.2.clone());
        cx.spawn_in(w, async move |workspace, cx| {
            let output = match reply {
                Some(rx) => rx.await.ok().and_then(Result::ok),
                None => None,
            };
            let _ = workspace.update_in(cx, |this, w, cx| {
                if this.active_terminal_id() != Some(id)
                    || view.read(cx).directory_query(cx).as_ref() != Some(&snapshot)
                {
                    return;
                }
                let Some(base) = output
                    .as_deref()
                    .and_then(|s| s.strip_suffix('\n'))
                    .filter(|s| s.starts_with('/') && !s.chars().any(char::is_control))
                else {
                    w.push_notification(
                        t!("Cannot verify the current directory on this SSH host."),
                        cx,
                    );
                    return;
                };
                let target = if path.starts_with('/') {
                    path
                } else {
                    format!("{}/{}", base.trim_end_matches('/'), path)
                };
                this.reveal_host_entry(id, target, Some((false, w.window_handle())), w, cx);
            });
        })
        .detach();
    }
    fn watch_commands(
        view: &Entity<TerminalView>,
        id: usize,
        cx: &mut Context<Self>,
    ) -> Subscription {
        let workspace = cx.entity().downgrade();
        let source = view.downgrade();
        view.update(cx, |v, _| {
            v.action_handler = Some(Rc::new(move |action, w, cx| {
                use crate::terminal::view::TerminalAction;
                let Some(view) = source.upgrade() else { return };
                let _ = workspace.update(cx, |this, cx| {
                    if !this
                        .tabs
                        .iter()
                        .any(|t| t.id == id && matches!(&t.state,TabState::Open(v) if v==&view))
                    {
                        return;
                    }
                    match action {
                        TerminalAction::Favorite(command) => {
                            let host = view.read(cx).host.id.clone();
                            this.favorite_terminal_command(command, &host, w, cx);
                        }
                        TerminalAction::Trace(ip) => {
                            network_detail::show_trace(false, ip, this.runtime.clone(), w, cx)
                        }
                        TerminalAction::Path(path) => {
                            this.open_terminal_path(id, view, path, w, cx)
                        }
                    }
                });
            }));
        });
        cx.subscribe(
            view,
            move |this, view, update: &crate::terminal::view::CommandUpdate, cx| {
                cx.notify();
                let Some(result) = update.0 else { return };
                let visible = this
                    .active_terminal_id()
                    .is_some_and(|active| active == id || this.split_partner(active) == Some(id));
                let host = view.read(cx).host.name.clone();
                let handle = this.window_handle;
                cx.defer(move |cx| {
                    let _ = handle.update(cx, |_, window, cx| {
                        if !visible || !window.is_window_active() {
                            window.push_notification(format!("{host} · {}", result.label()), cx);
                        }
                    });
                });
            },
        )
    }

    fn tab_command(tab: &Tab, cx: &App) -> Option<crate::terminal::CommandStatus> {
        let TabState::Open(view) = &tab.state else {
            return None;
        };
        view.read(cx).command_status(cx)
    }

    fn render_terminal_tab(
        &self,
        index: usize,
        width: Pixels,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let tab = &self.tabs[index];
        let tab_id = tab.id;
        let workspace = cx.entity().downgrade();
        let active = self.active_tab == Some(index);
        let label = tab.label();
        let command = Self::tab_command(tab, cx);
        let full_name = command.map_or_else(
            || label.clone(),
            |status| format!("{label} · {}", status.label()),
        );
        use crate::monitor::detail::tr;
        let mut full_name = full_name;
        let task = self
            .tool_states
            .get(&tab_id)
            .and_then(|s| s.transfers.as_ref())
            .map(|l| l.read(cx).tab_suffix())
            .unwrap_or_default();
        if !task.is_empty() {
            full_name.push_str(&format!("\n{}{task}", t!("Transfers")));
        }
        if tab.alias.is_some() {
            full_name.push_str(&format!(" · {}", tab.default_label()));
        }
        full_name.push_str(&format!("\n{}", tab.host.username));
        if self.host_panel.read(cx).show_host_address {
            full_name.push_str(&format!("@{}:{}", tab.host.address, tab.host.port));
        }
        let mut since = None;
        let status = match &tab.state {
            TabState::Connecting => tr("连接中", "Connecting"),
            TabState::Failed(_) => tr("连接失败", "Connection failed"),
            TabState::Open(view) => {
                let view = view.read(cx);
                if let Some(dir) = view.visible_directory(cx) {
                    full_name.push_str(&format!("\n{dir}"));
                }
                let term = view.terminal.read(cx);
                if term.is_connected() {
                    since = term.connected_since;
                    tr("已连接", "Connected")
                } else if term.status == TerminalStatus::Reconnecting {
                    tr("重连中", "Reconnecting")
                } else {
                    tr("已断开", "Disconnected")
                }
            }
            TabState::Sftp(_) => "SFTP",
        };
        full_name.push_str(&format!("\n{status}"));
        let dragged_tab = self.dragged_tab.clone();
        let drop_layout = self.tab_drop_layout.clone();
        let group = format!("session-tab-{}", tab.id);
        let status_color = Self::tab_status_color(tab, cx);
        let compact = !active && width < px(140.);
        let (backdrop, ink) = if active {
            let (background, foreground) = self.terminal_scheme.active_tab_colors();
            (to_hsla(background), to_hsla(foreground))
        } else {
            (cx.theme().transparent, cx.theme().muted_foreground)
        };
        visual::work_tab(active, cx)
            .when(compact, |tab| tab.px_1().gap_1())
            .rounded_tl(px(10.))
            .rounded_tr(px(10.))
            .when(active, |tab| tab.bg(backdrop).border_color(backdrop).text_color(ink))
            .id(ElementId::Name(format!("tab-{}", tab.id).into()))
            .test_support()
            .aria_label(label.clone())
            .when_some(command, |tab,status|tab.child(
                div().absolute().bottom_0().left(px(8.)).right(px(8.)).h(px(2.)).bg(status.color(cx))
            ))
            .tooltip(move |_, cx| {
                let mut text=full_name.clone();
                if let Some(start)=since{
                    let seconds=start.elapsed().as_secs();
                    text.push_str(&format!(" · {:02}:{:02}:{:02}",seconds/3600,seconds/60%60,seconds%60));
                }
                cx.new(|_| Tooltip::new(text)).into()
            })
            .group(group.as_str())
            .relative()
            .child(
                canvas(
                    move |bounds, _, _| drop_layout.borrow_mut().tabs.push((tab_id, bounds)),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .when(!active, |tab| tab.child(
                div().absolute().right_0().top(px(9.)).h(px(14.)).w(px(1.))
                    .bg(visual::divider(cx)).group_hover(group.as_str(), |line| line.opacity(0.))
            ))
            .w(width)
            .min_w_0()
            .on_drag(
                SessionTabDrag {
                    source: workspace.clone(),
                    id: tab_id,
                    label: label.clone(),
                },
                move |drag, _, _, cx| {
                    dragged_tab.set(Some(drag.id));
                    cx.new(|_| drag.clone())
                },
            )
            .drag_over::<SessionTabDrag>(|style, _, _, cx| {
                style.border_l_2().border_color(visual::icon(cx))
            })
            .on_drop(cx.listener(move |this, drag: &SessionTabDrag, window, cx| {
                cx.stop_propagation();
                this.drop_session(drag, Some(tab_id), window, cx);
            }))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.activate_tab(index, cx);
            }))
            .child(
                div()
                    .flex_none()
                    .size(px(if compact { 8. } else { 16. }))
                    .rounded_sm()
                    .bg(status_color.opacity(0.14))
                    .when(!active&&!task.is_empty(),|el|el.relative().child(div().absolute().top(px(-2.)).right(px(-2.)).size(px(6.)).rounded_full().bg(if task.contains('!'){cx.theme().danger}else{cx.theme().primary})))
                    .flex()
                    .items_center()
                    .justify_center()
                    .when_else(matches!(&tab.state, TabState::Open(view) if view.read(cx).proxy_endpoint().is_some()),
                         |el| el.child(Icon::new(IconName::Network).size(px(14.))),
                         |el| el.child(div().size(px(6.)).rounded_full().bg(status_color))),
            )
            .child(
                div()
                    .flex_grow(1.)
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis_middle()
                    .child(label),
            )
            .child(
                div()
                    .id(ElementId::Name(format!("close-tab-{}", tab.id).into()))
                    .test_support()
                    .flex_none()
                    .size(px(20.))
                    .rounded_md()
                    .cursor_pointer()
                    .flex()
                    .items_center()
                    .justify_center()
                    .text_color(if active { ink.opacity(0.78) } else { ink })
                    .when(!active, |this| this.opacity(0.))
                    .group_hover(group.as_str(), |this| this.opacity(1.))
                    .hover(|this| {
                        if active {
                            this.bg(ink.opacity(0.16)).text_color(ink)
                        } else {
                            this.bg(visual::hover(cx)).text_color(cx.theme().foreground)
                        }
                    })
                    .on_click(cx.listener(move |this, _, w, cx| {
                        this.request_close(index,w,cx);
                        cx.stop_propagation();
                    }))
                    .child(Icon::new(IconName::X).xsmall()),
            )
            .context_menu(move |menu, w, cx| {
                let Some(entity) = workspace.upgrade() else { return menu };
                let ws = entity.read(cx);
                let Some(index) = ws.terminal_index_by_id(tab_id) else { return menu };
                let finish = ws.terminal_tab_menu(index, menu, workspace.clone(), cx);
                finish(w, cx)
            })
            .into_any_element()
    }

    fn render_tab_bar(&self, window: &Window, cx: &mut Context<Self>) -> AnyElement {
        const ROW_HEIGHT: f32 = visual::WORK_TAB_HEIGHT;
        const ROW_GAP: f32 = 2.;
        let more_button_width = if self.tabs.len() >= 100 { 68. } else { 54. };
        let windows_caption = cfg!(target_os = "windows") && !window.is_fullscreen();
        let caption_width = if windows_caption {
            let controls = window.window_controls();
            WINDOWS_CAPTION_DRAG_WIDTH
                + TAB_GAP
                + WINDOWS_CAPTION_BUTTON_WIDTH
                    * (1 + u8::from(controls.minimize) + u8::from(controls.maximize)) as f32
        } else {
            0.
        };

        let show_expand = !self.terminal_fullscreen && !self.sidebar_visible();
        let leading = if show_expand { 32. } else { 0. };
        let layout_controls_width = if self.terminal_fullscreen {
            74.
        } else if self.active_terminal_id().is_some() {
            172.
        } else {
            86.
        };
        let panel_offset = if !self.sidebar_visible() {
            0.
        } else {
            self.workspace_sidebar_width.as_f32()
        };
        let width = window.viewport_size().width.as_f32() - panel_offset;
        let split = self.active_terminal_id().and_then(|active| {
            self.terminal_splits
                .iter()
                .find(|split| split.tabs.contains(&active))
        });
        let right_tab = split.and_then(|split| self.terminal_index_by_id(split.tabs[1]));
        let left_tab = split.and_then(|split| self.terminal_index_by_id(split.tabs[0]));
        let right_offset = split
            .map_or(0., |split| {
                split
                    .right_offset
                    .get()
                    .map_or(width * split.initial_ratio, |offset| offset.as_f32())
            })
            .clamp(0., (width - 48.).max(0.));
        let mut indices = self
            .tabs
            .iter()
            .enumerate()
            .filter_map(|(index, tab)| {
                (tab.kind == TabKind::Terminal && Some(index) != right_tab).then_some(index)
            })
            .collect::<Vec<_>>();
        if let Some(left) = left_tab {
            indices.retain(|index| *index != left);
            indices.insert(0, left);
        }

        let row_limit = if self.terminal_fullscreen { 1 } else { 3 };
        let home_width = if self.terminal_fullscreen {
            0.
        } else if self.home_tab_open {
            156.
        } else {
            32.
        };
        let toolbar_width = layout_controls_width + caption_width + home_width;
        let available = if right_tab.is_some() {
            right_offset - self.terminal_left_inset()
        } else {
            width - toolbar_width - self.terminal_left_inset() - TERMINAL_OUTER_INSET
        } - leading;
        let text = window.text_style();
        let text_system = window.text_system();
        let font_size = window.rem_size() * 0.875;
        let preferred_width = |index: usize| {
            let label = self.tabs[index].label();
            let run = TextRun {
                len: label.len(),
                font: text.font(),
                color: text.color,
                background_color: None,
                underline: None,
                strikethrough: None,
            };
            let width = text_system
                .shape_line(label.clone().into(), font_size, &[run], None)
                .width();
            // Padding, connection indicator and close button.
            (width.as_f32().ceil() + 40. + window.rem_size().as_f32() * 1.75).max(TAB_MIN_WIDTH)
        };
        let active = left_tab.or(self.active_tab);
        let available = available.max(1.);
        // Avoid shaping names beyond what could fit even at minimum width.
        let capacity = (((available + TAB_GAP) / (TAB_MIN_WIDTH + TAB_GAP)).floor() as usize)
            .max(1)
            * row_limit;
        let mut visible = indices
            .iter()
            .copied()
            .take(capacity)
            .map(|index| (index, preferred_width(index)))
            .collect::<Vec<_>>();
        if let Some(index) = active
            && indices[visible.len()..].contains(&index)
        {
            visible.pop();
            visible.push((index, preferred_width(index)));
        }
        let layout =
            |tabs: &[(usize, f32)], width| terminal_tab_rows(tabs, active, width, row_limit);
        let initial = (visible.len() == indices.len())
            .then(|| layout(&visible, available))
            .flatten();
        let needs_more = initial.is_none();
        let more_width = if needs_more { more_button_width } else { 0. };
        let rows = initial.unwrap_or_else(|| {
            let width = (available - if right_tab.is_none() { more_width } else { 0. }).max(1.);
            loop {
                if let Some(rows) = layout(&visible, width) {
                    break rows;
                }
                // Keep the focused tab accessible without changing the stored order.
                let last = visible
                    .iter()
                    .rposition(|(i, _)| Some(*i) != active)
                    .unwrap();
                visible.remove(last);
            }
        });
        let right_space = width - right_offset - TERMINAL_OUTER_INSET;
        let right_first_row = right_space - toolbar_width - more_width >= TAB_MIN_WIDTH;
        let right_width = (right_space
            - if right_first_row {
                toolbar_width + more_width
            } else {
                0.
            })
        .max(1.);
        let hidden = indices.len() - visible.len();
        let minimum_rows = if right_tab.is_some() && !right_first_row {
            2
        } else {
            1
        };
        let row_count = rows.len().max(minimum_rows);
        let drop_layout = self.tab_drop_layout.clone();
        h_flex()
            .id("tab-bar")
            .test_support()
            .relative()
            .child(
                canvas(
                    move |bounds, _, _| drop_layout.borrow_mut().bar = Some(bounds),
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            )
            .on_drop(cx.listener(|this, drag: &SessionTabDrag, window, cx| {
                this.drop_session(drag, None, window, cx);
            }))
            .w_full()
            .min_w_0()
            .h(px(
                TOP_BAR_HEIGHT + (row_count - 1) as f32 * (ROW_HEIGHT + ROW_GAP)
            ))
            .flex_none()
            .items_start()
            .bg(visual::canvas(cx))
            .when(show_expand, |bar| {
                bar.child(
                    h_flex()
                        .w(px(leading))
                        .h(px(TOP_BAR_HEIGHT))
                        .flex_none()
                        .items_center()
                        .justify_center()
                        .child(self.sidebar_toggle(cx)),
                )
            })
            .child(
                v_flex()
                    .id("terminal-tabs-scroll")
                    .min_w_0()
                    .flex_1()
                    .gap(px(ROW_GAP))
                    .pl(px(self.terminal_left_inset()))
                    .pr(px(TERMINAL_OUTER_INSET))
                    .relative()
                    .pt(px(TAB_TOP_INSET))
                    .when(windows_caption, |strip| {
                        strip.child(
                            div()
                                .id("windows-tab-top-inset")
                                .absolute()
                                .top_0()
                                .left_0()
                                .w_full()
                                .h(px(TAB_TOP_INSET))
                                .window_control_area(WindowControlArea::Drag),
                        )
                    })
                    .children(rows.into_iter().enumerate().map(|(row, tabs)| {
                        h_flex()
                            .id(("terminal-tab-row", row))
                            .test_support()
                            .gap(px(TAB_GAP))
                            .h(px(ROW_HEIGHT))
                            .children(
                                tabs.into_iter().map(|(index, width)| {
                                    self.render_terminal_tab(index, width, cx)
                                }),
                            )
                            .when(
                                !self.terminal_fullscreen
                                    && right_tab.is_none()
                                    && row + 1 == row_count,
                                |line| line.child(self.home_controls(cx)),
                            )
                            .when(windows_caption && row == 0 && right_tab.is_none(), |row| {
                                row.child(
                                    div()
                                        .id("windows-caption-drag")
                                        .test_support()
                                        .h_full()
                                        .min_w(px(WINDOWS_CAPTION_DRAG_WIDTH))
                                        .flex_1()
                                        .window_control_area(WindowControlArea::Drag),
                                )
                            })
                    })),
            )
            .child(
                h_flex()
                    .h(px(TOP_BAR_HEIGHT))
                    .items_center()
                    .flex_none()
                    .when(
                        !self.terminal_fullscreen && right_tab.is_some(),
                        |toolbar| toolbar.child(self.home_controls(cx)),
                    )
                    .when(needs_more, |toolbar| {
                        let shown = visible
                            .iter()
                            .map(|&(i, _)| self.tabs[i].id)
                            .chain(right_tab.map(|i| self.tabs[i].id))
                            .collect();
                        toolbar.child(self.more_tabs(shown, hidden, more_button_width, cx))
                    })
                    .child(div().w(px(layout_controls_width)).child(
                        if self.active_tab.is_none() {
                            h_flex()
                                .justify_end()
                                .px_2()
                                .gap_1()
                                .when(self.show_forwarding_button, |bar| {
                                    bar.child(self.forwarding_button(cx))
                                })
                                .child(self.quick_popover(cx))
                                .into_any_element()
                        } else {
                            self.render_terminal_layout_controls(cx).into_any_element()
                        },
                    )),
            )
            .when_some(right_tab, |bar, index| {
                bar.child(
                    div()
                        .absolute()
                        .left(px(right_offset))
                        .top(px(TAB_TOP_INSET
                            + if right_first_row {
                                0.
                            } else {
                                ROW_HEIGHT + ROW_GAP
                            }))
                        .h(px(ROW_HEIGHT))
                        .child(self.render_terminal_tab(
                            index,
                            px(preferred_width(index).min(right_width)),
                            cx,
                        )),
                )
            })
            .when(windows_caption, |bar| {
                bar.child(windows_caption_controls(window, cx))
            })
            .into_any_element()
    }

    fn render_session_terminals(
        &mut self,
        active: usize,
        bottom_inset: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_id = self.tabs[active].id;
        let host = self.tabs[active].host.clone();
        let Some(split) = self
            .terminal_splits
            .iter()
            .find(|split| split.tabs.contains(&active_id))
        else {
            return self.render_terminal_panel(Some(active), &host, bottom_inset, window, cx);
        };
        let [left, right] = split.tabs;
        let divider = split.divider.clone();
        let right_offset = split.right_offset.clone();
        let drop_layout = self.tab_drop_layout.clone();
        let workspace = cx.entity().downgrade();
        let sidebar_width = if !self.sidebar_visible() {
            px(0.)
        } else {
            self.workspace_sidebar_width
        };
        let available = window.viewport_size().width - sidebar_width;
        let left_width = available * split.initial_ratio;
        let mut panes = h_resizable(("terminal-horizontal-split", left))
            .with_state(&divider)
            .with_handle_appearance(Rc::new(|handle, _, _| {
                let line = Hsla::from(rgb(0x000000)).opacity(0.28);
                let highlight = Hsla::from(rgb(0xffffff)).opacity(0.22);
                Some(
                    div()
                        .w(px(1.))
                        .h_full()
                        .flex_none()
                        .bg(if handle.is_active() { highlight } else { line })
                        .group_hover("handle", |line| line.bg(highlight))
                        .into_any_element(),
                )
            }));
        for id in [left, right] {
            let right_offset = right_offset.clone();
            let drop_layout = drop_layout.clone();
            let workspace = workspace.clone();
            let index = self.terminal_index_by_id(id).expect("split tab is present");
            let host = self.tabs[index].host.clone();
            let panel = self.render_terminal_panel(Some(index), &host, bottom_inset, window, cx);
            panes = panes.child(
                resizable_panel()
                    .size(if id == left {
                        left_width
                    } else {
                        available - left_width
                    })
                    .size_range(px(140.)..Pixels::MAX)
                    .child(
                        v_flex()
                            .id(("split-terminal-pane", id))
                            .test_support()
                            .size_full()
                            .relative()
                            .when(id == right, |pane| {
                                pane.child(
                                    canvas(
                                        move |bounds, window, cx| {
                                            let Some(bar) = drop_layout.borrow().bar else {
                                                return;
                                            };
                                            // Use the rendered pane edge, including any divider gap.
                                            let offset = bounds.left() - bar.left();
                                            if right_offset.replace(Some(offset)) != Some(offset) {
                                                window.defer(cx, move |_, cx| {
                                                    let _ =
                                                        workspace.update(cx, |_, cx| cx.notify());
                                                });
                                            }
                                        },
                                        |_, _, _, _| {},
                                    )
                                    .absolute()
                                    .size_full(),
                                )
                            })
                            .overflow_hidden()
                            .capture_any_mouse_down(cx.listener(
                                move |this, event: &MouseDownEvent, window, cx| {
                                    if event.button == MouseButton::Left
                                        && this.active_terminal_id() != Some(id)
                                        && let Some(index) = this.terminal_index_by_id(id)
                                    {
                                        this.activate_tab(index, cx);
                                        if let TabState::Open(view) = &this.tabs[index].state {
                                            view.read(cx).focus_handle().clone().focus(window, cx);
                                            this.pending_focus = None;
                                        } else {
                                            window.blur(cx);
                                        }
                                    }
                                },
                            ))
                            .child(panel),
                    ),
            );
        }
        panes.into_any_element()
    }

    fn render_tab_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(active) = self.active_tab else {
            return div().into_any_element();
        };
        let Some(tab) = self.tabs.get(active) else {
            return div().into_any_element();
        };
        let host = tab.host.clone();
        let tab_id = tab.id;
        let tools_hidden = self.terminal_fullscreen
            || self
                .tool_states
                .get(&tab_id)
                .is_some_and(|state| state.tools_hidden);
        let bottom_inset = if tools_hidden {
            TERMINAL_OUTER_INSET
        } else {
            TERMINAL_PANEL_GAP
        };
        let terminal = self.render_session_terminals(active, bottom_inset, window, cx);
        let state = self.tool_states.entry(tab_id).or_default();
        let content = if tools_hidden {
            terminal
        } else {
            let active_tool = state.active;
            if active_tool == ToolKind::Network && state.network_table.is_none() {
                state.network_table = Some(network_table::create(
                    Self::forwarding_shortcut(tab_id, cx),
                    cx.entity().downgrade(),
                    tab_id,
                    window,
                    cx,
                ));
            }
            let split = state
                .session_split
                .get_or_insert_with(|| cx.new(|_| ResizableState::default()))
                .clone();
            let tools = self.render_tools_panel(
                self.files_tab_index(tab_id),
                &host,
                tab_id,
                active_tool,
                window,
                cx,
            );
            v_resizable("session-split")
                .with_state(&split)
                .child(
                    resizable_panel()
                        .size(px(360.))
                        .size_range(px(180.)..px(720.))
                        .child(terminal),
                )
                .child(
                    resizable_panel()
                        .size(px(300.))
                        .size_range(px(200.)..px(600.))
                        .child(tools),
                )
                .into_any_element()
        };
        div()
            .id("session-workspace")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .bg(visual::canvas(cx))
            .child(content)
            .into_any_element()
    }

    fn render_terminal_panel(
        &mut self,
        index: Option<usize>,
        host: &Host,
        bottom_inset: f32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.terminal_scheme.palette();
        let terminal_background = palette.adjusted_fill(
            self.terminal_visuals.background_brightness,
            self.terminal_background_image.is_some(),
        );
        let terminal_foreground = to_hsla(palette.foreground);
        let terminal_muted = terminal_foreground.opacity(0.72);
        let terminal_border = terminal_foreground.opacity(0.18);
        let Some(index) = index else {
            let connect_host = host.clone();
            return v_flex()
                .id("terminal-panel")
                .test_support()
                .size_full()
                .bg(terminal_background)
                .border_1()
                .border_color(terminal_border)
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .h(px(40.))
                        .flex_none()
                        .px_3()
                        .border_b_1()
                        .border_color(terminal_border)
                        .child(
                            Icon::new(IconName::Terminal)
                                .small()
                                .text_color(terminal_foreground),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(terminal_foreground)
                                .child(t!("Terminal")),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .text_color(terminal_muted)
                        .child(t!("Open a terminal for this host."))
                        .child(
                            Button::new("connect-session-terminal")
                                .primary()
                                .icon(IconName::Play)
                                .label(t!("Connect"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.open_terminal(connect_host.clone(), cx);
                                })),
                        ),
                )
                .into_any_element();
        };
        let tab = &self.tabs[index];
        match &tab.state {
            TabState::Connecting => v_flex()
                .id("connecting")
                .test_support()
                .size_full()
                .bg(terminal_background)
                .items_center()
                .justify_center()
                .gap_2()
                .text_color(terminal_muted)
                .child(Icon::new(IconName::LoaderCircle).large())
                .child(t!(
                    "Connecting to {username}@{address}…",
                    username = &tab.host.username,
                    address = &tab.host.address
                ))
                .into_any_element(),
            TabState::Failed(message) => v_flex()
                .id("connection-error")
                .test_support()
                .size_full()
                .bg(terminal_background)
                .items_center()
                .justify_center()
                .gap_3()
                .px_8()
                .text_color(terminal_muted)
                .child(
                    Icon::new(IconName::CircleAlert)
                        .large()
                        .text_color(cx.theme().danger),
                )
                .child(
                    div().text_sm().child(
                        message
                            .phase_message()
                            .unwrap_or_else(|| message.reason.clone()),
                    ),
                )
                .child(
                    h_flex()
                        .gap_2()
                        .child(Button::new("retry").primary().label(t!("Retry")).on_click(
                            cx.listener(move |this, _, _, cx| {
                                if let Some(tab) = this.tabs.get(index) {
                                    this.start_connect(tab.id, cx);
                                }
                            }),
                        ))
                        .child(
                            Button::new("connection-diagnostics")
                                .outline()
                                .label(t!("Diagnose connection"))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.diagnose_connection(index, window, cx);
                                })),
                        )
                        .child(
                            Button::new("close-failed")
                                .outline()
                                .label(t!("Close"))
                                .on_click(cx.listener(move |this, _, w, cx| {
                                    this.request_close(index, w, cx);
                                })),
                        ),
                )
                .into_any_element(),
            TabState::Open(view) => {
                let drop_id = tab.id;
                let split = self
                    .terminal_splits
                    .iter()
                    .find(|split| split.tabs.contains(&tab.id));
                let left_margin = if split.is_some_and(|split| split.tabs[1] == tab.id) {
                    0.
                } else {
                    self.terminal_left_inset()
                };
                let right_margin = if split.is_some_and(|split| split.tabs[0] == tab.id) {
                    0.
                } else {
                    TERMINAL_OUTER_INSET
                };
                if self.active_tab == Some(index) && self.pending_focus == Some(tab.id) {
                    let focus_handle = view.read(cx).focus_handle().clone();
                    focus_handle.focus(window, cx);
                    self.pending_focus = None;
                }
                v_flex()
                    .id("terminal-panel")
                    .test_support()
                    .size_full()
                    .min_h_0()
                    .overflow_hidden()
                    .bg(visual::canvas(cx))
                    .child(
                        v_flex()
                            .id("terminal-screen")
                            .test_support()
                            .flex_1()
                            .min_h_0()
                            .overflow_hidden()
                            .pl(px(left_margin))
                            .pr(px(right_margin))
                            .pb(px(bottom_inset))
                            .on_drop(cx.listener(
                                move |this, paths: &gpui_kit::ExternalPaths, window, cx| {
                                    cx.stop_propagation();
                                    if let Some(index) = this.files_tab_index(drop_id)
                                        && let TabState::Sftp(files) = &this.tabs[index].state
                                    {
                                        files.update(cx, |files, cx| {
                                            files.terminal_drop(paths, window, cx)
                                        });
                                    } else {
                                        window.push_notification(
                                            t!("File session unavailable. Open Files and retry."),
                                            cx,
                                        );
                                    }
                                },
                            ))
                            .child(view.clone()),
                    )
                    .into_any_element()
            }
            TabState::Sftp(_) => div().into_any_element(),
        }
    }

    fn render_tool_tabs(
        &self,
        tab_id: usize,
        active: ToolKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use crate::monitor::detail::tr;
        let owner = cx.entity().downgrade();
        let available: Vec<_> = ToolKind::ALL
            .into_iter()
            .filter(|kind| {
                if *kind == ToolKind::Schedules {
                    return self
                        .tool_states
                        .get(&tab_id)
                        .is_some_and(|s| s.cron || s.service_scope.is_some());
                }
                *kind != ToolKind::Services
                    || self
                        .tool_states
                        .get(&tab_id)
                        .is_some_and(|s| s.service_scope.is_some())
            })
            .collect();
        let width = window.viewport_size().width.as_f32()
            - if self.sidebar_visible() {
                self.workspace_sidebar_width.as_f32()
            } else {
                0.
            };
        let rem = window.rem_size().as_f32();
        let text = window.text_style();
        let suffix = self
            .tool_states
            .get(&tab_id)
            .and_then(|s| s.transfers.as_ref())
            .map(|l| l.read(cx).tab_suffix())
            .unwrap_or_default();
        let tool_label = |kind: ToolKind| kind.label().into_owned();
        let widths = available
            .iter()
            .copied()
            .filter(|k| *k == active || !k.hidden(&self.hidden_tool_tabs))
            .map(|kind| {
                let label = tool_label(kind);
                let run = TextRun {
                    len: label.len(),
                    font: text.font(),
                    color: text.color,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                };
                let w = window
                    .text_system()
                    .shape_line(label.into(), px(rem * 0.875), &[run], None)
                    .width()
                    .as_f32();
                (kind, w.ceil() + rem * 2.5 + 4.)
            })
            .collect::<Vec<_>>();
        let shown = fit_tools(&widths, active, width - 56.);
        let (overflow, unpinned) = tool_groups(&available, &shown, &self.hidden_tool_tabs);
        let more = tr("更多工具", "More tools");
        let manage = tr("管理工具", "Manage tools");
        let selected_color = visual::icon(cx);
        h_flex()
            .id("tool-tabs")
            .test_support()
            .h(px(TOOL_BAR_HEIGHT))
            .flex_none()
            .items_end()
            .px_1()
            .gap_1()
            .overflow_hidden()
            .bg(visual::canvas(cx))
            .children(shown.iter().copied().map(|kind| {
                let selected = active == kind;
                let hidden = kind.hidden(&self.hidden_tool_tabs);
                let ws = owner.clone();
                visual::work_tab(selected, cx)
                    .id(ElementId::Name(format!("tool-{}", kind.id()).into()))
                    .test_support()
                    .aria_label(kind.label())
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tool(tab_id, kind, window, cx);
                    }))
                    .when_else(
                        kind == ToolKind::Transfers && !suffix.is_empty(),
                        |el| {
                            let progress = self
                                .tool_states
                                .get(&tab_id)
                                .and_then(|s| s.transfers.as_ref())
                                .and_then(|l| l.read(cx).tab_progress());
                            let mut hint = format!("{}{suffix}", kind.label());
                            if let Some((_, ref info)) = progress {
                                hint.push_str(&format!("\n{info}"));
                            }
                            let el = el.tooltip(move |_, cx| {
                                cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(hint.clone()))
                                    .into()
                            });
                            if let Some((percent, _)) = progress {
                                el.child(
                                    gpui_kit::component::progress::ProgressCircle::new(
                                        "tool-transfer-progress",
                                    )
                                    .with_size(px(12.))
                                    .flex_none()
                                    .value(percent)
                                    .color(
                                        if suffix.contains('!') {
                                            cx.theme().danger
                                        } else {
                                            cx.theme().primary
                                        },
                                    ),
                                )
                            } else {
                                el.child(
                                    div()
                                        .w(px(12.))
                                        .text_xs()
                                        .text_color(cx.theme().danger)
                                        .child(if suffix.contains('!') { "!" } else { "…" }),
                                )
                            }
                        },
                        |el| {
                            el.child(
                                Icon::new(kind.icon())
                                    .size(px(12.))
                                    .text_color(if selected {
                                        selected_color
                                    } else {
                                        cx.theme().muted_foreground
                                    }),
                            )
                        },
                    )
                    .child(div().whitespace_nowrap().child(tool_label(kind)))
                    .map(|tab| {
                        if !kind.optional() {
                            return tab.into_any_element();
                        }
                        tab.context_menu(move |menu, _, _| {
                            let ws = ws.clone();
                            let dismiss = ws.clone();
                            let menu = if hidden {
                                menu.item(
                                    PopupMenuItem::new(tr("关闭临时标签", "Close temporary tab"))
                                        .on_click(move |_, w, cx| {
                                            let _ = dismiss.update(cx, |this, cx| {
                                                if this
                                                    .tool_states
                                                    .get(&tab_id)
                                                    .is_some_and(|s| s.active == kind)
                                                {
                                                    this.activate_tool(
                                                        tab_id,
                                                        ToolKind::Files,
                                                        w,
                                                        cx,
                                                    )
                                                }
                                            });
                                        }),
                                )
                            } else {
                                menu
                            };
                            menu.item(
                                PopupMenuItem::new(if hidden {
                                    tr("固定标签", "Pin tab")
                                } else {
                                    tr("取消固定", "Unpin tab")
                                })
                                .on_click(move |_, w, cx| {
                                    let _ = ws.update(cx, |this, cx| {
                                        let mut next = this.current_settings(cx);
                                        if hidden {
                                            next.hidden_tool_tabs.remove(kind.id());
                                        } else {
                                            next.hidden_tool_tabs.insert(kind.id().into());
                                        }
                                        let tabs = next.hidden_tool_tabs.clone();
                                        match next.save() {
                                            Ok(_) => cx.set_global(HiddenToolTabs(tabs)),
                                            Err(e) => {
                                                w.push_notification(format!("{e:#}"), cx);
                                            }
                                        }
                                    });
                                }),
                            )
                        })
                        .into_any_element()
                    })
            }))
            .child(
                Button::new("more-tools")
                    .tool()
                    .small()
                    .icon(IconName::Ellipsis)
                    .tooltip(more)
                    .accessibility_label(more)
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                        let mut any = false;
                        for group in [&overflow, &unpinned] {
                            if group.is_empty() {
                                continue;
                            }
                            if any {
                                menu = menu.separator();
                            }
                            for kind in group.iter().copied() {
                                any = true;
                                let ws = owner.clone();
                                menu = menu.item(
                                    PopupMenuItem::new(kind.label())
                                        .icon(Icon::new(kind.icon()))
                                        .on_click(move |_, w, cx| {
                                            let _ = ws.update(cx, |this, cx| {
                                                this.activate_tool(tab_id, kind, w, cx)
                                            });
                                        }),
                                );
                            }
                        }
                        if any {
                            menu = menu.separator();
                        }
                        let ws = owner.clone();
                        menu.item(PopupMenuItem::new(manage).on_click(move |_, w, cx| {
                            let _ = ws.update(cx, |this, cx| {
                                this.open_settings_section(
                                    Some(settings_dialog::SettingsSection::Appearance),
                                    w,
                                    cx,
                                )
                            });
                        }))
                    }),
            )
            .into_any_element()
    }

    fn render_files_content(
        &self,
        index: Option<usize>,
        tab_id: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match index {
            None => v_flex()
                .size_full()
                .child(
                    v_flex()
                        .flex_1()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Connect a terminal to browse remote files."))
                        .child(
                            Button::new("open-session-files")
                                .outline()
                                .icon(IconName::Folder)
                                .label(t!("Browse files"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.ensure_files_tab(tab_id, cx);
                                })),
                        ),
                )
                .into_any_element(),
            Some(index) => {
                let tab = &self.tabs[index];
                match &tab.state {
                    TabState::Connecting => v_flex()
                        .id("connecting")
                        .test_support()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap_2()
                        .text_color(cx.theme().muted_foreground)
                        .child(Icon::new(IconName::LoaderCircle).large())
                        .child(t!(
                            "Connecting to {username}@{address}…",
                            username = &tab.host.username,
                            address = &tab.host.address
                        ))
                        .into_any_element(),
                    TabState::Failed(message) => v_flex()
                        .id("connection-error")
                        .test_support()
                        .size_full()
                        .items_center()
                        .justify_center()
                        .gap_3()
                        .px_8()
                        .child(
                            Icon::new(IconName::CircleAlert)
                                .large()
                                .text_color(cx.theme().danger),
                        )
                        .child(
                            div().text_sm().child(
                                message
                                    .phase_message()
                                    .unwrap_or_else(|| message.reason.clone()),
                            ),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    Button::new("files-connection-diagnostics")
                                        .outline()
                                        .label(t!("Diagnose connection"))
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.diagnose_connection(index, window, cx);
                                        })),
                                )
                                .child(Button::new("retry").primary().label(t!("Retry")).on_click(
                                    cx.listener(move |this, _, _, cx| {
                                        if let Some(tab) = this.tabs.get(index) {
                                            this.start_connect(tab.id, cx);
                                        }
                                    }),
                                ))
                                .child(
                                    Button::new("close-failed")
                                        .outline()
                                        .label(t!("Close"))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.close_tab(index, cx);
                                        })),
                                ),
                        )
                        .into_any_element(),
                    TabState::Sftp(view) => view.clone().into_any_element(),
                    TabState::Open(_) => div().into_any_element(),
                }
            }
        };
        content.into_any_element()
    }

    fn render_tools_panel(
        &self,
        files_index: Option<usize>,
        host: &Host,
        tab_id: usize,
        active: ToolKind,
        window: &Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match active {
            ToolKind::Schedules => self
                .tool_states
                .get(&tab_id)
                .and_then(|s| s.schedules.clone())
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            ToolKind::Services => self
                .tool_states
                .get(&tab_id)
                .and_then(|s| s.services.clone())
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            ToolKind::Files => self.render_files_content(files_index, tab_id, cx),
            ToolKind::ContainerFiles => self
                .tool_states
                .get(&tab_id)
                .and_then(|state| state.container_files.clone())
                .map_or_else(
                    || {
                        div()
                            .child(t!("Docker requires an active SSH session."))
                            .into_any_element()
                    },
                    IntoElement::into_any_element,
                ),
            ToolKind::Docker => self
                .tool_states
                .get(&tab_id)
                .and_then(|state| state.docker.clone())
                .map_or_else(
                    || {
                        div()
                            .child(t!("Docker requires an active SSH session."))
                            .into_any_element()
                    },
                    IntoElement::into_any_element,
                ),
            ToolKind::Transfers => self
                .tool_states
                .get(&tab_id)
                .and_then(|state| state.transfers.clone())
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            ToolKind::Forwarding => self.render_forwarding_panel(host, Some(tab_id), cx),
            ToolKind::RouteTrace => self
                .tool_states
                .get(&tab_id)
                .and_then(|state| state.route_trace.clone())
                .map_or_else(|| div().into_any_element(), IntoElement::into_any_element),
            ToolKind::Command => self.render_command_history(tab_id, host, cx),
            ToolKind::Processes | ToolKind::Network => {
                self.render_remote_tool_panel(tab_id, active, cx)
            }
        };
        v_flex()
            .id("tools-panel")
            .test_support()
            .size_full()
            .min_h(px(0.))
            .overflow_hidden()
            .bg(visual::surface(cx))
            .border_1()
            .border_color(visual::divider(cx))
            .child(self.render_tool_tabs(tab_id, active, window, cx))
            .child(
                div()
                    .id("tool-content")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .child(content),
            )
            .child(
                if self.sidebar_layout.sidebar_hidden || self.sidebar_layout.monitor_hidden {
                    self.monitor.read(cx).session_status(host, cx)
                } else {
                    visual::status_bar(cx)
                        .id("empty-session-status")
                        .test_support()
                        .into_any_element()
                },
            )
            .into_any_element()
    }

    fn forwarding_shortcut(tab_id: usize, cx: &Context<Self>) -> crate::forward_target::Open {
        let owner = cx.entity().downgrade();
        Rc::new(move |target, http, window, cx| {
            let Some(workspace) = owner.upgrade() else {
                return;
            };
            let state = workspace.read(cx);
            let Some(tab) = state.tabs.iter().find(|t| t.id == tab_id) else {
                return;
            };
            let host = tab.host.clone();
            let store = state.store.clone();
            let owner = owner.clone();
            crate::forward_dialog::open_target(
                &host.clone(),
                store,
                target,
                http,
                window,
                cx,
                Rc::new(move |id, window, cx| {
                    let _ = owner.update(cx, |this, cx| {
                        if !this
                            .tabs
                            .iter()
                            .any(|tab| tab.id == tab_id && tab.host.id == host.id)
                        {
                            return;
                        }
                        this.activate_tool(tab_id, ToolKind::Forwarding, window, cx);
                        this.start_tunnel(tab_id, &host, id, cx);
                    });
                }),
            );
        })
    }

    fn start_tunnel(
        &mut self,
        tab_id: usize,
        host: &Host,
        rule_id: String,
        cx: &mut Context<Self>,
    ) {
        if self.rule_active(&rule_id) {
            return;
        }
        let Some(rule) = self
            .store
            .forward_rules(&host.id)
            .unwrap_or_default()
            .into_iter()
            .find(|rule| rule.id == rule_id)
        else {
            return;
        };
        let Some(terminal) = self
            .tool_states
            .get(&tab_id)
            .and_then(|state| state.terminal.clone())
        else {
            return;
        };
        let (forward, http_domain) = self.forward_request(host, rule, cx);
        let started = terminal.update(cx, |terminal, _| terminal.start_forward(forward));
        let Some((id, receiver)) = started else {
            self.set_tunnel_state(
                tab_id,
                &rule_id,
                TunnelState::Error(t!("The terminal session is not connected.").into_owned()),
                cx,
            );
            return;
        };
        let generation = terminal.read(cx).session_generation();
        self.set_tunnel_state(tab_id, &rule_id, TunnelState::Starting, cx);
        cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!(t!(
                    "The session closed while starting the tunnel."
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                if terminal.read(cx).session_generation() != generation
                    || this
                        .tool_states
                        .get(&tab_id)
                        .and_then(|s| s.terminal.as_ref())
                        != Some(&terminal)
                {
                    return;
                }
                let state = match result {
                    Ok(port) => TunnelState::Listening {
                        id,
                        port,
                        http_domain,
                    },
                    Err(err) => TunnelState::Error(format!("{err:#}")),
                };
                this.set_tunnel_state(tab_id, &rule_id, state, cx);
            });
        })
        .detach();
    }

    fn stop_tunnel(&mut self, tab_id: usize, rule_id: String, cx: &mut Context<Self>) {
        let id = match self
            .tool_states
            .get(&tab_id)
            .and_then(|state| state.tunnels.get(&rule_id))
        {
            Some(TunnelState::Listening { id, .. }) => Some(*id),
            Some(TunnelState::Starting | TunnelState::Stopping) | None => return,
            Some(TunnelState::Stopped | TunnelState::Error(_)) => None,
        };
        let terminal = self
            .tool_states
            .get(&tab_id)
            .and_then(|state| state.terminal.clone());
        let Some(terminal) = terminal else {
            self.set_tunnel_state(tab_id, &rule_id, TunnelState::Stopped, cx);
            return;
        };
        let Some(id) = id else {
            self.set_tunnel_state(tab_id, &rule_id, TunnelState::Stopped, cx);
            return;
        };
        let Some(receiver) = terminal.update(cx, |terminal, _| terminal.stop_forward(id)) else {
            self.set_tunnel_state(
                tab_id,
                &rule_id,
                TunnelState::Error(t!("The terminal session is not connected.").into_owned()),
                cx,
            );
            return;
        };
        let generation = terminal.read(cx).session_generation();
        self.set_tunnel_state(tab_id, &rule_id, TunnelState::Stopping, cx);
        cx.spawn(async move |this, cx| {
            let result = match receiver.await {
                Ok(result) => result,
                Err(_) => Err(anyhow::anyhow!(t!(
                    "The session closed while stopping the tunnel."
                ))),
            };
            let _ = this.update(cx, |this, cx| {
                if terminal.read(cx).session_generation() != generation
                    || this
                        .tool_states
                        .get(&tab_id)
                        .and_then(|s| s.terminal.as_ref())
                        != Some(&terminal)
                {
                    return;
                }
                let state = match result {
                    Ok(()) => TunnelState::Stopped,
                    Err(err) => TunnelState::Error(format!("{err:#}")),
                };
                this.set_tunnel_state(tab_id, &rule_id, state, cx);
            });
        })
        .detach();
    }

    fn set_tunnel_state(
        &mut self,
        tab_id: usize,
        rule_id: &str,
        state: TunnelState,
        cx: &mut Context<Self>,
    ) {
        let rule_exists = self
            .tabs
            .iter()
            .find(|tab| tab.id == tab_id)
            .is_some_and(|tab| {
                self.store
                    .forward_rules(&tab.host.id)
                    .is_ok_and(|rules| rules.iter().any(|rule| rule.id == rule_id))
            });
        if rule_exists && let Some(tool) = self.tool_states.get_mut(&tab_id) {
            tool.tunnels.insert(rule_id.to_string(), state);
        }
        cx.notify();
    }

    fn delete_tunnel_rule(
        &mut self,
        host: &Host,
        rule_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let label = self
            .store
            .forward_rules(&host.id)
            .unwrap_or_default()
            .into_iter()
            .find(|rule| rule.id == rule_id)
            .map(|rule| forward_rule_label(&rule))
            .unwrap_or_default();
        let store = self.store.clone();
        let entity = cx.entity();
        let delete_id = rule_id.clone();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let store = store.clone();
            let entity = entity.clone();
            let delete_id = delete_id.clone();
            alert
                .title(t!("Delete forwarding rule?"))
                .description(t!(
                    "Delete {label}? Any running tunnel will be stopped.",
                    label = label
                ))
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .cancel_text(t!("Cancel"))
                        .ok_text(t!("Confirm"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            if let Err(err) = store.delete_forward_rule(&delete_id) {
                                crate::logging::error(
                                    "workspace",
                                    format!("cannot delete forward rule: {err:#}"),
                                );
                                return false;
                            }
                            entity.update(cx, |this, cx| {
                                this.stop_rule(&delete_id, cx);
                                for tool in this.tool_states.values_mut() {
                                    tool.tunnels.remove(&delete_id);
                                }
                                cx.notify();
                            });
                            true
                        }),
                )
        });
    }

    fn forward_row(
        &self,
        host: &Host,
        host_alias: Option<&str>,
        rule: &wqshell_hosts::ForwardRule,
        tab_id: Option<usize>,
        index: usize,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.rule_state(tab_id, &rule.id);
        let independent = self.forwarding.running(&rule.id);
        let delete_host = host.clone();
        let toggle_host = host.clone();
        let rule_id = rule.id.clone();
        let toggle_rule_id = rule_id.clone();
        let configured_domain = (rule.direction == ForwardDirection::Http)
            .then(|| crate::forward_dialog::effective_http_domain(&rule.listen_host, host_alias));
        let active_domain = match state {
            TunnelState::Listening { http_domain, .. } => http_domain.as_deref(),
            _ => None,
        };
        let displayed_domain = active_domain.or(configured_domain.as_deref());
        let status = match state {
            TunnelState::Stopped => t!("Stopped").into_owned(),
            TunnelState::Starting => t!("Starting…").into_owned(),
            TunnelState::Listening { .. } if let Some(domain) = active_domain => {
                if configured_domain.as_deref() == Some(domain) {
                    t!("Running").into_owned()
                } else {
                    t!(
                        "Restart forwarding to use {domain}",
                        domain = configured_domain.as_deref().unwrap_or(domain)
                    )
                    .into_owned()
                }
            }
            TunnelState::Listening { port, .. } => {
                t!("Listening on port {port}", port = port).into_owned()
            }
            TunnelState::Stopping => t!("Stopping…").into_owned(),
            TunnelState::Error(_) => t!("Failed").into_owned(),
        };
        let status = if state.active() {
            let owner = if independent {
                t!("Independent")
            } else {
                t!("Terminal")
            };
            format!("{owner} · {status}")
        } else {
            status
        };
        let listening = matches!(state, TunnelState::Listening { .. });
        let can_cancel = independent && matches!(state, TunnelState::Starting);
        let toggle_label = if listening || can_cancel {
            t!("Stop forwarding")
        } else {
            t!("Start forwarding")
        };
        let direction = match rule.direction {
            ForwardDirection::Http => t!("HTTP mapping"),
            ForwardDirection::Local => t!("Local (-L)"),
            ForwardDirection::Remote => t!("Remote (-R)"),
            ForwardDirection::Dynamic => t!("Dynamic (-D)"),
        };
        let title = if rule.name.is_empty() {
            if rule.direction == ForwardDirection::Http {
                let domain = rule
                    .listen_host
                    .strip_suffix(".localhost")
                    .unwrap_or(&rule.listen_host);
                domain
                    .rsplit_once('.')
                    .map_or(domain, |(service, _)| service)
                    .to_owned()
            } else if rule.direction == ForwardDirection::Dynamic {
                direction.to_string()
            } else {
                format!("{}:{}", rule.target_host, rule.target_port)
            }
        } else {
            rule.name.clone()
        };
        let port = match state {
            TunnelState::Listening { port, .. } => *port,
            _ if displayed_domain.is_some() => http_mapping_port(cx),
            _ => rule.listen_port,
        };
        let address = match displayed_domain {
            Some(domain) => wqshell_ssh::http_forward_origin(domain, port),
            None if rule.direction == ForwardDirection::Remote && !rule.listen_host.is_empty() => {
                format_forward_endpoint(&rule.listen_host, port)
            }
            None => format!("127.0.0.1:{port}"),
        };
        let is_http = displayed_domain.is_some();
        let access = (!is_http || listening).then(|| address.clone());
        let target = if rule.direction == ForwardDirection::Dynamic {
            "SOCKS5".to_owned()
        } else {
            format_forward_endpoint(&rule.target_host, rule.target_port)
        };
        let rule_to_edit = rule.clone();
        let edit_host = host.clone();
        let store = self.store.clone();
        let workspace = cx.entity().downgrade();
        let status_color = match state {
            TunnelState::Listening { .. } => visual::success_icon(cx),
            TunnelState::Error(_) => cx.theme().danger,
            TunnelState::Starting | TunnelState::Stopping => cx.theme().primary,
            TunnelState::Stopped => cx.theme().muted_foreground,
        };
        h_flex()
            .id(ElementId::Name(format!("forward-row-{index}").into()))
            .test_support()
            .items_center()
            .gap_2()
            .pr_3()
            .pl(px(visual::TOOL_CONTENT_LEFT))
            .py_2()
            .border_b_1()
            .border_color(visual::divider(cx))
            .child(
                Icon::new(if is_http {
                    IconName::Link2
                } else {
                    IconName::ArrowLeftRight
                })
                .xsmall()
                .text_color(visual::icon(cx)),
            )
            .child(
                v_flex()
                    .flex_1()
                    .min_w_0()
                    .gap_0p5()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .min_w_0()
                                    .truncate()
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .rounded_sm()
                                    .px_1()
                                    .bg(visual::chrome(cx))
                                    .text_color(cx.theme().muted_foreground)
                                    .child(direction),
                            )
                            .child(div().text_xs().text_color(status_color).child(status)),
                    )
                    .child(
                        h_flex()
                            .min_w_0()
                            .gap_2()
                            .text_sm()
                            .font(font(cx.theme().mono_font_family.clone()))
                            .child(
                                div()
                                    .id(("forward-address", index))
                                    .min_w_0()
                                    .truncate()
                                    .text_color(visual::icon(cx))
                                    .cursor_pointer()
                                    .child(address.clone())
                                    .tooltip({
                                        let address = address.clone();
                                        move |_, cx| {
                                            cx.new(|_| {
                                                gpui_kit::component::tooltip::Tooltip::new(
                                                    address.clone(),
                                                )
                                            })
                                            .into()
                                        }
                                    })
                                    .on_click(move |_, _, cx| {
                                        if is_http && listening {
                                            cx.open_url(&address);
                                        } else {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                address.clone(),
                                            ));
                                        }
                                    }),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(format!("→ {target}")),
                            ),
                    )
                    .when_some(
                        match state {
                            TunnelState::Error(error) => Some(error.clone()),
                            _ => None,
                        },
                        |col, error| {
                            col.child(div().text_xs().text_color(cx.theme().danger).child(error))
                        },
                    ),
            )
            .when_some(access, |row, address| {
                let copy_address = address.clone();
                row.child(
                    Button::new(("copy-forward-address", index))
                        .auxiliary_tool()
                        .xsmall()
                        .icon(IconName::Copy)
                        .tooltip(t!("Copy address"))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(copy_address.clone()))
                        }),
                )
                .when(rule.direction == ForwardDirection::Http, |row| {
                    row.child(
                        Button::new(("open-http-forward", index))
                            .tool()
                            .xsmall()
                            .icon(IconName::ExternalLink)
                            .tooltip(t!("Open in browser"))
                            .on_click(move |_, _, cx| cx.open_url(&address)),
                    )
                })
            })
            .child(
                Button::new(("edit-forward-rule", index))
                    .tool()
                    .xsmall()
                    .icon(IconName::Pencil)
                    .tooltip(if state.active() {
                        t!("Stop the rule before editing")
                    } else {
                        t!("Edit forwarding rule")
                    })
                    .disabled(state.active() || state.busy())
                    .on_click(move |_, window, cx| {
                        let workspace = workspace.clone();
                        crate::forward_dialog::open_edit(
                            &edit_host,
                            store.clone(),
                            rule_to_edit.clone(),
                            window,
                            cx,
                            Rc::new(move |_, _, cx| {
                                let _ = workspace.update(cx, |_, cx| cx.notify());
                            }),
                        );
                    }),
            )
            .child(
                gpui_kit::component::switch::Switch::new(ElementId::Name(
                    format!("toggle-forward-{index}").into(),
                ))
                .checked(listening || can_cancel)
                .accessibility_label(toggle_label)
                .disabled(state.busy() && !can_cancel)
                .on_click(cx.listener(move |this, enabled: &bool, _, cx| {
                    if *enabled {
                        if let Some(id) = tab_id {
                            this.start_tunnel(id, &toggle_host, toggle_rule_id.clone(), cx);
                        } else {
                            this.start_independent(&toggle_host, toggle_rule_id.clone(), cx);
                        }
                    } else {
                        this.stop_rule(&toggle_rule_id, cx);
                    }
                })),
            )
            .child(
                Button::new(("more-forward-actions", index))
                    .disabled(state.busy())
                    .auxiliary_tool()
                    .xsmall()
                    .icon(IconName::Ellipsis)
                    .tooltip(t!("More actions"))
                    .dropdown_menu_with_anchor(Anchor::TopRight, {
                        let workspace = cx.entity().downgrade();
                        move |menu, _, _| {
                            let workspace = workspace.clone();
                            let host = delete_host.clone();
                            let id = rule_id.clone();
                            menu.item(PopupMenuItem::new(t!("Delete")).on_click(
                                move |_, window, cx| {
                                    let _ = workspace.update(cx, |this, cx| {
                                        this.delete_tunnel_rule(&host, id.clone(), window, cx);
                                    });
                                },
                            ))
                        }
                    }),
            )
            .into_any_element()
    }

    fn render_forwarding_panel(
        &self,
        host: &Host,
        tab_id: Option<usize>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let saved_host = self.store.host(&host.id).ok().flatten();
        let host_alias = saved_host.as_ref().unwrap_or(host).http_alias.as_deref();
        let rules = self.store.forward_rules(&host.id).unwrap_or_default();
        let edit_host = host.clone();
        let edit_store = self.store.clone();
        let workspace = cx.entity().downgrade();
        let mut list = v_flex()
            .id("forwarding-list")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .overflow_y_scroll();
        if rules.is_empty() {
            list = list.child(
                div()
                    .p_4()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("No forwarding rules yet.")),
            );
        } else {
            list =
                list.children(rules.iter().enumerate().map(|(index, rule)| {
                    self.forward_row(host, host_alias, rule, tab_id, index, cx)
                }));
        }
        v_flex()
            .size_full()
            .min_h(px(0.))
            .child(
                h_flex()
                    .h(px(40.))
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .pr_3()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .justify_end()
                    .when(tab_id.is_some(), |bar| {
                        bar.child(
                            Button::new("manage-forwarding")
                                .small()
                                .ghost()
                                .label(t!("Forwarding manager"))
                                .on_click(cx.listener({
                                    let id = host.id.clone();
                                    move |this, _, window, cx| {
                                        this.open_forwarding_manager(id.clone(), window, cx);
                                    }
                                })),
                        )
                    })
                    .child(
                        Button::new("new-forward-rule")
                            .small()
                            .frequent_tool(cx)
                            .icon(IconName::Plus)
                            .label(t!("New forwarding rule"))
                            .on_click(move |_, window, cx| {
                                let workspace = workspace.clone();
                                crate::forward_dialog::open_new(
                                    tab_id.is_none(),
                                    &edit_host,
                                    edit_store.clone(),
                                    window,
                                    cx,
                                    Rc::new(move |_, _, cx| {
                                        let _ = workspace.update(cx, |_, cx| cx.notify());
                                    }),
                                );
                            }),
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_remote_tool_panel(
        &self,
        tab_id: usize,
        kind: ToolKind,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let state = self.tool_states.get(&tab_id);
        let output = state.map(|state| kind.output(state));
        let loading = output.is_some_and(|output| output.loading);
        let progress = output.is_some_and(|o| o.loading && o.show_progress);
        let error = output.and_then(|output| output.error.clone());
        let connected = state
            .and_then(|state| state.terminal.as_ref())
            .is_some_and(|terminal| terminal.read(cx).is_connected());
        let mut panel = v_flex()
            .id(ElementId::Name(format!("{}-panel", kind.id()).into()))
            .test_support()
            .size_full()
            .min_h(px(0.));
        let overview_visible = state.is_some_and(|state| state.process_overview_visible);
        if kind == ToolKind::Processes {
            let workspace = cx.entity().downgrade();
            panel = panel.relative().child(
                canvas(
                    move |bounds, window, cx| {
                        // Leave room for the toolbar, header, overview and nine 26px rows.
                        // Require one extra row before expanding again.
                        let threshold = if overview_visible { 430. } else { 456. };
                        let visible = bounds.size.height >= px(threshold);
                        if visible != overview_visible {
                            let workspace = workspace.clone();
                            window.defer(cx, move |_, cx| {
                                let _ = workspace.update(cx, |this, cx| {
                                    if let Some(state) = this.tool_states.get_mut(&tab_id)
                                        && state.process_overview_visible != visible
                                    {
                                        state.process_overview_visible = visible;
                                        cx.notify();
                                    }
                                });
                            });
                        }
                    },
                    |_, _, _, _| {},
                )
                .absolute()
                .size_full(),
            );
        }
        let filter = if kind == ToolKind::Processes {
            state.and_then(|state| state.process_filter.clone())
        } else {
            state.and_then(|state| state.network_filter.clone())
        };
        panel = panel
            .child(
                operations_bar(cx)
                    .id("remote-tool-toolbar")
                    .test_support()
                    .when(kind == ToolKind::Network, |bar| {
                        let n = state.map_or(0, |s| s.network_snapshot.sockets.len());
                        bar.child(
                            div()
                                .id("network-count")
                                .test_support()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(format!(
                                    "{n} {}",
                                    crate::monitor::detail::tr("个套接字", "sockets")
                                )),
                        )
                    })
                    .when(kind == ToolKind::Processes, |toolbar| {
                        let count = state.map_or(0, |state| state.process_rows.len());
                        toolbar.child(
                            div()
                                .text_xs()
                                .truncate()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("%{count} processes", count = count)),
                        )
                    })
                    .child(
                        filter
                            .as_ref()
                            .map(|input| {
                                tool_search(
                                    input,
                                    if kind == ToolKind::Processes {
                                        "process-search"
                                    } else {
                                        "network-search"
                                    },
                                    cx,
                                )
                                .flex_1()
                                .max_w(px(320.))
                                .into_any_element()
                            })
                            .unwrap_or_else(|| div().into_any_element()),
                    )
                    .child(div().flex_grow(1.))
                    .when(kind == ToolKind::Processes, |toolbar| {
                        let paused = state.is_some_and(|state| state.process_paused);
                        let label = if paused {
                            t!("Resume process refresh")
                        } else {
                            t!("Pause process refresh")
                        };
                        toolbar.child(
                            Button::new("toggle-process-refresh")
                                .tool()
                                .size(px(28.))
                                .small()
                                .icon(if paused {
                                    IconName::Play
                                } else {
                                    IconName::Pause
                                })
                                .tooltip(label.clone())
                                .accessibility_label(label)
                                .disabled(!connected)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let Some(state) = this.tool_states.get_mut(&tab_id) else {
                                        return;
                                    };
                                    state.process_paused = !state.process_paused;
                                    if state.process_paused {
                                        state.processes.request += 1;
                                        state.processes.loading = false;
                                    } else {
                                        this.refresh_remote_tool(tab_id, ToolKind::Processes, cx);
                                    }
                                    cx.notify();
                                })),
                        )
                    })
                    .when(kind == ToolKind::Network, |toolbar| {
                        let direct = self.login_is_root(tab_id);
                        let root = self.network_is_root(tab_id, cx);
                        toolbar.child(
                            Button::new("network-identity")
                                .small()
                                .ghost()
                                .label("sudo")
                                .when(root, |button| crate::visual::root_identity(button, cx))
                                .tooltip(if direct {
                                    "root".into()
                                } else if root {
                                    t!("Switch network view back to login user")
                                } else {
                                    t!("Switch network view to root")
                                })
                                .disabled(direct || !connected || loading)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    if direct {
                                        return;
                                    }
                                    if this.network_elevated(tab_id, cx) {
                                        if let Some(state) = this.tool_states.get_mut(&tab_id) {
                                            state.network_root_generation = None;
                                            state.network_snapshot = NetworkSnapshot::default();
                                        }
                                        this.refresh_remote_tool(tab_id, ToolKind::Network, cx);
                                    } else {
                                        this.refresh_network_as_root(tab_id, None, cx);
                                    }
                                })),
                        )
                    })
                    .child(
                        operations_refresh("refresh-remote-tool", !connected || loading)
                            .w(px(26.))
                            .h(px(26.))
                            .loading(progress)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if kind == ToolKind::Network {
                                    this.refresh_published(tab_id, true, cx);
                                }
                                this.refresh_remote_tool(tab_id, kind, cx);
                            })),
                    ),
            )
            .when(kind == ToolKind::Processes && overview_visible, |panel| {
                panel.child(self.monitor.read(cx).render_process_overview(cx))
            })
            .child(
                if loading
                    && !progress
                    && state.is_some_and(|s| {
                        if kind == ToolKind::Processes {
                            s.process_rows.is_empty()
                        } else {
                            s.network_snapshot.sockets.is_empty() && s.network.text.is_empty()
                        }
                    })
                {
                    div().flex_1().into_any_element()
                } else if kind == ToolKind::Processes {
                    self.render_process_table(tab_id, loading, error, cx)
                } else {
                    self.render_network_table(tab_id, loading, error, cx)
                },
            );
        panel.into_any_element()
    }

    fn signal_process(
        &mut self,
        tab_id: usize,
        process: ProcessInfo,
        signal: &'static str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let entity = cx.entity();
        let signal_process = process.clone();
        let command = process_signal_command(&process, signal);
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let entity = entity.clone();
            let process = signal_process.clone();
            let command = command.clone();
            let label = if signal == "KILL" {
                t!("Force kill")
            } else {
                t!("Terminate")
            };
            alert
                .title(t!("{label} PID {pid}?", label = label, pid = process.pid))
                .description(t!(
                    "The process start time is checked again before sending the signal."
                ))
                .button_props(
                    DialogButtonProps::default()
                        .ok_text(label)
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, _, cx| {
                            entity.update(cx, |this, cx| {
                                this.start_remote_command(
                                    tab_id,
                                    ToolKind::Processes,
                                    command.clone(),
                                    cx,
                                );
                            });
                            true
                        }),
                )
        });
    }

    fn open_process_detail(
        &mut self,
        nested: bool,
        tab_id: usize,
        process: ProcessInfo,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let owner = cx.weak_entity();
        let query = self
            .tool_states
            .get(&tab_id)
            .and_then(|state| state.terminal.clone())
            .filter(|terminal| terminal.read(cx).is_connected())
            .and_then(|terminal| {
                terminal.update(cx, |terminal, _| {
                    terminal.exec(process_detail_command(&process))
                })
            });
        let details = cx.new(|_| if query.is_some() { None } else { Some(None) });
        if let Some(receiver) = query {
            let details = details.downgrade();
            let source = owner.clone();
            let handle = window.window_handle();
            let timer = cx.background_executor().timer(Duration::from_secs(10));
            cx.spawn(async move |_, cx| {
                let result = await_remote_output(receiver, timer)
                    .await
                    .ok()
                    .and_then(|output| ProcessDetail::parse(&output));
                let _ = cx.update(|cx| {
                    if result.as_ref().is_some_and(|d| d.docker_id.is_some())
                        && details.upgrade().is_some()
                    {
                        let _ = source.update(cx, |ws, cx| ws.refresh_published(tab_id, false, cx));
                    }
                    if details
                        .update(cx, |details, cx| {
                            *details = Some(result);
                            cx.notify();
                        })
                        .is_ok()
                    {
                        let _ = handle.update(cx, |_, window, _| window.refresh());
                    }
                });
            })
            .detach();
        }
        let expanded = cx.new(|_| false);
        let pid_mark = visual::Confirmation::default();
        let cmd_mark = visual::Confirmation::default();

        window.open_dialog(cx, move |dialog, window, cx| {
            let pid_mark=pid_mark.clone();let cmd_mark=cmd_mark.clone();
let dialog = crate::overlay::detail(dialog,t!("Process details").into_owned(),nested);
            let process = process.clone();
            let owner=owner.clone();
            let details = details.clone();
            let expanded = expanded.clone();
            let width = (window.viewport_size().width - px(56.)).clamp(px(0.), px(700.));
            let height = (window.viewport_size().height - px(150.)).clamp(px(100.), px(670.));
            dialog

                .bg(visual::detail_canvas(cx))
                .width(width)
                .content(move |body, _, cx| {
                    let lookup = details.read(cx);
                    let detail = lookup.as_ref().and_then(Option::as_ref);
                    let value = |index| {
                        detail
                            .and_then(|detail| detail.field(index))
                            .unwrap_or("—")
                            .to_owned()
                    };
                    let command = detail
                        .map(|detail| detail.command.as_str())
                        .filter(|command| !command.is_empty())
                        .unwrap_or(&process.command)
                        .to_owned();
                    let fields = [
                        (t!("Start time"), format_process_start(&value(2))),
                        (t!("Running time"), value(3)),
                        (t!("CPU time"), value(4)),
                        (
                            t!("Virtual memory"),
                            value(5)
                                .parse::<u64>()
                                .ok()
                                .map(|kib| format_bytes(kib.saturating_mul(1024)))
                                .unwrap_or_else(|| "—".into()),
                        ),
                        (t!("Parent process"), value(0)),
                    ];
                    let mut identity = vec![];
                    let mapped = process.uids.namespace.is_some() || process.uids.mapped_root.is_some();
                    if mapped {
                        identity.push((t!("User"), process.user.clone()));
                        for (label, uid) in [
                            (t!("Host UID"), process.uids.effective),
                            (t!("Namespace UID"), process.uids.namespace),
                            (t!("Mapped root UID"), process.uids.mapped_root),
                        ] {
                            if let Some(uid) = uid {
                                identity.push((label, uid.to_string()));
                            }
                        }
                    }
                    let more = [
                        (t!("Terminal"), value(7)),
                        (t!("Priority"), value(8)),
                        (t!("Nice"), value(9)),
                        (t!("Direct children"), value(10)),
                        (t!("All descendants"), value(11)),
                    ];
                    let grid =
                        |group: &'static str, fields: &[(std::borrow::Cow<'static, str>, String)]| {
                            v_flex().children(fields.chunks(if width >= px(560.) { 2 } else { 1 }).map(
                                |fields| {
                                    h_flex().items_start().gap_5().children(fields.iter().map(
                                        |(label, value)| {
                                            h_flex()
                                                .flex_1()
                                                .min_w_0()
                                                .gap_2()
                                                .py_1()
                                                .text_sm()
                                                .items_start()
                                                .child(
                                                    div()
                                                        .flex_none()
                                                        .w(px(106.))
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(label.clone()),
                                                )
                                                .child(crate::dialog_input::selectable_text(
                                                    ElementId::Name(
                                                        format!("process-{group}-{label}").into(),
                                                    ),
                                                    value,
                                                ))
                                        },
                                    ))
                                },
                            ))
                        };
                    let show_more = *expanded.read(cx);
                    let toggle = expanded.clone();
                    let pid = process.pid;
                    let dark = cx.theme().is_dark();
                    let tint = |light, night| Hsla::from(rgb(if dark { night } else { light }));
                    let blue = tint(0x2453af, 0x93c5fd);
                    let mut subtitle = format!("{} · PID {pid}", process.user);
                    if !mapped && let Some(uid) = process.uids.effective {
                        subtitle.push_str(&format!(" · UID {uid}"));
                    }
                    let summary = v_flex()
                        .gap_1()
                        .child(
                            h_flex()
                                .gap_2()
                                .flex_wrap()
                                .child(
                                    crate::dialog_input::selectable_text(
                                        "process-name",
                                        &process.name(),
                                    )
                                    .text_size(px(20.))
                                    .font_weight(FontWeight::SEMIBOLD),
                                )
                                .when_some(detail.and_then(|d| d.field(1)), |row, state| {
                                    let color = match state.as_bytes().first() {
                                        Some(b'R') => tint(0x006643, 0x80f2bf),
                                        Some(b'S') => blue,
                                        Some(b'D') => tint(0x924000, 0xffcc80),
                                        Some(b'Z') => tint(0xb01935, 0xffa5ae),
                                        _ => tint(0x41485a, 0xe1e5ee),
                                    };
                                    row.child(
                                        div()
                                            .rounded_full()
                                            .px_2()
                                            .py_0p5()
                                            .text_xs()
                                            .text_color(color)
                                            .bg(color.opacity(0.11))
                                            .child(process_state_label(state)),
                                    )
                                }),
                        )
                        .child(
                            h_flex()
                                .gap_1()
                                .flex_wrap()
                                .text_sm()
                                .child(crate::dialog_input::selectable_text(
                                    "process-identity",
                                    &subtitle,
                                ))
                                .child(
                                    Button::new("copy-process-detail-pid")
                                        .small()
                                        .tool_action(pid_mark.icon(), false)
                                        .tooltip(t!("Copy PID"))
                                        .on_click({let mark=pid_mark.clone();move |_, w, cx| {
                                            mark.show(w,cx); cx.write_to_clipboard(ClipboardItem::new_string(
                                                pid.to_string(),
                                            ))
                                        }}),
                                ),
                        );
                    let metric = |id: &'static str,
                                  label: std::borrow::Cow<'static, str>,
                                  text: String,
                                  color: Hsla,
                                  percent: Option<f64>| {
                        visual::detail_section(cx)
                            .when(width >= px(480.), |tile| tile.flex_1())
                            .min_w_0()
                            .gap_1()
                            .px_3()
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(label),
                            )
                            .child(
                                crate::dialog_input::selectable_text(id, &text)
                                    .text_size(px(if width < px(600.) { 16. } else { 20. }))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(color),
                            )
                            .when_some(percent.filter(|p| p.is_finite()), |tile, p| {
                                tile.child(
                                    div()
                                        .h(px(3.))
                                        .rounded_full()
                                        .bg(color.opacity(0.12))
                                        .child(
                                            div()
                                                .h_full()
                                                .rounded_full()
                                                .bg(color)
                                                .w(relative((p / 100.).clamp(0., 1.) as f32)),
                                        ),
                                )
                            })
                    };
                    let cpu = process.cpu;
                    let mem = process.memory_percent;
                    let mut memory = format_bytes(process.memory);
                    if mem > 0. {
                        memory.push_str(&format!(" ({mem:.1}%)"));
                    }
                    let metrics = h_flex()
                        .items_stretch()
                        .gap_2()
                        .when(width < px(480.), |row| row.flex_col())
                        .child(metric(
                            "process-cpu",
                            t!("CPU"),
                            if cpu.is_finite() {
                                format!("{cpu:.1}%")
                            } else {
                                "—".into()
                            },
                            blue,
                            Some(cpu as f64),
                        ))
                        .child(
                            metric(
                                "process-rss",
                                t!("Resident memory"),
                                memory,
                                tint(0x6941bb, 0xc4a5ff),
                                Some(mem as f64),
                            )
                            .when(width >= px(480.), |tile| tile.flex_basis(relative(0.25))),
                        )
                        .child(metric(
                            "process-threads",
                            t!("Threads"),
                            value(6),
                            tint(0x007669, 0x69e5cf),
                            None,
                        ));
                    body.child(
                        div()
                            .id("process-details")
                            .test_support()
                            .max_h(height)
                            .overflow_y_scroll()
                            .child(
                                v_flex()
                                    .gap_2()
                                    .child(visual::process_banner(summary, cx))
                                    .child(metrics)
                                    .when(lookup.is_none(), |body| {
                                        body.child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(t!("Updating…")),
                                        )
                                    })
                                    .when(matches!(lookup, Some(None)), |body| {
                                        body.child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(t!("Process detail unavailable")),
                                        )
                                    })
                                    .child(
                                        visual::detail_section(cx)
                                            .child(visual::detail_heading(
                                                IconName::Activity,
                                                t!("Runtime"),
                                                cx,
                                            ))
                                            .child(grid("runtime", &fields)),
                                    )
                                    .when_some(detail.and_then(|d| d.docker_id.as_ref()), |body, id| {
                                        body.child(process_container_section(&owner, tab_id, id, detail.and_then(|d| d.inner_pid), cx))
                                    })
                                    .when(mapped, |body| {
                                        body.child(
                                            visual::detail_section(cx)
                                                .id("process-uid-map")
                                                .test_support()
                                                .child(visual::detail_heading(IconName::Cpu, "UID", cx))
                                                .child(grid("uid", &identity)),
                                        )
                                    })
                                    .child(
                                        visual::detail_section(cx)
                                            .gap_1()
                                            .child(
                                                h_flex()
                                                    .justify_between()
                                                    .child(div().text_sm().child(t!("Full command")))
                                                    .child(
                                                        Button::new("copy-process-detail-command")
                                                            .small()
                                                            .tool_action(cmd_mark.icon(), false)
                                                            .label(t!("Copy command"))
                                                            .on_click({
                                                                let command = command.clone();
                                                                let mark=cmd_mark.clone();move |_, w, cx| {
                                                                    mark.show(w,cx); cx.write_to_clipboard(
                                                                        ClipboardItem::new_string(
                                                                            command.clone(),
                                                                        ),
                                                                    )
                                                                }
                                                            }),
                                                    ),
                                            )
                                            .child(
                                                div()
                                                    .id("process-command-scroll")
                                                    .test_support()
                                                    .max_h(px(124.))
                                                    .overflow_y_scroll()
                                                    .rounded_md()
                                                    .p_2()
                                                    .bg(visual::detail_canvas(cx))
                                                    .child(crate::dialog_input::selectable_detail(
                                                        "process-detail-command",
                                                        &command,
                                                        cx,
                                                    )),
                                            ),
                                    )
                                    .child(
                                        h_flex().child(
                                            Button::new("process-more-details")
                                                .small()
                                                .outline()
                                                .icon(if show_more {
                                                    IconName::ChevronDown
                                                } else {
                                                    IconName::ChevronRight
                                                })
                                                .label(t!("More information"))
                                                .on_click(move |_, window, cx| {
                                                    toggle.update(cx, |value, cx| {
                                                        *value = !*value;
                                                        cx.notify();
                                                    });
                                                    window.refresh();
                                                }),
                                        ),
                                    )
                                    .when(show_more, |body| {
                                        body.child(
                                            visual::detail_section(cx).child(grid("more", &more)),
                                        )
                                    }),
                            ),
                    )
                })
        });
    }

    fn render_process_table(
        &self,
        tab_id: usize,
        loading: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.tool_states.get(&tab_id) else {
            return div().into_any_element();
        };
        let compact = !state.process_overview_visible;
        let (cpu, memory) = self.monitor.read(cx).process_summary();
        let widths = &state.process_column_widths.0;
        let min_width =
            ProcessSort::COLUMNS
                .iter()
                .zip(widths)
                .fold(px(64.), |total, (column, width)| {
                    total
                        + width.unwrap_or_else(|| {
                            if *column == ProcessSort::Command {
                                column.minimum_width()
                            } else {
                                column.default_width()
                            }
                        })
                });
        let sort = state.process_sort.column;
        let entity = cx.entity();
        let descending = state.process_sort.descending;
        let filter = state
            .process_filter
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let total_memory = parse_process_memory(
            state
                .processes
                .text
                .lines()
                .find(|line| line.starts_with("---WQSHELL-MEM---")),
        );
        let mut rows = state
            .process_rows
            .iter()
            .filter(|process| {
                filter.is_empty()
                    || process.pid.to_string().contains(&filter)
                    || process.uids.matches(&filter)
                    || process.user.to_lowercase().contains(&filter)
                    || process.command.to_lowercase().contains(&filter)
            })
            .collect::<Vec<_>>();
        rows.sort_by(|left, right| {
            let ordering = compare_processes(left, right, sort);
            let ordering = if descending {
                ordering.reverse()
            } else {
                ordering
            };
            ordering.then_with(|| left.pid.cmp(&right.pid))
        });
        let (order, rows) =
            if let Some((_, order)) = state.process_hold.as_ref().filter(|(q, _)| q == &filter) {
                (None, held_rows(rows, order))
            } else {
                let order = rows
                    .iter()
                    .enumerate()
                    .map(|(i, p)| (p.pid, (p.started.clone(), i)))
                    .collect::<HashMap<_, _>>();
                (Some(order), rows.into_iter().map(Some).collect())
            };
        let content = if let Some(error) = error {
            div()
                .p_3()
                .pl(px(visual::TOOL_CONTENT_LEFT))
                .text_xs()
                .text_color(cx.theme().danger)
                .child(error)
                .into_any_element()
        } else if rows.is_empty() {
            div()
                .p_3()
                .pl(px(visual::TOOL_CONTENT_LEFT))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(if loading {
                    t!("Updating…")
                } else {
                    t!("No process information is available.")
                })
                .into_any_element()
        } else {
            v_flex()
                .w_full()
                .min_w(min_width)
                .h_full()
                .child(
                    h_flex()
                        .h(px(if compact { 44. } else { 30. }))
                        .flex_none()
                        .items_end()
                        .pb_1()
                        .gap_3()
                        .pr_2().pl(px(visual::TOOL_CONTENT_LEFT))
                        .border_b_1()
                        .border_color(visual::divider(cx))
                        .bg(visual::canvas(cx))
                        .text_xs()
                        .children(ProcessSort::COLUMNS.into_iter().enumerate().map(
                            |(index, column)| {
                                column.cell(
                                    div()
                                        .relative()
                                        .on_drag_move(cx.listener(
                                            move |this,
                                                  drag: &DragMoveEvent<ProcessColumnDrag>,
                                                  _,
                                                  cx| {
                                                if drag.drag(cx).0 == index
                                                    && let Some(state) =
                                                        this.tool_states.get_mut(&tab_id)
                                                {
                                                    let width =
                                                        drag.event.position.x - drag.bounds.left();
                                                    state.process_column_widths.0[index] =
                                                        Some(width.clamp(
                                                            column.minimum_width(),
                                                            px(1000.),
                                                        ));
                                                    state.process_column_widths.save();
                                                    cx.notify();
                                                }
                                            },
                                        ))
                                        .child(
                                            v_flex()
                                                .when(compact, |header| {
                                                    let value = match column {
                                                        ProcessSort::Cpu => cpu,
                                                        ProcessSort::Memory => memory,
                                                        _ => return header,
                                                    };
                                                    header.child(
                                                        div()
                                                            .id(ElementId::Name(
                                                                format!(
                                                                    "process-summary-{}",
                                                                    column.id()
                                                                )
                                                                .into(),
                                                            ))
                                                            .test_support()
                                                            .text_right()
                                                            .text_sm()
                                                            .child(value.map_or_else(
                                                                || "—".into(),
                                                                |value| format!("{value:.0}%"),
                                                            )),
                                                    )
                                                })
                                                .child(self.render_process_sort_button(
                                                    tab_id, column, sort, descending, cx,
                                                )),
                                        )
                                        .child(
                                            div()
                                                .id(("process-column-divider", index))
                                                .test_support()
                                                .absolute()
                                                .right(px(-4.))
                                                .top_0()
                                                .bottom_0()
                                                .w(px(8.))
                                                .cursor(gpui_kit::CursorStyle::ResizeLeftRight)
                                                .on_click(cx.listener(move |this, ev: &gpui_kit::ClickEvent, _, cx| {
                                                    if ev.click_count() == 2 && let Some(state) = this.tool_states.get_mut(&tab_id) {
                                                        state.process_column_widths.0[index] = None;
                                                        state.process_column_widths.save();
                                                        cx.notify();
                                                    }
                                                }))
                                                .on_drag(ProcessColumnDrag(index), |_, _, _, cx| {
                                                    cx.new(|_| Empty)
                                                })
                                                .child(
                                                    div()
                                                        .ml(px(3.))
                                                        .w(px(1.))
                                                        .h_full()
                                                        .bg(visual::subtle_divider(cx)),
                                                ),
                                        ),
                                    widths,
                                )
                            },
                        )),
                )
                .child(
                    div()
                        .id(("process-rows",tab_id))
                        .track_scroll(&state.process_scroll)
                        .on_hover(cx.listener(move|this,over:&bool,_,cx|{
                            if let Some(state)=this.tool_states.get_mut(&tab_id){
                                if !over {state.process_hold=None;}else if let Some(order)=&order {state.process_hold=Some((filter.clone(),order.clone()));}
                                cx.notify();
                            }
                        }))
                        .test_support()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .children(rows.into_iter().map(|process| {
                            let Some(process)=process else{
                                return div().h(px(26.)).flex_none().pl(px(visual::TOOL_CONTENT_LEFT)).child("—").into_any_element()
                            };
                            let pid = process.pid;
                            let command_copy = process.command.clone();
                            let detail_process = process.clone();
                            let term_process = process.clone();
                            let kill_process = process.clone();
                            let identity = (pid, process.started.clone());
                            let selected = state.selected_process.as_ref() == Some(&identity);
                            let cpu_fill = (process.cpu / 100.).clamp(0., 1.) * 0.18;
                            let memory_fill = (process.memory_percent / 25.).clamp(0., 1.) * 0.18;
                            let memory_percent = (total_memory > 0)
                                .then(|| format!("({:.1}%)", process.memory_percent));
                            let memory_text = format_bytes(process.memory);
                            let muted = cx.theme().muted_foreground;
                            h_flex()
                                .id(ElementId::Name(
                                    format!("process-row-{}", process.pid).into(),
                                ))
                                .test_support()
                                .h(px(26.))
                                .flex_none()
                                .items_center()
                                .gap_3()
                                .pr_2().pl(px(visual::TOOL_CONTENT_LEFT))
                                .text_sm()
                                .border_b_1()
                                .border_color(visual::subtle_divider(cx).opacity(0.55))
                                .map(|row|visual::list_row(row,selected,cx))
                                .on_click(cx.listener(
                                    move |this, event: &ClickEvent, window, cx| {
                                        if visual::opens_row(event) {
                                            this.open_process_detail(false,
                                                tab_id,
                                                detail_process.clone(),
                                                window,
                                                cx,
                                            );
                                        }
                                        if let Some(state) = this.tool_states.get_mut(&tab_id) {
                                            state.selected_process = Some(identity.clone());
                                            cx.notify();
                                        }
                                    },
                                ))
                                .child(
                                    ProcessSort::Command.cell(
                                        div().child(
                                            h_flex()
                                                .id(("process-command", pid))
                                                .test_support()
                                                .w_full()
                                                .min_w_0()
                                                .overflow_hidden()
                                                .gap_2()
                                                .tooltip({
                                                    let mut command = process.command.clone();
                                                    if let Some(id) = &process.docker_id {
                                                        let label = state.published.lookup(id, cx, state)
                                                            .map(|r| format!(" · {} · {}", r.mode, r.item.name))
                                                            .unwrap_or_else(|| format!(" · Docker · {}", &id[..12]));
                                                        command.push_str(&label);
                                                    }
                                                    if let Some(hint) = process.pressure.hint() {
                                                        command.push_str(&format!(" · {hint}"));
                                                    }
                                                    move |_, cx| {
                                                        cx.new(|_| Tooltip::new(command.clone()))
                                                            .into()
                                                    }
                                                })
                                                .when(process.docker_id.is_some(),|row|row.child(Icon::new(IconName::Box).small().text_color(cx.theme().primary)))
                                                .child(
                                                    div()
                                                        .max_w_full()
                                                        .flex_none()
                                                        .truncate()
                                                        .child(process.name().to_owned()),
                                                )
                                                .when_some(
                                                    process.command_summary(),
                                                    |cell, summary| {
                                                        cell.child(
                                                            div()
                                                                .text_xs()
                                                                .min_w_0()
                                                                .truncate()
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child(summary),
                                                        )
                                                    },
                                                ),
                                        ),
                                        widths,
                                    ),
                                )
                                .child(
                                    ProcessSort::Cpu.cell(
                                        div()
                                            .text_right()
                                            .truncate()
                                            .rounded_sm()
                                            .bg(visual::icon(cx).opacity(cpu_fill))
                                            .when(process.cpu == 0., |cell| cell.text_color(muted))
                                            .map(|v|crate::monitor::mark_resource(v,process.pressure.level(),process.pressure.spike[0],cx)).child(format!("{:.1}%", process.cpu)),
                                        widths,
                                    ),
                                )
                                .child(
                                    ProcessSort::Memory.cell(
                                        h_flex()
                                            .justify_end()
                                            .gap_1()
                                            .overflow_hidden()
                                            .whitespace_nowrap()
                                            .rounded_sm()
                                            .bg(visual::usage_amber_meter().opacity(memory_fill))
                                            .map(|v|crate::monitor::mark_resource(v,crate::monitor::memory_level(process.memory_percent),process.pressure.spike[1],cx)).child(div().flex_none().child(memory_text))
                                            .when_some(memory_percent, |cell, percent| {
                                                cell.child(
                                                    div()
                                                        .flex_none()
                                                        .text_xs()
                                                        .text_color(cx.theme().muted_foreground)
                                                        .child(percent),
                                                )
                                            }),
                                        widths,
                                    ),
                                )
                                .child(
                                    ProcessSort::Pid.cell(
                                        div()
                                            .text_right()
                                            .truncate()
                                            .text_color(muted)
                                            .child(process.pid.to_string()),
                                        widths,
                                    ),
                                )
                                .child(
                                    ProcessSort::User
                                        .cell(div().truncate().child(process.user.clone()), widths),
                                )
                                .context_menu({
                                    let entity = entity.clone();
                                    let detail = process.clone();
                                    move |menu, _, cx| {
                                        entity.update(cx,|this,cx|{
                                            if let Some(state)=this.tool_states.get_mut(&tab_id){
                                                state.selected_process=Some((detail.pid,detail.started.clone()));
                                                cx.notify();
                                            }
                                        });
                                        let term_process = term_process.clone();
                                        let kill_process = kill_process.clone();
                                        let command_copy = command_copy.clone();
                                        menu.item(
                                            PopupMenuItem::new(t!("Process details")).on_click({
                                                let detail = detail.clone();
                                                let entity = entity.clone();
                                                move |_, window, cx| {
                                                    entity.update(cx, |this, cx| {
                                                        this.open_process_detail(false,tab_id, detail.clone(), window, cx);
                                                    });
                                                }
                                            }),
                                        )
                                        .item(
                                            PopupMenuItem::new(t!("Copy PID"))
                                                .icon(Icon::new(IconName::Copy))
                                                .on_click(move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui_kit::ClipboardItem::new_string(
                                                            pid.to_string(),
                                                        ),
                                                    );
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(t!("Copy command"))
                                                .icon(Icon::new(IconName::Copy))
                                                .on_click(move |_, _, cx| {
                                                    cx.write_to_clipboard(
                                                        gpui_kit::ClipboardItem::new_string(
                                                            command_copy.clone(),
                                                        ),
                                                    );
                                                }),
                                        )
                                        .separator()
                                        .item(
                                            PopupMenuItem::new(t!("Terminate"))
                                                .icon(Icon::new(IconName::X))
                                                .on_click({
                                                    let entity = entity.clone();
                                                    move |_, window, cx| {
                                                        entity.update(cx, |this, cx| {
                                                            this.signal_process(
                                                                tab_id,
                                                                term_process.clone(),
                                                                "TERM",
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                        )
                                        .item(
                                            PopupMenuItem::new(t!("Force kill"))
                                                .icon(Icon::new(IconName::Trash))
                                                .on_click({
                                                    let entity = entity.clone();
                                                    move |_, window, cx| {
                                                        entity.update(cx, |this, cx| {
                                                            this.signal_process(
                                                                tab_id,
                                                                kill_process.clone(),
                                                                "KILL",
                                                                window,
                                                                cx,
                                                            );
                                                        });
                                                    }
                                                }),
                                        )
                                    }
                                })
                                .into_any_element()
                        })),
                )
                .into_any_element()
        };
        div()
            .id("process-table")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .overflow_x_scroll()
            .child(content)
            .into_any_element()
    }

    fn render_network_table(
        &self,
        tab_id: usize,
        loading: bool,
        error: Option<String>,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(state) = self.tool_states.get(&tab_id) else {
            return div().into_any_element();
        };
        let filter = state
            .network_filter
            .as_ref()
            .map(|input| input.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();
        let mut groups = group_network_sockets(&state.network_snapshot.sockets);
        network_docker::attach(&mut groups, &state.published.bindings);
        if !filter.is_empty() {
            let matches = state
                .network_snapshot
                .sockets
                .iter()
                .filter(|s| {
                    s.remote.to_lowercase().contains(&filter)
                        || s.local.to_lowercase().contains(&filter)
                        || s.state.to_lowercase().contains(&filter)
                })
                .map(|s| (&s.protocol, s.pid, &s.process, socket_port(&s.local)))
                .collect::<std::collections::HashSet<_>>();
            groups.retain(|g| {
                g.protocol.contains(&filter)
                    || g.local.to_lowercase().contains(&filter)
                    || g.process.to_lowercase().contains(&filter)
                    || g.pid.to_string().contains(&filter)
                    || g.bindings
                        .iter()
                        .any(|b| b.name.to_lowercase().contains(&filter))
                    || !g.published_only
                        && matches.contains(&(
                            &g.protocol,
                            g.pid,
                            &g.process,
                            socket_port(&g.local),
                        ))
            });
        }
        let content = if let Some(error) = error {
            div()
                .p_3()
                .pl(px(visual::TOOL_CONTENT_LEFT))
                .text_xs()
                .text_color(cx.theme().danger)
                .child(error)
                .into_any_element()
        } else if groups.is_empty() {
            div()
                .p_3()
                .pl(px(visual::TOOL_CONTENT_LEFT))
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(if loading {
                    t!("Updating…")
                } else {
                    t!("No matching connections.")
                })
                .into_any_element()
        } else {
            let table = state
                .network_table
                .as_ref()
                .expect("network table initialized");
            table.update(cx, |table, cx| {
                if table.delegate().rows != groups {
                    let old = table.selected_row();
                    let next = old
                        .and_then(|i| table.delegate().rows.get(i))
                        .and_then(|g| groups.iter().position(|new| g.same_endpoint(new)));
                    table.delegate_mut().rows = groups;
                    if old != next {
                        if let Some(i) = next {
                            table.set_selected_row(i, cx)
                        } else {
                            table.clear_selection(cx)
                        }
                    }
                    cx.notify();
                }
            });
            div()
                .id("network-table-header")
                .test_support()
                .size_full()
                .child(
                    gpui_kit::component::table::DataTable::new(table)
                        .small()
                        .bordered(false),
                )
                .into_any_element()
        };
        v_flex()
            .id("network-table")
            .test_support()
            .flex_1()
            .min_h_0()
            .min_w_0()
            .when(state.network_snapshot.truncated, |d| {
                d.child(
                    div()
                        .pr_2()
                        .pl(px(visual::TOOL_CONTENT_LEFT))
                        .text_sm()
                        .text_color(cx.theme().warning)
                        .child(t!(
                            "Partial network snapshot. Totals include displayed sockets only."
                        )),
                )
            })
            .child(content)
            .into_any_element()
    }

    fn render_process_sort_button(
        &self,
        tab_id: usize,
        column: ProcessSort,
        selected: ProcessSort,
        descending: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let label = column.label();
        let numeric = matches!(
            column,
            ProcessSort::Pid | ProcessSort::Cpu | ProcessSort::Memory
        );
        Button::new(ElementId::Name(
            format!("process-sort-{}", column.id()).into(),
        ))
        .ghost()
        .xsmall()
        .px_0()
        .accessibility_label(label.clone())
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .when(numeric, |content| content.justify_end())
                .when(selected == column, |content| {
                    let arrow = if descending {
                        IconName::ArrowDown
                    } else {
                        IconName::ArrowUp
                    };
                    content.child(Icon::new(arrow).xsmall().flex_none())
                })
                .child(div().min_w_0().truncate().child(label)),
        )
        .when(selected == column, |this| {
            this.text_color(cx.theme().primary)
        })
        .when(column == ProcessSort::Cpu, |button| {
            button.tooltip(t!(
                "CPU uses recent samples when available, otherwise the remote ps value."
            ))
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.sort_processes(tab_id, column, cx);
        }))
        .w_full()
        .into_any_element()
    }

    fn render_host_detail(&self, host: &Host, cx: &mut Context<Self>) -> AnyElement {
        let auth = match &host.auth {
            AuthMethod::Password => t!("Password (encrypted vault)").into_owned(),
            AuthMethod::None => t!("No password: agent / default keys").into_owned(),
            AuthMethod::Key { .. } => t!("Private key configured").into_owned(),
            AuthMethod::Credential { id } => t!("Credential: {id}", id = id).into_owned(),
            AuthMethod::PendingSharedKey { name, .. } => {
                t!("Shared key: {name}", name = name).into_owned()
            }
            AuthMethod::PendingSyncedKey { .. } => t!("Shared key").into_owned(),
        };
        let group = host
            .group_id
            .as_ref()
            .and_then(|id| self.store.groups().ok()?.into_iter().find(|g| &g.id == id))
            .map(|g| g.name)
            .unwrap_or_else(|| t!("(no group)").into_owned());
        let jump = host
            .jump_host_id
            .as_ref()
            .and_then(|id| self.store.host(id).ok().flatten())
            .map(|h| h.name);
        let rule_count = self
            .store
            .forward_rules(&host.id)
            .map(|rules| rules.len())
            .unwrap_or(0);
        let connect_host = host.clone();
        let files_host = host.clone();
        let edit_host = host.clone();
        let edit_panel = self.host_panel.clone();
        let forwards_host = host.clone();

        v_flex()
            .id("host-details")
            .test_support()
            .w_full()
            .items_center()
            .justify_center()
            .gap_4()
            .child(self.host_panel.read(cx).detail_icon(&host, cx))
            .child(
                v_flex()
                    .items_center()
                    .gap_1()
                    .child(div().text_lg().child(host.name.clone()))
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(format!("{}@{}:{}", host.username, host.address, host.port)),
                    ),
            )
            .child(
                v_flex()
                    .gap_1()
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("Group: {group}", group = group))
                    .child(t!("Login: {auth}", auth = auth))
                    .when_some(jump, |this, jump| {
                        this.child(t!("Jump host: {jump}", jump = jump))
                    })
                    .when(rule_count > 0, |this| {
                        this.child(if rule_count == 1 {
                            t!("Forwarding: {count} rule", count = rule_count)
                        } else {
                            t!("Forwarding: {count} rules", count = rule_count)
                        })
                    }),
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("connect")
                            .primary()
                            .icon(IconName::Play)
                            .label(t!("Connect"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.close_dialog(cx);
                                this.open_terminal(connect_host.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("open-sftp")
                            .outline()
                            .icon(IconName::Folder)
                            .label(t!("Browse files"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.close_dialog(cx);
                                this.browse_host_files(files_host.clone(), cx);
                            })),
                    )
                    .child(
                        Button::new("edit-host")
                            .outline()
                            .icon(IconName::Pencil)
                            .label(t!("Edit"))
                            .on_click(move |_, window, cx| {
                                window.close_dialog(cx);
                                crate::host_dialog::open_for_edit(
                                    &edit_host,
                                    window,
                                    cx,
                                    edit_panel.clone(),
                                );
                            }),
                    )
                    .child(
                        Button::new("open-forwards")
                            .outline()
                            .icon(IconName::ArrowLeftRight)
                            .label(t!("Port forwarding"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                window.close_dialog(cx);
                                this.open_forwarding_manager(forwards_host.id.clone(), window, cx);
                            })),
                    ),
            )
            .into_any_element()
    }
}

/// Runs on the SSH runtime: connect, optionally through a jump chain.
async fn connect_host(
    host: &Host,
    auth: Auth,
    jumps: &[wqshell_ssh::JumpHop],
    kind: TabKind,
    target: Option<wqshell_ssh::TerminalStart>,
) -> anyhow::Result<ConnectOutcome> {
    match kind {
        TabKind::Terminal => wqshell_ssh::connect_terminal_at(
            jumps,
            &host.address,
            host.port,
            &host.username,
            auth,
            (80, 24),
            target,
        )
        .await
        .map(ConnectOutcome::Shell),
        TabKind::Sftp { .. } => {
            wqshell_sftp::connect_jumps(jumps, &host.address, host.port, &host.username, auth)
                .await
                .map(ConnectOutcome::Files)
        }
    }
}

fn format_forward_endpoint(host: &str, port: u16) -> String {
    let host = if host.is_empty() { "127.0.0.1" } else { host };
    if host.parse::<std::net::Ipv6Addr>().is_ok() {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn forward_rule_label(rule: &wqshell_hosts::ForwardRule) -> String {
    match rule.direction {
        ForwardDirection::Http => format!(
            "{} → {}",
            rule.listen_host,
            format_forward_endpoint(&rule.target_host, rule.target_port)
        ),
        ForwardDirection::Dynamic => format!("-D 127.0.0.1:{} · SOCKS5", rule.listen_port),
        ForwardDirection::Local => format!(
            "-L 127.0.0.1:{} → {}:{}",
            rule.listen_port, rule.target_host, rule.target_port
        ),
        ForwardDirection::Remote => {
            let listen_host = if rule.listen_host.is_empty() {
                "127.0.0.1"
            } else {
                &rule.listen_host
            };
            format!(
                "-R {listen_host}:{} → {}:{}",
                rule.listen_port, rule.target_host, rule.target_port
            )
        }
    }
}

fn process_container_section(
    owner: &WeakEntity<Workspace>,
    tab_id: usize,
    id: &str,
    inner_pid: Option<u32>,
    cx: &App,
) -> Div {
    let ws = owner.upgrade();
    let state = ws
        .as_ref()
        .and_then(|ws| ws.read(cx).tool_states.get(&tab_id));
    let runtime = state.and_then(|s| s.published.lookup(id, cx, s));
    let mut section = visual::detail_section(cx).child(visual::detail_heading(
        IconName::Box,
        runtime.map_or("Docker".to_owned(), |r| r.mode.clone()),
        cx,
    ));
    if let Some(r) = runtime {
        let item = r.item.clone();
        let source = owner.clone();
        section = section.child(
            h_flex()
                .gap_2()
                .child(
                    Button::new("process-container")
                        .small()
                        .label(item.name.clone())
                        .on_click(move |_, w, cx| {
                            network_docker::inspect(&source, tab_id, &item, true, w, cx)
                        }),
                )
                .child(div().flex_1().truncate().child(r.item.image.clone())),
        );
    } else {
        section = section.child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(if state.is_some_and(|s| s.published.is_pending()) {
                    t!("Loading Docker information")
                } else {
                    t!("Container unavailable on accessible Docker engines.")
                }),
        );
    }
    let copy = id.to_owned();
    section.child(
        h_flex()
            .gap_2()
            .child(
                Button::new("process-container-copy")
                    .small()
                    .ghost()
                    .icon(IconName::Copy)
                    .label(id[..12].to_owned())
                    .on_click(move |_, _, cx| {
                        cx.write_to_clipboard(ClipboardItem::new_string(copy.clone()))
                    }),
            )
            .when_some(inner_pid, |line, pid| {
                line.child(format!("{}  {pid}", t!("Container PID")))
            }),
    )
}
fn docker_group(raw: &str) -> Option<String> {
    for line in raw.lines() {
        let Some(path) = line.splitn(3, ':').nth(2) else {
            continue;
        };
        let mut prev = "";
        for part in path.split('/') {
            let id = if prev == "docker" {
                part
            } else {
                part.strip_prefix("docker-")
                    .and_then(|v| v.strip_suffix(".scope"))
                    .unwrap_or("")
            };
            if id.len() == 64 && id.bytes().all(|b| b.is_ascii_hexdigit()) {
                return Some(id.into());
            }
            prev = part;
        }
    }
    None
}
fn parse_processes(output: &str) -> Vec<ProcessInfo> {
    let groups: HashMap<_, _> = output
        .lines()
        .filter_map(|l| {
            let (pid, cg) = l.strip_prefix("---WQSHELL-CG---")?.split_once(' ')?;
            Some((pid, docker_group(cg)?))
        })
        .collect();
    let total_memory = parse_process_memory(
        output
            .lines()
            .find(|line| line.starts_with("---WQSHELL-MEM---")),
    );
    output
        .lines()
        .filter_map(|line| {
            if line.starts_with("---WQSHELL-") {
                return None;
            }
            if line.contains('\t') {
                let mut fields = line.splitn(7, '\t');
                let pid = fields.next()?;
                let (user, uids) = ProcessUids::parse(fields.next()?);
                let cpu = fields.next()?;
                let rss = fields.next()?;
                let started = fields.next()?;
                let name_or_command = fields.next()?;
                let command = fields.next();
                let system_name = command
                    .map(|_| name_or_command.trim())
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned);
                let command = command.unwrap_or(name_or_command);
                let memory = rss.parse::<u64>().ok()?.saturating_mul(1024);
                return Some(ProcessInfo {
                    docker_id: groups.get(pid).cloned(),
                    pressure: Default::default(),
                    pid: pid.parse().ok()?,
                    user: user.to_string(),
                    uids,
                    memory,
                    memory_percent: if total_memory > 0 {
                        memory as f64 * 100. / total_memory as f64
                    } else {
                        0.
                    } as f32,
                    cpu: cpu.parse().ok()?,
                    started: started.to_string(),
                    system_name,
                    command: command.to_string(),
                });
            }
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse::<u32>().ok()?;
            let user = fields.next()?.to_string();
            let cpu = fields.next()?.parse::<f32>().ok()?;
            let rss = fields.next()?.parse::<u64>().ok()?;
            let command = fields.collect::<Vec<_>>().join(" ");
            let memory = rss.saturating_mul(1024);
            Some(ProcessInfo {
                docker_id: None,
                pressure: Default::default(),
                uids: Default::default(),
                pid,
                user,
                memory,
                memory_percent: if total_memory > 0 {
                    memory as f64 * 100. / total_memory as f64
                } else {
                    0.
                } as f32,
                cpu,
                started: String::new(),
                system_name: None,
                command,
            })
        })
        .take(32768)
        .collect()
}

fn parse_process_memory(line: Option<&str>) -> u64 {
    line.and_then(|line| line.trim().strip_prefix("---WQSHELL-MEM---"))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0)
}

pub(crate) fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

fn split_directory(output: &str) -> Option<String> {
    output
        .strip_suffix('\n')
        .filter(|path| path.starts_with('/') && !path.chars().any(char::is_control))
        .map(str::to_owned)
}

fn terminal_directory_command(path: &str) -> String {
    format!("cd -- {}", shell_quote(path))
}

struct ProcessDetail {
    docker_id: Option<String>,
    inner_pid: Option<u32>,
    fields: [String; 12],
    command: String,
}

impl ProcessDetail {
    fn parse(output: &str) -> Option<Self> {
        let (fields, command) = output.split_once("\n---WQSHELL-COMMAND---\n")?;
        let (fields, metadata) = fields
            .split_once("\n---WQSHELL-CG---\n")
            .unwrap_or((fields, ""));
        let fields = fields
            .split('\n')
            .map(|field| field.trim().to_owned())
            .collect::<Vec<_>>()
            .try_into()
            .ok()?;
        Some(Self {
            fields,
            docker_id: docker_group(metadata),
            inner_pid: metadata.lines().next().and_then(|v| v.parse().ok()),
            command: command.trim_end_matches('\n').to_owned(),
        })
    }

    fn field(&self, index: usize) -> Option<&str> {
        let value = self.fields[index].as_str();
        (!value.is_empty() && value != "?").then_some(value)
    }
}

fn format_process_start(raw: &str) -> String {
    chrono::NaiveDateTime::parse_from_str(raw, "%a %b %e %T %Y")
        .map(|time| time.format("%Y-%m-%d %H:%M:%S").to_string())
        .unwrap_or_else(|_| raw.to_owned())
}

fn process_state_label(state: &str) -> String {
    let label = match state.as_bytes().first() {
        Some(b'R') => t!("Process running"),
        Some(b'S') => t!("Process sleeping"),
        Some(b'D') => t!("Process uninterruptible sleep"),
        Some(b'I') => t!("Process idle"),
        Some(b'T' | b't') => t!("Process stopped"),
        Some(b'Z') => t!("Process zombie"),
        _ => return state.to_owned(),
    };
    format!("{label} ({state})")
}

fn process_detail_command(process: &ProcessInfo) -> String {
    format!(
        r#"export LC_ALL=C
pid={pid}
pfield() {{ ps -ww -p "$1" -o "$2=" 2>/dev/null; }}
identity() {{
  if [ -r /proc/$pid/stat ]; then
    stat=$(cat "/proc/$pid/stat" 2>/dev/null) || return 1
    stat=${{stat##*) }}
    set -- $stat
    printf '%s' "${{20}}"
  else
    ps -p "$pid" -o lstart= 2>/dev/null | tr '\n\t' '  ' | sed 's/^ *//;s/ *$//'
  fi
}}
expected={expected}
[ -n "$expected" ] && [ "$(identity)" = "$expected" ] || exit 3
parent=$(pfield "$pid" ppid | tr -d ' ')
case $parent in
  ''|0|*[!0-9]*) parent_name= ;;
  *) name=$(pfield "$parent" comm); parent_name="$parent"
     [ -z "$name" ] || parent_name="$name ($parent)" ;;
esac
started=$(pfield "$pid" lstart)
elapsed=$(pfield "$pid" etime)
state=$(pfield "$pid" stat || pfield "$pid" state)
cpu_time=$(pfield "$pid" time)
vsz=$(pfield "$pid" vsz)
threads=$(pfield "$pid" nlwp || awk '/^Threads:/ {{print $2}}' "/proc/$pid/status" 2>/dev/null)
tty=$(pfield "$pid" tty)
priority=$(pfield "$pid" pri)
nice=$(pfield "$pid" nice)
counts=$(ps -axo pid=,ppid= 2>/dev/null) || counts=
children=
descendants=
if [ -n "$counts" ]; then
  set -- $(printf '%s\n' "$counts" | awk -v root="$pid" '
    {{ parent[$1]=$2; next_child[$1]=first[$2]; first[$2]=$1 }}
    END {{
      if (!(root in parent)) exit
      for (p=first[root]; p && !direct_seen[p]++; p=next_child[p]) direct++
      queue[1]=root; seen[root]=1; tail=1
      for (i=1; i<=tail; i++)
        for (p=first[queue[i]]; p && !seen[p]++; p=next_child[p]) queue[++tail]=p
      print direct+0, tail-1
    }}')
  children=$1
  descendants=$2
fi
command=
if [ -r /proc/$pid/cmdline ]; then
  command=$(tr '\000' ' ' < "/proc/$pid/cmdline")
  command=${{command% }}
fi
[ -n "$command" ] || command=$(pfield "$pid" args)
cg=$(cat /proc/$pid/cgroup 2>/dev/null || :)
inner=$(awk '/^NSpid:/ && NF>2 {{print $NF}}' /proc/$pid/status 2>/dev/null || :)
[ "$(identity)" = "$expected" ] || exit 3
printf '%s\n' "$parent_name" "$state" "$started" "$elapsed" "$cpu_time" "$vsz" \
  "$threads" "$tty" "$priority" "$nice" "$children" "$descendants" '---WQSHELL-CG---' "$inner" "$cg" '---WQSHELL-COMMAND---' "$command"
"#,
        pid = process.pid,
        expected = shell_quote(process.started.trim()),
    )
}

fn process_signal_command(process: &ProcessInfo, signal: &str) -> String {
    let signal = match signal {
        "KILL" => "KILL",
        _ => "TERM",
    };
    format!(
        r#"export LC_ALL=C
pid={pid}
[ "$pid" -gt 1 ] 2>/dev/null || {{ echo 'Refusing to signal PID 0 or 1.' >&2; exit 2; }}
if [ -r /proc/$pid/stat ]; then
  stat=$(cat /proc/$pid/stat 2>/dev/null) || exit 4
  stat=${{stat##*) }}
  set -- $stat
  current=${{20}}
else
  current=$(ps -p "$pid" -o lstart= 2>/dev/null | tr '\n' ' ')
fi
[ "$current" = {expected} ] || {{ echo 'The process start time changed; refusing to signal it.' >&2; exit 3; }}
kill -{signal} "$pid"
"#,
        pid = process.pid,
        expected = shell_quote(process.started.trim()),
        signal = signal,
    )
}

type ProcessOrder = HashMap<u32, (String, usize)>;

fn held_rows<'a>(rows: Vec<&'a ProcessInfo>, order: &ProcessOrder) -> Vec<Option<&'a ProcessInfo>> {
    let mut slots = vec![None; order.len()];
    for process in rows {
        if let Some((_, i)) = order
            .get(&process.pid)
            .filter(|(start, _)| start == &process.started)
        {
            slots[*i] = Some(process);
        } else {
            slots.push(Some(process));
        }
    }
    slots
}

fn compare_processes(left: &ProcessInfo, right: &ProcessInfo, sort: ProcessSort) -> Ordering {
    match sort {
        ProcessSort::Pid => left.pid.cmp(&right.pid),
        ProcessSort::User => left.user.cmp(&right.user),
        ProcessSort::Memory => left.memory.cmp(&right.memory),
        ProcessSort::Cpu => left.cpu.partial_cmp(&right.cpu).unwrap_or(Ordering::Equal),
        ProcessSort::Command => left.name().cmp(right.name()),
    }
}

fn process_snapshot_command(pid: Option<u32>) -> String {
    let selection = pid.map_or_else(
        || "if [ -r /proc/self/stat ]; then set -- -eww; else set -- -axww; fi".to_string(),
        |pid| format!("set -- -ww -p {pid}"),
    );
    let script = concat!(
        r#"export LC_ALL=C
if [ -r /proc/meminfo ]; then
  mem=$(awk '/MemTotal/ { printf "%.0f", $2 * 1024 }' /proc/meminfo 2>/dev/null)
elif command -v sysctl >/dev/null 2>&1; then
  mem=$(sysctl -n hw.memsize 2>/dev/null)
else
  mem=0
fi
printf '%s\n' "---WQSHELL-MEM---${mem:-0}"
if [ -r /proc/self/stat ]; then
  # Numeric UIDs avoid blocking on directory services. Read start ticks in
  # the same awk process, including on hosts with thousands of PIDs.
  pagesize=$(getconf PAGESIZE 2>/dev/null || echo 4096)
  if ps -p $$ -o uid=,pcpu=,rss= >/dev/null 2>&1; then
    ps "$@" -o pid=,uid=,pcpu=,rss=,args=
  else
    # BusyBox ps lacks pcpu. Live CPU samples replace the placeholder.
    ps -o pid,user,rss,args | awk 'NR>1 { sub(/[^ ]+ +[^ ]+ +/, "&0 "); print }'
  fi | awk -v pagesize="$pagesize" '
"#,
        include_str!("process_users.awk"),
        r#"
    $1 ~ /^[0-9]+$/ && NF>=4 {
      pid=$1
      path="/proc/" pid "/stat"
      ok=(getline line < path)
      close(path)
      if (ok<=0) next
      name=line
      sub(/^[0-9]+ \(/, "", name)
      sub(/\) [^)]*$/, "", name)
      sub(/^.*\) /, "", line)
      if (split(line, stat, " ")<22 || stat[20]!~/^[0-9]+$/) next
      user=$2
      cpu=$3
      # BusyBox can print RSS with unit suffixes. Use the same pages as the monitor.
      rss=sprintf("%.0f", stat[22]*pagesize/1024)
      sub(/^[ \t]*/, "")
      for (i=1;i<=4;i++) sub(/^[^ \t]+[ \t]*/, "")
      gsub(/\t/, " ", name)
      gsub(/\t/, " ")
      group="/proc/" pid "/cgroup"
      while ((getline cg < group)>0) {
        if (cg ~ /\/docker[-\/][a-f0-9]+/) {print "---WQSHELL-CG---" pid " " cg;break}
      }
      close(group)
      record_user(pid,user,pid "\t",sprintf("\t%s\t%s\t%s\t%s\t%s",cpu,rss,stat[20],name,substr($0,1,4096)))
      if (++count>=32768) exit
    }
    END { if (!count) exit 1 }'
else
  # Keep the original spacing of lstart for PID reuse checks.
  ps "$@" -o pid=,user=,pcpu=,rss=,lstart=,args= | awk '
    $1 ~ /^[0-9]+$/ && NF>=9 {
      pid=$1; user=$2; cpu=$3; rss=$4
      sub(/^[ \t]*/, "")
      for (i=1;i<=4;i++) sub(/^[^ \t]+[ \t]*/, "")
      started=substr($0,1,24)
      cmd=substr($0,25,4096)
      sub(/^[ \t]*/, "", cmd)
      gsub(/\t/, " ", cmd)
      printf "%s\t%s\t%s\t%s\t%s\t\t%s\n",pid,user,cpu,rss,started,cmd
      if (++count>=32768) exit
    }
    END { if (!count) exit 1 }'
fi
"#
    );
    format!("{selection}\n{script}")
}

fn remote_tool_command(kind: ToolKind) -> String {
    match kind {
        ToolKind::Command => crate::command_store::HISTORY_COMMAND.into(),
        ToolKind::Processes => process_snapshot_command(None),
        ToolKind::Network => r#"export LC_ALL=C
m() { printf '%s\n' "---WQSHELL-$1---"; }
s=''
if command -v ss >/dev/null 2>&1; then
  s=$({ ss -tunapiH 2>/dev/null || ss -tunapi 2>/dev/null; } | head -n 40002)
fi
if [ -n "$s" ]; then
  m SS
  if command -v awk >/dev/null 2>&1; then
    printf '%s\n' "$s" | awk '/^[ \t]/ { o=""; for (i=1; i<=NF; i++) if ($i ~ /^(bytes_(acked|received|sent)|rtt|retrans):/) o=o " " $i; print "\t" o; next } { print }'
  else
    printf '%s\n' "$s"
  fi
elif [ -r /proc/net/tcp ]; then
  m TCP; cat /proc/net/tcp 2>/dev/null
  m TCP6; cat /proc/net/tcp6 2>/dev/null
  m UDP; cat /proc/net/udp 2>/dev/null
  m UDP6; cat /proc/net/udp6 2>/dev/null
  m FD; ls -l /proc/[0-9]*/fd/ 2>/dev/null | grep -E ':$|socket:'
  m COMM
  for file in /proc/[0-9]*/comm; do
    pid=${file#/proc/}; pid=${pid%/comm}
    printf '%s ' "$pid"; cat "$file" 2>/dev/null
  done
elif command -v netstat >/dev/null 2>&1; then
  m NETSTAT
  { netstat -an -p tcp; netstat -an -p udp; } 2>/dev/null | head -n 20002
fi
m END
"#
        .to_string(),
        _ => unreachable!("only process and network tools use fixed commands"),
    }
}

fn parse_network_snapshot(output: &str) -> NetworkSnapshot {
    let mut sections: HashMap<&str, String> = HashMap::new();
    let mut section = "";
    for line in output.lines() {
        if let Some(name) = line
            .strip_prefix("---WQSHELL-")
            .and_then(|line| line.strip_suffix("---"))
        {
            section = name;
            sections.entry(section).or_default();
        } else if !section.is_empty() {
            sections.entry(section).or_default().push_str(line);
            sections.entry(section).or_default().push('\n');
        }
    }
    let mut snapshot = NetworkSnapshot::default();
    if let Some(ss) = sections.get("SS") {
        snapshot.sockets = parse_ss_sockets(ss);
    } else if sections.contains_key("TCP") || sections.contains_key("TCP6") {
        let owners =
            parse_socket_owners(sections.get("FD").map(String::as_str).unwrap_or_default());
        let names =
            parse_process_names(sections.get("COMM").map(String::as_str).unwrap_or_default());
        for name in ["TCP", "TCP6", "UDP", "UDP6"] {
            let proto = name.trim_end_matches('6').to_lowercase();
            for (mut socket, inode) in parse_proc_sockets(
                sections.get(name).map(String::as_str).unwrap_or_default(),
                &proto,
            ) {
                if let Some(pid) = owners.get(&inode) {
                    socket.pid = *pid;
                }
                socket.process = names.get(&socket.pid).cloned().unwrap_or_default();
                snapshot.sockets.push(socket);
            }
        }
    } else if let Some(netstat) = sections.get("NETSTAT") {
        snapshot.sockets = parse_netstat_sockets(netstat);
    }
    snapshot.truncated = snapshot.sockets.len() > 20000
        || sections
            .get("SS")
            .is_some_and(|s| s.lines().count() >= 40002)
        || sections
            .get("NETSTAT")
            .is_some_and(|s| s.lines().count() >= 20002);
    snapshot.sockets.truncate(20000);
    snapshot
}

fn parse_ss_sockets(output: &str) -> Vec<SocketInfo> {
    let mut sockets = Vec::new();
    let mut current: Option<SocketInfo> = None;
    for line in output.lines() {
        if line.starts_with([' ', '\t']) {
            if let Some(socket) = &mut current {
                for field in line.split_whitespace() {
                    let Some((name, value)) = field.split_once(':') else {
                        continue;
                    };
                    match name {
                        "rtt" => {
                            socket.metrics.rtt_us = value
                                .split('/')
                                .next()
                                .and_then(|ms| ms.parse::<f64>().ok())
                                .filter(|ms| ms.is_finite() && *ms >= 0.)
                                .map(|ms| (ms * 1000.).round() as u64)
                        }
                        "retrans" => {
                            socket.metrics.retrans =
                                value.rsplit('/').next().and_then(|v| v.parse().ok())
                        }
                        "bytes_received" => {
                            if let Ok(n) = value.parse() {
                                socket.received = n;
                                socket.metrics.received_known = true;
                            }
                        }
                        "bytes_sent" => {
                            if let Ok(n) = value.parse() {
                                socket.sent = n;
                                socket.metrics.sent_known = true;
                            }
                        }
                        "bytes_acked" if !socket.metrics.sent_known => {
                            if let Ok(n) = value.parse::<u64>() {
                                socket.sent = n.saturating_sub(1);
                                socket.metrics.sent_known = true;
                            }
                        }
                        _ => {}
                    }
                }
            }
            continue;
        }
        if let Some(socket) = current.take() {
            sockets.push(socket);
        }
        let fields = line.split_whitespace().collect::<Vec<_>>();
        if fields.len() < 6 || !matches!(fields[0], "tcp" | "udp") {
            continue;
        }
        let mut socket = SocketInfo {
            metrics: SocketMetrics {
                recv_q: fields[2].parse().ok(),
                send_q: fields[3].parse().ok(),
                ..Default::default()
            },
            protocol: fields[0].into(),
            local: fields[4].into(),
            remote: fields[5].into(),
            state: fields[1].into(),
            pid: 0,
            process: String::new(),
            sent: 0,
            received: 0,
        };
        if let Some(index) = line.find("users:((") {
            let users = &line[index..];
            let mut rest = users;
            while let Some(start) = rest.find("\",pid=") {
                let name_start = rest[..start].rfind('"').map(|index| index + 1).unwrap_or(0);
                let name = &rest[name_start..start];
                rest = &rest[start + 6..];
                let digits = rest
                    .chars()
                    .take_while(char::is_ascii_digit)
                    .collect::<String>();
                let Ok(pid) = digits.parse::<u32>() else {
                    continue;
                };
                if socket.pid == 0 || pid < socket.pid {
                    socket.pid = pid;
                    socket.process = name.replace("\\\"", "\"");
                }
            }
        }
        current = Some(socket);
    }
    if let Some(socket) = current {
        sockets.push(socket);
    }
    sockets
}

fn parse_socket_owners(output: &str) -> HashMap<u64, u32> {
    let mut owners = HashMap::new();
    let mut pid = 0u32;
    for line in output.lines() {
        let line = line.trim();
        if line.starts_with("/proc/") && line.ends_with(':') {
            pid = line
                .strip_prefix("/proc/")
                .and_then(|line| line.split('/').next())
                .and_then(|pid| pid.parse().ok())
                .unwrap_or(0);
        } else if let Some(index) = line.find("socket:[") {
            let Some(inode) = line[index + 8..]
                .split(']')
                .next()
                .and_then(|inode| inode.parse::<u64>().ok())
            else {
                continue;
            };
            let entry = owners.entry(inode).or_insert(pid);
            *entry = (*entry).min(pid);
        }
    }
    owners
}

fn parse_process_names(output: &str) -> HashMap<u32, String> {
    output
        .lines()
        .filter_map(|line| {
            let (pid, name) = line.split_once(' ')?;
            Some((pid.parse::<u32>().ok()?, name.trim().to_string()))
        })
        .collect()
}

fn proc_state(state: &str, udp: bool) -> String {
    if udp {
        return if state == "01" { "ESTAB" } else { "UNCONN" }.into();
    }
    match state {
        "01" => "ESTAB",
        "02" => "SYN-SENT",
        "03" => "SYN-RECV",
        "04" => "FIN-WAIT-1",
        "05" => "FIN-WAIT-2",
        "06" => "TIME-WAIT",
        "07" => "CLOSE",
        "08" => "CLOSE-WAIT",
        "09" => "LAST-ACK",
        "0A" => "LISTEN",
        "0B" => "CLOSING",
        _ => state,
    }
    .into()
}

fn parse_proc_addr(value: &str) -> Option<String> {
    let (host, port) = value.split_once(':')?;
    let port = u16::from_str_radix(port, 16).ok()?;
    if host.len() == 8 {
        let value = u32::from_str_radix(host, 16).ok()?;
        return Some(format!(
            "{}:{port}",
            std::net::Ipv4Addr::from(value.to_le_bytes())
        ));
    }
    if host.len() == 32 {
        let mut bytes = [0u8; 16];
        for (index, chunk) in host.as_bytes().as_chunks::<8>().0.iter().enumerate() {
            let chunk = std::str::from_utf8(chunk).ok()?;
            let value = u32::from_str_radix(chunk, 16).ok()?.to_le_bytes();
            bytes[index * 4..index * 4 + 4].copy_from_slice(&value);
        }
        return Some(format!("[{}]:{port}", std::net::Ipv6Addr::from(bytes)));
    }
    None
}

fn parse_proc_sockets(output: &str, proto: &str) -> Vec<(SocketInfo, u64)> {
    output
        .lines()
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            if fields.len() < 10 || !fields[0].ends_with(':') {
                return None;
            }
            let inode = fields[9].parse::<u64>().ok()?;
            Some((
                SocketInfo {
                    metrics: SocketMetrics {
                        recv_q: fields[4]
                            .split_once(':')
                            .and_then(|(_, n)| u64::from_str_radix(n, 16).ok()),
                        send_q: fields[4]
                            .split_once(':')
                            .and_then(|(n, _)| u64::from_str_radix(n, 16).ok()),
                        ..Default::default()
                    },
                    protocol: proto.into(),
                    local: parse_proc_addr(fields[1])?,
                    remote: parse_proc_addr(fields[2])?,
                    state: proc_state(fields[3], proto == "udp"),
                    pid: 0,
                    process: String::new(),
                    sent: 0,
                    received: 0,
                },
                inode,
            ))
        })
        .collect()
}

fn group_network_sockets<'a>(
    sockets: impl IntoIterator<Item = &'a SocketInfo>,
) -> Vec<NetworkGroup> {
    let mut grouped = HashMap::<(String, u32, String, String), NetworkGroup>::new();
    for socket in sockets {
        let port = socket_port(&socket.local).to_string();
        let group = grouped
            .entry((
                socket.protocol.clone(),
                socket.pid,
                socket.process.clone(),
                port,
            ))
            .or_insert_with(|| NetworkGroup {
                protocol: socket.protocol.clone(),
                pid: socket.pid,
                process: socket.process.clone(),
                local: socket.local.clone(),
                ..NetworkGroup::default()
            });
        let listening = matches!(socket.state.as_str(), "LISTEN" | "UNCONN");
        if listening {
            group.bound.insert(socket.local.clone());
            if socket.state == "LISTEN" && socket.protocol.eq_ignore_ascii_case("tcp") {
                group.listeners.insert(socket.local.clone());
            }
            group.listening = true;
            group.local = socket.local.clone();
        }
        let remote_host = socket_host(&socket.remote);
        if !listening && !matches!(remote_host, "*" | "0.0.0.0" | "::") {
            group.remote_hosts.insert(remote_host.to_string());
        }
        if !listening {
            group.connections += 1;
        }
        group.sent = group.sent.saturating_add(socket.sent);
        group.received = group.received.saturating_add(socket.received);
    }
    let mut groups = grouped.into_values().collect::<Vec<_>>();
    groups.sort_by(|left, right| {
        right
            .listening
            .cmp(&left.listening)
            .then_with(|| left.protocol.cmp(&right.protocol))
            .then_with(|| {
                socket_port(&left.local)
                    .parse::<u16>()
                    .unwrap_or(0)
                    .cmp(&socket_port(&right.local).parse::<u16>().unwrap_or(0))
            })
            .then_with(|| left.pid.cmp(&right.pid))
    });
    groups
}

fn socket_host(address: &str) -> &str {
    if let Some(host) = address.strip_prefix('[') {
        return host.split_once(']').map_or(host, |(host, _)| host);
    }
    address.rsplit_once(':').map_or(address, |(host, _)| host)
}

fn socket_port(address: &str) -> &str {
    if address.starts_with('[') {
        return address.split_once("]:").map_or("*", |(_, port)| port);
    }
    address.rsplit_once(':').map_or("*", |(_, port)| port)
}

fn parse_netstat_addr(value: &str) -> String {
    if value == "*.*" {
        return "*".into();
    }
    let Some((host, port)) = value.rsplit_once('.') else {
        return value.into();
    };
    if host == "*" {
        return format!("*:{port}");
    }
    if host.contains(':') {
        format!("[{host}]:{port}")
    } else {
        format!("{host}:{port}")
    }
}

fn parse_netstat_sockets(output: &str) -> Vec<SocketInfo> {
    output
        .lines()
        .filter_map(|line| {
            let fields = line.split_whitespace().collect::<Vec<_>>();
            if fields.len() < 5
                || !matches!(fields[0], "tcp" | "tcp4" | "tcp6" | "udp" | "udp4" | "udp6")
            {
                return None;
            }
            let protocol = if fields[0].starts_with("tcp") {
                "tcp"
            } else {
                "udp"
            };
            let state = fields
                .get(5)
                .copied()
                .filter(|state| !state.is_empty())
                .unwrap_or(if protocol == "udp" { "UNCONN" } else { "" });
            let pid = fields
                .iter()
                .skip(6)
                .find_map(|field| field.parse::<u32>().ok())
                .unwrap_or(0);
            Some(SocketInfo {
                metrics: SocketMetrics {
                    recv_q: fields[1].parse().ok(),
                    send_q: fields[2].parse().ok(),
                    ..Default::default()
                },
                protocol: protocol.into(),
                local: parse_netstat_addr(fields[3]),
                remote: parse_netstat_addr(fields[4]),
                state: state.into(),
                pid,
                process: String::new(),
                sent: 0,
                received: 0,
            })
        })
        .collect()
}

async fn await_remote_output(
    receiver: tokio::sync::oneshot::Receiver<anyhow::Result<String>>,
    timer: Task<()>,
) -> anyhow::Result<String> {
    let output = tokio::select! {
        result = receiver => match result {
            Ok(Ok(output)) => output,
            Ok(Err(err)) => return Err(err),
            Err(_) => bail!("the remote command channel was closed"),
        },
        _ = timer => bail!("the remote command timed out"),
    };
    Ok(output)
}

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        crate::update::ui::prompt_if_critical(window, cx);
        self.schedule_sessions(window.is_visible(), cx);
        *self.tab_drop_layout.borrow_mut() = TabDropLayout::default();
        let main = v_flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .map(|this| {
                if !self.tabs.iter().any(|tab| tab.kind == TabKind::Terminal) {
                    let drop_layout = self.tab_drop_layout.clone();
                    let this = this.relative().child(
                        canvas(
                            move |bounds, _, _| drop_layout.borrow_mut().bar = Some(bounds),
                            |_, _, _, _| {},
                        )
                        .absolute()
                        .size_full(),
                    );
                    let this = this
                        .drag_over::<SessionTabDrag>(|style, _, _, cx| {
                            style.bg(visual::selected(cx))
                        })
                        .on_drop(cx.listener(|this, drag: &SessionTabDrag, window, cx| {
                            this.drop_session(drag, None, window, cx);
                        }));
                    let this = this.child(
                        h_flex()
                            .h(px(TOP_BAR_HEIGHT))
                            .flex_none()
                            .items_center()
                            .border_b_1()
                            .border_color(visual::divider(cx))
                            .when(
                                self.macos_top_bar
                                    && !self.sidebar_visible()
                                    && !window.is_fullscreen(),
                                |bar| bar.pl(px(80.)),
                            )
                            .when(!self.sidebar_visible(), |bar| {
                                bar.child(self.sidebar_toggle(cx))
                            })
                            .when(self.showing_home_tab(), |bar| {
                                bar.child(self.home_controls(cx))
                            })
                            .child(
                                div()
                                    .flex_1()
                                    .h_full()
                                    .window_control_area(WindowControlArea::Drag),
                            )
                            .child(
                                h_flex()
                                    .gap_1()
                                    .px_2()
                                    .items_center()
                                    .when(self.show_forwarding_button, |bar| {
                                        bar.child(self.forwarding_button(cx)).child(
                                            div().h(px(14.)).w(px(1.)).bg(visual::divider(cx)),
                                        )
                                    })
                                    .child(self.quick_popover(cx)),
                            )
                            .when(
                                cfg!(target_os = "windows") && !window.is_fullscreen(),
                                |bar| bar.child(windows_caption_controls(window, cx)),
                            ),
                    );
                    this.child(self.render_home(window, cx))
                } else {
                    this.when(self.macos_top_bar && !self.sidebar_visible(), |main| {
                        main.child(
                            TitleBar::new()
                                .bg(visual::canvas(cx))
                                .border_color(visual::divider(cx)),
                        )
                    })
                    .child(self.render_tab_bar(window, cx))
                    .child(if self.active_tab.is_none() {
                        self.render_home(window, cx)
                    } else {
                        self.render_tab_content(window, cx)
                    })
                }
            })
            .into_any_element();

        let on_settings =
            cx.listener(|this, _: &OpenSettings, window, cx| this.open_settings(window, cx));
        let on_close = cx.listener(|this, _: &CloseTab, w, cx| {
            if this.active_tab.is_none() {
                this.close_home(cx);
            } else if let Some(index) = this.active_tab {
                this.request_close(index, w, cx);
            }
        });
        let on_next = cx.listener(|this, _: &NextTab, _, cx| this.cycle_tab(1, cx));
        let on_previous = cx.listener(|this, _: &PreviousTab, _, cx| this.cycle_tab(-1, cx));
        let on_history = cx
            .listener(|this, _: &CommandHistory, window, cx| this.show_command_history(window, cx));
        let on_split =
            cx.listener(|this, _: &ToggleTerminalSplit, _, cx| this.toggle_terminal_split(cx));
        let on_fullscreen = cx.listener(|this, _: &ToggleTerminalFullscreen, _, cx| {
            this.toggle_terminal_fullscreen(cx);
        });
        h_flex()
            .size_full()
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(Self::finish_tab_drag_outside),
            )
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, _, _| {
                    this.dragged_tab.set(None);
                }),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && this.active_tab.is_none()
                    && !window.has_active_dialog(cx) && this.dragged_tab.get().is_none()
                {
                    let panel = &this.host_panel;
                    panel.update(cx, |panel, cx| panel.clear_selection(cx));
                    cx.notify();
                }
                if event.keystroke.key == "escape"
                    && this.dragged_tab.take().is_some()
                    && cx.stop_active_drag(window)
                {
                    cx.stop_propagation();
                }
            }))
            .key_context(WORKSPACE_CONTEXT)
            .on_action(on_settings)
            .on_action(cx.listener(|this, _: &OpenHttpForwardSettings, window, cx| {
                this.open_settings_section(Some(settings_dialog::SettingsSection::PortForwarding), window, cx);
            }))
            .on_action(cx.listener(|this, _: &crate::shortcuts::OpenHomeTab, window, cx| {
                if !window.has_active_dialog(cx) { this.show_home(window, cx); }
            }))
            .on_action(on_close).on_action(cx.listener(|this,_:&crate::shortcuts::ReopenTab,w,cx|this.reopen(w,cx)))
            .on_action(on_next)
            .on_action(on_previous)
            .on_action(cx.listener(|this, _: &crate::shortcuts::QuickConnect, w, cx| {
                this.quick_picker(None, w, cx)
            }))
            .on_action(on_history)
            .on_action(on_split)
            .on_action(on_fullscreen)
            .items_stretch()
            .bg(visual::canvas(cx))
            .text_color(cx.theme().foreground)
            .child(if !self.sidebar_visible() {
                main
            } else {
                h_resizable("workspace-horizontal-split")
                    .with_state(&self.workspace_split)
                    .on_resize({
                        let workspace = cx.entity().downgrade();
                        move |split, window, cx| {
                            if let Some(width) = split.read(cx).sizes().first().copied() {
                                let _ = workspace.update(cx, |this, cx| {
                                    this.sidebar_layout.width = width.as_f32().round() as u32;
                                    this.save_sidebar_layout(window, cx);
                                });
                            }
                        }
                    })
                    .child(
                        resizable_panel()
                            .flex_none()
                            .size(px(self.sidebar_layout.width as f32))
                            .size_range(px(220.)..px(540.))
                            .child(
                                v_flex()
                                    .id("connection-sidebar")
                                    .test_support()
                                    .size_full()
                                    .bg(visual::sidebar(cx))
                                    .when(!self.macos_top_bar, |sidebar| {
                                        sidebar.child(
                                            h_flex()
                                                .id("sidebar-titlebar")
                                                .test_support()
                                                .h(px(TOP_BAR_HEIGHT))
                                                .flex_none()
                                                .px_3()
                                                .bg(visual::canvas(cx))
                                                .border_b_1()
                                                .border_color(visual::divider(cx))
                                                .child(div().id("sidebar-app-name").test_support().text_sm().child("WqShell"))
                                                .child(div().flex_1().h_full().window_control_area(WindowControlArea::Drag))
                                                .child(self.sidebar_toggle(cx)),
                                        )
                                    })
                                    .when(self.macos_top_bar, |sidebar| {
                                        sidebar.child(
                                            div()
                                                .id("sidebar-titlebar")
                                                .test_support()
                                                .flex_none()
                                                .child(
                                                    TitleBar::new()
                                                        .h(px(TOP_BAR_HEIGHT))
                                                        .bg(visual::canvas(cx))
                                                        .border_color(visual::divider(cx))
                                                        .child(
                                                            h_flex().flex_1().items_center().justify_between()
                                                                .child(div()
                                                                .id("sidebar-app-name")
                                                                .test_support()
                                                                .aria_label("WqShell")
                                                                .text_sm()
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child("WqShell"))
                                                                .child(self.sidebar_toggle(cx)),
                                                        ),
                                                ),
                                        )
                                    })
                                    .child(
                                        v_flex().flex_1().min_h_0()
                                            .when(self.sidebar_layout.hosts_hidden, |sidebar| {
                                                sidebar.child(div().flex_1().min_h_0().child(self.monitor.clone()))
                                                    .child(self.host_panel.clone())
                                            })
                                            .when(self.sidebar_layout.monitor_hidden, |sidebar| {
                                                sidebar.child(div().id("connections-panel").test_support()
                                                    .flex_1().min_h_0().child(self.host_panel.clone()))
                                            })
                                            .when(!self.sidebar_layout.hosts_hidden && !self.sidebar_layout.monitor_hidden, |sidebar| {
                                                sidebar.child(
                                                    v_resizable("connection-sidebar-split")
                                                        .with_state(&self.sidebar_split)
                                                        .on_resize({
                                                            let workspace = cx.entity().downgrade();
                                                            move |split, window, cx| {
                                                                if let Some(height) = split.read(cx).sizes().first().copied() {
                                                                    let _ = workspace.update(cx, |this, cx| {
                                                                        this.sidebar_layout.monitor_height = height.as_f32().round() as u32;
                                                                        this.save_sidebar_layout(window, cx);
                                                                    });
                                                                }
                                                            }
                                                        })
                                                        .child(resizable_panel()
                                                            .size(px(self.sidebar_layout.monitor_height as f32))
                                                            .size_range(px(240.)..Pixels::MAX)
                                                            .child(self.monitor.clone()))
                                                        .child(resizable_panel()
                                                            .size(px(360.))
                                                            .size_range(px(240.)..Pixels::MAX)
                                                            .child(v_flex()
                                                                .id("connections-panel")
                                                                .test_support()
                                                                .size_full()
                                                                .child(div().flex_1().min_h_0().child(self.host_panel.clone())))),
                                                )
                                            }),
                                    ),
                            ),
                    )
                    .child(
                        resizable_panel()
                            .size_range(px(360.)..Pixels::MAX)
                            .child(main),
                    )
                    .into_any_element()
            })
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn tab_rows_wrap_before_shrinking_and_expand_after_closing() {
        let names = [(0, 300.), (1, 300.), (2, 300.), (3, 300.)];
        let full = super::terminal_tab_rows(&names[..3], Some(0), 480., 3).unwrap();
        assert_eq!(full.len(), 3);
        assert!(full.iter().flatten().all(|(_, w)| w.as_f32() == 300.));
        for active in 0..4 {
            let rows = super::terminal_tab_rows(&names, Some(active), 480., 3).unwrap();
            assert_eq!(
                rows.iter().flatten().map(|x| x.0).collect::<Vec<_>>(),
                [0, 1, 2, 3]
            );
            for row in rows {
                let width = row.iter().map(|(_, w)| w.as_f32()).sum::<f32>()
                    + (row.len() - 1) as f32 * super::TAB_GAP;
                assert!(width <= 480.);
                for (index, w) in row {
                    assert_eq!(w.as_f32() == 300., index == active);
                }
            }
        }
        let closed = super::terminal_tab_rows(&names[..2], Some(1), 640., 3).unwrap();
        assert_eq!(closed.len(), 1);
        assert_eq!(closed[0][0].1.as_f32(), 300.);
    }

    #[test]
    fn tab_rows_respect_narrow_windows_and_fullscreen() {
        let tabs = [(0, 200.), (1, 800.)];
        assert!(super::terminal_tab_rows(&tabs, Some(1), 320., 1).is_none());
        let rows = super::terminal_tab_rows(&tabs, Some(1), 320., 3).unwrap();
        assert_eq!(rows[1][0].1.as_f32(), 320.);
        let rows = super::terminal_tab_rows(&tabs, Some(0), 320., 1).unwrap();
        assert_eq!(rows[0][0].1.as_f32(), 200.);
        assert_eq!(rows[0][1].1.as_f32(), 116.);
    }

    use std::time::Duration;

    use super::{
        ProcessInfo, ProcessSort, SocketInfo, ToolKind, await_remote_output, compare_processes,
        group_network_sockets, parse_network_snapshot, parse_processes, parse_ss_sockets,
        process_signal_command, remote_tool_command, shell_quote, socket_host, socket_port,
    };
    #[cfg(unix)]
    #[test]
    fn folder_action_quotes_the_remote_path_as_one_argument() {
        assert_eq!(
            super::terminal_directory_command("/srv/it's a test; $(pwd)"),
            "cd -- '/srv/it'\\''s a test; $(pwd)'"
        );
    }

    #[test]
    fn remote_process_and_network_commands_produce_output() {
        for kind in [ToolKind::Processes, ToolKind::Network] {
            let output = std::process::Command::new("/bin/sh")
                .arg("-c")
                .arg(remote_tool_command(kind))
                .output()
                .unwrap();
            assert!(output.status.success(), "{kind:?}: {output:?}");
            assert!(!output.stdout.is_empty(), "{kind:?} returned no output");
        }
    }

    #[cfg(unix)]
    #[test]
    fn process_detail_queries_the_matching_process_only() {
        let run = |command: &str| {
            std::process::Command::new("/bin/sh")
                .args(["-c", command])
                .output()
                .unwrap()
        };
        let pid = std::process::id();
        let output = run(&remote_tool_command(ToolKind::Processes));
        let mut process = parse_processes(&String::from_utf8(output.stdout).unwrap())
            .into_iter()
            .find(|process| process.pid == pid)
            .expect("the test process should be visible in ps");
        let output = run(&super::process_detail_command(&process));
        assert!(output.status.success(), "{output:?}");
        let details = super::ProcessDetail::parse(&String::from_utf8(output.stdout).unwrap())
            .expect("complete process detail response");
        for index in [0, 1, 2, 3, 4, 5, 10, 11] {
            assert!(details.field(index).is_some(), "missing field {index}");
        }
        assert!(!details.command.is_empty());

        process.started.push_str("-different");
        let output = run(&super::process_detail_command(&process));
        assert_eq!(output.status.code(), Some(3));
        assert!(output.stdout.is_empty());
    }

    #[test]
    fn process_start_preserves_server_time_and_unknown_formats() {
        assert_eq!(
            super::format_process_start("Tue Dec  8 15:06:08 2026"),
            "2026-12-08 15:06:08"
        );
        assert_eq!(
            super::format_process_start("Sun Dec 13 09:51:19 2026"),
            "2026-12-13 09:51:19"
        );
        for raw in ["—", "2026-12-13 09:51:19", "unknown"] {
            assert_eq!(super::format_process_start(raw), raw);
        }
    }

    #[test]
    fn network_selection_tracks_endpoint_not_traffic_or_row_index() {
        let a = super::NetworkGroup {
            local: "127.0.0.1:80".into(),
            protocol: "tcp".into(),
            pid: 42,
            ..Default::default()
        };
        let mut refreshed = a.clone();
        refreshed.received = 400;
        refreshed.connections = 6;
        assert!(a.same_endpoint(&refreshed));
        refreshed.pid = 43;
        assert!(!a.same_endpoint(&refreshed));
        refreshed.pid = 42;
        refreshed.protocol = "udp".into();
        assert!(!a.same_endpoint(&refreshed));
    }

    #[test]
    fn network_groups_combine_listeners_and_their_connections() {
        let sockets = [
            SocketInfo {
                metrics: Default::default(),
                protocol: "tcp".into(),
                local: "0.0.0.0:22".into(),
                remote: "0.0.0.0:0".into(),
                state: "LISTEN".into(),
                pid: 42,
                process: "sshd".into(),
                sent: 0,
                received: 0,
            },
            SocketInfo {
                metrics: Default::default(),
                protocol: "tcp".into(),
                local: "10.0.0.8:22".into(),
                remote: "10.0.0.20:51500".into(),
                state: "ESTAB".into(),
                pid: 42,
                process: "sshd".into(),
                sent: 200,
                received: 400,
            },
            SocketInfo {
                metrics: Default::default(),
                protocol: "tcp".into(),
                local: "10.0.0.8:22".into(),
                remote: "10.0.0.20:51501".into(),
                state: "ESTAB".into(),
                pid: 42,
                process: "sshd".into(),
                sent: 100,
                received: 300,
            },
        ];
        let groups = group_network_sockets(&sockets);
        assert_eq!(groups.len(), 1);
        assert!(groups[0].listening);
        assert_eq!(groups[0].local, "0.0.0.0:22");
        assert_eq!(
            groups[0].listeners.iter().collect::<Vec<_>>(),
            vec!["0.0.0.0:22"]
        );
        assert!(group_network_sockets(&sockets[1..])[0].listeners.is_empty());
        assert_eq!(groups[0].connections, 2);
        assert_eq!(groups[0].remote_hosts.len(), 1);
        assert_eq!(groups[0].sent, 300);
        assert_eq!(groups[0].received, 700);
        assert_eq!(socket_host("[::1]:443"), "::1");
        assert_eq!(socket_port("[::1]:443"), "443");
        assert_eq!(socket_host("*:*"), "*");
        assert_eq!(socket_port("*:*"), "*");
    }

    #[test]
    fn process_memory_sort_includes_late_pids_on_busy_hosts() {
        let output: String = (1..=750)
            .map(|pid| format!("{pid}\troot\t0\t{pid}\t42\tapp\tapp\n"))
            .collect();
        let mut rows = parse_processes(&output);
        rows.sort_by(|left, right| compare_processes(left, right, ProcessSort::Memory).reverse());
        assert_eq!(rows[0].pid, 750);
    }

    #[test]
    fn process_mapping_stays_searchable_outside_the_username() {
        let rows = parse_processes("41\tdockerroot:100998:999:1001\t0\t200\t10\tmysql\tmysql");
        assert_eq!(rows[0].user, "dockerroot");
        for id in ["100998", "999", "1001"] {
            assert!(rows[0].uids.matches(id));
        }
    }

    #[test]
    fn held_rows_keep_slots_when_a_pid_is_reused() {
        let mut rows = parse_processes("20 root 3.5 2048 java\n10 deploy 12.0 4096 python\n");
        rows[0].started = "new".into();
        rows[1].started = "same".into();
        let order = super::ProcessOrder::from([(20, ("old".into(), 0)), (10, ("same".into(), 1))]);
        let slots = super::held_rows(rows.iter().collect(), &order);
        assert_eq!(
            slots.iter().map(|r| r.map(|p| p.pid)).collect::<Vec<_>>(),
            vec![None, Some(10), Some(20)]
        );
    }

    #[test]
    fn process_rows_parse_and_sort_by_resource_usage() {
        let mut rows = parse_processes(
            "PID USER %CPU RSS COMMAND\n20 root 3.5 2048 java -jar app.jar\n10 deploy 12.0 4096 python worker.py\n",
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[0].memory, 2_097_152);
        rows.sort_by(|left, right| compare_processes(left, right, ProcessSort::Memory).reverse());
        assert_eq!(rows[0].pid, 10);
        rows.sort_by(|left, right| compare_processes(left, right, ProcessSort::Cpu).reverse());
        assert_eq!(rows[0].pid, 10);
    }

    #[test]
    fn process_names_preserve_kernel_threads_and_summarize_arguments() {
        let rows = parse_processes(concat!(
            "10 root 0 0 [kworker/3:2]\n",
            "11\troot\t0\t2048\t123\tdockerd\t/usr/bin/dockerd -H fd://\n",
            "12 user 0 2048 /usr/bin/python3 /srv/worker.py --queue jobs\n",
        ));
        assert_eq!(rows[0].name(), "kworker/3:2");
        assert_eq!(rows[0].command_summary(), None);
        assert_eq!(rows[1].name(), "dockerd");
        assert_eq!(rows[1].command_summary().as_deref(), Some("-H fd://"));
        assert_eq!(rows[2].name(), "python3");
        assert_eq!(
            rows[2].command_summary().as_deref(),
            Some("worker.py --queue jobs")
        );
    }

    #[test]
    fn process_identity_and_memory_percentage_are_parsed() {
        let rows = parse_processes(
            "---WQSHELL-MEM---104857600\n42\tdeploy\t7.5\t1024\t123456\tpython worker.py --label=hello world\n",
        );
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].pid, 42);
        assert_eq!(rows[0].started, "123456");
        assert_eq!(rows[0].command, "python worker.py --label=hello world");
        assert!((rows[0].memory_percent - 1.).abs() < 0.01);
    }

    #[test]
    fn process_signal_commands_validate_identity_and_escape_quotes() {
        let process = ProcessInfo {
            docker_id: None,
            pressure: Default::default(),
            pid: 42,
            user: "deploy".into(),
            uids: Default::default(),
            memory: 1024,
            memory_percent: 1.,
            cpu: 0.,
            started: "12345".into(),
            system_name: None,
            command: "worker".into(),
        };
        let terminate = process_signal_command(&process, "TERM");
        assert!(terminate.contains("[ \"$pid\" -gt 1 ]"));
        assert!(terminate.contains("= '12345'"));
        assert!(terminate.contains("kill -TERM \"$pid\""));
        let mut tricky = process;
        tricky.started = "abc'; touch /tmp/not-allowed; echo '".into();
        let command = process_signal_command(&tricky, "KILL");
        assert!(command.contains("kill -KILL \"$pid\""));
        assert!(command.contains("'abc'\\''; touch /tmp/not-allowed; echo '\\'''"));
        assert_eq!(shell_quote("a'b"), "'a'\\''b'");
        let mut protected = tricky;
        protected.pid = 1;
        assert!(process_signal_command(&protected, "TERM").contains("exit 2"));
    }

    #[test]
    fn ss_connections_parse_processes_ipv6_and_traffic() {
        let sockets = parse_ss_sockets(
            "tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=90,fd=3),(\"sshd\",pid=80,fd=4))\n\tbytes_acked:100 bytes_received:250\ntcp ESTAB 0 0 [::1]:443 [::1]:53000 users:((\"web\",pid=42,fd=7))\n bytes_sent:9 bytes_received:11\n",
        );
        assert_eq!(sockets.len(), 2);
        assert_eq!(sockets[0].pid, 80);
        assert_eq!(sockets[0].process, "sshd");
        assert_eq!(sockets[0].sent, 99);
        assert_eq!(sockets[0].received, 250);
        assert_eq!(sockets[1].local, "[::1]:443");
        assert_eq!(sockets[1].remote, "[::1]:53000");
    }

    #[test]
    fn proc_network_fallback_resolves_socket_owners() {
        let snapshot = parse_network_snapshot(
            "---WQSHELL-IF---\nlo UNKNOWN 127.0.0.1/8\n---WQSHELL-ROUTE---\ndefault via 10.0.0.1\n---WQSHELL-TCP---\n  sl local_address rem_address st tx_queue rx_queue tr tm->when retrnsmt uid timeout inode\n  0: 0100007F:1F90 00000000:0000 0A 00000000:00000000 00:00000000 00000000 1000 0 12345 1\n---WQSHELL-FD---\n/proc/42/fd/:\nlrwx------ 1 root root 64 socket:[12345]\n---WQSHELL-COMM---\n42 nginx\n---WQSHELL-END---\n",
        );
        assert_eq!(snapshot.sockets.len(), 1);
        assert_eq!(snapshot.sockets[0].local, "127.0.0.1:8080");
        assert_eq!(snapshot.sockets[0].state, "LISTEN");
        assert_eq!(snapshot.sockets[0].pid, 42);
        assert_eq!(snapshot.sockets[0].process, "nginx");
    }

    #[test]
    fn netstat_fallback_parses_tcp_and_unconnected_udp() {
        let snapshot = parse_network_snapshot(
            "---WQSHELL-NETSTAT---\ntcp4 0 0 127.0.0.1.8080 *.* LISTEN\ntcp4 0 0 127.0.0.1.50000 127.0.0.1.8080 ESTABLISHED\nudp4 0 0 127.0.0.1.5353 *.*\n---WQSHELL-END---\n",
        );
        assert_eq!(snapshot.sockets.len(), 3);
        assert_eq!(snapshot.sockets[0].local, "127.0.0.1:8080");
        assert_eq!(snapshot.sockets[2].state, "UNCONN");
    }

    #[test]
    fn split_directory_requires_one_absolute_verified_path() {
        assert_eq!(
            super::split_directory("/home/it's me\n").as_deref(),
            Some("/home/it's me")
        );
        for bad in ["", "relative\n", "/tmp\nextra\n", "/tmp\r\n", "/tmp\0\n"] {
            assert!(super::split_directory(bad).is_none());
        }
    }

    #[gpui_kit::test]
    fn split_button_keeps_original_on_failure_and_shortcut_separates(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::*;
        use wqshell_hosts::{AuthMethod, Host, MemorySecretStore, Store};
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shortcuts::init(cx);
        });
        let mut owner = None;
        let handle = cx.open_window(size(px(1120.), px(810.)), |w, cx| {
            let ws = cx.new(|cx| {
                super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    std::sync::Arc::new(MemorySecretStore::default()),
                    w,
                    cx,
                )
            });
            owner = Some(ws.clone());
            Root::new(ws, w, cx)
        });
        let ws = owner.unwrap();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            assert!(w.try_find("terminal-split-toggle").is_none());
            let mut host = Host::new("test", "localhost", "me");
            host.auth = AuthMethod::Password;
            let term = cx.new(|_| super::Terminal::new(80, 24));
            let view = cx.new(|cx| super::TerminalView::new(host.clone(), term.clone(), cx));
            ws.update(cx, |ws, cx| {
                ws.insert_terminal_for_layout_test(host, view, cx);
                ws.activate_tab(0, cx);
                ws.toggle_terminal_fullscreen(cx);
            });
            w.render_frame(cx);
            w.click("terminal-split-toggle", cx);
            w.render_frame(cx);
            assert_eq!(ws.read(cx).split_partner(0), Some(1));
            assert_eq!(ws.read(cx).active_terminal_id(), Some(1));
            assert!(matches!(
                ws.read(cx).tabs[1].state,
                super::TabState::Failed(_)
            ));
            assert!(w.find(("split-terminal-pane", 0usize)).visible());
            ws.update(cx, |ws, cx| ws.activate_tab(0, cx));
            w.render_frame(cx);
            w.press(
                if cfg!(target_os = "macos") {
                    "cmd-\\"
                } else {
                    "ctrl-shift-\\"
                },
                cx,
            );
            w.render_frame(cx);
            assert_eq!(ws.read(cx).split_partner(0), None);
            assert_eq!(ws.read(cx).tabs.len(), 2);
            assert!(term.read(cx).is_connected());
            ws.update(cx, |ws, cx| {
                ws.split_terminal_with(1, cx);
                ws.tabs[1].state = super::TabState::Connecting;
                ws.toggle_terminal_split(cx);
                assert_eq!(ws.split_partner(0), Some(1));
                assert_eq!(ws.tabs.len(), 2);
            });
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn split_terminals_keep_their_sessions_and_activate_on_click(
        cx: &mut gpui_kit::TestAppContext,
    ) {
        use super::{Terminal, TerminalView, Workspace};
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::*;
        use std::sync::Arc;
        use wqshell_hosts::{Host, MemorySecretStore, Store};

        cx.update(gpui_kit::init);
        let mut workspace = None;
        let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
            let view = cx.new(|cx| {
                let mut view = Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                for name in ["left", "right", "other"] {
                    let host = Host::new(name, "localhost", "user");
                    let terminal = cx.new(|_| Terminal::new(80, 24));
                    let terminal_view = cx.new(|cx| TerminalView::new(host.clone(), terminal, cx));
                    view.insert_terminal_for_layout_test(host, terminal_view, cx);
                }
                view.activate_tab(0, cx);
                view.split_terminal_with(1, cx);
                view
            });
            workspace = Some(view.clone());
            Root::new(view, window, cx)
        });
        let workspace = workspace.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let backgrounds = |cx: &gpui_kit::App| {
                workspace
                    .read(cx)
                    .tabs
                    .iter()
                    .filter_map(|tab| {
                        let super::TabState::Open(view) = &tab.state else {
                            return None;
                        };
                        Some(view.read(cx).terminal.read(cx).background)
                    })
                    .collect::<Vec<_>>()
            };
            assert_eq!(backgrounds(cx), [false, false, true]);
            workspace.update(cx, |ws, cx| ws.schedule_sessions(false, cx));
            assert_eq!(backgrounds(cx), [true, true, true]);
            workspace.update(cx, |ws, cx| ws.schedule_sessions(true, cx));
            assert_eq!(backgrounds(cx), [false, false, true]);
            let left = window.find(("split-terminal-pane", 0usize)).bounds();
            let right = window.find(("split-terminal-pane", 1usize)).bounds();
            assert!(left.right() <= right.left());
            let tab_top = window.find("tab-bar").bounds().top() + px(6.);
            assert_eq!(window.find("tab-0").bounds().top(), tab_top);
            assert_eq!(window.find("tab-1").bounds().top(), tab_top);
            assert!((window.find("tab-0").bounds().left() - left.left() - px(1.)).abs() <= px(2.));
            assert!((window.find("tab-1").bounds().left() - right.left()).abs() <= px(2.));

            let divider = workspace.read(cx).terminal_splits[0].divider.clone();
            divider.update(cx, |divider, cx| {
                divider.resize_panel(0, left.size.width + px(64.), window, cx);
            });
            window.render_frame(cx);
            window.render_frame(cx);
            let resized_right = window.find(("split-terminal-pane", 1usize)).bounds();
            assert!(resized_right.left() > right.left() + px(32.));
            assert!((window.find("tab-1").bounds().left() - resized_right.left()).abs() <= px(2.));

            window.click(("split-terminal-pane", 1usize), cx);
            assert_eq!(workspace.read(cx).active_terminal_id(), Some(1));
            let super::TabState::Open(view) = &workspace.read(cx).tabs[1].state else {
                panic!("right terminal should stay open");
            };
            assert!(view.read(cx).focus_handle().is_focused(window));

            let from = window.find("tab-1").bounds().center();
            let to = window.find("tab-0").bounds().center();
            window.drag(from, to, cx);
            window.render_frame(cx);
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).active_terminal_id(), Some(1));
            assert_eq!(workspace.read(cx).terminal_splits[0].tabs, [1, 0]);
            let swapped_right = window.find(("split-terminal-pane", 0usize)).bounds();
            assert!((swapped_right.left() - resized_right.left()).abs() <= px(2.));
            assert!((window.find("tab-0").bounds().left() - swapped_right.left()).abs() <= px(2.));

            window.click("tab-2", cx);
            assert_eq!(backgrounds(cx), [true, true, false]);
            assert!(window.try_find(("split-terminal-pane", 0usize)).is_none());
            window.click("tab-0", cx);
            assert!(window.try_find(("split-terminal-pane", 1usize)).is_some());

            workspace.update(cx, |view, cx| view.close_tab(0, cx));
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).active_terminal_id(), Some(1));
            assert!(window.try_find(("split-terminal-pane", 1usize)).is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn moving_a_session_keeps_the_terminal_and_tool_state(cx: &mut gpui_kit::TestAppContext) {
        use super::Workspace;
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::*;
        use std::sync::Arc;
        use wqshell_hosts::{Host, MemorySecretStore, Store};

        cx.update(gpui_kit::init);
        let open = |cx: &mut TestAppContext, name: &'static str, x: f32| {
            let mut entity = None;
            let handle = cx.update(|cx| {
                cx.open_window_sync(
                    WindowOptions {
                        window_bounds: Some(WindowBounds::Windowed(Bounds::new(
                            point(px(x), px(80.)),
                            size(px(780.), px(680.)),
                        ))),
                        ..Default::default()
                    },
                    |window, cx| {
                        let workspace = cx.new(|cx| {
                            let mut workspace = Workspace::new(
                                Store::open_in_memory().unwrap(),
                                Arc::new(MemorySecretStore::default()),
                                window,
                                cx,
                            );
                            let host = Host::new(name, "localhost", "user");
                            let terminal = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                            let view = cx.new(|cx| {
                                crate::terminal::TerminalView::new(host.clone(), terminal, cx)
                            });
                            workspace.insert_terminal_for_layout_test(host, view, cx);
                            workspace
                        });
                        entity = Some(workspace.clone());
                        cx.new(|cx| Root::new(workspace, window, cx))
                    },
                )
                .unwrap()
            });
            (handle, entity.unwrap())
        };
        let (source_window, source) = open(cx, "source", 50.);
        let (destination_window, destination) = open(cx, "destination", 900.);
        let scheme = super::TerminalScheme::MOLOKAI;
        cx.update(|cx| source.update(cx, |view, cx| view.apply_terminal_scheme(scheme, cx)));
        cx.update(|cx| {
            let target = destination.read(cx);
            assert_eq!(target.terminal_scheme, scheme);
            let super::TabState::Open(view) = &target.tabs[0].state else {
                panic!("missing terminal");
            };
            assert_eq!(view.read(cx).terminal.read(cx).palette(), scheme.palette());
        });
        let terminal = cx.update(|cx| {
            source.update(cx, |source, cx| {
                let super::TabState::Open(view) = &source.tabs[0].state else {
                    panic!("missing terminal");
                };
                source.tool_states.entry(0).or_default().tools_hidden = true;
                view.read(cx).terminal.clone()
            })
        });
        let drop_position = cx
            .update_window(destination_window.into(), |_, window, cx| {
                window.render_frame(cx);
                let tab = window.find("tab-0").bounds();
                window.bounds().origin + point(tab.left() + px(5.), tab.center().y)
            })
            .unwrap();
        cx.update_window(source_window.into(), |_, window, cx| {
            window.render_frame(cx);
            let from = window.find("tab-0").bounds().center();
            window.drag(from, drop_position - window.bounds().origin, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert!(source.read(cx).tabs.is_empty());
            let workspace = destination.read(cx);
            assert_eq!(workspace.tabs[0].host.name, "source");
            assert_eq!(workspace.tabs[1].host.name, "destination");
            assert_eq!(workspace.active_tab, Some(0));
            let moved = &workspace.tabs[0];
            let super::TabState::Open(view) = &moved.state else {
                panic!("missing moved terminal");
            };
            assert_eq!(view.read(cx).terminal.entity_id(), terminal.entity_id());
            assert!(workspace.tool_states[&moved.id].tools_hidden);
        });

        cx.update_window(destination_window.into(), |_, window, cx| {
            window.render_frame(cx);
            let from = window.find("tab-1").bounds().center();
            let to = point(window.viewport_size().width + px(80.), from.y);
            window.drag(from, to, cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update(|cx| {
            assert_eq!(cx.windows().len(), 3, "dropping outside opens a window");
            assert_eq!(destination.read(cx).tabs.len(), 1);
            let moved = cx
                .windows()
                .into_iter()
                .filter_map(|window| {
                    window
                        .downcast::<Root>()?
                        .read(cx)
                        .ok()?
                        .view()
                        .clone()
                        .downcast::<Workspace>()
                        .ok()
                })
                .find(|workspace| {
                    workspace
                        .read(cx)
                        .tabs
                        .iter()
                        .any(|tab| tab.host.name == "source")
                })
                .expect("the moved session is visible in the new window");
            assert_eq!(moved.read(cx).tabs.len(), 1);
        });
    }

    #[gpui_kit::test]
    fn direct_root_network_view_never_needs_a_sudo_grant(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext as _, component::Root, px, size};
        use wqshell_hosts::{Host, MemorySecretStore, Store};
        cx.update(gpui_kit::init);
        cx.open_window(size(px(900.), px(660.)), |window, cx| {
            let workspace = cx.new(|cx| {
                let mut ws = super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                for user in ["root", "deploy"] {
                    let host = Host::new(user, "localhost", user);
                    let terminal = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                    let view =
                        cx.new(|cx| crate::terminal::TerminalView::new(host.clone(), terminal, cx));
                    ws.insert_terminal_for_layout_test(host, view, cx);
                    let tab = ws.tabs.last().unwrap().id;
                    assert_eq!(ws.network_is_root(tab, cx), user == "root");
                    assert!(!ws.network_elevated(tab, cx));
                }
                ws
            });
            Root::new(workspace, window, cx)
        });
    }

    #[gpui_kit::test]
    fn quick_pickers_keep_fullscreen_and_active_tool(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, px, size};
        use std::sync::Arc;
        use wqshell_hosts::{Host, MemorySecretStore, Store};

        cx.update(gpui_kit::init);
        let mut workspace_handle = None;
        let handle = cx.open_window(size(px(1100.), px(820.)), |window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                let host = Host::new("demo", "localhost", "user");
                let terminal = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                let view =
                    cx.new(|cx| crate::terminal::TerminalView::new(host.clone(), terminal, cx));
                workspace.insert_terminal_for_layout_test(host.clone(), view, cx);
                workspace.replace_command_history_for_layout_test(
                    &host.id,
                    &["pwd", "ls /tmp"],
                    cx,
                );
                workspace.terminal_fullscreen = true;
                workspace
            });
            workspace_handle = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let workspace = workspace_handle.unwrap();

        for history in [false, true] {
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                workspace.update(cx, |ws, cx| ws.quick_picker(history.then_some(0), w, cx));
            })
            .unwrap();
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                assert_eq!(w.find("quick-search").focused(), Some(true));
                assert!(w.find(("quick-choice", 0usize)).visible());
                w.press("escape", cx);
            })
            .unwrap();
            cx.executor()
                .advance_clock(std::time::Duration::from_millis(300));
            cx.run_until_parked();
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                assert!(!gpui_kit::component::WindowExt::has_active_dialog(w, cx));
                assert!(workspace.read(cx).terminal_fullscreen);
                assert_eq!(workspace.read(cx).tool_states[&0].active, ToolKind::Files);
            })
            .unwrap();
        }
    }
    #[gpui_kit::test]
    fn hidden_bottom_tabs_can_open_temporarily(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, px, size};
        use std::{collections::BTreeSet, sync::Arc};
        use wqshell_hosts::{Host, MemorySecretStore, Store};

        cx.update(gpui_kit::init);
        let mut workspace_handle = None;
        let handle = cx.open_window(size(px(1100.), px(820.)), |window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                let host = Host::new("demo", "localhost", "user");
                let terminal = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                let view =
                    cx.new(|cx| crate::terminal::TerminalView::new(host.clone(), terminal, cx));
                workspace.insert_terminal_for_layout_test(host.clone(), view, cx);
                workspace.push_connecting_tab(host, super::TabKind::Sftp { terminal_id: 0 });
                workspace
            });
            workspace_handle = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let workspace = workspace_handle.unwrap();

        cx.update_window(handle.into(), |_, window, cx| {
            window.click("tool-command", cx);
            cx.set_global(super::HiddenToolTabs(BTreeSet::from([
                "command".into(),
                "files".into(),
                "transfers".into(),
                "processes".into(),
            ])));
        })
        .unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(workspace.read(cx).tool_states[&0].active, ToolKind::Files);
            assert!(window.try_find("tool-command").is_none());
            for id in ["tool-files", "tool-transfers", "tool-processes"] {
                assert!(window.find(id).visible());
            }
            workspace.update(cx, |workspace, cx| {
                workspace.activate_tool(0, ToolKind::Command, window, cx)
            });
            window.render_frame(cx);
            assert!(window.find("tool-command").visible());
            assert!(window.find("command-panel").visible());
            window.click("tool-transfers", cx);
            window.render_frame(cx);
            assert!(window.try_find("tool-command").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn home_tracks_detected_host_icon(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext as _, component::Root, px, size, test::TestWindowExt as _};
        use wqshell_hosts::{Host, MemorySecretStore, Store};
        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let host = Host::new("demo", "localhost", "ubuntu");
        store.save_host(&host).unwrap();
        store.record_recent_host(&host.id).unwrap();
        let mut panel = None;
        let handle = cx.open_window(size(px(1030.), px(680.)), |window, cx| {
            let workspace = cx.new(|cx| {
                super::Workspace::new(
                    store,
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            panel = Some(workspace.read(cx).host_panel());
            Root::new(workspace, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("home-heading").visible());
            panel.unwrap().update(cx, |panel, cx| {
                panel.remember_system(&host, "ubuntu", "Ubuntu 24.04 LTS", cx);
            });
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let recent = window.find(format!("recent-os-{}", host.id));
            let sidebar = window.find(format!("host-os-{}", host.id));
            assert_eq!(recent.label(), Some("Ubuntu 24.04 LTS"));
            assert_eq!(recent.label(), sidebar.label());
            assert_eq!(recent.bounds().size, sidebar.bounds().size);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn manager_keeps_terminal_and_returns_after_last_close(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext as _, component::Root, px, size, test::TestWindowExt as _};
        use wqshell_hosts::{Host, MemorySecretStore, Store};
        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shortcuts::init(cx);
        });
        let handle = cx.open_window(size(px(1100.), px(760.)), |window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                let host = Host::new("demo", "localhost", "user");
                let terminal = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                let view =
                    cx.new(|cx| crate::terminal::TerminalView::new(host.clone(), terminal, cx));
                workspace.insert_terminal_for_layout_test(host, view, cx);
                workspace
            });
            Root::new(workspace, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            for id in ["new-manager", "new-manager", "tab-0", "manager-tab"] {
                window.click(id, cx);
                window.render_frame(cx);
                assert!(window.find("tab-0").visible());
                assert!(window.find("manager-tab").visible());
                assert!(window.try_find("manager-columns").is_none());
                assert_eq!(
                    window.try_find("connection-manager").is_some(),
                    id != "tab-0"
                );
            }
            window.click("close-manager", cx);
            window.render_frame(cx);
            assert!(window.try_find("manager-tab").is_none());
            assert!(window.find("terminal-panel").visible());
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-t"
                } else {
                    "ctrl-t"
                },
                cx,
            );
            window.render_frame(cx);
            assert!(window.find("connection-manager").visible());
            window.click("tab-0", cx);
            window.render_frame(cx);
            window.click("close-tab-0", cx);
            window.render_frame(cx);
            assert!(window.find("connection-manager").visible());
            assert!(window.try_find("manager-tab").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn fullscreen_restores_sidebar_and_each_sessions_tools(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, point, px, size};
        use std::sync::Arc;
        use wqshell_hosts::{Host, MemorySecretStore, Store};

        cx.update(|cx| {
            gpui_kit::init(cx);
            crate::shortcuts::init(cx);
        });
        let handle = cx.open_window(size(px(1100.), px(820.)), |window, cx| {
            let workspace = cx.new(|cx| {
                let mut workspace = super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                );
                for name in ["alpha", "beta"] {
                    let host = Host::new(name, format!("{name}.example"), "user");
                    let terminal = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                    let view =
                        cx.new(|cx| crate::terminal::TerminalView::new(host.clone(), terminal, cx));
                    workspace.insert_terminal_for_layout_test(host, view, cx);
                }
                workspace
            });
            Root::new(workspace, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("tab-0", cx);
            window.click("tool-command", cx);
            let sidebar = window.find("connection-sidebar").bounds();
            let terminal = window.find("terminal-panel").bounds();
            let status = window.find("empty-session-status").bounds();
            assert_eq!(status.size.height, px(26.));
            let original_monitor = window.find("system-monitor").bounds();
            let controls = [
                "settings",
                "new-host",
                "monitor-panel-toggle",
                "connections-panel-toggle",
            ]
            .map(|id| window.find(id).bounds());
            assert!(
                controls
                    .windows(2)
                    .all(|pair| pair[0].right() <= pair[1].left())
            );
            window.click("monitor-panel-toggle", cx);
            window.render_frame(cx);
            assert!(window.try_find("system-monitor").is_none());
            assert!(window.try_find("connections-panel-toggle").is_none());
            assert!(window.find("status-address").visible());
            assert_eq!(
                window.find("connections-panel").bounds().top(),
                original_monitor.top()
            );
            window.click("monitor-panel-toggle", cx);
            window.render_frame(cx);
            assert_eq!(window.find("system-monitor").bounds(), original_monitor);
            assert!(window.try_find("status-address").is_none());
            window.click("connections-panel-toggle", cx);
            window.render_frame(cx);
            let collapsed = window.find("collapsed-host-bar").bounds();
            assert_eq!(window.find("empty-session-status").bounds(), status);
            assert_eq!(collapsed.top(), status.top());
            assert_eq!(collapsed.bottom(), status.bottom());
            assert!(window.try_find("monitor-panel-toggle").is_none());
            assert!(window.find("settings").visible());
            window.click("credentials-panel-tab", cx);
            window.render_frame(cx);
            assert!(window.find("credential-tree").visible());
            window.click("hosts-panel-tab", cx);
            window.click("connections-panel-toggle", cx);
            window.click("connections-panel-toggle", cx);
            window.render_frame(cx);
            window.click("connection-sidebar-toggle", cx);
            window.render_frame(cx);
            let status = window.find("session-status").bounds();
            assert!(window.try_find("empty-session-status").is_none());
            assert!(window.find("status-address").visible());
            for (tab, address) in [("tab-1", "beta.example"), ("tab-0", "alpha.example")] {
                window.click(tab, cx);
                window.render_frame(cx);
                assert_eq!(
                    window.find("status-address").value().as_deref(),
                    Some(address)
                );
                for field in ["status-os", "status-arch", "status-user", "status-latency"] {
                    assert!(window.find(field).visible(), "{field}");
                }
            }
            let left = window.find("status-address").bounds().left() - status.left();
            let right = status.right() - window.find("status-latency").bounds().right();
            assert!(left > px(0.) && (left - right).as_f32().abs() <= 1.);
            assert!(
                window.find("connection-sidebar-toggle").bounds().right()
                    <= window.find("tab-0").bounds().left()
            );
            window.click("connection-sidebar-toggle", cx);
            window.render_frame(cx);
            assert!(window.find("connection-sidebar").visible());
            assert!(window.try_find("session-status").is_none());
            assert!(window.try_find("status-address").is_none());
            assert!(window.find("empty-session-status").visible());
            let previous_tools = window.find("tools-panel").bounds().size.height;
            let check_insets = |window: &mut gpui_kit::Window, left, bottom| {
                let screen = window.find("terminal-screen").bounds();
                let view = window.find("terminal-view").bounds();
                assert_eq!(view.left() - screen.left(), px(left));
                assert_eq!(screen.right() - view.right(), px(8.));
                assert_eq!(screen.bottom() - view.bottom(), px(bottom));
            };
            check_insets(window, 1., 1.);
            window.click("connection-sidebar-toggle", cx);
            check_insets(window, 8., 1.);
            window.click("connection-sidebar-toggle", cx);
            let tab_bar_height = window.find("tab-bar").bounds().size.height;
            assert_eq!(tab_bar_height, px(38.));
            let tab = window.find("tab-0").bounds();
            assert_eq!(tab.top() - window.find("tab-bar").bounds().top(), px(6.));
            assert_eq!(tab.bottom(), terminal.top());
            assert_eq!(
                window.find("tool-command").bounds().top()
                    - window.find("tool-tabs").bounds().top(),
                px(4.)
            );
            let right_divider = point(sidebar.right(), sidebar.top() + px(100.));
            window.drag(right_divider, right_divider + point(px(50.), px(0.)), cx);
            let lower_divider = point(terminal.left() + px(100.), terminal.bottom());
            window.drag(lower_divider, lower_divider - point(px(0.), px(60.)), cx);
            window.render_frame(cx);
            let original_sidebar = window.find("connection-sidebar").bounds().size.width;
            let original_tools = window.find("tools-panel").bounds().size.height;
            assert_ne!(original_sidebar, sidebar.size.width);
            assert_ne!(original_tools, previous_tools);

            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-shift-f11"
                } else {
                    "ctrl-shift-f11"
                },
                cx,
            );
            assert!(window.try_find("connection-sidebar").is_none());
            assert!(window.try_find("tools-panel").is_none());
            check_insets(window, 8., 8.);
            assert!(window.try_find("tab-0").is_some());
            assert_eq!(window.find("tab-bar").bounds().size.height, tab_bar_height);
            assert!(window.find("terminal-panel").bounds().size.width > terminal.size.width);

            window.click("terminal-fullscreen-toggle", cx);
            assert_eq!(
                window.find("connection-sidebar").bounds().size.width,
                original_sidebar
            );
            assert_eq!(
                window.find("tools-panel").bounds().size.height,
                original_tools
            );
            assert!(window.try_find("command-panel").is_some());

            window.click("terminal-tools-toggle", cx);
            check_insets(window, 1., 8.);
            assert!(window.try_find("tools-panel").is_none());
            assert_eq!(
                window.find("connection-sidebar").bounds().size.width,
                original_sidebar
            );
            window.click("terminal-fullscreen-toggle", cx);
            window.click("tab-1", cx);
            window.click("terminal-fullscreen-toggle", cx);
            assert!(window.try_find("tools-panel").is_some());
            window.click("tab-0", cx);
            assert!(window.try_find("tools-panel").is_none());
            window.click("terminal-tools-toggle", cx);
            assert_eq!(
                window.find("tools-panel").bounds().size.height,
                original_tools
            );
            assert!(window.try_find("command-panel").is_some());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn forwarding_shortcut_keeps_toolbar_buttons_in_place(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext as _, component::Root, px, size, test::TestWindowExt as _};
        use wqshell_hosts::{Host, MemorySecretStore, Store};
        cx.update(gpui_kit::init);
        let mut owner = None;
        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let workspace = cx.new(|cx| {
                super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            owner = Some(workspace.clone());
            Root::new(workspace, window, cx)
        });
        let owner = owner.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            for terminal in [false, true] {
                owner.update(cx, |ws, cx| {
                    ws.show_forwarding_button = false;
                    if terminal {
                        let host = Host::new("dev", "dev.example", "user");
                        let tty = cx.new(|_| crate::terminal::Terminal::new(80, 24));
                        let view =
                            cx.new(|cx| crate::terminal::TerminalView::new(host.clone(), tty, cx));
                        ws.insert_terminal_for_layout_test(host, view, cx);
                    }
                    cx.notify();
                });
                window.render_frame(cx);
                let mut ids = vec!["quick-controls-trigger"];
                if terminal {
                    ids.extend([
                        "terminal-split-toggle",
                        "terminal-tools-toggle",
                        "terminal-fullscreen-toggle",
                    ]);
                }
                let before: Vec<_> = ids.iter().map(|id| window.find(*id).bounds()).collect();
                owner.update(cx, |ws, cx| {
                    ws.show_forwarding_button = true;
                    cx.notify();
                });
                window.render_frame(cx);
                assert!(window.find("global-forwarding").bounds().right() <= before[0].left());
                for (id, bounds) in ids.into_iter().zip(before) {
                    assert_eq!(window.find(id).bounds(), bounds, "{id}");
                }
            }
        })
        .unwrap();
        for (width, scale) in [(720., 1.), (720., 1.25), (820., 1.5), (1000., 2.)] {
            cx.simulate_window_resize(handle.into(), size(px(width), px(620.)));
            cx.simulate_window_scale_factor_change(handle.into(), scale);
            cx.update_window(handle.into(), |_, w, cx| {
                w.render_frame(cx);
                let mut right = px(0.);
                for id in [
                    "global-forwarding",
                    "quick-controls-trigger",
                    "terminal-split-toggle",
                    "terminal-tools-toggle",
                    "terminal-fullscreen-toggle",
                ] {
                    let b = w.find(id).bounds();
                    assert!(
                        b.left() >= right && b.right() <= px(width),
                        "{id} at {scale}x: {b:?}"
                    );
                    assert!(
                        b.size.width >= px(24.) && b.size.height >= px(24.),
                        "{id}: {b:?}"
                    );
                    right = b.right();
                }
            })
            .unwrap();
        }
    }

    #[gpui_kit::test]
    fn quick_panels_and_sidebar_controls(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::{AppContext as _, component::Root, px, size, test::TestWindowExt as _};
        use wqshell_hosts::{MemorySecretStore, Store};
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let workspace = cx.new(|cx| {
                super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    std::sync::Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            Root::new(workspace, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.find("connection-sidebar-toggle").bounds().right()
                    <= window.find("connection-sidebar").bounds().right()
            );
            window.click("quick-controls-trigger", cx);
            window.render_frame(cx);
            assert!(window.find("controls-popup").visible());
            let highlight = window.find("quick-highlight").bounds();
            assert!(window.try_find("quick-address").is_none());
            let sync = window.find("quick-sync-trigger").bounds();
            assert!(highlight.right() < sync.left());
            assert_eq!(highlight.top(), sync.top());
            assert!(
                window.try_find("quick-brightness").is_some()
                    ^ window.try_find("quick-opacity").is_some()
            );
            window.click("quick-sync-trigger", cx);
            window.render_frame(cx);
            assert!(window.try_find("controls-popup").is_none());
            assert!(window.find("sync-popup").visible());
            let gear = window.find("quick-settings").bounds();
            let service = window.find("quick-sync-service").bounds();
            assert!(gear.bottom() <= service.top());
            let action = window
                .try_find("quick-sync-configure")
                .unwrap_or_else(|| window.find("sync-now"))
                .bounds();
            assert!(service.bottom() <= action.top());
            assert!(action.size.height >= px(38.));
            window.click("quick-sync-back", cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-popup").is_none());
            assert!(window.find("controls-popup").visible());
            window.click("quick-controls-trigger", cx);
            window.render_frame(cx);
            assert!(window.try_find("controls-popup").is_none());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn workspace_divider_resizes_connection_sidebar(cx: &mut gpui_kit::TestAppContext) {
        use gpui_kit::component::Root;
        use gpui_kit::test::TestWindowExt as _;
        use gpui_kit::{AppContext as _, point, px, size};
        use std::sync::Arc;
        use wqshell_hosts::{MemorySecretStore, Store};

        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(1000.), px(720.)), |window, cx| {
            let workspace = cx.new(|cx| {
                super::Workspace::new(
                    Store::open_in_memory().unwrap(),
                    Arc::new(MemorySecretStore::default()),
                    window,
                    cx,
                )
            });
            Root::new(workspace, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let sidebar = window.find("connection-sidebar").bounds();
            assert_eq!(sidebar.size.width, px(280.));
            let divider = point(sidebar.right(), sidebar.top() + px(100.));
            window.drag(divider, divider + point(px(100.), px(0.)), cx);
            window.render_frame(cx);
            let wider = window.find("connection-sidebar").bounds();
            assert_eq!(wider.size.width, px(380.));
            window.click("connections-panel-toggle", cx);
            window.render_frame(cx);
            assert!(window.try_find("connections-panel").is_none());
            window.click("connection-sidebar-toggle", cx);
            window.render_frame(cx);
            assert!(window.try_find("connection-sidebar").is_none());
            window.click("connection-sidebar-toggle", cx);
            window.render_frame(cx);
            assert!(window.try_find("connections-panel").is_none());
            assert_eq!(
                window.find("connection-sidebar").bounds().size.width,
                px(380.)
            );
            window.click("connections-panel-toggle", cx);
            window.render_frame(cx);
            assert!(window.try_find("connections-panel").is_some());

            let divider = point(wider.right(), wider.top() + px(100.));
            window.drag(divider, divider - point(px(240.), px(0.)), cx);
            window.render_frame(cx);
            assert_eq!(
                window.find("connection-sidebar").bounds().size.width,
                px(220.)
            );
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn remote_command_timeout_does_not_require_a_tokio_runtime(cx: &mut gpui_kit::TestAppContext) {
        cx.update(gpui_kit::init);
        let (_reply, receiver) = tokio::sync::oneshot::channel();
        let timer = cx.background_executor.timer(Duration::from_millis(1));
        let error = cx
            .foreground_executor()
            .block_on(await_remote_output(receiver, timer))
            .unwrap_err();
        assert_eq!(error.to_string(), "the remote command timed out");
    }
}

fn operations_bar(cx: &App) -> Div {
    h_flex()
        .min_h(px(40.))
        .py_1()
        .flex_none()
        .items_center()
        .flex_wrap()
        .gap_2()
        .pr_2()
        .pl(px(visual::TOOL_CONTENT_LEFT))
        .bg(visual::chrome(cx))
        .border_b_1()
        .border_color(visual::divider(cx))
}
fn operations_refresh(id: &'static str, disabled: bool) -> Button {
    Button::new(id)
        .small()
        .tool_action(IconName::RefreshCw, disabled)
        .tooltip(t!("Refresh"))
        .accessibility_label(t!("Refresh"))
}
