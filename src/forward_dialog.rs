use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, FocusableExt as _, Icon, IndexPath, Selectable as _, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    form::{field, v_form},
    h_flex,
    input::InputState,
    select::{Select, SelectState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::{ForwardDirection, ForwardRule, Host, Store};

use crate::dialog_input::form_input;
use crate::i18n::t;

fn directions() -> Vec<String> {
    vec![
        t!("Local (-L)").into_owned(),
        t!("Remote (-R)").into_owned(),
        t!("Dynamic (-D)").into_owned(),
    ]
}

struct RulesModel {
    rules: Vec<ForwardRule>,
}

/// Manage the port forwarding rules applied when this host's terminal connects.
pub fn open(host: &Host, store: Store, window: &mut Window, cx: &mut App) {
    open_form(host, store, None, window, cx);
}

type RuleAdded = Rc<dyn Fn(&mut App)>;

pub(crate) fn open_new(
    host: &Host,
    store: Store,
    window: &mut Window,
    cx: &mut App,
    on_added: RuleAdded,
) {
    open_form(host, store, Some(on_added), window, cx);
}

fn open_form(
    host: &Host,
    store: Store,
    on_added: Option<RuleAdded>,
    window: &mut Window,
    cx: &mut App,
) {
    let rules = store.forward_rules(&host.id).unwrap_or_default();
    let model = cx.new(|_| RulesModel { rules });
    let host_id = host.id.clone();
    let host_name = host.name.clone();
    let title = if on_added.is_some() {
        t!("New forwarding rule")
    } else {
        t!("Port forwarding — {name}", name = &host.name)
    }
    .into_owned();

    let direction =
        cx.new(|cx| SelectState::new(directions(), Some(IndexPath::new(0)), window, cx));
    let listen_host = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder("127.0.0.1")
            .default_value("127.0.0.1")
    });
    let listen_port = cx.new(|cx| InputState::new(window, cx).placeholder("8080"));
    let target_host = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("host reachable from the server"))
            .default_value("127.0.0.1")
    });
    let target_port = cx.new(|cx| InputState::new(window, cx).placeholder("80"));

    window.open_dialog(cx, move |dialog, _, _| {
        let model = model.clone();
        let store = store.clone();
        let host_id = host_id.clone();
        let host_name = host_name.clone();
        let direction = direction.clone();
        let listen_host = listen_host.clone();
        let listen_port = listen_port.clone();
        let target_host = target_host.clone();
        let target_port = target_port.clone();

        let content_model = model.clone();
        let content_store = store.clone();
        let content_direction = direction.clone();
        let content_listen_host = listen_host.clone();
        let content_listen_port = listen_port.clone();
        let content_target_host = target_host.clone();
        let content_target_port = target_port.clone();

        let on_added = on_added.clone();
        let add_model = model.clone();
        let add_store = store.clone();
        let add_direction = direction.clone();
        let add_listen_host = listen_host.clone();
        let add_listen_port = listen_port.clone();
        let add_target_host = target_host.clone();
        let add_target_port = target_port.clone();

        dialog
            .title(title.clone())
            .width(px(560.))
            .content(move |content, window, cx| {
                let rules = content_model.read(cx).rules.clone();
                let selected_direction = content_direction
                    .read(cx)
                    .selected_index(cx)
                    .map(|p| p.row)
                    .unwrap_or(0);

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
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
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
                if selected_direction == 1 {
                    form = form.child(
                        field()
                            .label(t!("Listen host (on the server)").into_owned())
                            .child(form_input(&content_listen_host, window, cx, |input| {
                                input.id("rule-listen-host")
                            })),
                    );
                }
                form = form
                    .child(
                        field()
                            .label(t!("Listen port").into_owned())
                            .child(form_input(&content_listen_port, window, cx, |input| {
                                input.id("rule-listen-port")
                            })),
                    )
                    .when(selected_direction != 2, |form| {
                        form.child(
                            field()
                                .label(t!("Target host").into_owned())
                                .child(form_input(&content_target_host, window, cx, |input| {
                                    input.id("rule-target-host")
                                })),
                        )
                        .child(
                            field()
                                .label(t!("Target port").into_owned())
                                .child(form_input(&content_target_port, window, cx, |input| {
                                    input.id("rule-target-port")
                                })),
                        )
                    });

                let on_added = on_added.clone();
                let add_model = add_model.clone();
                let add_store = add_store.clone();
                let host_id = host_id.clone();
                let add_direction = add_direction.clone();
                let add_listen_host = add_listen_host.clone();
                let add_listen_port = add_listen_port.clone();
                let add_target_host = add_target_host.clone();
                let add_target_port = add_target_port.clone();
                content.child(
                    v_flex()
                        .id("forward-form")
                        .flex_1()
                        .max_h(px((window.viewport_size().height.as_f32() - 130.).max(160.)))
                        .overflow_y_scroll()
                        .gap_3()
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
                                        .icon(IconName::Plus)
                                        .label(if creating {
                                            t!("Create")
                                        } else {
                                            t!("Add rule")
                                        })
                                        .on_click(move |_, window, cx| {
                                            let rule = build_rule(
                                                &host_id,
                                                add_direction
                                                    .read(cx)
                                                    .selected_index(cx)
                                                    .map(|p| p.row)
                                                    .unwrap_or(0),
                                                &add_listen_host.read(cx).value(),
                                                &add_listen_port.read(cx).value(),
                                                &add_target_host.read(cx).value(),
                                                &add_target_port.read(cx).value(),
                                            );
                                            let rule = match rule {
                                                Ok(rule) => rule,
                                                Err(message) => {
                                                    window.push_notification(message, cx);
                                                    return;
                                                }
                                            };
                                            if let Err(err) = add_store.save_forward_rule(&rule) {
                                                window.push_notification(format!("{err:#}"), cx);
                                                return;
                                            }
                                            if let Some(on_added) = &on_added {
                                                window.close_dialog(cx);
                                                on_added(cx);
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
                                .child(t!(
                                    "Rules apply the next time this host's terminal connects."
                                )),
                        ),
                )
            })
    });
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
    let listen_port = parse_port(listen_port, &t!("Listen port"))?;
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
    let (direction, listen_host) = if direction_row == 1 {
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
        id: rssh_hosts::new_id(),
        host_id: host_id.to_string(),
        direction,
        listen_host,
        listen_port,
        target_host: target_host.to_string(),
        target_port,
        enabled: true,
    })
}

fn rule_label(rule: &ForwardRule) -> String {
    let flag = match rule.direction {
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
