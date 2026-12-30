use crate::visual::ToolbarButton as _;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, FocusableExt as _, Icon, IndexPath, Selectable as _, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    form::{field, v_form},
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{SearchableVec, Select, SelectEvent, SelectItem, SelectState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use wqshell_hosts::{ForwardDirection, ForwardRule, Host, Store};

use crate::dialog_input::form_input;
use crate::i18n::t;

pub(crate) fn http_domain_parts(domain: &str) -> (&str, &str) {
    let prefix = domain.strip_suffix(".localhost").unwrap_or(domain);
    prefix.rsplit_once('.').unwrap_or((prefix, ""))
}

pub(crate) fn effective_http_domain(domain: &str, host_alias: Option<&str>) -> String {
    match host_alias {
        Some(alias) => format!("{}.{alias}.localhost", http_domain_parts(domain).0),
        None => domain.to_owned(),
    }
}

fn directions() -> Vec<String> {
    vec![
        t!("Local (-L)").into_owned(),
        t!("Remote (-R)").into_owned(),
        t!("Dynamic (-D)").into_owned(),
        t!("HTTP mapping").into_owned(),
    ]
}

#[derive(Clone)]
struct RuleDraft {
    name: Entity<InputState>,
    listen_host: Entity<InputState>,
    listen_port: Entity<InputState>,
    target_host: Entity<InputState>,
    target_port: Entity<InputState>,
}

impl RuleDraft {
    fn new(existing: Option<&ForwardRule>, window: &mut Window, cx: &mut App) -> Self {
        let name = existing.map(|rule| rule.name.clone()).unwrap_or_default();
        let listen_host = existing
            .filter(|rule| rule.direction == ForwardDirection::Remote)
            .map(|rule| rule.listen_host.clone())
            .unwrap_or_else(|| "127.0.0.1".into());
        let listen_port = existing
            .filter(|rule| rule.listen_port != 0)
            .map(|rule| rule.listen_port.to_string())
            .unwrap_or_default();
        let target_host = existing
            .filter(|rule| !rule.target_host.is_empty())
            .map(|rule| rule.target_host.clone())
            .unwrap_or_else(|| "127.0.0.1".into());
        let target_port = existing
            .filter(|rule| rule.target_port != 0)
            .map(|rule| rule.target_port.to_string())
            .unwrap_or_default();
        Self {
            name: cx.new(|cx| InputState::new(window, cx).default_value(name)),
            listen_host: cx.new(|cx| InputState::new(window, cx).default_value(listen_host)),
            listen_port: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("8080")
                    .default_value(listen_port)
            }),
            target_host: cx.new(|cx| InputState::new(window, cx).default_value(target_host)),
            target_port: cx.new(|cx| {
                InputState::new(window, cx)
                    .placeholder("80")
                    .default_value(target_port)
            }),
        }
    }
}

struct RulesModel {
    rules: Vec<ForwardRule>,
}

/// Manage the port forwarding rules applied when this host's terminal connects.
pub fn open(host: &Host, store: Store, window: &mut Window, cx: &mut App) {
    open_form(Some(host), store, false, None, None, None, window, cx);
}

type RuleAdded = Rc<dyn Fn(String, &mut Window, &mut App)>;

pub(crate) fn open_target(
    host: &Host,
    store: Store,
    target: crate::forward_target::Target,
    http: bool,
    window: &mut Window,
    cx: &mut App,
    on_added: RuleAdded,
) {
    open_form(
        Some(host),
        store,
        false,
        None,
        Some((target, http)),
        Some(on_added),
        window,
        cx,
    );
}

pub(crate) fn open_manager_rule(
    host: Option<&Host>,
    store: Store,
    window: &mut Window,
    cx: &mut App,
    on_added: RuleAdded,
) {
    open_form(host, store, true, None, None, Some(on_added), window, cx);
}

pub(crate) fn open_new(
    independent: bool,
    host: &Host,
    store: Store,
    window: &mut Window,
    cx: &mut App,
    on_added: RuleAdded,
) {
    open_form(
        Some(host),
        store,
        independent,
        None,
        None,
        Some(on_added),
        window,
        cx,
    );
}

pub(crate) fn open_edit(
    host: &Host,
    store: Store,
    rule: ForwardRule,
    window: &mut Window,
    cx: &mut App,
    on_saved: RuleAdded,
) {
    open_form(
        Some(host),
        store,
        false,
        Some(rule),
        None,
        Some(on_saved),
        window,
        cx,
    );
}

#[derive(Clone)]
struct HostChoice {
    label: SharedString,
    id: String,
}

impl SelectItem for HostChoice {
    type Value = String;
    fn title(&self) -> SharedString {
        self.label.clone()
    }
    fn value(&self) -> &String {
        &self.id
    }
}

fn open_form(
    host: Option<&Host>,
    store: Store,
    independent: bool,
    existing: Option<ForwardRule>,
    preset: Option<(crate::forward_target::Target, bool)>,
    on_added: Option<RuleAdded>,
    window: &mut Window,
    cx: &mut App,
) {
    let independent = independent || existing.as_ref().is_some_and(|r| !r.enabled);
    let host_id = host.map(|h| h.id.clone()).unwrap_or_default();
    let host_name = host.map(|h| h.name.clone()).unwrap_or_default();
    let rules = if on_added.is_none() {
        store.forward_rules(&host_id).unwrap_or_default()
    } else {
        Vec::new()
    };
    let model = cx.new(|_| RulesModel { rules });
    let title = if existing.is_some() {
        t!("Edit forwarding rule")
    } else if on_added.is_some() {
        t!("New forwarding rule")
    } else {
        t!("Port forwarding — {name}", name = &host_name)
    }
    .into_owned();

    let shortcut = preset.is_some();
    let default_row = if preset.as_ref().is_some_and(|(_, http)| *http) {
        3
    } else {
        0
    };
    let initial_direction = existing
        .as_ref()
        .map_or(default_row, |rule| match rule.direction {
            ForwardDirection::Local => 0,
            ForwardDirection::Remote => 1,
            ForwardDirection::Dynamic => 2,
            ForwardDirection::Http => 3,
        });
    let direction = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(
            directions(),
            Some(IndexPath::new(initial_direction)),
            window,
            cx,
        )
    });
    let drafts: [RuleDraft; 4] = std::array::from_fn(|index| {
        let existing = existing.as_ref().filter(|_| index == initial_direction);
        let seed = preset
            .as_ref()
            .filter(|_| matches!(index, 0 | 3))
            .map(|(target, _)| ForwardRule {
                name: target.name.clone(),
                target_host: target.host.clone(),
                target_port: target.port,
                listen_port: if index == 0 { target.port } else { 0 },
                direction: if index == 0 {
                    ForwardDirection::Local
                } else {
                    ForwardDirection::Http
                },
                id: String::new(),
                host_id: host_id.clone(),
                listen_host: String::new(),
                enabled: true,
            });
        RuleDraft::new(existing.or(seed.as_ref()), window, cx)
    });
    let existing_domain = existing
        .as_ref()
        .filter(|rule| rule.direction == ForwardDirection::Http)
        .map_or("", |rule| rule.listen_host.as_str());
    let (service, alias) = http_domain_parts(existing_domain);
    let legacy_domain = !service.is_empty() && alias.is_empty();
    let domain = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("excalidraw")
            .default_value(
                preset
                    .as_ref()
                    .map(|(target, _)| target.service())
                    .unwrap_or_else(|| service.to_owned()),
            )
    });
    let picker = (independent && existing.is_none()).then(|| {
        let groups = store.groups().unwrap_or_default();
        let paths = crate::host_dialog::group_choices(&groups, String::new());
        let mut choices = store
            .hosts()
            .unwrap_or_default()
            .into_iter()
            .map(|h| {
                let path = h
                    .group_id
                    .as_ref()
                    .and_then(|id| groups.iter().position(|g| &g.id == id))
                    .map_or(String::new(), |i| format!("{} / ", paths[i + 1]));
                HostChoice {
                    label: format!(
                        "{path}{}  ·  {}@{}:{}",
                        h.name, h.username, h.address, h.port
                    )
                    .into(),
                    id: h.id,
                }
            })
            .collect::<Vec<_>>();
        choices.sort_by(|a, b| a.label.cmp(&b.label));
        let initial = choices
            .iter()
            .position(|c| c.id == host_id)
            .map(IndexPath::new);
        let select = crate::dialog_input::new_select(window, cx, |window, cx| {
            SelectState::new(SearchableVec::new(choices), initial, window, cx).searchable(true)
        });
        let watch = cx.subscribe(&select, |_, _: &SelectEvent<_>, cx| cx.refresh_windows());
        (select, Rc::new(watch))
    });
    let saved_host = store.host(&host_id).ok().flatten();
    let alias = saved_host
        .as_ref()
        .or(host)
        .and_then(|h| h.http_alias.clone())
        .unwrap_or_else(|| alias.to_owned());

    let address_preview = Rc::new(cx.subscribe(&domain, |_, event, cx| {
        if matches!(event, InputEvent::Change) {
            cx.refresh_windows();
        }
    }));

    let initial_focus = drafts[initial_direction].name.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::form(dialog);
        let existing = existing.clone();
        let domain = domain.clone();
        let address_preview = address_preview.clone();
        let picker = picker.clone();
        let content_model = model.clone();
        let content_store = store.clone();
        let host_id = host_id.clone();
        let host_name = host_name.clone();
        let alias = alias.clone();
        let content_direction = direction.clone();
        let drafts = drafts.clone();
        let on_added = on_added.clone();
        let add_model = model.clone();
        let add_store = store.clone();

        dialog
            .title(title.clone())
            .width(px(560.))
            .content(move |content, window, cx| {
                let (host_id, host_name, alias) = if let Some((select, _)) = &picker {
                    match select.read(cx).selected_value().and_then(|id| content_store.host(id).ok().flatten()) {
                        Some(h) => (h.id, h.name, h.http_alias.unwrap_or_default()),
                        None => (String::new(), t!("Select SSH host").into_owned(), String::new()),
                    }
                } else {
                    (host_id.clone(), host_name.clone(), alias.clone())
                };
                let _address_preview = &address_preview;
                let rules = content_model.read(cx).rules.clone();
                let selected_direction = content_direction
                    .read(cx)
                    .selected_index(cx)
                    .map(|p| p.row)
                    .filter(|row| *row < drafts.len())
                    .unwrap_or(0);
                let draft = &drafts[selected_direction];

                let mut list = v_flex().id("forward-rules").test_support().gap_1();
                if rules.is_empty() {
                    list = list.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No forwarding rules yet.")),
                    );
                }
                for (index, rule) in rules.iter().enumerate() {
                    let label = rule_label(rule);
                    let model = content_model.clone();
                    let store = content_store.clone();
                    let rule_id = rule.id.clone();
                    list = list.child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(div().text_sm().flex_1().child(label))
                            .child(
                                Button::new(ElementId::Name(format!("delete-rule-{index}").into()))
                                    .destructive_icon(IconName::Trash, cx)
                                    .xsmall()
                                    .on_click(move |_, window, cx| {
                                        if let Err(err) = store.delete_forward_rule(&rule_id) {
                                            window.push_notification(format!("{err:#}"), cx);
                                            return;
                                        }
                                        let rule_id = rule_id.clone();
                                        model.update(cx, |model, cx| {
                                            model.rules.retain(|r| r.id != rule_id);
                                            cx.notify();
                                        });
                                    }),
                            ),
                    );
                }

                let creating = on_added.is_some();
                let mut form = v_form().when(!creating, |form| {
                    form.child(
                        field()
                            .label(t!("Direction").into_owned())
                            .child(Select::new(&content_direction).focus_ring(false)),
                    )
                });
                form = form.child(field().label(if selected_direction == 3 { t!("Display name (optional)") } else { t!("Name") }.into_owned()).child(form_input(
                    &draft.name,
                    window,
                    cx,
                    |input| input.id("rule-name"),
                )));
                if selected_direction == 3 {
                    let port = crate::workspace::http_mapping_port(cx);
                    let suffix = if alias.is_empty() {
                        ".localhost".to_owned()
                    } else {
                        format!(".{alias}.localhost")
                    };
                    let suffix = if port == 80 { suffix } else { format!("{suffix}:{port}") };
                    let service = domain.read(cx).value().trim().to_ascii_lowercase();
                    let preview = format!("http://{service}{suffix}");
                    let has_alias = !alias.is_empty() || legacy_domain;
                    let focused = domain.read(cx).focus_handle(cx).is_focused(window);
                    form = form.child(
                        field().label(t!("Local access address").into_owned()).child(
                            v_flex().gap_1()
                                .child(h_flex().gap_2().items_center()
                                    .child(h_flex().flex_1().min_w_0().overflow_hidden()
                                        .rounded_md().border_1()
                                        .border_color(crate::dialog_input::form_border_color(focused, cx))
                                        .child(div().px_2().text_sm().text_color(cx.theme().muted_foreground).child("http://"))
                                        .child(crate::dialog_input::blur_input_on_outside_click(
                                            &domain, cx, Input::new(&domain).bordered(false)
                                                .focus_bordered(false).id("rule-domain")
                                                .aria_label(t!("Service name")).w_full(),
                                        ).flex_1())
                                        .child(div().flex_none().px_2().self_stretch()
                                            .flex().items_center().bg(cx.theme().muted)
                                            .text_sm().child(suffix)))
                                    .child(Button::new("http-forward-port-settings").ghost().small()
                                        .label(t!("Port settings"))
                                        .on_click(|_, window, cx| window.dispatch_action(
                                            Box::new(crate::shortcuts::OpenHttpForwardSettings), cx,
                                        ))))
                                .when(!has_alias || !service.is_empty(), |row| {
                                    row.child(div().id("http-forward-url-preview").test_support()
                                        .text_xs().text_color(cx.theme().muted_foreground)
                                        .child(if has_alias {
                                            preview
                                        } else {
                                            t!("Set a host alias in Edit Host before creating an HTTP mapping.").into_owned()
                                        }))
                                }),
                        ),
                    );
                }
                if selected_direction != 3 {
                    form = form.child(
                        field().child(
                            h_flex()
                                .items_start()
                                .gap_3()
                                .child(div().flex_1().min_w_0().child(if selected_direction == 1 {
                                    field()
                                        .label(t!("Listen host (on the server)").into_owned())
                                        .child(form_input(
                                            &draft.listen_host,
                                            window,
                                            cx,
                                            |input| input.id("rule-listen-host"),
                                        ))
                                        .into_any_element()
                                } else {
                                    field()
                                        .label(t!("Local listener").into_owned())
                                        .child(h_flex().h(px(32.)).px_2().rounded_md().border_1()
                                            .border_color(cx.theme().input).bg(cx.theme().muted)
                                            .items_center().text_sm().child("127.0.0.1"))
                                        .into_any_element()
                                }))
                                .child(div().w(px(132.)).flex_none().child(
                                    field().label(t!("Listen port").into_owned()).child(
                                        form_input(&draft.listen_port, window, cx, |input| {
                                            input.id("rule-listen-port")
                                        }),
                                    ),
                                )),
                        ),
                    );
                }
                if selected_direction != 2 {
                    form = form.child(
                        field().child(
                            v_flex()
                                .gap_1()
                                .when(selected_direction == 3, |target| target.child(
                                    div().text_sm().child(t!("SSH target via {host}", host = &host_name)),
                                ))
                                .child(
                            h_flex()
                                .items_start()
                                .gap_3()
                                .child(div().flex_1().min_w_0().child(
                                    field().label(t!("Target host").into_owned()).child(
                                        form_input(&draft.target_host, window, cx, |input| {
                                            input.id("rule-target-host")
                                        }),
                                    ),
                                ))
                                .child(div().w(px(132.)).flex_none().child(
                                    field().label(t!("Target port").into_owned()).child(
                                        form_input(&draft.target_port, window, cx, |input| {
                                            input.id("rule-target-port")
                                        }),
                                    ),
                                )),
                                ),
                        ),
                    );
                }

                let on_added = on_added.clone();
                let add_model = add_model.clone();
                let add_store = add_store.clone();
                let host_id = host_id.clone();
                let alias = alias.clone();
                let existing = existing.clone();
                let editing = existing.is_some();
                let draft = draft.clone();
                let domain = domain.clone();
                content.child(
                    v_flex()
                        .id("forward-form")
                        .flex_1()
                        .max_h(px((window.viewport_size().height.as_f32() - 130.).max(160.)))
                        .overflow_y_scroll()
                        .gap_3()
                        .when_some(picker.as_ref(), |pane, (select, _)| {
                            pane.child(v_form().child(field().label(t!("SSH host").into_owned())
                                .child(Select::new(select).focus_ring(false).id("forward-host-picker")
                                    .placeholder(t!("Select SSH host").into_owned()))))
                        })
                        .when(!creating, |pane| pane.child(list))
                        .when(creating, |pane| {
                            pane.child(direction_picker(&content_direction, selected_direction, cx))
                                .child(route_preview(selected_direction, &host_name, cx))
                        })
                        .child(form)
                        .child(
                            h_flex()
                                .justify_end()
                                .gap_2()
                                .when(creating, |actions| {
                                    actions.child(
                                        Button::new("cancel-forward-rule")
                                            .outline()
                                            .label(t!("Cancel"))
                                            .on_click(|_, window, cx| window.close_dialog(cx)),
                                    )
                                })
                                .child(
                                    Button::new("add-rule")
                                        .primary()
                                        .when(!editing, |button| button.icon(IconName::Plus))
                                        .label(if editing {
                                            t!("Save")
                                        } else if shortcut {
                                            t!("Create and start")
                                        } else if creating {
                                            t!("Create")
                                        } else {
                                            t!("Add rule")
                                        })
                                        .on_click(move |_, window, cx| {
                                            if host_id.is_empty() {
                                                window.push_notification(t!("Select SSH host").into_owned(), cx);
                                                return;
                                            }
                                            let row = selected_direction;
                                            let title = draft.name.read(cx).value().trim().to_owned();
                                            let mut listen_address = draft.listen_host.read(cx).value().to_string();
                                            if row == 3 {
                                                let service = domain.read(cx).value();
                                                let service = service.trim().to_ascii_lowercase();
                                                if alias.is_empty() && !legacy_domain {
                                                    window.push_notification(t!("Set a host alias in Edit Host before creating an HTTP mapping.").into_owned(), cx);
                                                    return;
                                                }
                                                if service.is_empty() {
                                                    window.push_notification(t!("Enter a service name.").into_owned(), cx);
                                                    return;
                                                }
                                                listen_address = if alias.is_empty() {
                                                    format!("{service}.localhost")
                                                } else {
                                                    format!("{service}.{alias}.localhost")
                                                };
                                            }
                                            let rule = build_rule(
                                                &host_id,
                                                row,
                                                &listen_address,
                                                &draft.listen_port.read(cx).value(),
                                                &draft.target_host.read(cx).value(),
                                                &draft.target_port.read(cx).value(),
                                            );
                                            let mut rule = match rule {
                                                Ok(rule) => rule,
                                                Err(message) => {
                                                    window.push_notification(message, cx);
                                                    return;
                                                }
                                            };
                                            rule.name = title;
                                            rule.enabled = !independent;
                                            if let Some(existing) = &existing {
                                                rule.id = existing.id.clone();
                                                rule.enabled = existing.enabled;
                                            }
                                            if shortcut {
                                                let rules = match add_store.forward_rules(&host_id) {
                                                    Ok(rules) => rules,
                                                    Err(err) => { window.push_notification(err.to_string(), cx); return; }
                                                };
                                                if rules.iter().any(|other| conflicts(&rule, other, &alias)) {
                                                    window.push_notification(t!("A rule already uses this local port or domain. Change it or use the existing rule."), cx);
                                                    return;
                                                }
                                            }
                                            if let Err(err) = add_store.save_forward_rule(&rule) {
                                                window.push_notification(format!("{err:#}"), cx);
                                                return;
                                            }
                                            if let Some(on_added) = &on_added {
                                                window.close_dialog(cx);
                                                on_added(rule.id, window, cx);
                                                return;
                                            }
                                            add_model.update(cx, |model, cx| {
                                                model.rules.push(rule);
                                                cx.notify();
                                            });
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(if shortcut {
                                    t!("Saving starts the rule in this session.")
                                } else if independent {
                                    t!("After saving, use the switch to start forwarding. This rule will not start with a terminal.")
                                } else {
                                    t!("Rules apply the next time this host's terminal connects.")
                                }),
                        ),
                )
            })
    });
    crate::dialog_input::focus_name_on_open(&initial_focus, None, window, cx);
}

fn direction_picker(
    direction: &Entity<SelectState<Vec<String>>>,
    selected: usize,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .gap_2()
        .children(directions().into_iter().enumerate().map(|(index, label)| {
            let direction = direction.clone();
            Button::new(("forward-direction", index))
                .outline()
                .flex_1()
                .selected(index == selected)
                .when(index == selected, |button| {
                    button.bg(crate::visual::selected(cx))
                })
                .label(label)
                .on_click(move |_, window, cx| {
                    direction.update(cx, |direction, cx| {
                        direction.set_selected_index(Some(IndexPath::new(index)), window, cx);
                    });
                    cx.refresh_windows();
                })
        }))
}

fn route_preview(direction: usize, host: &str, cx: &App) -> impl IntoElement {
    let http = direction == 3;
    if http {
        return v_flex().child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(t!("Browser → .localhost → SSH → HTTP service")),
        );
    }
    let remote = direction == 1;
    let dynamic = direction == 2;
    let entry = if remote {
        t!("Server listener")
    } else {
        t!("Local listener")
    };
    let note = if dynamic {
        t!(
            "Apps connect to a local SOCKS5 proxy. The SSH server reaches each requested destination."
        )
    } else if remote {
        t!("The server listens and your computer connects to the target service.")
    } else {
        t!("Your computer listens and the server connects to the target service.")
    };
    v_flex()
        .p_3()
        .gap_2()
        .rounded_md()
        .bg(cx.theme().muted)
        .child(
            h_flex()
                .gap_2()
                .items_center()
                .child(div().text_sm().child(entry))
                .child(Icon::new(IconName::ArrowRight).xsmall())
                .child(
                    div()
                        .text_sm()
                        .px_2()
                        .py_1()
                        .rounded_md()
                        .bg(crate::visual::selected(cx))
                        .child(format!("SSH · {host}")),
                )
                .child(Icon::new(IconName::ArrowRight).xsmall())
                .child(div().text_sm().child(if dynamic {
                    t!("Requested destination")
                } else {
                    t!("Target service")
                })),
        )
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(note),
        )
}

/// Validate the dialog's raw form values into a rule. Public so it can be
/// tested without a window.
pub fn build_rule(
    host_id: &str,
    direction_row: usize,
    listen_host: &str,
    listen_port: &str,
    target_host: &str,
    target_port: &str,
) -> Result<ForwardRule, String> {
    let parse_port = |value: &str, label: &str| -> Result<u16, String> {
        match value.trim().parse::<u16>() {
            Ok(port) if port > 0 => Ok(port),
            _ => Err(t!(
                "{label} must be a number between 1 and 65535.",
                label = label
            )
            .into_owned()),
        }
    };
    let listen_port = if direction_row == 3 {
        0
    } else {
        parse_port(listen_port, &t!("Listen port"))?
    };
    let dynamic = direction_row == 2;
    let target_port = if dynamic {
        0
    } else {
        parse_port(target_port, &t!("Target port"))?
    };
    let target_host = if dynamic { "" } else { target_host.trim() };
    if !dynamic && target_host.is_empty() {
        return Err(t!("Enter the target host.").into_owned());
    }
    let (direction, listen_host) = if direction_row == 3 {
        let domain = listen_host.trim().to_ascii_lowercase();
        if !wqshell_ssh::valid_http_domain(&domain) {
            return Err(t!("Enter a valid .localhost domain.").into_owned());
        }
        (ForwardDirection::Http, domain)
    } else if direction_row == 1 {
        let host = listen_host.trim();
        (
            ForwardDirection::Remote,
            if host.is_empty() {
                "127.0.0.1".to_string()
            } else {
                host.to_string()
            },
        )
    } else if dynamic {
        (ForwardDirection::Dynamic, String::new())
    } else {
        (ForwardDirection::Local, String::new())
    };
    Ok(ForwardRule {
        id: wqshell_hosts::new_id(),
        name: String::new(),
        host_id: host_id.to_string(),
        direction,
        listen_host,
        listen_port,
        target_host: target_host.to_string(),
        target_port,
        enabled: true,
    })
}

fn conflicts(rule: &ForwardRule, other: &ForwardRule, alias: &str) -> bool {
    use ForwardDirection::*;
    match (rule.direction, other.direction) {
        (Local | Dynamic, Local | Dynamic) => rule.listen_port == other.listen_port,
        (Http, Http) => rule
            .listen_host
            .eq_ignore_ascii_case(&effective_http_domain(
                &other.listen_host,
                (!alias.is_empty()).then_some(alias),
            )),
        _ => false,
    }
}

fn rule_label(rule: &ForwardRule) -> String {
    let flag = match rule.direction {
        ForwardDirection::Http => {
            return format!(
                "{} → {}:{}",
                rule.listen_host, rule.target_host, rule.target_port
            );
        }
        ForwardDirection::Local => "-L",
        ForwardDirection::Remote => "-R",
        ForwardDirection::Dynamic => return format!("-D 127.0.0.1:{} · SOCKS5", rule.listen_port),
    };
    let listen_host = if rule.listen_host.is_empty() {
        "127.0.0.1"
    } else {
        &rule.listen_host
    };
    format!(
        "{flag}  {listen_host}:{} → {}:{}",
        rule.listen_port, rule.target_host, rule.target_port
    )
}

#[cfg(test)]
mod tests {
    use super::effective_http_domain;

    #[test]
    fn saved_http_rules_use_the_current_host_alias() {
        assert_eq!(
            effective_http_domain("excalidraw.2.localhost", Some("dev")),
            "excalidraw.dev.localhost"
        );
        assert_eq!(
            effective_http_domain("excalidraw.localhost", Some("dev")),
            "excalidraw.dev.localhost"
        );
        assert_eq!(
            effective_http_domain("excalidraw.2.localhost", None),
            "excalidraw.2.localhost"
        );
    }
}
