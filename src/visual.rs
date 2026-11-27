use gpui_kit::{App, Hsla, component::theme::ActiveTheme, rgb};

pub fn canvas(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x14161b).into()
    } else {
        rgb(0xf3f5f7).into()
    }
}

pub fn surface(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x20232a).into()
    } else {
        rgb(0xffffff).into()
    }
}

pub fn chrome(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x292d35).into()
    } else {
        rgb(0xf7f8fa).into()
    }
}

pub fn sidebar(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x1a1d23).into()
    } else {
        rgb(0xeef1f4).into()
    }
}

pub fn divider(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x3b414c).into()
    } else {
        rgb(0xd3d8df).into()
    }
}

pub fn subtle_divider(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x2d323b).into()
    } else {
        rgb(0xebedf0).into()
    }
}

pub fn hover(cx: &App) -> Hsla {
    cx.theme()
        .primary
        .opacity(if cx.theme().is_dark() { 0.14 } else { 0.08 })
}

pub fn selected(cx: &App) -> Hsla {
    cx.theme()
        .primary
        .opacity(if cx.theme().is_dark() { 0.22 } else { 0.12 })
}
