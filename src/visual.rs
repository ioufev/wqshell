use std::rc::Rc;

use gpui_kit::{
    App, Div, Hsla, InteractiveElement as _, Styled as _,
    component::h_flex,
    component::theme::{ActiveTheme, Theme, ThemeConfigColors},
    px, rgb,
};

use gpui_kit::prelude::FluentBuilder as _;

use crate::settings::AccentColor;

fn accent_palette(accent: AccentColor, dark: bool) -> [u32; 5] {
    match (accent, dark) {
        (AccentColor::Blue, false) => [0x2563eb, 0x1d4ed8, 0x1e40af, 0xffffff, 0xeaf2ff],
        (AccentColor::Blue, true) => [0x60a5fa, 0x93c5fd, 0x559afa, 0x0b1627, 0x243850],
        (AccentColor::Green, false) => [0x047857, 0x065f46, 0x064e3b, 0xffffff, 0xe7f6ee],
        (AccentColor::Green, true) => [0x4ade80, 0x86efac, 0x38cc70, 0x071c11, 0x203e31],
    }
}

pub fn accent_swatch(accent: AccentColor, cx: &App) -> Hsla {
    rgb(accent_palette(accent, cx.theme().is_dark())[0]).into()
}

pub fn configure_accent(accent: AccentColor, cx: &mut App) {
    let theme = Theme::global_mut(cx);
    let light = &mut Rc::make_mut(&mut theme.light_theme).colors;
    apply_accent_colors(light, accent_palette(accent, false));
    let dark = &mut Rc::make_mut(&mut theme.dark_theme).colors;
    apply_accent_colors(dark, accent_palette(accent, true));
}

fn apply_accent_colors(
    colors: &mut ThemeConfigColors,
    [primary, hover, active, foreground, tint]: [u32; 5],
) {
    let hex = |value| Some(format!("#{value:06x}").into());
    colors.primary = hex(primary);
    colors.primary_hover = hex(hover);
    colors.primary_active = hex(active);
    colors.primary_foreground = hex(foreground);
    colors.button_primary = colors.primary.clone();
    colors.button_primary_hover = colors.primary_hover.clone();
    colors.button_primary_active = colors.primary_active.clone();
    colors.button_primary_foreground = colors.primary_foreground.clone();
    colors.accent = hex(tint);
    colors.accent_foreground = colors.primary.clone();
    colors.sidebar_accent = colors.accent.clone();
    colors.sidebar_accent_foreground = colors.accent_foreground.clone();
    colors.sidebar_primary = colors.primary.clone();
    colors.sidebar_primary_foreground = colors.primary_foreground.clone();
    colors.ring = colors.primary.clone();
    colors.list_active = Some(format!("#{primary:06x}26").into());
    colors.list_active_border = colors.primary.clone();
    colors.table_active = colors.list_active.clone();
    colors.table_active_border = colors.primary.clone();
    colors.selection = Some(format!("#{primary:06x}4d").into());
    colors.slider_bar = colors.primary.clone();
    colors.progress_bar = colors.primary.clone();
}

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
    cx.theme()
        .primary
        .opacity(if cx.theme().is_dark() { 0.12 } else { 0.06 })
}

pub fn selected(cx: &App) -> Hsla {
    cx.theme().sidebar_accent
}

pub fn icon(cx: &App) -> Hsla {
    cx.theme().primary
}

pub fn work_tab(active: bool, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .h(px(32.))
        .items_center()
        .gap_1p5()
        .px_2()
        .cursor_pointer()
        .rounded_tl(px(9.))
        .rounded_tr(px(9.))
        .border_t_1()
        .border_l_1()
        .border_r_1()
        .border_color(if active {
            divider(cx)
        } else {
            cx.theme().transparent
        })
        .text_color(if active {
            cx.theme().foreground
        } else {
            cx.theme().muted_foreground
        })
        .when(active, |tab| tab.bg(surface(cx)))
        .when(!active, |tab| tab.hover(|tab| tab.bg(hover(cx))))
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
