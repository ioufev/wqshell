use std::cell::RefCell;
use std::rc::Rc;

use gpui_kit::component::{
    ActiveTheme, WindowExt,
    button::Button,
    dialog::{DialogClose, DialogFooter},
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use gpui_kit::*;

use crate::command_store::CommandLibrary;
use crate::i18n::t;
use crate::visual;

type SelectCommand = Rc<dyn Fn(String, &mut Window, &mut App)>;

struct CommandHistoryDialog {
    host_id: String,
    library: Rc<RefCell<CommandLibrary>>,
    search: Entity<InputState>,
    on_select: SelectCommand,
    _subscription: Subscription,
}

pub fn open<F>(
    library: Rc<RefCell<CommandLibrary>>,
    host_id: String,
    on_select: F,
    window: &mut Window,
    cx: &mut App,
) where
    F: Fn(String, &mut Window, &mut App) + 'static,
{
    let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search commands")));
    let subscription = cx.subscribe(&search, |_, _: &InputEvent, cx| cx.refresh_windows());
    let model = cx.new(|_| CommandHistoryDialog {
        host_id,
        library,
        search,
        on_select: Rc::new(on_select),
        _subscription: subscription,
    });
    let content_model = model.clone();
    window.open_dialog(cx, move |dialog, _, _| {
        dialog
            .title(t!("Command history"))
            .width(px(720.))
            .content({
                let content_model = content_model.clone();
                move |content, _, cx| {
                    let state = content_model.read(cx);
                    let search = state.search.clone();
                    let query = search.read(cx).value().to_string();
                    let history = state
                        .library
                        .borrow()
                        .search_history(&state.host_id, &query);
                    let mut list = v_flex()
                        .id("command-history-list")
                        .test_support()
                        .h(px(340.))
                        .min_h(px(0.))
                        .overflow_y_scroll()
                        .p_1()
                        .gap_1();
                    for (index, command) in history.iter().enumerate() {
                        let command = command.clone();
                        let on_select = state.on_select.clone();
                        list = list.child(
                            div()
                                .id(ElementId::Name(
                                    format!("command-history-item-{index}").into(),
                                ))
                                .test_support()
                                .cursor_pointer()
                                .rounded_md()
                                .px_3()
                                .py_2()
                                .hover(|this| this.bg(visual::hover(cx)))
                                .child(
                                    h_flex()
                                        .items_center()
                                        .gap_3()
                                        .child(
                                            div()
                                                .w(px(24.))
                                                .flex_none()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(format!("{}", index + 1)),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w(px(0.))
                                                .font(font(cx.theme().mono_font_family.clone()))
                                                .text_xs()
                                                .truncate()
                                                .child(command.clone()),
                                        ),
                                )
                                .on_click(move |_, window, cx| {
                                    window.close_dialog(cx);
                                    on_select(command.clone(), window, cx);
                                }),
                        );
                    }
                    if history.is_empty() {
                        let message = if query.trim().is_empty() {
                            t!("No command history yet.")
                        } else {
                            t!("No matching commands.")
                        };
                        list = list.child(
                            div()
                                .id("command-history-empty")
                                .test_support()
                                .h_full()
                                .flex()
                                .items_center()
                                .justify_center()
                                .text_sm()
                                .text_color(cx.theme().muted_foreground)
                                .child(message),
                        );
                    }
                    content.child(
                        v_flex()
                            .gap_2()
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!("Click a command to insert it.")),
                            )
                            .child(Input::new(&search).id("command-history-search"))
                            .child(list),
                    )
                }
            })
            .footer(DialogFooter::new().child(
                DialogClose::new().child(Button::new("close-command-history").label(t!("Close"))),
            ))
    });
    model.update(cx, |model, cx| {
        model
            .search
            .update(cx, |search, cx| search.focus(window, cx));
    });
}
