// Keep the kit's focus stack, Escape handling and reduced-motion support.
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
