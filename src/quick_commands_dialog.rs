use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::{DialogClose, DialogFooter},
    h_flex,
    input::{InputEvent, InputState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use crate::command_store::CommandLibrary;
use crate::dialog_input::form_input;
use crate::i18n::t;

pub struct QuickCommandsModel {
    pub library: Rc<RefCell<CommandLibrary>>,
    name: Entity<InputState>,
    command: Entity<InputState>,
    editing: Option<String>,
    error: String,
    _subscriptions: Vec<Subscription>,
}

pub fn open(library: Rc<RefCell<CommandLibrary>>, window: &mut Window, cx: &mut App) {
    let name = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Name")));
    let command = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Command")));
    let subscriptions = vec![
        cx.subscribe(&name, move |_, _: &InputEvent, cx| cx.refresh_windows()),
        cx.subscribe(&command, |_, _: &InputEvent, cx| cx.refresh_windows()),
    ];
    let model = cx.new(|_| QuickCommandsModel {
        library,
        name,
        command,
        editing: None,
        error: String::new(),
        _subscriptions: subscriptions,
    });
    let content_model = model.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(t!("Quick commands"))
            .width(px(620.))
            .content({
                let content_model = content_model.clone();
                move |content, window, cx| {
                    let state = content_model.read(cx);
                    let name = state.name.clone();
                    let command = state.command.clone();
                    let library = state.library.borrow();
                    let title = if state.editing.is_some() {
                        t!("Edit quick command")
                    } else {
                        t!("New quick command")
                    };
                    let mut list = v_flex().gap_2().child(div().text_sm().child(title));
                    for (index, quick) in library.quick_commands.iter().enumerate() {
                        let id = quick.id.clone();
                        let edit_model = content_model.clone();
                        let edit_id = id.clone();
                        let delete_model = content_model.clone();
                        list = list.child(
                            h_flex()
                                .id(("quick-command", index))
                                .items_center()
                                .gap_2()
                                .p_2()
                                .rounded_lg()
                                .border_1()
                                .border_color(cx.theme().border)
                                .child(
                                    v_flex()
                                        .flex_1()
                                        .min_w(px(0.))
                                        .gap_px()
                                        .child(div().text_sm().child(quick.name.clone()))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .truncate()
                                                .child(quick.command.clone()),
                                        ),
                                )
                                .child(
                                    Button::new(("edit-quick", index))
                                        .ghost()
                                        .xsmall()
                                        .label(t!("Edit"))
                                        .on_click(move |_, window, cx| {
                                            edit_model.update(cx, |state, cx| {
                                                let quick = state
                                                    .library
                                                    .borrow()
                                                    .quick_commands
                                                    .iter()
                                                    .find(|quick| quick.id == edit_id)
                                                    .cloned();
                                                if let Some(quick) = quick {
                                                    state.editing = Some(quick.id);
                                                    state.name.update(cx, |name, cx| {
                                                        name.set_value(quick.name, window, cx);
                                                    });
                                                    state.command.update(cx, |command, cx| {
                                                        command.set_value(
                                                            quick.command,
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                }
                                                cx.refresh_windows();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new(("delete-quick", index))
                                        .ghost()
                                        .xsmall()
                                        .icon(IconName::Trash)
                                        .on_click(move |_, _, cx| {
                                            delete_model.update(cx, |state, cx| {
                                                state
                                                    .library
                                                    .borrow_mut()
                                                    .delete_quick_command(&id);
                                                save_library(&state.library);
                                                cx.refresh_windows();
                                            });
                                        }),
                                ),
                        );
                    }
                    if library.quick_commands.is_empty() {
                        list = list.child(
                            div()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("No quick commands yet.")),
                        );
                    }
                    let add_model = content_model.clone();
                    list = list.child(
                        v_flex()
                            .gap_2()
                            .p_2()
                            .rounded_lg()
                            .bg(cx.theme().muted)
                            .child(
                                h_flex()
                                    .gap_2()
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .gap_1()
                                            .child(div().text_xs().child(t!("Name")))
                                            .child(form_input(&name, window, cx, |input| {
                                                input.id("quick-command-name")
                                            })),
                                    )
                                    .child(
                                        v_flex()
                                            .flex_1()
                                            .gap_1()
                                            .child(div().text_xs().child(t!("Command")))
                                            .child(form_input(&command, window, cx, |input| {
                                                input.id("quick-command-value")
                                            })),
                                    ),
                            )
                            .when(!content_model.read(cx).error.is_empty(), |this| {
                                this.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().danger)
                                        .child(content_model.read(cx).error.clone()),
                                )
                            })
                            .child(
                                Button::new("save-quick-command")
                                    .primary()
                                    .small()
                                    .label(if content_model.read(cx).editing.is_some() {
                                        t!("Save")
                                    } else {
                                        t!("Add")
                                    })
                                    .on_click(move |_, window, cx| {
                                        add_model.update(cx, |state, cx| state.save(window, cx));
                                    }),
                            ),
                    );
                    content.child(list)
                }
            })
            .footer(DialogFooter::new().child(
                DialogClose::new().child(Button::new("close-quick-commands").label(t!("Close"))),
            ))
    });
}

impl QuickCommandsModel {
    fn save(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let name = self.name.read(cx).value().trim().to_string();
        let command = self.command.read(cx).value().trim().to_string();
        if name.is_empty() || command.is_empty() {
            self.error = t!("Enter a name and command.").into_owned();
            cx.refresh_windows();
            return;
        }
        self.error.clear();
        let mut library = self.library.borrow_mut();
        let id = self
            .editing
            .clone()
            .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
        library.upsert_quick_command(crate::command_store::QuickCommand { id, name, command });
        drop(library);
        save_library(&self.library);
        self.editing = None;
        self.name
            .update(cx, |name, cx| name.set_value(String::new(), window, cx));
        self.command.update(cx, |command, cx| {
            command.set_value(String::new(), window, cx)
        });
        cx.refresh_windows();
    }
}

fn save_library(library: &Rc<RefCell<CommandLibrary>>) {
    if let Err(err) = library.borrow().save() {
        crate::logging::error("commands", format!("cannot save command library: {err:#}"));
    }
}
