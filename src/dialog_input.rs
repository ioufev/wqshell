use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme as _,
    input::{Input, InputState},
};
use gpui_kit::{
    App, Div, ElementId, Entity, FocusHandle, Focusable as _, Hsla, InteractiveElement,
    ParentElement as _, Styled as _, Window, div, px,
};

pub(crate) fn form_border_color(focused: bool, cx: &App) -> Hsla {
    let theme = cx.theme();
    if focused {
        theme.input.blend(theme.ring.opacity(0.68))
    } else {
        theme.input
    }
}

pub(crate) fn form_input(
    state: &Entity<InputState>,
    window: &Window,
    cx: &App,
    configure: impl FnOnce(Input) -> Input,
) -> Div {
    let focus = state.read(cx).focus_handle(cx);
    let input = Input::new(state)
        .focus_bordered(false)
        .border_color(form_border_color(focus.is_focused(window), cx));
    blur_input_on_outside_click(state, cx, configure(input))
}

/// Use the file path field's height and type size for tool searches.
pub(crate) fn tool_search(state: &Entity<InputState>, id: impl Into<ElementId>, cx: &App) -> Div {
    blur_input_on_outside_click(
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
    window.defer(cx, move |window, cx| {
        if let Some(input) = input.upgrade() {
            focus_name(&input, selection, window, cx);
        }
    });
}

pub(crate) fn selectable_detail(id: impl Into<ElementId>, value: &str, cx: &App) -> Div {
    selectable_text(id, value)
        .text_sm()
        .font(gpui_kit::font(cx.theme().mono_font_family.clone()))
}

pub(crate) fn selectable_text(id: impl Into<ElementId>, value: &str) -> Div {
    use gpui_kit::component::text::TextView;

    // Render remote values as literal text, including markup characters.
    let escaped = value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;");
    let html = format!("<p>{}</p>", escaped.replace('\n', "<br>"));
    div()
        .min_w_0()
        .child(TextView::html(id, html).selectable(true).w_full().min_w_0())
}
