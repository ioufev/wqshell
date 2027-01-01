// Keep the kit's focus stack, Escape handling and reduced-motion support.
use gpui_kit::component::Sizable;
use gpui_kit::{
    Anchor, ElementId,
    component::{
        dialog::{AlertDialog, Dialog, DialogEntrance},
        popover::Popover,
    },
    px,
};

pub(crate) fn panel(dialog: Dialog) -> Dialog {
    dialog.entrance(DialogEntrance::FadeSlide)
}

pub(crate) fn form(dialog: Dialog) -> Dialog {
    panel(dialog).overlay_closable(false)
}

pub(crate) fn alert(dialog: AlertDialog) -> AlertDialog {
    dialog.entrance(DialogEntrance::Fade)
}

pub(crate) fn toolbar_popover(id: impl Into<ElementId>) -> Popover {
    Popover::new(id)
        .anchor(Anchor::TopRight)
        .offset(px(6.))
        .overlay_closable(true)
}

/// Keep the parent view alive while inspecting a related resource.
pub(crate) fn detail(dialog: Dialog, title: impl Into<String>, nested: bool) -> Dialog {
    use gpui_kit::{
        component::{
            IconName, WindowExt as _,
            button::{Button, ButtonVariants as _},
            h_flex,
        },
        prelude::*,
    };
    let title = title.into();
    if !nested {
        return panel(dialog).title(title);
    }
    panel(dialog).close_button(false).title(
        h_flex()
            .w_full()
            .gap_2()
            .child(
                Button::new("detail-back")
                    .ghost()
                    .small()
                    .icon(IconName::ChevronLeft)
                    .label(crate::monitor::detail::tr("返回", "Back"))
                    .on_click(|_, w, cx| w.close_dialog(cx)),
            )
            .child(gpui_kit::div().flex_1().child(title))
            .child(
                Button::new("detail-close")
                    .ghost()
                    .small()
                    .icon(gpui_kit::assets::IconName::X)
                    .tooltip(crate::monitor::detail::tr(
                        "关闭当前详情",
                        "Close current details",
                    ))
                    .on_click(|_, w, cx| w.close_dialog(cx)),
            ),
    )
}

// Logical pixels only. Each surface clamps the preferred size to its current viewport.
#[derive(Clone, Copy)]
pub(crate) enum Surface {
    System,
    Network,
    Storage,
    Socket,
    Container,
}
thread_local! {
    static SIZES: std::cell::Cell<[Option<gpui_kit::Size<gpui_kit::Pixels>>;5]> = const {std::cell::Cell::new([None;5])};
}
impl Surface {
    pub fn preferred(
        self,
        default: gpui_kit::Size<gpui_kit::Pixels>,
    ) -> gpui_kit::Size<gpui_kit::Pixels> {
        SIZES.with(|s| s.get()[self as usize].unwrap_or(default))
    }
    pub fn remember(self, value: gpui_kit::Size<gpui_kit::Pixels>) {
        SIZES.with(|s| {
            let mut values = s.get();
            values[self as usize] = Some(value);
            s.set(values)
        })
    }
}
