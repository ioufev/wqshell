use std::ops::Range;

use gpui_kit::component::{
    ActiveTheme as _,
    input::{Input, InputState},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, Entity, Focusable as _, Styled as _, Window};

pub(crate) fn form_input(state: &Entity<InputState>, window: &Window, cx: &App) -> Input {
    Input::new(state).focus_bordered(false).when(
        state.read(cx).focus_handle(cx).is_focused(window),
        |input| {
            let theme = cx.theme();
            input.border_color(theme.input.blend(theme.ring.opacity(0.68)))
        },
    )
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
