use gpui_kit::component::{
    WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    form::{field, v_form},
    input::InputState,
};
use gpui_kit::*;
use wqshell_hosts::Group;

use crate::dialog_input::{focus_name, focus_name_on_open, form_input};
use crate::host_panel::HostPanel;
use crate::i18n::t;

pub fn open_new(
    parent_id: Option<&str>,
    window: &mut Window,
    cx: &mut App,
    panel: Entity<HostPanel>,
) {
    open(None, parent_id.map(str::to_string), window, cx, panel);
}

pub fn open_rename(group: &Group, window: &mut Window, cx: &mut App, panel: Entity<HostPanel>) {
    open(Some(group.clone()), None, window, cx, panel);
}

fn open(
    existing: Option<Group>,
    parent_id: Option<String>,
    window: &mut Window,
    cx: &mut App,
    panel: Entity<HostPanel>,
) {
    let store = panel.read(cx).store.clone();
    let name = cx.new(|cx| {
        InputState::new(window, cx)
            .placeholder(t!("Group name"))
            .default_value(
                existing
                    .as_ref()
                    .map(|g| g.name.clone())
                    .unwrap_or_default(),
            )
    });
    let title = if existing.is_some() {
        t!("Rename group").into_owned()
    } else {
        t!("New group").into_owned()
    };

    let initial_selection = existing.as_ref().map(|item| 0..item.name.len());
    let initial_focus = name.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        let dialog = crate::overlay::form(dialog);
        let name = name.clone();
        let store = store.clone();
        let panel = panel.clone();
        let existing = existing.clone();
        let parent_id = parent_id.clone();
        let name_for_content = name.clone();

        dialog
            .title(title.clone())
            .width(px(400.))
            .content(move |content, window, cx| {
                content.child(v_form().child(field().label(t!("Name").into_owned()).child(
                    form_input(&name_for_content, window, cx, |input| {
                        input.id("group-name")
                    }),
                )))
            })
            .footer(
                DialogFooter::new()
                    .gap_2()
                    .child(
                        DialogClose::new()
                            .child(Button::new("cancel").label(t!("Cancel")).outline()),
                    )
                    .child(
                        DialogAction::new().child(Button::new("ok").label(t!("Save")).primary()),
                    ),
            )
            .button_props(DialogButtonProps::default().ok_text(t!("Save")).on_ok(
                move |_, window, cx| {
                    let value = name.read(cx).value().trim().to_string();
                    if value.is_empty() {
                        window.push_notification(t!("Enter a group name."), cx);
                        focus_name(&name, None, window, cx);
                        return false;
                    }
                    let result = match &existing {
                        Some(group) => {
                            let mut updated = group.clone();
                            updated.name = value;
                            store.update_group(&updated)
                        }
                        None => store.create_group(&value, parent_id.as_deref()).map(|_| ()),
                    };
                    match result {
                        Ok(()) => {
                            panel.update(cx, |panel, cx| panel.reload(cx));
                            true
                        }
                        Err(err) => {
                            window.push_notification(format!("{err:#}"), cx);
                            false
                        }
                    }
                },
            ))
    });
    focus_name_on_open(&initial_focus, initial_selection, window, cx);
}
