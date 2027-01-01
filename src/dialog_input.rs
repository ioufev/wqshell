use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme as _, WindowExt as _,
    input::{Enter, Escape, Input, InputState},
};
use gpui_kit::{
    App, Div, ElementId, Entity, EntityId, FocusHandle, Focusable as _, Hsla, InteractiveElement,
    IntoElement, ParentElement as _, RenderOnce, Styled as _, Window, div, px, rgb,
};

pub(crate) fn form_border_color(focused: bool, cx: &App) -> Hsla {
    let theme = cx.theme();
    if focused {
        theme.primary
    } else if !theme.is_dark() {
        rgb(0xdce1e8).into()
    } else {
        theme.input
    }
}

pub(crate) fn form_input(
    state: &Entity<InputState>,
    _window: &Window,
    cx: &App,
    configure: impl FnOnce(Input) -> Input,
) -> Div {
    field_input(
        state,
        cx,
        configure(Input::new(state).h(px(32.)).px(px(10.))),
    )
}

/// Settings apply live. Confirm or leave the field without closing the settings window.
pub(crate) fn preference_input(state: &Entity<InputState>, cx: &App, input: Input) -> Div {
    field_frame(state, cx, input, Some(true))
}

pub(crate) fn field_input(state: &Entity<InputState>, cx: &App, input: Input) -> Div {
    field_frame(state, cx, input, None)
}

pub(crate) fn validated_preference(
    state: &Entity<InputState>,
    cx: &App,
    input: Input,
    valid: bool,
) -> Div {
    field_frame(state, cx, input, Some(valid))
}

fn field_frame(
    state: &Entity<InputState>,
    cx: &App,
    input: Input,
    preference_valid: Option<bool>,
) -> Div {
    div().min_w_0().child(FieldFrame {
        id: state.entity_id(),
        focus: state.read(cx).focus_handle(cx),
        input,
        preference_valid,
    })
}

#[derive(IntoElement)]
struct FieldFrame {
    id: EntityId,
    preference_valid: Option<bool>,
    focus: FocusHandle,
    input: Input,
}

impl RenderOnce for FieldFrame {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let focused = self.focus.is_focused(window);
        let hover = if cx.theme().is_dark() {
            cx.theme().input.blend(cx.theme().primary.opacity(0.4))
        } else {
            rgb(0xa8b8cf).into()
        };
        // Draw inside the existing frame so compact inputs keep their original hit area.
        let invalid = self.preference_valid == Some(false);
        let border = div()
            .absolute()
            .inset_0()
            .rounded(px(6.))
            .border_1()
            .border_color(if invalid {
                cx.theme().danger
            } else {
                form_border_color(focused, cx)
            });
        // Keep keyboard dispatch in the enclosing dialog after editing ends.
        let frame = window
            .use_keyed_state(("field-frame", self.id), cx, |_, cx| cx.focus_handle())
            .read(cx)
            .clone();
        let outside = frame.clone();
        let escape = frame.clone();
        let mut field = div()
            .relative()
            .min_w_0()
            .track_focus(&frame)
            .on_mouse_down_out(move |_, window, cx| {
                if self.focus.is_focused(window) {
                    outside.focus(window, cx);
                }
            });
        if focused {
            field = field.capture_action(move |_: &Escape, window, cx| {
                escape.focus(window, cx);
                cx.stop_propagation();
            });
            if self.preference_valid.is_some() {
                field = field.capture_action(move |_: &Enter, window, cx| {
                    frame.focus(window, cx);
                    cx.stop_propagation();
                });
            }
        }
        field
            .child(
                self.input
                    .focus_bordered(false)
                    .rounded(px(6.))
                    .border_color(gpui_kit::transparent_black()),
            )
            .child(if focused || invalid {
                border
            } else {
                border.hover(|s| s.border_color(hover))
            })
    }
}

/// Use the file path field's height and type size for tool searches.
pub(crate) fn tool_search(state: &Entity<InputState>, id: impl Into<ElementId>, cx: &App) -> Div {
    field_input(
        state,
        cx,
        Input::new(state).id(id).w_full().h(px(32.)).text_sm(),
    )
    .min_w_0()
}

pub(crate) fn blur_input_on_outside_click(
    state: &Entity<InputState>,
    cx: &App,
    input: Input,
) -> Div {
    let focus = state.read(cx).focus_handle(cx);
    blur_on_outside_click(div().min_w_0(), focus).child(input)
}

pub(crate) fn blur_on_outside_click<E: InteractiveElement>(element: E, focus: FocusHandle) -> E {
    element.on_mouse_down_out(move |_, window, cx| {
        if focus.is_focused(window) {
            window.blur(cx);
        }
    })
}

pub(crate) fn focus_name(
    input: &Entity<InputState>,
    selection: Option<Range<usize>>,
    window: &mut Window,
    cx: &mut App,
) {
    input.update(cx, |input, cx| {
        if let Some(selection) = selection {
            input.set_selected_range(selection, cx);
        }
        input.focus(window, cx);
    });
}

// Popup menus can restore focus while dismissing. Focus the new input once that
// event has finished, when the dialog has become the active layer.
pub(crate) fn focus_name_on_open(
    input: &Entity<InputState>,
    selection: Option<Range<usize>>,
    window: &mut Window,
    cx: &mut App,
) {
    let input = input.downgrade();
    defer_dialog_focus(window, cx, move |window, cx| {
        if let Some(input) = input.upgrade() {
            focus_name(&input, selection, window, cx);
        }
    });
}

pub(crate) fn defer_dialog_focus(
    window: &mut Window,
    cx: &mut App,
    focus: impl FnOnce(&mut Window, &mut App) + 'static,
) {
    // A newer dialog or an explicit focus change wins over deferred autofocus.
    let owner = window.focused(cx);
    window.defer(cx, move |window, cx| {
        if !window.has_active_dialog(cx) || owner.is_some_and(|h| !h.is_focused(window)) {
            return;
        }
        focus(window, cx);
    });
}

pub(crate) fn selectable_detail(id: impl Into<ElementId>, value: &str, cx: &App) -> Div {
    selectable_text(id, value)
        .text_sm()
        .font(gpui_kit::font(cx.theme().mono_font_family.clone()))
}

pub(crate) fn selectable_text(id: impl Into<ElementId>, value: &str) -> Div {
    div()
        .min_w_0()
        .child(gpui_kit::base::SelectableText::new(id, value.to_owned()))
}

/// Select returns focus to its trigger on both confirmation and cancellation.
/// Release only that restored focus, leaving Tab navigation and other fields alone.
pub(crate) fn new_select<T: gpui_kit::Focusable + 'static>(
    window: &mut Window,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut gpui_kit::Context<T>) -> T,
) -> Entity<T> {
    use gpui_kit::AppContext as _;
    let select = cx.new(|cx| build(window, cx));
    let trigger = select.read(cx).focus_handle(cx);
    let handle = window.window_handle();
    let mut was_open = false;
    cx.observe(&select, move |state, cx| {
        // While open the focus handle belongs to the popup list.
        let open = state.read(cx).focus_handle(cx) != trigger;
        if std::mem::replace(&mut was_open, open) && !open {
            let _ = cx.update_window(handle, |_, window, cx| {
                if trigger.is_focused(window) {
                    if let Some(dialog) = gpui_kit::base::active_focus_trap(window, cx) {
                        dialog.focus(window, cx);
                    } else {
                        window.blur(cx);
                    }
                }
            });
        }
    })
    .detach();
    select
}

/// Capture input actions before the field consumes navigation keys.
pub(crate) fn search_keys(row: Div, handle: impl Fn(&str, &mut Window, &mut App) + 'static) -> Div {
    use gpui_kit::component::input::{MoveDown, MoveUp};
    let esc = std::rc::Rc::new(handle);
    let (enter, up, down) = (esc.clone(), esc.clone(), esc.clone());
    row.capture_action(move |_: &Escape, w, cx| esc("escape", w, cx))
        .capture_action(move |_: &Enter, w, cx| enter("enter", w, cx))
        .capture_action(move |_: &MoveUp, w, cx| up("up", w, cx))
        .capture_action(move |_: &MoveDown, w, cx| down("down", w, cx))
}
