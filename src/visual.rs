use gpui_kit::{App, Hsla, component::theme::ActiveTheme, rgb};

pub fn canvas(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x14161b).into()
    } else {
        rgb(0xf6f8fb).into()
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
        rgb(0xffffff).into()
    }
}

pub fn sidebar(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x1a1d23).into()
    } else {
        rgb(0xffffff).into()
    }
}

pub fn divider(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x3b414c).into()
    } else {
        rgb(0xe2e8f0).into()
    }
}

pub fn subtle_divider(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x2d323b).into()
    } else {
        rgb(0xeef2f6).into()
    }
}

pub fn hover(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().primary.opacity(0.14)
    } else {
        rgb(0xf1f5f9).into()
    }
}

pub fn selected(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().primary.opacity(0.22)
    } else {
        rgb(0xeaf2ff).into()
    }
}

pub fn icon(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        cx.theme().primary
    } else {
        rgb(0x2563eb).into()
    }
}

pub fn folder_icon(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0xfbbf24).into()
    } else {
        rgb(0xf59e0b).into()
    }
}

pub fn success_icon(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x34d399).into()
    } else {
        rgb(0x059669).into()
    }
}

pub fn purple_icon(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0xa78bfa).into()
    } else {
        rgb(0x7c3aed).into()
    }
}

pub fn cyan_icon(cx: &App) -> Hsla {
    if cx.theme().is_dark() {
        rgb(0x22d3ee).into()
    } else {
        rgb(0x0891b2).into()
    }
}

pub fn cpu_meter() -> Hsla {
    rgb(0xacef86).into()
}

pub fn memory_meter() -> Hsla {
    rgb(0x74bafd).into()
}

pub fn swap_meter() -> Hsla {
    rgb(0xfaa560).into()
}

pub fn meter_text() -> Hsla {
    rgb(0x172033).into()
}
