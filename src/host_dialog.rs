use gpui_kit::prelude::FluentBuilder as _;

use gpui_kit::TestSupportExt as _;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, FocusableExt as _, IndexPath, Sizable as _, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    form::{field, v_form},
    h_flex,
    input::{Input, InputContentType, InputEvent, InputState, Textarea, TextareaState},
    menu::{DropdownMenu as _, PopupMenuItem},
    select::{SearchableVec, Select, SelectItem, SelectState},
};
use gpui_kit::*;
use wqshell_hosts::{
    AuthMethod, Group, Host, host_key_passphrase_key, host_password_key, key_passphrase_key,
};

use crate::dialog_input::{focus_name, form_border_color, form_input};
use crate::i18n::t;

pub(crate) const HOST_NAME_LIMIT: usize = 64;
use crate::{
    host_panel::HostPanel,
    key_fields::{key_file_picker, watch_saved_passphrase},
};

pub fn open_new(window: &mut Window, cx: &mut App, panel: Entity<HostPanel>) {
    open(None, None, window, cx, panel);
}

pub fn open_new_in_group(
    group_id: &str,
    window: &mut Window,
    cx: &mut App,
    panel: Entity<HostPanel>,
) {
    open(None, Some(group_id), window, cx, panel);
}

pub fn open_for_edit(host: &Host, window: &mut Window, cx: &mut App, panel: Entity<HostPanel>) {
    open(Some(host.clone()), None, window, cx, panel);
}

fn group_index(groups: &[Group], id: Option<&str>) -> usize {
    id.and_then(|id| groups.iter().position(|group| group.id == id))
        .map_or(0, |index| index + 1)
}

pub(crate) fn group_choices(groups: &[Group], root: String) -> Vec<String> {
    let by_id: std::collections::HashMap<_, _> = groups
        .iter()
        .map(|group| (group.id.as_str(), group))
        .collect();
    std::iter::once(root)
        .chain(groups.iter().map(|group| {
            let mut names = vec![group.name.as_str()];
            let mut parent = group.parent_id.as_deref();
            for _ in 0..groups.len() {
                let Some(group) = parent.and_then(|id| by_id.get(id)) else {
                    break;
                };
                names.push(&group.name);
                parent = group.parent_id.as_deref();
            }
            names.reverse();
            names.join(" / ")
        }))
        .collect()
}

#[derive(Clone)]
struct GroupOption {
    label: SharedString,
    id: Option<String>,
}

impl SelectItem for GroupOption {
    type Value = Option<String>;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &Self::Value {
        &self.id
    }
}

#[derive(Clone)]
pub(crate) struct Destination {
    groups: std::rc::Rc<Vec<Group>>,
    picker: Entity<SelectState<SearchableVec<GroupOption>>>,
    name: Entity<InputState>,
    creating: std::rc::Rc<std::cell::Cell<bool>>,
    pub preserve: std::rc::Rc<std::cell::Cell<bool>>,
}

impl Destination {
    pub fn new(
        groups: Vec<Group>,
        initial: Option<&str>,
        window: &mut Window,
        cx: &mut App,
    ) -> Self {
        let index = group_index(&groups, initial);
        let picker = crate::dialog_input::new_select(window, cx, |window, cx| {
            SelectState::new(
                SearchableVec::new(
                    group_choices(&groups, t!("Top level (no group)").into_owned())
                        .into_iter()
                        .zip(std::iter::once(None).chain(groups.iter().map(|g| Some(g.id.clone()))))
                        .map(|(label, id)| GroupOption {
                            label: label.into(),
                            id,
                        })
                        .collect::<Vec<_>>(),
                ),
                Some(IndexPath::new(index)),
                window,
                cx,
            )
            .searchable(true)
        });
        Self {
            groups: groups.into(),
            picker,
            name: cx.new(|cx| InputState::new(window, cx).placeholder(t!("Group name"))),
            creating: Default::default(),
            preserve: std::rc::Rc::new(std::cell::Cell::new(true)),
        }
    }

    pub fn read(&self, cx: &App) -> Result<(Option<String>, Option<String>), String> {
        let parent = self
            .picker
            .read(cx)
            .selected_value()
            .cloned()
            .ok_or_else(|| t!("Select a destination group").into_owned())?;
        let name = self
            .creating
            .get()
            .then(|| self.name.read(cx).value().trim().to_string());
        if let Some(n) = &name {
            if n.is_empty() {
                return Err(t!("Enter a group name").into_owned());
            }
            if self
                .groups
                .iter()
                .any(|g| g.parent_id == parent && &g.name == n)
            {
                return Err(t!("Group already exists").into_owned());
            }
        }
        Ok((parent, name))
    }

    pub fn render(&self, folders: bool, cx: &App) -> Div {
        let creating = self.creating.clone();
        let preserve = self.preserve.clone();
        let name = self.name.clone();
        gpui_kit::component::v_flex()
            .gap_2()
            .child(
                h_flex()
                    .gap_2()
                    .items_center()
                    .child(div().text_sm().child(if creating.get() {
                        t!("Parent group")
                    } else {
                        t!("Destination group")
                    }))
                    .child(
                        div().flex_1().min_w_0().child(
                            Select::new(&self.picker)
                                .focus_ring(false)
                                .id("move-host-group"),
                        ),
                    )
                    .child(
                        Button::new("destination-add")
                            .small()
                            .outline()
                            .label(if creating.get() {
                                t!("Cancel")
                            } else {
                                t!("New group")
                            })
                            .on_click(move |_, window, cx| {
                                creating.set(!creating.get());
                                if creating.get() {
                                    name.update(cx, |input, cx| input.focus(window, cx));
                                }
                                window.refresh();
                            }),
                    ),
            )
            .when(self.creating.get(), |form| {
                form.child(crate::dialog_input::field_input(
                    &self.name,
                    cx,
                    Input::new(&self.name).id("destination-name"),
                ))
            })
            .when(folders, |form| {
                form.child(
                    gpui_kit::component::checkbox::Checkbox::new("keep-folders")
                        .checked(preserve.get())
                        .label(t!("Keep source folders").into_owned())
                        .on_click(move |checked, window, _| {
                            preserve.set(*checked);
                            window.refresh();
                        }),
                )
            })
    }
}

pub fn open_move(host: &Host, window: &mut Window, cx: &mut App, panel: Entity<HostPanel>) {
    open_move_hosts(std::slice::from_ref(host), window, cx, panel)
}

pub(crate) fn open_move_hosts(
    hosts: &[Host],
    window: &mut Window,
    cx: &mut App,
    panel: Entity<HostPanel>,
) {
    let Some(first) = hosts.first() else { return };
    let store = panel.read(cx).store.clone();
    let groups = match store.groups() {
        Ok(groups) => groups,
        Err(e) => return window.push_notification(e.to_string(), cx),
    };
    let picker = Destination::new(groups, first.group_id.as_deref(), window, cx);
    let ids: Vec<_> = hosts.iter().map(|h| h.id.clone()).collect();
    let title = if ids.len() == 1 {
        t!("Move {name} to group", name = &first.name)
    } else {
        t!("Move {count} hosts", count = ids.len())
    }
    .into_owned();
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::panel(dialog);
        let form = picker.clone();
        let target = picker.clone();
        let ids = ids.clone();
        let panel = panel.clone();
        let store = store.clone();
        dialog
            .title(title.clone())
            .width(px(460.))
            .content(move |body, _, cx| body.child(form.render(false, cx)))
            .footer(
                DialogFooter::new()
                    .gap_2()
                    .child(
                        DialogClose::new()
                            .child(Button::new("cancel").label(t!("Cancel")).outline()),
                    )
                    .child(
                        DialogAction::new().child(Button::new("ok").label(t!("Move")).primary()),
                    ),
            )
            .button_props(DialogButtonProps::default().ok_text(t!("Move")).on_ok(
                move |_, window, cx| {
                    let result = target.read(cx).and_then(|(parent, name)| {
                        store
                            .move_hosts(&ids, parent.as_deref(), name.as_deref())
                            .map_err(|e| e.to_string())
                    });
                    match result {
                        Ok(count) => {
                            panel.update(cx, |p, cx| {
                                p.clear_selection(cx);
                                p.reload(cx);
                            });
                            if ids.len() > 1 {
                                window.push_notification(
                                    t!("Moved {count} hosts", count = count),
                                    cx,
                                );
                            }
                            true
                        }
                        Err(error) => {
                            window.push_notification(error, cx);
                            false
                        }
                    }
                },
            ))
    });
}

fn auth_index(auth: &AuthMethod) -> usize {
    match auth {
        AuthMethod::Password => 0,
        AuthMethod::None => 1,
        AuthMethod::Key { .. } => 2,
        AuthMethod::Credential { .. }
        | AuthMethod::PendingSharedKey { .. }
        | AuthMethod::PendingSyncedKey { .. } => 3,
    }
}

/// Whether offering `candidate` as a jump host would point back at the host
/// being edited, directly or through its own jump chain. Public so it can be
/// tested without a window.
pub fn jump_chain_reaches(candidate: &Host, editing: Option<&str>, hosts: &[Host]) -> bool {
    let Some(editing) = editing else {
        return false;
    };
    let mut current = Some(candidate.id.as_str());
    for _ in 0..=hosts.len() {
        match current {
            Some(id) if id == editing => return true,
            Some(id) => {
                current = hosts
                    .iter()
                    .find(|h| h.id == id)
                    .and_then(|h| h.jump_host_id.as_deref());
            }
            None => return false,
        }
    }
    false
}

#[derive(Clone, Copy)]
enum HostProbe {
    Ssh,
    Ping,
    Tcp,
}

enum HostProbeResult {
    Ssh(anyhow::Result<()>),
    Ping(Result<crate::ping::ResultOutput, crate::ping::Error>),
    Tcp(wqshell_ssh::TcpProbe),
}

fn host_probe_row(
    address: &Entity<InputState>,
    port: &Entity<InputState>,
    runtime: Option<&tokio::runtime::Handle>,
) -> impl IntoElement {
    let address = address.clone();
    let port = port.clone();
    let runtime = runtime.cloned();
    Button::new("host-tests")
        .outline()
        .label(t!("Test connection"))
        .dropdown_caret(true)
        .disabled(runtime.is_none())
        .dropdown_menu(move |menu, _, _| {
            [HostProbe::Ssh, HostProbe::Ping, HostProbe::Tcp]
                .into_iter()
                .fold(menu, |menu, kind| {
                    let address = address.clone();
                    let port = port.clone();
                    let runtime = runtime.clone();
                    menu.item(PopupMenuItem::new(probe_title(kind)).on_click(
                        move |_, window, cx| {
                            let Some(runtime) = &runtime else { return };
                            if let Err(error) = open_host_probe(
                                kind,
                                address.read(cx).value(),
                                port.read(cx).value(),
                                runtime.clone(),
                                cx,
                            ) {
                                window.push_notification(error.to_string(), cx);
                            }
                        },
                    ))
                })
        })
}

fn probe_title(kind: HostProbe) -> String {
    match kind {
        HostProbe::Ssh => t!("SSH connection diagnostics"),
        HostProbe::Ping => t!("Ping"),
        HostProbe::Tcp => t!("Test TCP port"),
    }
    .into_owned()
}

fn open_host_probe(
    kind: HostProbe,
    host: SharedString,
    port: SharedString,
    runtime: tokio::runtime::Handle,
    cx: &mut App,
) -> anyhow::Result<()> {
    let title = probe_title(kind);
    cx.open_window_sync(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(title.into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(560.), px(420.)),
                cx,
            ))),
            window_min_size: Some(size(px(360.), px(300.))),
            ..Default::default()
        },
        move |window, cx| {
            let view = cx.new(|cx| {
                let address = cx.new(|cx| InputState::new(window, cx).default_value(host));
                let port = cx.new(|cx| {
                    InputState::new(window, cx)
                        .min(1.)
                        .max(65535.)
                        .default_value(port)
                });
                focus_name(&address, None, window, cx);
                ProbeWindow {
                    kind,
                    address,
                    port,
                    runtime,
                    running: false,
                    result: None,
                }
            });
            cx.new(|cx| gpui_kit::component::Root::new(view, window, cx))
        },
    )?;
    Ok(())
}

struct ProbeWindow {
    kind: HostProbe,
    address: Entity<InputState>,
    port: Entity<InputState>,
    runtime: tokio::runtime::Handle,
    running: bool,
    result: Option<String>,
}

impl ProbeWindow {
    fn run(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let kind = self.kind;
        let host = self.address.read(cx).value().trim().to_owned();
        if host.is_empty() {
            self.result = Some(t!("Enter the host address.").into_owned());
            cx.notify();
            return;
        }
        let listen_port = if !matches!(kind, HostProbe::Ping) {
            match self.port.read(cx).value().trim().parse::<u16>() {
                Ok(port) if port > 0 => port,
                _ => {
                    self.result =
                        Some(t!("Port must be a number between 1 and 65535.").into_owned());
                    cx.notify();
                    return;
                }
            }
        } else {
            0
        };
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.running = true;
        self.result = None;
        cx.notify();
        let address = host.clone();
        self.runtime.spawn(async move {
            let result = match kind {
                HostProbe::Ssh => HostProbeResult::Ssh(
                    wqshell_ssh::check_ssh_handshake(&address, listen_port).await,
                ),
                HostProbe::Ping => HostProbeResult::Ping(crate::ping::run(&address).await),
                HostProbe::Tcp => {
                    HostProbeResult::Tcp(wqshell_ssh::probe_tcp(&address, listen_port).await)
                }
            };
            let _ = tx.send(result);
        });
        let view = cx.entity().downgrade();
        window
            .spawn(cx, async move |cx| {
                let result = rx.await;
                let _ = cx.update(|_, cx| {
                    let summary = match result {
                        Ok(HostProbeResult::Ssh(Ok(()))) => t!("SSH handshake succeeded.").into_owned(),
                        Ok(HostProbeResult::Ssh(Err(error))) => {
                            if let Some(key) = error.downcast_ref::<wqshell_ssh::HostKeyChallenge>() {
                                let message = if key.previous_fingerprints().is_empty() {
                                    t!("The SSH host fingerprint has not been trusted.")
                                } else {
                                    t!("The SSH host fingerprint changed. Verify it with the server administrator.")
                                };
                                format!("{message}\n{} {}", key.algorithm(), key.fingerprint())
                            } else {
                                t!("Connection test failed: {error}", error = format!("{error:#}")).into_owned()
                            }
                        }
                        Ok(HostProbeResult::Ping(Ok(output))) => {
                            let scope = t!(
                                "Ping from this computer to {address}",
                                address = &output.address
                            );
                            format!("{scope}\n{}", output.output)
                        }
                        Ok(HostProbeResult::Ping(Err(error))) => {
                            use crate::ping::Error;
                            let detail = match error {
                                Error::Resolve(error) => {
                                    t!("Address lookup failed: {error}", error = error)
                                }
                                Error::Missing => t!("The system Ping tool is unavailable."),
                                Error::Timeout => t!("Ping timed out."),
                                Error::Run(error) => t!("Could not run Ping: {error}", error = error),
                            };
                            format!("{host} · {detail}")
                        }
                        Ok(HostProbeResult::Tcp(result)) => {
                            let endpoint = if host.contains(':') && !host.starts_with('[') {
                                format!("[{host}]:{listen_port}")
                            } else {
                                format!("{host}:{listen_port}")
                            };
                            let scope =
                                t!("Tested from this computer: {endpoint}", endpoint = endpoint);
                            format!("{scope}\n{}", crate::i18n::tcp_probe_summary(&result))
                        }
                        Err(_) => t!("The operation was cancelled.").into_owned(),
                    };
                    let _ = view.update(cx, |view, cx| {
                        view.running = false;
                        view.result = Some(summary);
                        cx.notify();
                    });
                });
            })
            .detach();
    }
}

impl Render for ProbeWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        gpui_kit::component::v_flex()
            .size_full()
            .p_4()
            .gap_3()
            .child(
                v_form()
                    .columns(4)
                    .child(
                        field()
                            .label(t!("Address").into_owned())
                            .col_span(if !matches!(self.kind, HostProbe::Ping) { 3 } else { 4 })
                            .child(form_input(&self.address, window, cx, |input| {
                                input.id("probe-address").disabled(self.running)
                            })),
                    )
                    .when(!matches!(self.kind, HostProbe::Ping), |form| {
                        form.child(
                            field()
                                .label(t!("Port").into_owned())
                                .child(port_field("probe-port", &self.port, self.running, cx)),
                        )
                    }),
            )
            .child(
                gpui_kit::component::h_flex().justify_end().child(
                    Button::new("run-probe")
                        .primary()
                        .label(if self.running { t!("Testing…") } else { t!("Run test") })
                        .disabled(self.running)
                        .on_click(cx.listener(|view, _, window, cx| view.run(window, cx))),
                ),
            )
            .when(matches!(self.kind, HostProbe::Ssh), |body| {
                body.child(div().text_sm().text_color(cx.theme().muted_foreground)
                    .child(t!("Checks a direct SSH handshake only. No jump host or login credentials are used.")))
            })
            .when(matches!(self.kind, HostProbe::Tcp), |body| {
                body.child(div().text_sm().text_color(cx.theme().muted_foreground).child(t!(
                    "A TCP connection confirms the port accepts connections. Application health requires a protocol-specific check."
                )))
            })
            .child(
                div()
                    .id("host-probe-result")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .border_1()
                    .border_color(cx.theme().border)
                    .rounded_md()
                    .p_3()
                    .text_sm()
                    .children(self.result.iter().flat_map(|result| {
                        result.lines().map(|line| div().child(line.to_owned()))
                    })),
            )
    }
}

fn open(
    existing: Option<Host>,
    initial_group: Option<&str>,
    window: &mut Window,
    cx: &mut App,
    panel: Entity<HostPanel>,
) {
    let (store, secrets) = {
        let panel = panel.read(cx);
        (panel.store.clone(), panel.secrets.clone())
    };
    let groups = store.groups().unwrap_or_default();
    let stored_password = existing
        .as_ref()
        .map(|host| {
            secrets
                .get(&host_password_key(&host.id))
                .ok()
                .flatten()
                .is_some()
        })
        .unwrap_or(false);
    let default = |field: fn(&Host) -> String| existing.as_ref().map(field).unwrap_or_default();
    let initial_name = default(|host| host.name.clone());
    // Allow existing overlong names to be shortened without growing further.
    let input_limit = HOST_NAME_LIMIT.max(initial_name.chars().count());
    let name = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(1, 4)
            .submit_on_enter(true)
            .placeholder(t!("Optional, defaults to the address"))
            .default_value(initial_name.clone())
    });
    let notes = cx.new(|cx| {
        TextareaState::new(window, cx)
            .auto_grow(2, 4)
            .default_value(default(|host| host.notes.clone()))
    });
    let advanced = std::rc::Rc::new(std::cell::Cell::new(false));
    let http_alias = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("dev")
            .default_value(default(|host| host.http_alias.clone().unwrap_or_default()))
    });
    // Multiline inputs retain IME composition until the committed Change event.
    let name_window = window.window_handle();
    let accepted_name = std::cell::RefCell::new(initial_name);
    let name_limit_subscription = std::rc::Rc::new(cx.subscribe(&name, move |name, event, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let value = name.read(cx).value();
        let mut accepted = accepted_name.borrow_mut();
        if value.chars().take(input_limit + 1).count() <= input_limit {
            *accepted = value.to_string();
            return;
        }
        let previous = accepted.clone();
        let caret = previous
            .chars()
            .zip(value.chars())
            .take_while(|(previous, current)| previous == current)
            .map(|(character, _)| character.len_utf8())
            .sum::<usize>();
        let _ = name_window.update(cx, |_, window, cx| {
            name.update(cx, |input, cx| {
                input.set_value(previous, window, cx);
                input.set_selected_range(caret..caret, cx);
            });
        });
    }));
    let address = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("hostname or IP"))
            .default_value(default(|h| h.address.clone()))
    });
    let port = cx.new(|cx| {
        InputState::new(window, cx)
            .min(1.)
            .max(65535.)
            .placeholder("22")
            .default_value(
                existing
                    .as_ref()
                    .map(|h| h.port.to_string())
                    .unwrap_or_else(|| "22".into()),
            )
    });
    let username = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("login user"))
            .default_value(default(|h| h.username.clone()))
    });
    let password =
        cx.new(|cx| InputState::new(window, cx).placeholder(t!("Stored in the encrypted vault")));
    let key_path = cx.new(|cx| {
        InputState::new(window, cx).default_value(match existing.as_ref().map(|h| &h.auth) {
            Some(AuthMethod::Key { path }) => path.clone(),
            _ => String::new(),
        })
    });
    let legacy_passphrase = existing
        .as_ref()
        .map(|host| host_key_passphrase_key(&host.id));
    let legacy_key_path = existing.as_ref().and_then(|host| match &host.auth {
        AuthMethod::Key { path } => Some(path.clone()),
        _ => None,
    });
    let (stored_passphrase, passphrase_subscription) = watch_saved_passphrase(
        &key_path,
        secrets.clone(),
        legacy_passphrase,
        legacy_key_path,
        cx,
    );
    let passphrase =
        cx.new(|cx| InputState::new(window, cx).placeholder(t!("Optional; encrypted locally")));

    let credentials = store.credentials().unwrap_or_default();
    let auth = std::rc::Rc::new(std::cell::Cell::new(
        existing.as_ref().map_or(0, |host| auth_index(&host.auth)),
    ));

    let group_items = group_choices(&groups, t!("(no group)").into_owned());
    let group_index = group_index(
        &groups,
        existing
            .as_ref()
            .and_then(|h| h.group_id.as_deref())
            .or(initial_group),
    );
    let group = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(group_items, Some(IndexPath::new(group_index)), window, cx)
    });

    let all_hosts = store.hosts().unwrap_or_default();
    let jump_candidates: Vec<Host> = all_hosts
        .iter()
        .filter(|candidate| {
            !jump_chain_reaches(
                candidate,
                existing.as_ref().map(|h| h.id.as_str()),
                &all_hosts,
            )
        })
        .cloned()
        .collect();
    let mut jump_items = vec![t!("(direct connection)").into_owned()];
    jump_items.extend(jump_candidates.iter().map(|h| h.name.clone()));
    let jump_index = existing
        .as_ref()
        .and_then(|h| h.jump_host_id.as_ref())
        .and_then(|id| jump_candidates.iter().position(|h| &h.id == id))
        .map(|ix| ix + 1)
        .unwrap_or(0);
    let systems = crate::system_icons::SYSTEMS;
    let icon_index = existing
        .as_ref()
        .and_then(|host| host.icon_override.as_deref())
        .and_then(|key| systems.iter().position(|(id, _)| *id == key))
        .map_or(0, |i| i + 1);
    let mut names = vec![t!("Detect automatically").into_owned()];
    names.extend(systems.iter().map(|(_, name)| name.to_string()));
    let icon = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(names, Some(IndexPath::new(icon_index)), window, cx).searchable(true)
    });
    let jump = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(jump_items, Some(IndexPath::new(jump_index)), window, cx)
    });

    let credential_placeholder = match existing.as_ref().map(|host| &host.auth) {
        Some(AuthMethod::PendingSharedKey { name, .. }) => {
            t!("Select shared key {name}", name = name)
        }
        _ => t!("(select a credential)"),
    };
    let mut credential_items = vec![credential_placeholder.into_owned()];
    credential_items.extend(credentials.iter().map(|c| c.name.clone()));
    let credential_index = existing
        .as_ref()
        .and_then(|h| match &h.auth {
            AuthMethod::Credential { id } => credentials.iter().position(|c| &c.id == id),
            _ => None,
        })
        .map(|ix| ix + 1)
        .unwrap_or(0);
    let credential = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(
            credential_items,
            Some(IndexPath::new(credential_index)),
            window,
            cx,
        )
        .searchable(true)
    });

    let title = if existing.is_some() {
        t!("Edit host").into_owned()
    } else {
        t!("New host").into_owned()
    };

    let probe_runtime = panel.read(cx).probe_runtime.clone();
    let initial_selection = existing.as_ref().map(|item| 0..item.name.len());
    let initial_focus = name.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::form(dialog);
        let name_limit_subscription = name_limit_subscription.clone();
        let name = name.clone();
        let address = address.clone();
        let port = port.clone();
        let username = username.clone();
        let password = password.clone();
        let key_path = key_path.clone();
        let passphrase = passphrase.clone();
        let auth = auth.clone();
        let group = group.clone();
        let jump = jump.clone();
        let icon = icon.clone();
        let credential = credential.clone();
        let store = store.clone();
        let secrets = secrets.clone();
        let panel = panel.clone();
        let existing = existing.clone();
        let groups = groups.clone();
        let jump_candidates = jump_candidates.clone();
        let credentials = credentials.clone();

        let http_alias = http_alias.clone();
        let notes = notes.clone();
        let content_notes = notes.clone();
        let advanced = advanced.clone();
        let content_advanced = advanced.clone();
        let submit = if existing.is_some() { t!("Save") } else { t!("Create") };
        let content_http_alias = http_alias.clone();
        let content_name = name.clone();
        let probe_runtime = probe_runtime.clone();
        let content_address = address.clone();
        let content_port = port.clone();
        let content_username = username.clone();
        let content_password = password.clone();
        let content_key_path = key_path.clone();
        let content_passphrase = passphrase.clone();
        let content_auth = auth.clone();
        let content_group = group.clone();
        let content_jump = jump.clone();
        let content_icon = icon.clone();
        let content_credential = credential.clone();
        let content_stored_password = stored_password;
        let content_stored_passphrase = stored_passphrase.clone();
        let _passphrase_subscription = passphrase_subscription.clone();

        dialog
            .title(title.clone())
            .width(px(560.))
            .content(move |content, window, cx| {
                let _keep_name_limit = &name_limit_subscription;
                let selected_auth = content_auth.get();
                let expanded = content_advanced.get();
                let advanced = content_advanced.clone();
                let _watch = &_passphrase_subscription;
                let content_stored_passphrase = *content_stored_passphrase.read(cx);
                let mut form = v_form()
                    .columns(8)
                    .child(
                        field()
                            .label(t!("Name").into_owned())
                            .col_span(8)
                            .child({
                                let state = content_name.read(cx);
                                let focus = state.focus_handle(cx);
                                div()
                                    .id("host-name")
                                    .test_support()
                                    .aria_value(state.value())
                                    .track_focus(&focus)
                                    .border_1()
                                    .rounded(cx.theme().radius)
                                    .border_color(form_border_color(focus.is_focused(window), cx))
                                    .on_mouse_down_out(move |_, window, cx| {
                                        if focus.is_focused(window) {
                                            window.blur(cx);
                                        }
                                    })
                                    .child(
                                        Textarea::new(&content_name)
                                            .py_1()
                                            .bordered(false)
                                            .aria_label(t!("Name"))
                                            .w_full(),
                                    )
                            }),
                    )
                    .child(field().label(t!("Address").into_owned()).required(true).col_span(6)
                        .child(form_input(&content_address, window, cx, |input| input.id("host-address"))))
                    .child(field().label(t!("Port").into_owned()).col_span(2)
                        .child(port_field("host-port", &content_port, false, cx)))
                    .child(field().label(t!("Authentication method").into_owned()).col_span(8)
                        .child(h_flex().w_full().gap_1().children([
                            (0, "host-auth-password", t!("Password")),
                            (3, "host-auth-shared", t!("Shared credential tab")),
                            (2, "host-auth-key", t!("Private key tab")),
                            (1, "host-auth-agent", t!("No password")),
                        ].into_iter().map(|(index, id, label)| {
                            let auth = content_auth.clone();
                            Button::new(id).outline().flex_1().min_w_0().px_1().label(label)
                                .when(index == selected_auth, |b| b.bg(crate::visual::selected(cx))
                                    .text_color(crate::visual::icon(cx)))
                                .on_click(move |_, window, _| {
                                    auth.set(index);
                                    window.refresh();
                                })
                        }))))
                    .child(field().label(t!("Username").into_owned())
                        .col_span(if selected_auth == 1 { 8 } else { 4 })
                        .child(form_input(&content_username, window, cx, |input| input.id("host-username"))));
                let hint = match selected_auth {
                    0 => {
                        form = form.child(field().label(t!("Password").into_owned()).col_span(4)
                            .child(form_input(&content_password, window, cx, |input| input.id("host-password")
                                .content_type(InputContentType::Password).mask_toggle())));
                        Some(if content_stored_password {
                            t!("A password is saved in the encrypted vault. Leave blank to keep it.")
                        } else { t!("The password is saved in the encrypted vault.") })
                    }
                    2 => {
                        form = form.child(field().label(t!("Private key passphrase (optional)").into_owned()).col_span(4)
                            .child(form_input(&content_passphrase, window, cx, |input| input.id("host-passphrase")
                                .content_type(InputContentType::Password).mask_toggle())))
                            .child(field().label(t!("Key file").into_owned()).col_span(8)
                                .child(key_file_picker(&content_key_path, "host-choose-key", cx)));
                        Some(if content_stored_passphrase {
                            t!("A passphrase is saved in the encrypted vault. Leave blank to keep it.")
                        } else { t!("The passphrase is saved in the encrypted vault.") })
                    }
                    3 => {
                        form = form.child(field().label(t!("Credential").into_owned()).col_span(4)
                            .child(Select::new(&content_credential).focus_ring(false).id("host-credential")));
                        None
                    }
                    _ => Some(t!("No password: agent / default keys")),
                };
                let focus = content_notes.read(cx).focus_handle(cx);
                form = form.child(field().label(t!("Group").into_owned()).col_span(8)
                        .child(Select::new(&content_group).focus_ring(false).id("host-group")))
                    .child(field().label(t!("Host notes").into_owned()).col_span(8)
                        .child(crate::dialog_input::blur_on_outside_click(
                            div().id("host-notes").test_support().track_focus(&focus)
                                .rounded(cx.theme().radius).border_1()
                                .border_color(form_border_color(focus.is_focused(window), cx))
                                .child(Textarea::new(&content_notes).bordered(false).aria_label(t!("Host notes")).w_full()),
                            focus)))
                    .child(field().col_span(8).child(h_flex().child(
                        Button::new("host-advanced").ghost().small()
                            .icon(if expanded { gpui_kit::assets::IconName::ChevronDown } else { gpui_kit::assets::IconName::ChevronRight })
                            .label(t!("Advanced settings"))
                            .on_click(move |_, window, _| {
                                advanced.set(!advanced.get());
                                window.refresh();
                            }))));
                if expanded {
                    form = form.child(field().label(t!("Host system icon").into_owned()).col_span(8)
                            .child(Select::new(&content_icon).focus_ring(false).id("host-system-icon")))
                        .child(field().label(t!("Jump host").into_owned()).col_span(8)
                            .child(Select::new(&content_jump).focus_ring(false).id("host-jump")))
                        .child(field().label(t!("HTTP host alias (optional)").into_owned()).col_span(8)
                            .description(t!("Used for HTTP mappings, e.g. app.dev.localhost").into_owned())
                            .child(form_input(&content_http_alias, window, cx, |input| input.id("host-http-alias"))));
                }
                if let Some(hint) = hint {
                    form = form.child(field().col_span(8).child(div().text_xs().text_color(cx.theme().muted_foreground).child(hint)));
                }
                content.child(
                    div()
                        .id("host-form")
                        .flex_1()
                        .overflow_y_scroll()
                        .child(form),
                )
            })
            .footer(DialogFooter::new().items_center().gap_2()
                .child(host_probe_row(&address, &port, probe_runtime.as_ref()))
                .child(div().flex_1())
                .child(div().w(px(80.)).h(px(32.)).child(DialogClose::new()
                    .child(Button::new("cancel").label(t!("Cancel")).outline())))
                .child(div().w(px(80.)).h(px(32.)).child(DialogAction::new()
                    .child(Button::new("ok").label(submit.clone()).primary()))))
            .button_props(DialogButtonProps::default().ok_text(submit).on_ok(
                move |_, window, cx| {
                    let raw_name = name.read(cx).value();
                    let address_value = address.read(cx).value().trim().to_string();
                    let username_value = username.read(cx).value().trim().to_string();
                    if address_value.is_empty() {
                        window.push_notification(t!("Enter the host address."), cx);
                        focus_name(&address, None, window, cx);
                        return false;
                    }
                    let name_value = if raw_name.trim().is_empty() {
                        address_value.chars().take(HOST_NAME_LIMIT).collect()
                    } else {
                        raw_name.trim().replace("\r\n", " ").replace(['\r', '\n'], " ")
                    };
                    if name_value.chars().count() > HOST_NAME_LIMIT
                        && !existing.as_ref().is_some_and(|host| host.name == name_value)
                    {
                        window.push_notification(
                            t!("Connection name must be at most {limit} characters.", limit = HOST_NAME_LIMIT),
                            cx,
                        );
                        name.update(cx, |input, cx| input.focus(window, cx));
                        return false;
                    }
                    let port_value: u16 = match port.read(cx).value().trim().parse() {
                        Ok(value) if value > 0 => value,
                        _ => {
                            window.push_notification(
                                t!("Port must be a number between 1 and 65535."),
                                cx,
                            );
                            return false;
                        }
                    };
                    let selected_auth = auth.get();
                    let login = match selected_auth {
                        0 => AuthMethod::Password,
                        1 => AuthMethod::None,
                        2 => {
                            let path = key_path.read(cx).value().trim().to_string();
                            if path.is_empty() {
                                window.push_notification(t!("Select a private key file."), cx);
                                return false;
                            }
                            AuthMethod::Key { path }
                        }
                        3 => {
                            let ix = credential
                                .read(cx)
                                .selected_index(cx)
                                .map(|p| p.row)
                                .unwrap_or(0);
                            let Some(selected) = ix.checked_sub(1).and_then(|index| credentials.get(index)) else {
                                window.push_notification(
                                    t!("Select a shared credential, or create one via the Credentials button in the Hosts panel."),
                                    cx,
                                );
                                return false;
                            };
                            AuthMethod::Credential {
                                id: selected.id.clone(),
                            }
                        }
                        _ => return false,
                    };
                    let group_ix = group
                        .read(cx)
                        .selected_index(cx)
                        .map(|p| p.row)
                        .unwrap_or(0);
                    let group_id = if group_ix == 0 {
                        None
                    } else {
                        Some(groups[group_ix - 1].id.clone())
                    };
                    let jump_ix = jump.read(cx).selected_index(cx).map(|p| p.row).unwrap_or(0);
                    let jump_host_id = if jump_ix == 0 {
                        None
                    } else {
                        Some(jump_candidates[jump_ix - 1].id.clone())
                    };

                    let alias = http_alias.read(cx).value().trim().to_ascii_lowercase();
                    if !alias.is_empty()
                        && (alias.contains('.') || !wqshell_ssh::valid_http_domain(&format!("{alias}.localhost")))
                    {
                        window.push_notification(t!("Use letters, digits or hyphens for the host alias."), cx);
                        advanced.set(true);
                        window.refresh();
                        focus_name(&http_alias, None, window, cx);
                        return false;
                    }

                    let mut host = existing.clone().unwrap_or_else(|| {
                        Host::new(
                            name_value.clone(),
                            address_value.clone(),
                            username_value.clone(),
                        )
                    });
                    host.name = name_value;
                    host.notes = notes.read(cx).value().to_string();
                    host.icon_override = icon.read(cx).selected_index(cx)
                        .and_then(|p| p.row.checked_sub(1)).and_then(|i| systems.get(i))
                        .map(|(id, _)| id.to_string());
                    host.http_alias = (!alias.is_empty()).then_some(alias);
                    host.address = address_value;
                    host.port = port_value;
                    host.username = username_value;
                    host.auth = login;
                    host.group_id = group_id.clone();
                    host.jump_host_id = jump_host_id;
                    if existing.is_none() {
                        host.sort_order =
                            store.next_host_sort_order(group_id.as_deref()).unwrap_or(0);
                    }

                    if let Err(err) = store.save_host(&host) {
                        window.push_notification(format!("{err:#}"), cx);
                        return false;
                    }

                    let secret_result = (|| -> anyhow::Result<()> {
                        if matches!(host.auth, AuthMethod::Password) {
                            let value = password.read(cx).value();
                            if !value.is_empty() {
                                secrets.set(&host_password_key(&host.id), &value)?;
                            }
                        }
                        if let AuthMethod::Key { path } = &host.auth {
                            let value = passphrase.read(cx).value();
                            if !value.is_empty() {
                                secrets.set(&key_passphrase_key(path), &value)?;
                            }
                            let previous_key_path = existing.as_ref().and_then(|host| match &host.auth {
                                AuthMethod::Key { path } => Some(path.as_str()),
                                _ => None,
                            });
                            if previous_key_path != Some(path.as_str()) {
                                secrets.delete(&host_key_passphrase_key(&host.id))?;
                            }
                        }
                        Ok(())
                    })();
                    if let Err(err) = secret_result {
                        window.push_notification(
                            t!("Host saved, but the vault encryption failed: {err:#}", err = err),
                            cx,
                        );
                    }

                    panel.update(cx, |panel, cx| panel.reload(cx));
                    true
                },
            ))
    });
    let initial_focus = initial_focus.downgrade();
    crate::dialog_input::defer_dialog_focus(window, cx, move |window, cx| {
        if let Some(input) = initial_focus.upgrade() {
            input.update(cx, |input, cx| {
                if let Some(selection) = initial_selection {
                    input.set_selected_range(selection, cx);
                }
                input.focus(window, cx);
            });
        }
    });
}

fn port_field(
    id: &'static str,
    state: &Entity<InputState>,
    disabled: bool,
    cx: &App,
) -> impl IntoElement {
    let focus = state.read(cx).focus_handle(cx);
    crate::dialog_input::blur_on_outside_click(
        div()
            .id(id)
            .test_support()
            .aria_value(state.read(cx).value())
            .track_focus(&focus)
            .w_full(),
        focus,
    )
    .child(
        gpui_kit::component::input::NumberInput::new(state)
            .accessibility_label(t!("Port"))
            .disabled(disabled)
            .stepper(false)
            .w_full(),
    )
}
