use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Icon, Root, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    notification::Notification,
    v_flex,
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
use crate::i18n::t;
use crate::sftp::SftpView;
use crate::terminal::{Terminal, TerminalView};

pub struct Workspace {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    runtime: Arc<tokio::runtime::Runtime>,
    window_handle: AnyWindowHandle,
    host_panel: Entity<HostPanel>,
    selected_host: Option<Host>,
    tabs: Vec<Tab>,
    active_tab: Option<usize>,
    next_tab_id: usize,
    pending_focus: Option<usize>,
    _subscriptions: Vec<Subscription>,
}

struct Tab {
    id: usize,
    host: Host,
    kind: TabKind,
    state: TabState,
}

#[derive(Clone, Copy, PartialEq, Eq)]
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

impl Workspace {
    pub fn new(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let host_panel = cx.new(|cx| HostPanel::new(store.clone(), secrets.clone(), window, cx));
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .expect("cannot start the SSH runtime");
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.subscribe(&host_panel, |this, _, event, cx| match event {
            HostPanelEvent::Activate(host) => {
                this.selected_host = Some(host.clone());
                cx.notify();
            }
            HostPanelEvent::Connect(host) => {
                this.open_tab(host.clone(), TabKind::Terminal, cx);
            }
            HostPanelEvent::Files(host) => {
                this.open_tab(host.clone(), TabKind::Sftp, cx);
            }
            HostPanelEvent::Changed => {
                if let Some(selected) = &this.selected_host {
                    this.selected_host = this.store.host(&selected.id).ok().flatten();
                }
                cx.notify();
            }
        }));
        Self {
            store,
            secrets,
            runtime: Arc::new(runtime),
            window_handle: window.window_handle(),
            host_panel,
            selected_host: None,
            tabs: Vec::new(),
            active_tab: None,
            next_tab_id: 0,
            pending_focus: None,
            _subscriptions: subscriptions,
        }
    }

    pub fn host_panel(&self) -> Entity<HostPanel> {
        self.host_panel.clone()
    }

    fn open_tab(&mut self, host: Host, kind: TabKind, cx: &mut Context<Self>) {
        if let Some(index) = self
            .tabs
            .iter()
            .position(|tab| tab.host.id == host.id && tab.kind == kind)
        {
            self.active_tab = Some(index);
            self.pending_focus = Some(self.tabs[index].id);
            cx.notify();
            return;
        }
        let id = self.next_tab_id;
        self.next_tab_id += 1;
        self.tabs.push(Tab {
            id,
            host,
            kind,
            state: TabState::Connecting,
        });
        self.active_tab = Some(self.tabs.len() - 1);
        self.start_connect(id, cx);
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
        self.tabs[index].state = TabState::Connecting;
        // Resolve secrets, the jump chain and forward rules up front so local
        // errors fail the tab immediately instead of after a network round trip.
        let prepared = self.prepare_connect(&host, kind);
        let (auth, jumps, rules) = match prepared {
            Ok(prepared) => prepared,
            Err(err) => {
                self.tabs[index].state = TabState::Failed(format!("{err:#}"));
                cx.notify();
                return;
            }
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.runtime.spawn(async move {
            let result = connect_host(&host, auth, &jumps, kind, rules).await;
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
        let Some(tab) = self.tabs.iter_mut().find(|tab| tab.id == tab_id) else {
            return;
        };
        match result {
            Ok(ConnectOutcome::Shell(session, warnings)) => {
                let terminal = cx.new(|_| Terminal::new(80, 24));
                Terminal::attach(&terminal, session, cx);
                let host = tab.host.clone();
                let view = cx.new(|cx| TerminalView::new(host, terminal, cx));
                tab.state = TabState::Open(view);
                self.pending_focus = Some(tab_id);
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
                let host = tab.host.clone();
                let runtime = self.runtime.clone();
                let view = cx.new(|cx| SftpView::new(host, sftp, runtime, cx));
                tab.state = TabState::Sftp(view);
            }
            Err(err) => {
                tab.state = TabState::Failed(format!("{err:#}"));
            }
        }
        cx.notify();
    }

    fn close_tab(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(tab) = self.tabs.get(index) else {
            return;
        };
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
        self.tabs.remove(index);
        self.active_tab = match self.active_tab {
            Some(active) if active == index => {
                if self.tabs.is_empty() {
                    None
                } else {
                    Some(active.min(self.tabs.len() - 1))
                }
            }
            Some(active) if active > index => Some(active - 1),
            other => other,
        };
        cx.notify();
    }

    fn render_tab_bar(&self, cx: &mut Context<Self>) -> AnyElement {
        h_flex()
            .id("tab-bar")
            .test_support()
            .items_center()
            .gap_1()
            .px_2()
            .py_1()
            .border_b_1()
            .border_color(cx.theme().border)
            .children(self.tabs.iter().enumerate().map(|(index, tab)| {
                let active = self.active_tab == Some(index);
                let label = match &tab.state {
                    TabState::Open(view) => view
                        .read(cx)
                        .terminal
                        .read(cx)
                        .title
                        .clone()
                        .unwrap_or_else(|| tab.host.name.clone()),
                    TabState::Sftp(_) => t!("{name} · files", name = &tab.host.name).into_owned(),
                    _ => tab.host.name.clone(),
                };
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
                    .items_center()
                    .gap_1p5()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(active, |this| this.bg(cx.theme().secondary))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.active_tab = Some(index);
                        this.pending_focus = Some(this.tabs[index].id);
                        cx.notify();
                    }))
                    .child(div().size(px(6.)).rounded_full().bg(status_color))
                    .child(div().text_sm().child(label))
                    .child(
                        Button::new(ElementId::Name(format!("close-tab-{}", tab.id).into()))
                            .ghost()
                            .xsmall()
                            .icon(IconName::X)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.close_tab(index, cx);
                                cx.stop_propagation();
                            })),
                    )
            }))
            .into_any_element()
    }

    fn render_tab_content(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let Some(index) = self.active_tab else {
            return div().into_any_element();
        };
        let Some(tab) = self.tabs.get(index) else {
            return div().into_any_element();
        };
        match &tab.state {
            TabState::Connecting => v_flex()
                .id("connecting")
                .test_support()
                .flex_1()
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
                .flex_1()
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
            TabState::Open(view) => {
                if self.pending_focus == Some(tab.id) {
                    let focus_handle = view.read(cx).focus_handle().clone();
                    focus_handle.focus(window, cx);
                    self.pending_focus = None;
                }
                view.clone().into_any_element()
            }
            TabState::Sftp(view) => {
                self.pending_focus = None;
                view.clone().into_any_element()
            }
        }
    }

    fn render_host_detail(&self, host: &Host, cx: &mut Context<Self>) -> AnyElement {
        let auth = match &host.auth {
            AuthMethod::Password => t!("Password (system keychain)").into_owned(),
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
                    .text_color(cx.theme().muted_foreground),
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

impl Render for Workspace {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let main = if self.tabs.is_empty() {
            match &self.selected_host {
                Some(host) => self.render_host_detail(host, cx),
                None => v_flex()
                    .flex_1()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_color(cx.theme().muted_foreground)
                    .child(div().text_lg().child("rssh"))
                    .child(t!(
                        "Double-click a host to open it, or create one with “New host”."
                    ))
                    .into_any_element(),
            }
        } else {
            v_flex()
                .flex_1()
                .child(self.render_tab_bar(cx))
                .child(self.render_tab_content(window, cx))
                .into_any_element()
        };

        h_flex()
            .size_full()
            .items_stretch()
            .bg(cx.theme().background)
            .text_color(cx.theme().foreground)
            .child(
                div()
                    .w(px(280.))
                    .h_full()
                    .border_r_1()
                    .border_color(cx.theme().border)
                    .child(self.host_panel.clone()),
            )
            .child(main)
            .children(Root::render_dialog_layer(window, cx))
            .children(Root::render_sheet_layer(window, cx))
            .children(Root::render_notification_layer(window, cx))
    }
}
