use gpui_kit::assets::IconName;
use std::rc::Rc;

use gpui_kit::{
    App, Div, Hsla, InteractiveElement as _, ParentElement as _, Styled as _,
    component::theme::{ActiveTheme, Theme, ThemeConfigColors},
    component::{
        Disableable as _, Icon,
        button::{Button, ButtonCustomVariant, ButtonVariants as _},
        h_flex,
    },
    div, px, rgb,
};

use gpui_kit::prelude::FluentBuilder as _;

/// Leading content edge for toolbars and first columns in the lower tool panel.
pub(crate) const TOOL_CONTENT_LEFT: f32 = 16.;

pub(crate) const RESIZE_INSET: f32 = 36.;

pub(crate) fn resize_corner(cx: &App) -> Div {
    let color = cx.theme().muted_foreground;
    let accent = cx.theme().primary;
    div()
        .size(px(18.))
        .flex_none()
        .cursor(gpui_kit::CursorStyle::ResizeUpLeftDownRight)
        .flex()
        .items_center()
        .justify_center()
        .text_color(color)
        .hover(move |d| d.text_color(accent))
        .child(Icon::default().data(br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 16 16"><path d="M3 13L13 3M8 13L13 8" fill="none" stroke="black" stroke-width="1.5" stroke-linecap="round"/></svg>"# as &'static [u8]).size(px(14.)))
}

pub(crate) fn root_identity(button: Button, cx: &App) -> Button {
    button
        .label("root")
        .text_color(cx.theme().warning)
        .bg(cx.theme().warning.opacity(0.12))
}

pub(crate) fn detail_canvas(cx: &App) -> Hsla {
    rgb(if cx.theme().is_dark() {
        0x191e27
    } else {
        0xeff4fc
    })
    .into()
}

pub(crate) fn detail_section(cx: &App) -> Div {
    let dark = cx.theme().is_dark();
    gpui_kit::component::v_flex()
        .flex_none()
        .rounded(px(14.))
        .px_4()
        .py(px(10.))
        .bg(if dark {
            Hsla::from(rgb(0x303641))
        } else {
            Hsla::from(rgb(0xffffff)).opacity(0.78)
        })
        .border_1()
        .border_color(cx.theme().foreground.opacity(0.065))
}

pub(crate) fn detail_hero(logo: Div, summary: Div, docker: bool, cx: &App) -> Div {
    let art: &[u8] = if docker {
        include_bytes!("../assets/detail/containers.svg")
    } else {
        include_bytes!("../assets/detail/server.svg")
    };
    detail_banner(logo, summary, art, false, false, cx)
}

pub(crate) fn process_banner(summary: Div, cx: &App) -> Div {
    detail_banner(
        div(),
        summary,
        include_bytes!("../assets/detail/process.svg"),
        true,
        false,
        cx,
    )
}

pub(crate) fn container_banner(summary: Div, cx: &App) -> Div {
    detail_banner(
        div().child(
            Icon::new(IconName::Container)
                .size(px(40.))
                .text_color(cx.theme().primary),
        ),
        summary,
        include_bytes!("../assets/detail/container.svg"),
        false,
        true,
        cx,
    )
}

fn detail_banner(
    logo: Div,
    summary: Div,
    art: &'static [u8],
    process: bool,
    container: bool,
    cx: &App,
) -> Div {
    use gpui_kit::{linear_color_stop, linear_gradient};
    let dark = cx.theme().is_dark();
    let (start, end) = if container {
        if dark {
            (0x263461, 0x104c69)
        } else {
            (0xe1e4ff, 0xa9e1fa)
        }
    } else if process {
        if dark {
            (0x263e63, 0x504487)
        } else {
            (0xdceaff, 0xb6b4fa)
        }
    } else if dark {
        (0x2c4265, 0x146063)
    } else {
        (0xdceaff, 0x9be9ed)
    };
    h_flex()
        .flex_none()
        .rounded(px(14.))
        .px_4()
        .py_2()
        .gap_3()
        .items_center()
        .bg(linear_gradient(
            105.,
            linear_color_stop(Hsla::from(rgb(start)), 0.),
            linear_color_stop(Hsla::from(rgb(end)), 1.),
        ))
        .when(!process, |row| row.child(logo.flex_none()))
        .child(summary.flex_1().min_w_0())
        .child(div().w(px(76.)).min_w_0().overflow_hidden().child(
            Icon::default().data(art).size(px(76.)).text_color(
                Hsla::from(rgb(if dark { 0x77f0ff } else { 0xffffff })).opacity(if dark {
                    0.54
                } else {
                    0.85
                }),
            ),
        ))
}

pub(crate) fn detail_heading(
    icon: IconName,
    title: impl Into<gpui_kit::SharedString>,
    cx: &App,
) -> Div {
    let dark = cx.theme().is_dark();
    let color = match icon {
        IconName::Activity => rgb(if dark { 0x55e4ab } else { 0x009866 }),
        IconName::Cpu | IconName::HardDrive => rgb(if dark { 0xc49fff } else { 0x7053df }),
        _ => rgb(if dark { 0x77ceff } else { 0x1265db }),
    };
    h_flex()
        .items_center()
        .gap_2()
        .text_sm()
        .font_weight(gpui_kit::FontWeight::SEMIBOLD)
        .child(Icon::new(icon).size(px(18.)).text_color(color))
        .child(title.into())
}

pub(crate) fn status_bar(cx: &App) -> Div {
    h_flex()
        .flex_none()
        .h(px(26.))
        .items_center()
        .bg(chrome(cx))
        .border_t_1()
        .border_color(divider(cx))
}

pub fn configure_theme_palettes(cx: &mut App) {
    let theme = Theme::global_mut(cx);
    let light = &mut Rc::make_mut(&mut theme.light_theme).colors;
    apply_accent_colors(light, [0x2563eb, 0x1d4ed8, 0x1e40af, 0xffffff, 0xeaf2ff]);
    light.secondary_foreground = Some("#374151".into());
    light.button_active = Some("#dbeafe".into());
    let dark = &mut Rc::make_mut(&mut theme.dark_theme).colors;
    dark.secondary_foreground = Some("#d1d5db".into());
    dark.button_active = Some("#304966".into());
    apply_accent_colors(dark, [0x60a5fa, 0x93c5fd, 0x559afa, 0x0b1627, 0x243850]);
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

/// Selected rows keep the same contrast under the pointer.
pub(crate) fn list_row<T: gpui_kit::InteractiveElement + gpui_kit::Styled>(
    row: T,
    active: bool,
    cx: &App,
) -> T {
    if active {
        row.bg(selected(cx))
    } else {
        row.hover(|r| r.bg(hover(cx)))
    }
}

/// A modified click belongs to selection gestures. Never open on a third click.
pub(crate) fn opens_row(event: &gpui_kit::ClickEvent) -> bool {
    event.standard_click()
        && event.click_count() == 2
        && event.modifiers() == gpui_kit::Modifiers::default()
}

pub fn selected(cx: &App) -> Hsla {
    cx.theme().sidebar_accent
}

pub fn icon(cx: &App) -> Hsla {
    cx.theme().primary
}

pub const WORK_TAB_HEIGHT: f32 = 32.;

pub fn work_tab(active: bool, cx: &App) -> Div {
    h_flex()
        .flex_none()
        .h(px(WORK_TAB_HEIGHT))
        .text_sm()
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

pub fn usage_amber_meter() -> Hsla {
    rgb(0xdab47c).into()
}

pub(crate) trait ToolbarButton {
    fn tool(self) -> Self;
    fn auxiliary_tool(self) -> Self;
    fn frequent_tool(self, cx: &App) -> Self;
    fn destructive_icon(self, name: IconName, cx: &App) -> Self;
    fn file_toolbar_icon(self, cx: &App) -> Self;
    fn frequent_toolbar_icon(self, cx: &App) -> Self;
    fn tool_action(self, icon: IconName, disabled: bool) -> Self;
    fn destructive_tool(self, cx: &App) -> Self;
}

fn tool_style(cx: &App) -> ButtonCustomVariant {
    ButtonCustomVariant::new(cx)
        .hover(cx.theme().accent)
        .active(
            cx.theme()
                .primary
                .opacity(if cx.theme().is_dark() { 0.28 } else { 0.16 }),
        )
}

impl ToolbarButton for Button {
    // Ghost inherits secondary_foreground at rest and accent_foreground on hover.
    fn tool(self) -> Self {
        self.ghost().rounded(px(5.)).min_w(px(24.)).min_h(px(24.))
    }

    fn auxiliary_tool(self) -> Self {
        self.tool().opacity(0.76)
    }

    fn frequent_tool(self, cx: &App) -> Self {
        self.custom(tool_style(cx).foreground(icon(cx)))
            .rounded(px(5.))
            .min_w(px(24.))
            .min_h(px(24.))
    }

    fn file_toolbar_icon(self, cx: &App) -> Self {
        let primary = cx.theme().primary;
        self.custom(
            tool_style(cx)
                .foreground(cx.theme().secondary_foreground)
                .hover(primary.opacity(0.10))
                .hover_foreground(primary),
        )
        .rounded(px(5.))
        .size(px(28.))
    }

    fn frequent_toolbar_icon(self, cx: &App) -> Self {
        self.frequent_tool(cx).size(px(28.))
    }

    fn tool_action(self, name: IconName, disabled: bool) -> Self {
        self.tool().icon(name).disabled(disabled)
    }

    fn destructive_icon(self, name: IconName, cx: &App) -> Self {
        const GROUP: &str = "destructive-icon";
        self.destructive_tool(cx)
            .group(GROUP)
            .size(px(24.))
            .p_0()
            .child(
                div()
                    .flex()
                    .group_hover(GROUP, |s| s.text_color(cx.theme().danger))
                    .child(Icon::new(name).size(px(14.))),
            )
    }

    fn destructive_tool(self, cx: &App) -> Self {
        let danger = cx.theme().danger;
        self.custom(
            ButtonCustomVariant::new(cx)
                .foreground(cx.theme().muted_foreground)
                .hover(danger.opacity(0.14))
                .active(danger.opacity(0.24)),
        )
        .rounded(px(5.))
    }
}

/// One window-local confirmation, with no frame loop while the mark is visible.
#[derive(Clone, Default)]
pub(crate) struct Confirmation(Rc<std::cell::Cell<u64>>);
impl Confirmation {
    pub fn active(&self) -> bool {
        self.0.get() != 0
    }
    pub fn icon(&self) -> IconName {
        if self.active() {
            IconName::Check
        } else {
            IconName::Copy
        }
    }
    pub fn show(&self, w: &mut gpui_kit::Window, cx: &mut App) {
        let generation = self.0.get() + 1;
        self.0.set(generation);
        w.refresh();
        let current = self.0.clone();
        let delay = cx
            .background_executor()
            .timer(std::time::Duration::from_millis(950));
        w.spawn(cx, async move |cx| {
            delay.await;
            if current.get() == generation {
                current.set(0);
                let _ = cx.update(|w, _| w.refresh());
            }
        })
        .detach();
    }
}
