use std::{cmp::Ordering, collections::HashMap, sync::Arc, time::Duration};

use anyhow::bail;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Root, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputState},
    notification::Notification,
    resizable_panel, v_flex, v_resizable,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::{
    AuthMethod, CredentialKind, ForwardDirection, Host, SecretStore, Store,
    credential_passphrase_key, credential_password_key, host_key_passphrase_key, host_password_key,
    saved_key_passphrase,
};
use rssh_ssh::Auth;

use crate::host_panel::{HostPanel, HostPanelEvent};
use crate::i18n::{Language, t};
use crate::monitor::{MonitorPanel, format_bytes};
use crate::settings::{Appearance, Settings};
use crate::settings_dialog;
use crate::sftp::{SftpView, TransferLog};
use crate::terminal::theme::{TerminalScheme, to_hsla};
use crate::terminal::{Terminal, TerminalView};
use crate::visual;

pub struct Workspace {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    runtime: Arc<tokio::runtime::Runtime>,
    window_handle: AnyWindowHandle,
    host_panel: Entity<HostPanel>,
    monitor: Entity<MonitorPanel>,
    selected_host: Option<Host>,
    tabs: Vec<Tab>,
    active_tab: Option<usize>,
    tool_states: HashMap<usize, ToolState>,
    transfers: Entity<TransferLog>,
    next_tab_id: usize,
    pending_focus: Option<usize>,
    language: Language,
    appearance: Appearance,
    terminal_scheme: TerminalScheme,
    terminal_font: String,
    terminal_font_size: u32,
    terminal_line_height: u32,
    _subscriptions: Vec<Subscription>,
}

struct Tab {
    id: usize,
    host: Host,
    kind: TabKind,
    state: TabState,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TabKind {
    Terminal,
    Sftp,
}

enum TabState {
    Connecting,
    Failed(String),
    Open(Entity<TerminalView>),
    Sftp(Entity<SftpView>),
}

enum ConnectOutcome {
    /// A shell session plus warning messages for forward rules that failed.
    Shell(rssh_ssh::Session, Vec<String>),
    Files(rssh_sftp::Sftp),
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
enum ToolKind {
    #[default]
    Files,
    Transfers,
    Forwarding,
    Processes,
    Network,
    Command,
}

impl ToolKind {
    const ALL: [Self; 6] = [
        Self::Files,
        Self::Transfers,
        Self::Forwarding,
        Self::Processes,
        Self::Network,
        Self::Command,
    ];

    fn id(self) -> &'static str {
        match self {
            Self::Files => "files",
            Self::Transfers => "transfers",
            Self::Forwarding => "forwarding",
            Self::Processes => "processes",
            Self::Network => "network",
            Self::Command => "command",
        }
    }

    fn icon(self) -> IconName {
        match self {
            Self::Files => IconName::Folder,
            Self::Transfers => IconName::ArrowDownUp,
            Self::Forwarding => IconName::ArrowLeftRight,
            Self::Processes => IconName::Activity,
            Self::Network => IconName::Network,
            Self::Command => IconName::Terminal,
        }
    }

    fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Files => t!("Files"),
            Self::Transfers => t!("Transfers"),
            Self::Forwarding => t!("Forwarding"),
            Self::Processes => t!("Processes"),
            Self::Network => t!("Network"),
            Self::Command => t!("Command"),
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
            Self::Command => t!("Command"),
        }
    }
}

#[derive(Clone, Debug)]
struct ProcessInfo {
    pid: u32,
    user: String,
    memory: u64,
    cpu: f32,
    command: String,
}

#[derive(Default)]
struct RemoteToolOutput {
    text: String,
    loading: bool,
    error: Option<String>,
    request: u64,
    started: bool,
}

#[derive(Default)]
struct ToolState {
    active: ToolKind,
    terminal: Option<Entity<Terminal>>,
    processes: RemoteToolOutput,
    network: RemoteToolOutput,
    command: RemoteToolOutput,
    command_input: Option<Entity<InputState>>,
    process_rows: Vec<ProcessInfo>,
    process_sort: ProcessSortState,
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
        settings.appearance.apply(window, cx);
        settings.normalize_terminal_font(cx);
        let host_panel = cx.new(|cx| HostPanel::new(store.clone(), secrets.clone(), window, cx));
        let monitor = cx.new(MonitorPanel::new);
        let transfers = cx.new(|_| TransferLog::default());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("cannot start the SSH runtime");
        let mut subscriptions = Vec::new();
        subscriptions.push(
            cx.subscribe_in(
                &host_panel,
                window,
                |this, _, event, window, cx| match event {
                    HostPanelEvent::Activate(host) => {
                        this.selected_host = Some(host.clone());
                        cx.notify();
                    }
                    HostPanelEvent::Connect(host) => {
                        this.open_tab(host.clone(), TabKind::Terminal, cx);
                    }
                    HostPanelEvent::Settings => this.open_settings(window, cx),
                    HostPanelEvent::Changed => {
                        if let Some(selected) = &this.selected_host {
                            this.selected_host = this.store.host(&selected.id).ok().flatten();
                        }
                        cx.notify();
                    }
                },
            ),
        );
        subscriptions.push(cx.observe_window_appearance(window, |this, window, cx| {
            if this.appearance == Appearance::System {
                this.appearance.apply(window, cx);
                this.refresh_terminal_palettes(cx);
                cx.notify();
            }
        }));
        Self {
            store,
            secrets,
            runtime: Arc::new(runtime),
            window_handle: window.window_handle(),
            host_panel,
            monitor,
            selected_host: None,
            tabs: Vec::new(),
            active_tab: None,
            tool_states: HashMap::new(),
            transfers,
            next_tab_id: 0,
            pending_focus: None,
            language: settings.language,
            appearance: settings.appearance,
            terminal_scheme: settings.terminal_scheme,
            terminal_font: settings.terminal_font,
            terminal_font_size: settings.terminal_font_size,
            terminal_line_height: settings.terminal_line_height,
            _subscriptions: subscriptions,
        }
    }

    pub fn host_panel(&self) -> Entity<HostPanel> {
        self.host_panel.clone()
    }

    fn save_settings(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Err(err) = (Settings {
            language: self.language,
            appearance: self.appearance,
            terminal_scheme: self.terminal_scheme,
            terminal_font: self.terminal_font.clone(),
            terminal_font_size: self.terminal_font_size,
            terminal_line_height: self.terminal_line_height,
        })
        .save()
        {
            window.push_notification(format!("{err:#}"), cx);
        }
    }

    fn set_language(&mut self, language: Language, window: &mut Window, cx: &mut Context<Self>) {
        self.language = language;
        language.apply();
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
        self.terminal_scheme = scheme;
        self.refresh_terminal_palettes(cx);
        self.save_settings(window, cx);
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
                });
            }
        }
    }

    fn refresh_terminal_palettes(&mut self, cx: &mut Context<Self>) {
        let palette = self.terminal_scheme.palette();
        for tab in &self.tabs {
            if let TabState::Open(view) = &tab.state {
                view.update(cx, |view, cx| {
                    view.terminal
                        .update(cx, |terminal, _| terminal.set_palette(palette));
                    cx.notify();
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

    fn open_settings(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let language_workspace = cx.entity().clone();
        let appearance_workspace = cx.entity().clone();
        let scheme_workspace = cx.entity().clone();
        let font_workspace = cx.entity().clone();
        settings_dialog::open(
            window,
            cx,
            Settings {
                language: self.language,
                appearance: self.appearance,
                terminal_scheme: self.terminal_scheme,
                terminal_font: self.terminal_font.clone(),
                terminal_font_size: self.terminal_font_size,
                terminal_line_height: self.terminal_line_height,
            },
            move |language, window, cx| {
                language_workspace.update(cx, |workspace, cx| {
                    workspace.set_language(language, window, cx);
                });
                cx.refresh_windows();
            },
            move |appearance, window, cx| {
                appearance_workspace.update(cx, |workspace, cx| {
                    workspace.set_appearance(appearance, window, cx);
                });
            },
            move |scheme, window, cx| {
                scheme_workspace.update(cx, |workspace, cx| {
                    workspace.set_terminal_scheme(scheme, window, cx);
                });
            },
            move |family, size, line_height, window, cx| {
                font_workspace.update(cx, |workspace, cx| {
                    workspace.set_terminal_font(family, size, line_height, window, cx);
                });
                cx.refresh_windows();
            },
        );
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
        self.terminal_scheme = scheme;
        self.refresh_terminal_palettes(cx);
        cx.notify();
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

    #[cfg(debug_assertions)]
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
        });
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        let state = self.tool_states.entry(id).or_default();
        if state.terminal.as_ref().map(Entity::entity_id) != Some(terminal.entity_id()) {
            *state = ToolState::default();
            state.terminal = Some(terminal);
        }
        self.tabs.push(Tab {
            id,
            host,
            kind: TabKind::Terminal,
            state: TabState::Open(view),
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
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(Tab {
            id,
            host,
            kind: TabKind::Sftp,
            state: TabState::Connecting,
        });
        if let Some(tab_id) = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.id)
        {
            self.tool_states.entry(tab_id).or_default().active = ToolKind::Files;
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

    fn activate_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        if tab.kind != TabKind::Terminal {
            return;
        }
        let tab_id = tab.id;
        let terminal = match &tab.state {
            TabState::Open(view) => Some(view.read(cx).terminal.clone()),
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
            state.command = RemoteToolOutput::default();
            state.command_input = None;
            state.process_rows.clear();
        }
        self.sync_monitor(cx);
        cx.notify();
    }

    fn activate_tool(
        &mut self,
        host: &Host,
        tab_id: usize,
        kind: ToolKind,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if kind == ToolKind::Files {
            self.tool_states.entry(tab_id).or_default().active = ToolKind::Files;
            self.open_tab(host.clone(), TabKind::Sftp, cx);
            return;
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
        let refresh = {
            let state = self.tool_states.entry(tab_id).or_default();
            state.active = kind;
            if state.terminal.as_ref().map(Entity::entity_id)
                != terminal.as_ref().map(Entity::entity_id)
            {
                state.terminal = terminal;
                state.processes = RemoteToolOutput::default();
                state.network = RemoteToolOutput::default();
                state.command = RemoteToolOutput::default();
                state.command_input = None;
                state.process_rows.clear();
            }
            if kind == ToolKind::Command && state.command_input.is_none() {
                state.command_input = Some(cx.new(|cx| {
                    InputState::new(window, cx).placeholder(t!("Enter a remote command"))
                }));
            }
            matches!(kind, ToolKind::Processes | ToolKind::Network) && !kind.output(state).started
        };
        if refresh {
            self.refresh_remote_tool(tab_id, kind, cx);
        }
        cx.notify();
    }

    fn refresh_remote_tool(&mut self, tab_id: usize, kind: ToolKind, cx: &mut Context<Self>) {
        self.start_remote_command(tab_id, kind, remote_tool_command(kind), false, cx);
    }

    fn run_remote_command(&mut self, tab_id: usize, cx: &mut Context<Self>) {
        let command = self
            .tool_states
            .get(&tab_id)
            .and_then(|state| state.command_input.as_ref())
            .map(|input| input.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if command.is_empty() {
            return;
        }
        self.start_remote_command(tab_id, ToolKind::Command, command, true, cx);
    }

    fn sort_processes(&mut self, tab_id: usize, column: ProcessSort, cx: &mut Context<Self>) {
        if let Some(state) = self.tool_states.get_mut(&tab_id) {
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
        echo: bool,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.tool_states.get_mut(&tab_id) else {
            return;
        };
        let terminal = state.terminal.clone();
        if kind == ToolKind::Processes && !echo {
            state.process_rows.clear();
        }
        let output = kind.output_mut(state);
        output.request += 1;
        let request = output.request;
        output.loading = true;
        output.error = None;
        output.started = true;
        if echo {
            output.text.push_str(&format!("$ {command}\n"));
        } else {
            output.text.clear();
        }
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
        cx.notify();
        let timer = cx.background_executor().timer(Duration::from_secs(12));
        cx.spawn(async move |this, cx| {
            let result = await_remote_output(receiver, timer).await;
            let _ = this.update(cx, |this, cx| {
                if let Some(state) = this.tool_states.get_mut(&tab_id)
                    && kind.output(state).request == request
                {
                    let process_rows = match &result {
                        Ok(text) if kind == ToolKind::Processes => Some(parse_processes(text)),
                        _ => None,
                    };
                    let output = kind.output_mut(state);
                    output.loading = false;
                    match result {
                        Ok(text) => {
                            output
                                .text
                                .push_str(&text.chars().take(131_072).collect::<String>());
                            output.error = None;
                        }
                        Err(err) => output.error = Some(format!("{err:#}")),
                    }
                    if let Some(rows) = process_rows {
                        state.process_rows = rows;
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn sync_monitor(&mut self, cx: &mut Context<Self>) {
        let active_tab = self.active_tab.and_then(|index| self.tabs.get(index));
        let active_host = active_tab.map(|tab| tab.host.clone());
        let terminal = active_tab.and_then(|tab| match &tab.state {
            TabState::Open(view) => Some(view.read(cx).terminal.clone()),
            _ => None,
        });
        self.monitor.update(cx, |monitor, cx| {
            monitor.set_host(active_host, terminal, cx);
        });
    }

    fn open_tab(&mut self, host: Host, kind: TabKind, cx: &mut Context<Self>) {
        if kind == TabKind::Sftp {
            let Some(index) = self.terminal_tab_for_host(&host.id) else {
                return self.open_tab(host, TabKind::Terminal, cx);
            };
            self.activate_tab(index, cx);
            if let Some(tab_id) = self
                .active_tab
                .and_then(|index| self.tabs.get(index))
                .map(|tab| tab.id)
            {
                self.tool_states.entry(tab_id).or_default().active = ToolKind::Files;
            }
            if self
                .tabs
                .iter()
                .any(|tab| tab.host.id == host.id && tab.kind == TabKind::Sftp)
            {
                cx.notify();
                return;
            }
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(Tab {
            id,
            host: host.clone(),
            kind,
            state: TabState::Connecting,
        });
        if kind == TabKind::Terminal {
            self.active_tab = Some(self.tabs.len() - 1);
            self.tool_states.entry(id).or_default();
        }
        self.start_connect(id, cx);
        self.sync_monitor(cx);
        cx.notify();
    }

    fn resolve_auth(&self, host: &Host) -> anyhow::Result<Auth> {
        let missing = || anyhow::anyhow!(t!("no secret stored for this host; edit it first"));
        match &host.auth {
            AuthMethod::Password => {
                let password = self
                    .secrets
                    .get(&host_password_key(&host.id))?
                    .ok_or_else(missing)?;
                Ok(Auth::Password(password))
            }
            AuthMethod::None => Ok(Auth::Agent),
            AuthMethod::Key { path } => {
                let passphrase = saved_key_passphrase(
                    &*self.secrets,
                    path,
                    Some(&host_key_passphrase_key(&host.id)),
                )?;
                Ok(Auth::Key {
                    path: path.into(),
                    passphrase,
                })
            }
            AuthMethod::Credential { id } => {
                let credential = self
                    .store
                    .credentials()?
                    .into_iter()
                    .find(|c| &c.id == id)
                    .ok_or_else(|| {
                        anyhow::anyhow!(t!("the referenced credential no longer exists"))
                    })?;
                match credential.kind {
                    CredentialKind::Password => {
                        let password = self
                            .secrets
                            .get(&credential_password_key(&credential.id))?
                            .ok_or_else(missing)?;
                        Ok(Auth::Password(password))
                    }
                    CredentialKind::Key { path } => {
                        let passphrase = saved_key_passphrase(
                            &*self.secrets,
                            &path,
                            Some(&credential_passphrase_key(&credential.id)),
                        )?;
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
        let Some(index) = self.tabs.iter().position(|tab| tab.id == tab_id) else {
            return;
        };
        let host = self.tabs[index].host.clone();
        let kind = self.tabs[index].kind;
        crate::logging::info(
            "workspace",
            format!(
                "connecting tab={tab_id} kind={kind:?} target={}@{}:{}",
                host.username, host.address, host.port
            ),
        );
        self.tabs[index].state = TabState::Connecting;
        // Resolve secrets, the jump chain and forward rules up front so local
        // errors fail the tab immediately instead of after a network round trip.
        let prepared = self.prepare_connect(&host, kind);
        let (auth, jumps, rules) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                crate::logging::error(
                    "workspace",
                    format!(
                        "connection preparation failed tab={tab_id} kind={kind:?} target={}@{}:{} error={err:#}",
                        host.username, host.address, host.port
                    ),
                );
                self.tabs[index].state = TabState::Failed(format!("{err:#}"));
                cx.notify();
                return;
            }
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let started = std::time::Instant::now();
            crate::logging::debug("workspace", format!("connection task started tab={tab_id}"));
            let result = connect_host(&host, auth, &jumps, kind, rules).await;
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
        cx.spawn(async move |this, cx| {
            let result = rx
                .await
                .map_err(|_| anyhow::anyhow!(t!("the connection attempt was cancelled")))
                .and_then(|r| r);
            let _ = this.update(cx, |this, cx| this.finish_connect(tab_id, result, cx));
        })
        .detach();
    }

    fn prepare_connect(
        &self,
        host: &Host,
        kind: TabKind,
    ) -> anyhow::Result<(Auth, Vec<rssh_ssh::JumpHop>, Vec<rssh_hosts::ForwardRule>)> {
        let auth = self.resolve_auth(host)?;
        let mut chain: Vec<Host> = Vec::new();
        let mut visited = std::collections::HashSet::from([host.id.clone()]);
        let mut current = host.clone();
        while let Some(jump_id) = current.jump_host_id.clone() {
            if !visited.insert(jump_id.clone()) {
                anyhow::bail!(t!("the jump host chain contains a cycle"));
            }
            let jump = self.store.host(&jump_id)?.ok_or_else(|| {
                anyhow::anyhow!(t!("the jump host no longer exists; edit this host"))
            })?;
            chain.push(jump.clone());
            current = jump;
        }
        // JumpHop order is client-outward: the farthest jump connects first.
        let jumps = chain
            .iter()
            .rev()
            .map(|jump| {
                Ok(rssh_ssh::JumpHop {
                    host: jump.address.clone(),
                    port: jump.port,
                    username: jump.username.clone(),
                    auth: self.resolve_auth(jump).map_err(|err| {
                        anyhow::anyhow!(t!(
                            "jump host {name}: {err:#}",
                            name = jump.name,
                            err = err
                        ))
                    })?,
                })
            })
            .collect::<anyhow::Result<Vec<_>>>()?;
        let rules = match kind {
            TabKind::Terminal => self.store.forward_rules(&host.id)?,
            TabKind::Sftp => Vec::new(),
        };
        Ok((auth, jumps, rules))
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
        match result {
            Ok(ConnectOutcome::Shell(session, warnings)) => {
                let terminal = cx.new(|_| {
                    let mut terminal = Terminal::new(80, 24);
                    terminal.set_palette(self.terminal_scheme.palette());
                    terminal
                });
                Terminal::attach(&terminal, session, cx);
                let host = tab.host.clone();
                let terminal_tab_id = tab.id;
                let terminal_for_tools = terminal.clone();
                let state = self.tool_states.entry(terminal_tab_id).or_default();
                if state.terminal.as_ref().map(Entity::entity_id)
                    != Some(terminal_for_tools.entity_id())
                {
                    *state = ToolState {
                        terminal: Some(terminal_for_tools),
                        ..ToolState::default()
                    };
                }
                let view = cx.new(|cx| TerminalView::new(host.clone(), terminal, cx));
                view.update(cx, |view, cx| {
                    view.set_terminal_font(
                        terminal_font.0.clone(),
                        terminal_font.1,
                        terminal_font.2,
                        cx,
                    );
                });
                tab.state = TabState::Open(view);
                if activate {
                    self.pending_focus = Some(terminal_tab_id);
                }
                if !self
                    .tabs
                    .iter()
                    .any(|tab| tab.host.id == host.id && tab.kind == TabKind::Sftp)
                {
                    let id = self.next_tab_id;
                    self.next_tab_id += 1;
                    self.tabs.push(Tab {
                        id,
                        host,
                        kind: TabKind::Sftp,
                        state: TabState::Connecting,
                    });
                    self.start_connect(id, cx);
                }
                for warning in warnings {
                    let _ = cx.update_window(self.window_handle, |_, window, cx| {
                        window.push_notification(
                            Notification::warning(warning).title(t!("Port forwarding")),
                            cx,
                        );
                    });
                }
            }
            Ok(ConnectOutcome::Files(sftp)) => {
                let host = tab_host.clone();
                let runtime = self.runtime.clone();
                let transfers = self.transfers.clone();
                let view = cx.new(|cx| SftpView::new(host.clone(), sftp, runtime, transfers, cx));
                if self.tabs.iter().any(|tab| {
                    tab.host.id == host.id
                        && tab.kind == TabKind::Terminal
                        && matches!(tab.state, TabState::Open(_))
                }) {
                    let workspace = cx.entity();
                    let transfers_workspace = workspace.clone();
                    let follow_host = host.clone();
                    let transfers_host = host.clone();
                    view.update(cx, |view, cx| {
                        view.set_toolbar_callbacks(
                            Arc::new(move |_, cx| {
                                let tab_id = workspace.update(cx, |workspace, _| {
                                    workspace.terminal_tab_for_host(&follow_host.id)
                                })?;
                                workspace
                                    .update(cx, |workspace, cx| {
                                        workspace.tool_states.entry(tab_id).or_default().active =
                                            ToolKind::Files;
                                        cx.notify();
                                        let terminal = match workspace
                                            .tabs
                                            .get(tab_id)
                                            .map(|tab| &tab.state)
                                        {
                                            Some(TabState::Open(view)) => {
                                                view.read(cx).terminal.clone()
                                            }
                                            _ => return None,
                                        };
                                        Some(terminal.read(cx).working_directory())
                                    })
                                    .unwrap_or(None)
                            }),
                            Arc::new(move |window, cx| {
                                let Some(terminal_tab_id) =
                                    transfers_workspace.update(cx, |workspace, _| {
                                        workspace.terminal_tab_for_host(&transfers_host.id)
                                    })
                                else {
                                    return;
                                };
                                transfers_workspace.update(cx, |workspace, cx| {
                                    workspace.activate_tool(
                                        &transfers_host,
                                        terminal_tab_id,
                                        ToolKind::Transfers,
                                        window,
                                        cx,
                                    );
                                });
                            }),
                            cx,
                        );
                    });
                }
                if let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) {
                    tab.state = TabState::Sftp(view);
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
                tab.state = TabState::Failed(format!("{err:#}"));
            }
        }
        self.sync_monitor(cx);
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
        let host_id = tab.host.id.clone();
        let tab_id = tab.id;
        let close_tools = tab.kind == TabKind::Terminal
            && !self.tabs.iter().any(|candidate| {
                candidate.id != tab_id
                    && candidate.host.id == host_id
                    && candidate.kind == TabKind::Terminal
            });
        let active_id = self
            .active_tab
            .and_then(|index| self.tabs.get(index))
            .map(|tab| tab.id);
        let active_removed = active_id.is_some_and(|id| id == tab_id);
        let removed_ids: Vec<usize> = self
            .tabs
            .iter()
            .filter(|candidate| {
                candidate.id == tab_id || (close_tools && candidate.host.id == host_id)
            })
            .map(|candidate| candidate.id)
            .collect();
        let closed_tool_state_ids: Vec<usize> = self
            .tabs
            .iter()
            .filter(|candidate| {
                candidate.kind == TabKind::Terminal
                    && candidate.host.id == host_id
                    && (close_tools || candidate.id == tab_id)
            })
            .map(|candidate| candidate.id)
            .collect();
        for tab in &self.tabs {
            if !removed_ids.contains(&tab.id) {
                continue;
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
        self.tabs.retain(|tab| !removed_ids.contains(&tab.id));
        self.active_tab = match active_id {
            Some(id) if !removed_ids.contains(&id) => self
                .tabs
                .iter()
                .position(|tab| tab.id == id && tab.kind == TabKind::Terminal),
            _ => (index..self.tabs.len())
                .find(|index| self.tabs[*index].kind == TabKind::Terminal)
                .or_else(|| {
                    (0..index.min(self.tabs.len()))
                        .rev()
                        .find(|index| self.tabs[*index].kind == TabKind::Terminal)
                }),
        };
        self.tool_states
            .retain(|id, _| !closed_tool_state_ids.contains(id));
        if self.active_tab.is_none() {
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

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        let palette = self.terminal_scheme.palette();
        let terminal_foreground = to_hsla(palette.foreground);
        let terminal_muted = terminal_foreground.opacity(0.66);
        let terminal_border = terminal_foreground.opacity(0.16);
        let tab_bar_background = to_hsla(palette.background);
        let active_tab_background = palette
            .gradient
            .map(|gradient| to_hsla(gradient.top))
            .unwrap_or_else(|| to_hsla(palette.background));
        let inactive_tab_background = terminal_foreground.opacity(0.035);
        let hovered_tab_background = terminal_foreground.opacity(0.075);
        h_flex()
            .id("tab-bar")
            .test_support()
            .h(px(40.))
            .flex_none()
            .items_end()
            .gap_1()
            .px_2()
            .pt_1p5()
            .pb_0()
            .overflow_x_scroll()
            .bg(tab_bar_background)
            .border_b_1()
            .border_color(terminal_border)
            .children(
                self.tabs
                    .iter()
                    .enumerate()
                    .filter(|(_, tab)| tab.kind == TabKind::Terminal)
                    .map(|(index, tab)| {
                        let active = self.active_tab == Some(index);
                        let label = tab.host.name.clone();
                        let group = format!("session-tab-{}", tab.id);
                        let status_color = match &tab.state {
                            TabState::Connecting => cx.theme().warning,
                            TabState::Failed(_) => cx.theme().danger,
                            TabState::Open(view) => {
                                if view.read(cx).terminal.read(cx).is_connected() {
                                    cx.theme().success
                                } else {
                                    cx.theme().muted_foreground
                                }
                            }
                            TabState::Sftp(_) => cx.theme().success,
                        };
                        h_flex()
                            .id(ElementId::Name(format!("tab-{}", tab.id).into()))
                            .test_support()
                            .aria_label(label.clone())
                            .group(group.as_str())
                            .flex_none()
                            .w(px(168.))
                            .h(px(32.))
                            .items_center()
                            .gap_2()
                            .px_2p5()
                            .cursor_pointer()
                            .rounded_tl(px(10.))
                            .rounded_tr(px(10.))
                            .rounded_bl(px(5.))
                            .rounded_br(px(5.))
                            .text_color(if active {
                                terminal_foreground
                            } else {
                                terminal_muted
                            })
                            .when(!active, |this| {
                                this.bg(inactive_tab_background)
                                    .hover(|this| this.bg(hovered_tab_background))
                            })
                            .when(active, |this| {
                                this.bg(active_tab_background)
                                    .rounded_bl(px(0.))
                                    .rounded_br(px(0.))
                                    .border_t_1()
                                    .border_l_1()
                                    .border_r_1()
                                    .border_color(terminal_border)
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.activate_tab(index, cx);
                            }))
                            .child(
                                div()
                                    .flex_none()
                                    .size(px(16.))
                                    .rounded_sm()
                                    .bg(status_color.opacity(0.14))
                                    .flex()
                                    .items_center()
                                    .justify_center()
                                    .child(div().size(px(6.)).rounded_full().bg(status_color)),
                            )
                            .child(
                                div()
                                    .flex_1()
                                    .min_w(px(0.))
                                    .whitespace_nowrap()
                                    .text_ellipsis()
                                    .text_sm()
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
                                    .text_color(terminal_muted)
                                    .when(!active, |this| this.opacity(0.))
                                    .group_hover(group.as_str(), |this| this.opacity(1.))
                                    .hover(|this| {
                                        this.bg(terminal_foreground.opacity(0.12))
                                            .text_color(terminal_foreground)
                                    })
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.close_tab(index, cx);
                                        cx.stop_propagation();
                                    }))
                                    .child(Icon::new(IconName::X).xsmall()),
                            )
                    }),
            )
            .into_any_element()
    }

    fn render_tab_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(active) = self.active_tab else {
            return div().into_any_element();
        };
        let Some(tab) = self.tabs.get(active) else {
            return div().into_any_element();
        };
        let host = tab.host.clone();
        let terminal_index = Some(active);
        let tab_id = tab.id;
        let files_index = self
            .tabs
            .iter()
            .position(|tab| tab.host.id == host.id && tab.kind == TabKind::Sftp);
        let active_tool = self
            .tool_states
            .get(&tab_id)
            .map(|state| state.active)
            .unwrap_or_default();
        let terminal = self.render_terminal_panel(terminal_index, &host, window, cx);
        let tools = self.render_tools_panel(files_index, &host, tab_id, active_tool, cx);

        div()
            .id("session-workspace")
            .test_support()
            .flex_1()
            .min_h(px(0.))
            .bg(visual::canvas(cx))
            .child(
                v_resizable("session-split")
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
                    ),
            )
            .into_any_element()
    }

    fn render_terminal_panel(
        &mut self,
        index: Option<usize>,
        host: &Host,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let palette = self.terminal_scheme.palette();
        let terminal_background = palette.background_fill();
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
                                    this.open_tab(connect_host.clone(), TabKind::Terminal, cx);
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
                .child(div().text_sm().child(message.clone()))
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
                            Button::new("close-failed")
                                .outline()
                                .label(t!("Close"))
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.close_tab(index, cx);
                                })),
                        ),
                )
                .into_any_element(),
            TabState::Open(view) => {
                if self.active_tab == Some(index) && self.pending_focus == Some(tab.id) {
                    let focus_handle = view.read(cx).focus_handle().clone();
                    focus_handle.focus(window, cx);
                    self.pending_focus = None;
                }
                v_flex()
                    .id("terminal-panel")
                    .test_support()
                    .size_full()
                    .bg(terminal_background)
                    .border_1()
                    .border_color(terminal_border)
                    .min_h(px(0.))
                    .overflow_hidden()
                    .child(view.clone())
                    .into_any_element()
            }
            TabState::Sftp(_) => div().into_any_element(),
        }
    }

    fn render_tool_tabs(
        &self,
        host: &Host,
        tab_id: usize,
        active: ToolKind,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let selected_color = visual::icon(cx);
        let hover_background = visual::hover(cx);
        let tab_border = visual::divider(cx);
        h_flex()
            .id("tool-tabs")
            .test_support()
            .h(px(40.))
            .flex_none()
            .items_end()
            .px_1()
            .pt_1()
            .gap_1()
            .overflow_x_scroll()
            .bg(visual::canvas(cx))
            .children(ToolKind::ALL.into_iter().map(|kind| {
                let selected = active == kind;
                let tool_host = host.clone();
                h_flex()
                    .id(ElementId::Name(format!("tool-{}", kind.id()).into()))
                    .test_support()
                    .flex_none()
                    .items_center()
                    .justify_center()
                    .gap_1p5()
                    .h(px(32.))
                    .min_w(px(76.))
                    .px_3()
                    .cursor_pointer()
                    .rounded_t_lg()
                    .border_t_1()
                    .border_l_1()
                    .border_r_1()
                    .border_color(if selected {
                        tab_border
                    } else {
                        cx.theme().transparent
                    })
                    .bg(if selected {
                        visual::surface(cx)
                    } else {
                        cx.theme().transparent
                    })
                    .text_color(if selected {
                        cx.theme().foreground
                    } else {
                        cx.theme().muted_foreground
                    })
                    .hover(|this| {
                        this.bg(if selected {
                            visual::surface(cx)
                        } else {
                            hover_background
                        })
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.activate_tool(&tool_host, tab_id, kind, window, cx);
                    }))
                    .child(Icon::new(kind.icon()).xsmall().text_color(if selected {
                        selected_color
                    } else {
                        cx.theme().muted_foreground
                    }))
                    .child(div().text_xs().child(kind.label()))
                    .into_any_element()
            }))
            .into_any_element()
    }

    fn render_files_content(
        &self,
        index: Option<usize>,
        host: &Host,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match index {
            None => {
                let files_host = host.clone();
                v_flex()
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
                                        this.open_tab(files_host.clone(), TabKind::Sftp, cx);
                                    })),
                            ),
                    )
                    .into_any_element()
            }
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
                        .child(div().text_sm().child(message.clone()))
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
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let content = match active {
            ToolKind::Files => self.render_files_content(files_index, host, cx),
            ToolKind::Transfers => self.transfers.clone().into_any_element(),
            ToolKind::Forwarding => self.render_forwarding_panel(host, cx),
            ToolKind::Processes | ToolKind::Network | ToolKind::Command => {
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
            .child(self.render_tool_tabs(host, tab_id, active, cx))
            .child(
                div()
                    .id("tool-content")
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .child(content),
            )
            .into_any_element()
    }

    fn render_forwarding_panel(&self, host: &Host, cx: &mut Context<Self>) -> AnyElement {
        let rules = self.store.forward_rules(&host.id).unwrap_or_default();
        let edit_host = host.clone();
        let edit_store = self.store.clone();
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
            list = list.children(rules.iter().enumerate().map(|(index, rule)| {
                h_flex()
                    .id(ElementId::Name(format!("forward-row-{index}").into()))
                    .test_support()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(
                        Icon::new(IconName::ArrowLeftRight)
                            .xsmall()
                            .text_color(visual::purple_icon(cx)),
                    )
                    .child(
                        div()
                            .text_xs()
                            .font(font(cx.theme().mono_font_family.clone()))
                            .child(forward_rule_label(rule)),
                    )
                    .into_any_element()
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
                    .px_3()
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(
                        Icon::new(IconName::ArrowLeftRight)
                            .small()
                            .text_color(cx.theme().primary),
                    )
                    .child(div().text_sm().child(t!("Forwarding")))
                    .child(div().flex_1())
                    .child(
                        Button::new("edit-forward-rules")
                            .outline()
                            .small()
                            .label(t!("Manage"))
                            .on_click(move |_, window, cx| {
                                crate::forward_dialog::open(
                                    &edit_host,
                                    edit_store.clone(),
                                    window,
                                    cx,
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
        let text = output.map(|output| output.text.clone()).unwrap_or_default();
        let loading = output.is_some_and(|output| output.loading);
        let error = output.and_then(|output| output.error.clone());
        let connected = state
            .and_then(|state| state.terminal.as_ref())
            .is_some_and(|terminal| terminal.read(cx).is_connected());
        let command_input = state.and_then(|state| state.command_input.clone());
        let mut panel = v_flex()
            .id(ElementId::Name(format!("{}-panel", kind.id()).into()))
            .test_support()
            .size_full()
            .min_h(px(0.))
            .child(
                h_flex()
                    .h(px(40.))
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(
                        Icon::new(kind.icon())
                            .small()
                            .text_color(cx.theme().primary),
                    )
                    .child(div().text_sm().child(kind.label()))
                    .child(div().flex_1()),
            );
        if kind == ToolKind::Command {
            panel = panel.child(
                h_flex()
                    .flex_none()
                    .items_center()
                    .gap_2()
                    .p_2()
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(
                        div().flex_1().child(
                            command_input
                                .as_ref()
                                .map(|input| {
                                    Input::new(input)
                                        .id("remote-command-input")
                                        .into_any_element()
                                })
                                .unwrap_or_else(|| div().into_any_element()),
                        ),
                    )
                    .child(
                        Button::new("run-remote-command")
                            .primary()
                            .small()
                            .icon(IconName::Play)
                            .label(t!("Run"))
                            .disabled(!connected || loading)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.run_remote_command(tab_id, cx);
                            })),
                    ),
            );
        } else {
            panel = panel.child(
                h_flex()
                    .h(px(32.))
                    .flex_none()
                    .justify_end()
                    .px_2()
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(
                        Button::new("refresh-remote-tool")
                            .ghost()
                            .xsmall()
                            .icon(IconName::RefreshCw)
                            .label(t!("Refresh"))
                            .disabled(!connected || loading)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.refresh_remote_tool(tab_id, kind, cx);
                            })),
                    ),
            );
        }
        if kind == ToolKind::Processes {
            panel = panel.child(self.render_process_table(tab_id, loading, error, cx));
        } else {
            panel = panel.child(
                div()
                    .id(ElementId::Name(format!("{}-output", kind.id()).into()))
                    .test_support()
                    .flex_1()
                    .min_h(px(0.))
                    .overflow_y_scroll()
                    .p_3()
                    .when(kind == ToolKind::Command, |this| this.pl_5())
                    .font(font(cx.theme().mono_font_family.clone()))
                    .text_xs()
                    .map(|this| match &error {
                        Some(error) => this.text_color(cx.theme().danger).child(error.clone()),
                        None if text.is_empty() => this
                            .text_color(cx.theme().muted_foreground)
                            .child(if loading {
                                t!("Updating…")
                            } else {
                                t!("No output.")
                            }),
                        None => this.child(text),
                    }),
            );
        }
        panel.into_any_element()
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
        let sort = state.process_sort.column;
        let descending = state.process_sort.descending;
        let mut rows = state.process_rows.iter().collect::<Vec<_>>();
        rows.sort_by(|left, right| {
            let ordering = compare_processes(left, right, sort);
            let ordering = if descending {
                ordering.reverse()
            } else {
                ordering
            };
            ordering.then_with(|| left.pid.cmp(&right.pid))
        });
        let count = rows.len();
        let content = if let Some(error) = error {
            div()
                .p_3()
                .text_xs()
                .text_color(cx.theme().danger)
                .child(error)
                .into_any_element()
        } else if rows.is_empty() {
            div()
                .p_3()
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
                .min_w(px(560.))
                .h_full()
                .child(
                    h_flex()
                        .h(px(30.))
                        .flex_none()
                        .items_center()
                        .gap_2()
                        .px_2()
                        .border_b_1()
                        .border_color(visual::divider(cx))
                        .text_xs()
                        .child(self.render_process_sort_button(
                            tab_id,
                            ProcessSort::Pid,
                            sort,
                            descending,
                            cx,
                        ))
                        .child(self.render_process_sort_button(
                            tab_id,
                            ProcessSort::User,
                            sort,
                            descending,
                            cx,
                        ))
                        .child(self.render_process_sort_button(
                            tab_id,
                            ProcessSort::Memory,
                            sort,
                            descending,
                            cx,
                        ))
                        .child(self.render_process_sort_button(
                            tab_id,
                            ProcessSort::Cpu,
                            sort,
                            descending,
                            cx,
                        ))
                        .child(self.render_process_sort_button(
                            tab_id,
                            ProcessSort::Command,
                            sort,
                            descending,
                            cx,
                        )),
                )
                .child(
                    div()
                        .id("process-rows")
                        .test_support()
                        .flex_1()
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .children(rows.into_iter().map(|process| {
                            h_flex()
                                .id(ElementId::Name(
                                    format!("process-row-{}", process.pid).into(),
                                ))
                                .test_support()
                                .h(px(26.))
                                .flex_none()
                                .items_center()
                                .gap_2()
                                .px_2()
                                .text_xs()
                                .border_b_1()
                                .border_color(visual::divider(cx))
                                .child(div().w(px(64.)).child(process.pid.to_string()))
                                .child(
                                    div()
                                        .w(px(72.))
                                        .whitespace_nowrap()
                                        .text_ellipsis()
                                        .child(process.user.clone()),
                                )
                                .child(div().w(px(76.)).child(format_bytes(process.memory)))
                                .child(div().w(px(58.)).child(format!("{:.1}%", process.cpu)))
                                .child(
                                    div()
                                        .flex_1()
                                        .whitespace_nowrap()
                                        .text_ellipsis_middle()
                                        .child(process.command.clone()),
                                )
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
            .child(
                v_flex()
                    .size_full()
                    .child(
                        h_flex()
                            .h(px(26.))
                            .flex_none()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("{count} processes", count = count))
                            .child(t!("Click a column to sort")),
                    )
                    .child(content),
            )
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
        let width = match column {
            ProcessSort::Pid => px(64.),
            ProcessSort::User => px(72.),
            ProcessSort::Memory => px(76.),
            ProcessSort::Cpu => px(58.),
            ProcessSort::Command => px(220.),
        };
        Button::new(ElementId::Name(
            format!("process-sort-{}", column.id()).into(),
        ))
        .ghost()
        .xsmall()
        .icon(if selected == column {
            if descending {
                IconName::ArrowDown
            } else {
                IconName::ArrowUp
            }
        } else {
            IconName::ArrowDownUp
        })
        .label(column.label())
        .when(selected == column, |this| {
            this.text_color(cx.theme().primary)
        })
        .on_click(cx.listener(move |this, _, _, cx| {
            this.sort_processes(tab_id, column, cx);
        }))
        .w(width)
        .into_any_element()
    }

    fn render_host_detail(&self, host: &Host, cx: &mut Context<Self>) -> AnyElement {
        let auth = match &host.auth {
            AuthMethod::Password => t!("Password (encrypted vault)").into_owned(),
            AuthMethod::None => t!("No password: agent / default keys").into_owned(),
            AuthMethod::Key { path } => t!("Private key: {path}", path = path).into_owned(),
            AuthMethod::Credential { id } => t!("Credential: {id}", id = id).into_owned(),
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
        let forwards_store = self.store.clone();

        v_flex()
            .flex_1()
            .items_center()
            .justify_center()
            .gap_4()
            .child(
                Icon::new(IconName::Server)
                    .large()
                    .text_color(visual::icon(cx)),
            )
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
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_tab(connect_host.clone(), TabKind::Terminal, cx);
                            })),
                    )
                    .child(
                        Button::new("open-sftp")
                            .outline()
                            .icon(IconName::Folder)
                            .label(t!("Browse files"))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.open_tab(files_host.clone(), TabKind::Sftp, cx);
                            })),
                    )
                    .child(
                        Button::new("edit-host")
                            .outline()
                            .icon(IconName::Pencil)
                            .label(t!("Edit"))
                            .on_click(move |_, window, cx| {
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
                            .on_click(cx.listener(move |_, _, window, cx| {
                                crate::forward_dialog::open(
                                    &forwards_host,
                                    forwards_store.clone(),
                                    window,
                                    cx,
                                );
                            })),
                    ),
            )
            .into_any_element()
    }
}

/// Runs on the SSH runtime: connect (optionally through a jump chain), then
/// apply the host's forward rules to shell sessions. Rule failures are
/// warnings, not connection errors.
async fn connect_host(
    host: &Host,
    auth: Auth,
    jumps: &[rssh_ssh::JumpHop],
    kind: TabKind,
    rules: Vec<rssh_hosts::ForwardRule>,
) -> anyhow::Result<ConnectOutcome> {
    match kind {
        TabKind::Terminal => {
            let session = rssh_ssh::connect_jumps(
                jumps,
                &host.address,
                host.port,
                &host.username,
                auth,
                80,
                24,
            )
            .await?;
            let mut warnings = Vec::new();
            for rule in rules {
                let listen_host = if rule.listen_host.is_empty() {
                    "127.0.0.1".to_string()
                } else {
                    rule.listen_host.clone()
                };
                let (forward, label) = match rule.direction {
                    ForwardDirection::Local => (
                        rssh_ssh::Forward::Local {
                            listen_port: rule.listen_port,
                            target_host: rule.target_host.clone(),
                            target_port: rule.target_port,
                        },
                        format!(
                            "-L 127.0.0.1:{} → {}:{}",
                            rule.listen_port, rule.target_host, rule.target_port
                        ),
                    ),
                    ForwardDirection::Remote => (
                        rssh_ssh::Forward::Remote {
                            listen_host: listen_host.clone(),
                            listen_port: rule.listen_port,
                            target_host: rule.target_host.clone(),
                            target_port: rule.target_port,
                        },
                        format!(
                            "-R {listen_host}:{} → {}:{}",
                            rule.listen_port, rule.target_host, rule.target_port
                        ),
                    ),
                };
                if let Err(err) = session.start_forward(forward).await {
                    warnings
                        .push(t!("{label} failed: {err:#}", label = label, err = err).into_owned());
                }
            }
            Ok(ConnectOutcome::Shell(session, warnings))
        }
        TabKind::Sftp => {
            rssh_sftp::connect_jumps(jumps, &host.address, host.port, &host.username, auth)
                .await
                .map(ConnectOutcome::Files)
        }
    }
}

fn forward_rule_label(rule: &rssh_hosts::ForwardRule) -> String {
    match rule.direction {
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

fn parse_processes(output: &str) -> Vec<ProcessInfo> {
    output
        .lines()
        .filter_map(|line| {
            let mut fields = line.split_whitespace();
            let pid = fields.next()?.parse::<u32>().ok()?;
            let user = fields.next()?.to_string();
            let cpu = fields.next()?.parse::<f32>().ok()?;
            let rss = fields.next()?.parse::<u64>().ok()?;
            let command = fields.collect::<Vec<_>>().join(" ");
            Some(ProcessInfo {
                pid,
                user,
                memory: rss.saturating_mul(1024),
                cpu,
                command,
            })
        })
        .take(500)
        .collect()
}

fn compare_processes(left: &ProcessInfo, right: &ProcessInfo, sort: ProcessSort) -> Ordering {
    match sort {
        ProcessSort::Pid => left.pid.cmp(&right.pid),
        ProcessSort::User => left.user.cmp(&right.user),
        ProcessSort::Memory => left.memory.cmp(&right.memory),
        ProcessSort::Cpu => left.cpu.partial_cmp(&right.cpu).unwrap_or(Ordering::Equal),
        ProcessSort::Command => left.command.cmp(&right.command),
    }
}

fn remote_tool_command(kind: ToolKind) -> String {
    match kind {
        ToolKind::Processes => r#"
if ps -axo pid=,user=,pcpu=,rss=,args= >/dev/null 2>&1; then
  ps -axo pid=,user=,pcpu=,rss=,args= 2>/dev/null | head -n 500
elif ps -eo pid=,user=,pcpu=,rss=,args= >/dev/null 2>&1; then
  ps -eo pid=,user=,pcpu=,rss=,args= 2>/dev/null | head -n 500
else
  printf 'Process information is not available.\n'
fi
"#
        .to_string(),
        ToolKind::Network => r#"
if command -v ss >/dev/null 2>&1; then
  connections=$(ss -tunap 2>/dev/null | head -n 120)
elif command -v netstat >/dev/null 2>&1; then
  connections=$({ netstat -anv -p tcp; netstat -anv -p udp; } 2>/dev/null | head -n 120)
else
  connections=''
fi
if [ -n "$connections" ]; then
  printf '%s\n' "$connections"
else
  printf 'No network connection information is available.\n'
fi
"#
        .to_string(),
        _ => unreachable!("only process and network tools use fixed commands"),
    }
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
        let main = v_flex()
            .flex_1()
            .min_w(px(0.))
            .h_full()
            .map(|this| {
                if !self.tabs.iter().any(|tab| tab.kind == TabKind::Terminal) {
                    match &self.selected_host {
                        Some(host) => this.child(self.render_host_detail(host, cx)),
                        None => this.child(
                            v_flex()
                                .flex_1()
                                .items_center()
                                .justify_center()
                                .gap_2()
                                .text_color(cx.theme().muted_foreground)
                                .child(div().text_lg().child("rssh"))
                                .child(t!(
                                    "Double-click a host to connect, or create one with “New host”."
                                )),
                        ),
                    }
                } else {
                    this.child(self.render_tab_bar(cx))
                        .child(self.render_tab_content(window, cx))
                }
            })
            .into_any_element();

        h_flex()
            .size_full()
            .items_stretch()
            .bg(visual::canvas(cx))
            .text_color(cx.theme().foreground)
            .child(
                v_flex()
                    .id("connection-sidebar")
                    .test_support()
                    .w(px(280.))
                    .h_full()
                    .flex_none()
                    .bg(visual::sidebar(cx))
                    .border_r_1()
                    .border_color(visual::divider(cx))
                    .child(
                        v_resizable("connection-sidebar-split")
                            .child(
                                resizable_panel()
                                    .size(px(440.))
                                    .size_range(px(240.)..px(640.))
                                    .child(self.monitor.clone()),
                            )
                            .child(
                                resizable_panel()
                                    .size(px(360.))
                                    .size_range(px(140.)..px(1000.))
                                    .child(
                                        div()
                                            .id("connections-panel")
                                            .test_support()
                                            .size_full()
                                            .child(self.host_panel.clone()),
                                    ),
                            ),
                    ),
            )
            .child(main)
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{
        ProcessSort, ToolKind, await_remote_output, compare_processes, parse_processes,
        remote_tool_command,
    };

    #[cfg(unix)]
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
