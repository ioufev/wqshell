use std::cell::{Cell, RefCell};
use std::rc::Rc;

use alacritty_terminal::vte::ansi::Rgb;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, IndexPath, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::{DialogClose, DialogFooter},
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectState},
    v_flex,
};
use gpui_kit::prelude::{FluentBuilder as _, Styled as _};
use gpui_kit::*;

use crate::i18n::{Language, t};
use crate::settings::{
    Appearance, MAX_TERMINAL_FONT_SIZE, MAX_TERMINAL_LINE_HEIGHT, MIN_TERMINAL_FONT_SIZE,
    MIN_TERMINAL_LINE_HEIGHT, Settings, installed_monospace_fonts,
};
use crate::terminal::theme::{Palette, TerminalScheme};
use crate::visual;

type LanguageCallback = dyn Fn(Language, &mut Window, &mut App);
type AppearanceCallback = dyn Fn(Appearance, &mut Window, &mut App);
type SchemeCallback = dyn Fn(TerminalScheme, &mut Window, &mut App);
type FontCallback = dyn Fn(String, u32, u32, &mut Window, &mut App);

#[derive(Clone, Copy, Eq, PartialEq)]
enum SettingsSection {
    General,
    TerminalFont,
    TerminalColors,
}

pub fn open(
    window: &mut Window,
    cx: &mut App,
    settings: Settings,
    change_language: impl Fn(Language, &mut Window, &mut App) + 'static,
    change_appearance: impl Fn(Appearance, &mut Window, &mut App) + 'static,
    change_scheme: impl Fn(TerminalScheme, &mut Window, &mut App) + 'static,
    change_font: impl Fn(String, u32, u32, &mut Window, &mut App) + 'static,
) {
    let section = Rc::new(Cell::new(SettingsSection::General));
    let selected_language = Rc::new(Cell::new(settings.language));
    let selected_appearance = Rc::new(Cell::new(settings.appearance));
    let selected_scheme = Rc::new(Cell::new(settings.terminal_scheme));
    let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search color schemes…")));
    let search_state = Rc::new(RefCell::new(search.clone()));
    let subscriptions = Rc::new(RefCell::new(Vec::new()));
    subscriptions
        .borrow_mut()
        .push(cx.subscribe(&search, |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.refresh_windows();
            }
        }));
    let rebuild_search = {
        let search_state = search_state.clone();
        let subscriptions = subscriptions.clone();
        move |window: &mut Window, cx: &mut App| {
            let search =
                cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search color schemes…")));
            subscriptions
                .borrow_mut()
                .push(cx.subscribe(&search, |_, event, cx| {
                    if matches!(event, InputEvent::Change) {
                        cx.refresh_windows();
                    }
                }));
            *search_state.borrow_mut() = search;
        }
    };
    let change_language_inner = Rc::new(change_language);
    let change_language: Rc<LanguageCallback> = Rc::new(
        move |language: Language, window: &mut Window, cx: &mut App| {
            change_language_inner(language, &mut *window, &mut *cx);
            rebuild_search(window, cx);
        },
    );
    let change_appearance = Rc::new(change_appearance);
    let change_scheme = Rc::new(change_scheme);
    let fonts = installed_monospace_fonts(cx);
    let selected_font_index = fonts
        .iter()
        .position(|font| font.eq_ignore_ascii_case(&settings.terminal_font))
        .unwrap_or(0);
    let font_select =
        cx.new(|cx| SelectState::new(fonts, Some(IndexPath::new(selected_font_index)), window, cx));
    let font_size = cx.new(|cx| {
        InputState::new(window, cx).default_value(settings.terminal_font_size.to_string())
    });
    let line_height = cx.new(|cx| {
        InputState::new(window, cx).default_value(format!("{:.2}", settings.terminal_line_height()))
    });
    let current_font = Rc::new(RefCell::new((
        settings.terminal_font,
        settings.terminal_font_size,
        settings.terminal_line_height,
    )));
    let dialog_window = window.window_handle();
    let change_font: Rc<FontCallback> = Rc::new(change_font);
    let font_select_for_subscription = font_select.clone();
    let font_size_for_subscription = font_size.clone();
    let line_height_for_subscription = line_height.clone();
    let current_font_for_subscription = current_font.clone();
    let change_font_for_subscription = change_font.clone();
    subscriptions
        .borrow_mut()
        .push(cx.subscribe(&font_select, move |_, event, cx| {
            if matches!(event, SelectEvent::Confirm(_)) {
                let _ = cx.update_window(dialog_window, |_, window, cx| {
                    apply_font_settings(
                        &font_select_for_subscription,
                        &font_size_for_subscription,
                        &line_height_for_subscription,
                        &current_font_for_subscription,
                        &change_font_for_subscription,
                        window,
                        cx,
                    );
                });
            }
        }));
    let font_select_for_subscription = font_select.clone();
    let font_size_for_subscription = font_size.clone();
    let line_height_for_subscription = line_height.clone();
    let current_font_for_subscription = current_font.clone();
    let change_font_for_subscription = change_font.clone();
    subscriptions
        .borrow_mut()
        .push(cx.subscribe(&font_size, move |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                let _ = cx.update_window(dialog_window, |_, window, cx| {
                    apply_font_settings(
                        &font_select_for_subscription,
                        &font_size_for_subscription,
                        &line_height_for_subscription,
                        &current_font_for_subscription,
                        &change_font_for_subscription,
                        window,
                        cx,
                    );
                });
            }
        }));
    let font_select_for_subscription = font_select.clone();
    let font_size_for_subscription = font_size.clone();
    let line_height_for_subscription = line_height.clone();
    let current_font_for_subscription = current_font.clone();
    let change_font_for_subscription = change_font;
    subscriptions
        .borrow_mut()
        .push(cx.subscribe(&line_height, move |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                let _ = cx.update_window(dialog_window, |_, window, cx| {
                    apply_font_settings(
                        &font_select_for_subscription,
                        &font_size_for_subscription,
                        &line_height_for_subscription,
                        &current_font_for_subscription,
                        &change_font_for_subscription,
                        window,
                        cx,
                    );
                });
            }
        }));

    window.open_dialog(cx, move |dialog, window, _| {
        let viewport = window.viewport_size();
        let width = (viewport.width.as_f32() - 48.).clamp(640., 900.);
        let compact = width < 760.;
        let section = section.clone();
        let selected_language = selected_language.clone();
        let selected_appearance = selected_appearance.clone();
        let selected_scheme = selected_scheme.clone();
        let font_select = font_select.clone();
        let font_size = font_size.clone();
        let line_height = line_height.clone();
        let current_font = current_font.clone();
        let search_state = search_state.clone();
        let subscriptions = subscriptions.clone();
        let change_language = change_language.clone();
        let change_appearance = change_appearance.clone();
        let change_scheme = change_scheme.clone();
        dialog
            .title(t!("Settings"))
            .width(px(width))
            .content({
                let subscriptions = subscriptions.clone();
                move |content, window, cx| {
                    let _subscriptions = subscriptions.clone();
                    let search = search_state.borrow().clone();
                    let height = (window.viewport_size().height.as_f32() - 190.).clamp(320., 560.);
                    content.child(
                        h_flex()
                            .id("settings-layout")
                            .test_support()
                            .h(px(height))
                            .overflow_hidden()
                            .child(settings_navigation(section.get(), section.clone(), cx))
                            .child(
                                div()
                                    .id("settings-content")
                                    .test_support()
                                    .flex_1()
                                    .w_full()
                                    .h_full()
                                    .min_w_0()
                                    .min_h_0()
                                    .child(
                                        v_flex()
                                            .size_full()
                                            .p_5()
                                            .gap_4()
                                            .overflow_y_scrollbar()
                                            .child(match section.get() {
                                                SettingsSection::General => general_page(
                                                    selected_language.get(),
                                                    selected_language.clone(),
                                                    change_language.clone(),
                                                    selected_appearance.get(),
                                                    selected_appearance.clone(),
                                                    change_appearance.clone(),
                                                    cx,
                                                ),
                                                SettingsSection::TerminalFont => font_page(
                                                    font_select.clone(),
                                                    font_size.clone(),
                                                    line_height.clone(),
                                                    current_font.clone(),
                                                    selected_scheme.get().palette(),
                                                    cx,
                                                ),
                                                SettingsSection::TerminalColors => {
                                                    color_scheme_page(
                                                        selected_scheme.get(),
                                                        selected_scheme.clone(),
                                                        change_scheme.clone(),
                                                        search.clone(),
                                                        compact,
                                                        cx,
                                                    )
                                                }
                                            }),
                                    ),
                            ),
                    )
                }
            })
            .footer(DialogFooter::new().child(
                DialogClose::new().child(Button::new("settings-done").label(t!("Done")).primary()),
            ))
    });
}

fn settings_navigation(
    selected: SettingsSection,
    section: Rc<Cell<SettingsSection>>,
    cx: &mut App,
) -> AnyElement {
    v_flex()
        .id("settings-navigation")
        .w(px(164.))
        .h_full()
        .p_3()
        .gap_1()
        .border_r_1()
        .border_color(visual::divider(cx))
        .bg(cx.theme().sidebar)
        .child(navigation_button(
            "settings-general",
            t!("General"),
            IconName::SlidersHorizontal,
            selected == SettingsSection::General,
            {
                let section = section.clone();
                move |_window, cx| {
                    section.set(SettingsSection::General);
                    cx.refresh_windows();
                }
            },
            cx,
        ))
        .child(
            div()
                .px_2()
                .pt_3()
                .pb_1()
                .text_xs()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(cx.theme().muted_foreground)
                .child(t!("Terminal")),
        )
        .child(navigation_button(
            "settings-terminal-font",
            t!("Font"),
            IconName::Type,
            selected == SettingsSection::TerminalFont,
            {
                let section = section.clone();
                move |_window, cx| {
                    section.set(SettingsSection::TerminalFont);
                    cx.refresh_windows();
                }
            },
            cx,
        ))
        .child(navigation_button(
            "settings-terminal-colors",
            t!("Color scheme"),
            IconName::Palette,
            selected == SettingsSection::TerminalColors,
            {
                let section = section.clone();
                move |_window, cx| {
                    section.set(SettingsSection::TerminalColors);
                    cx.refresh_windows();
                }
            },
            cx,
        ))
        .into_any_element()
}

fn navigation_button(
    id: &'static str,
    label: std::borrow::Cow<'static, str>,
    icon: IconName,
    selected: bool,
    on_click: impl Fn(&mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    Button::new(id)
        .ghost()
        .w_full()
        .justify_start()
        .when(selected, |button| button.bg(visual::selected(cx)))
        .icon(Icon::new(icon).small().text_color(if selected {
            cx.theme().primary
        } else {
            cx.theme().muted_foreground
        }))
        .label(label)
        .on_click(move |_, window, cx| on_click(window, cx))
        .into_any_element()
}

fn general_page(
    selected_language: Language,
    selected_language_state: Rc<Cell<Language>>,
    change_language: Rc<LanguageCallback>,
    selected: Appearance,
    selected_state: Rc<Cell<Appearance>>,
    change_appearance: Rc<AppearanceCallback>,
    cx: &mut App,
) -> AnyElement {
    v_flex()
        .id("settings-general-page")
        .test_support()
        .gap_5()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!("General")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Customize the appearance and language of rssh.")),
                ),
        )
        .child(
            v_flex()
                .id("settings-language-section")
                .test_support()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t!("Interface language")),
                )
                .child(h_flex().gap_3().children([
                    language_option(
                        Language::System,
                        t!("Follow system"),
                        IconName::SunMoon,
                        selected_language,
                        selected_language_state.clone(),
                        change_language.clone(),
                        cx,
                    ),
                    language_option(
                        Language::English,
                        t!("English"),
                        IconName::Globe,
                        selected_language,
                        selected_language_state.clone(),
                        change_language.clone(),
                        cx,
                    ),
                    language_option(
                        Language::SimplifiedChinese,
                        t!("Simplified Chinese"),
                        IconName::Languages,
                        selected_language,
                        selected_language_state,
                        change_language,
                        cx,
                    ),
                ])),
        )
        .child(
            v_flex()
                .gap_3()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t!("Appearance")),
                )
                .child(h_flex().gap_3().children([
                    appearance_option(
                        Appearance::System,
                        t!("Follow system"),
                        IconName::SunMoon,
                        selected,
                        selected_state.clone(),
                        change_appearance.clone(),
                        cx,
                    ),
                    appearance_option(
                        Appearance::Light,
                        t!("Light"),
                        IconName::Sun,
                        selected,
                        selected_state.clone(),
                        change_appearance.clone(),
                        cx,
                    ),
                    appearance_option(
                        Appearance::Dark,
                        t!("Dark"),
                        IconName::Moon,
                        selected,
                        selected_state.clone(),
                        change_appearance,
                        cx,
                    ),
                ]))
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Follow system switches with your desktop appearance.")),
                ),
        )
        .child(
            v_flex()
                .id("settings-local-note")
                .test_support()
                .p_4()
                .gap_2()
                .rounded_lg()
                .border_1()
                .border_color(visual::divider(cx))
                .bg(cx.theme().muted.opacity(0.35))
                .child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(
                            Icon::new(IconName::HardDrive)
                                .small()
                                .text_color(cx.theme().primary),
                        )
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(t!("Local settings")),
                        ),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!(
                            "Language, appearance, terminal font, and colors are saved automatically on this device."
                        )),
                ),
        )
        .into_any_element()
}

fn language_option(
    language: Language,
    label: std::borrow::Cow<'static, str>,
    icon: IconName,
    selected: Language,
    selected_state: Rc<Cell<Language>>,
    change_language: Rc<LanguageCallback>,
    cx: &mut App,
) -> AnyElement {
    let is_selected = selected == language;
    let icon_color = match language {
        Language::System => cx.theme().primary,
        Language::English => rgb(0x0ea5e9).into(),
        Language::SimplifiedChinese => rgb(0xef4444).into(),
    };
    Button::new(ElementId::Name(
        format!("language-{}", language.as_str().to_ascii_lowercase()).into(),
    ))
    .h(px(104.))
    .w(px(178.))
    .when(is_selected, |button| button.primary())
    .when(!is_selected, |button| button.outline())
    .child(
        v_flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .w(px(42.))
                    .h(px(42.))
                    .rounded_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if is_selected {
                        cx.theme().primary_foreground.opacity(0.14)
                    } else {
                        cx.theme().muted
                    })
                    .child(Icon::new(icon).text_color(icon_color)),
            )
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label)),
    )
    .on_click(move |_, window, cx| {
        selected_state.set(language);
        change_language(language, window, cx);
    })
    .into_any_element()
}

fn appearance_option(
    appearance: Appearance,
    label: std::borrow::Cow<'static, str>,
    icon: IconName,
    selected: Appearance,
    selected_state: Rc<Cell<Appearance>>,
    change_appearance: Rc<AppearanceCallback>,
    cx: &mut App,
) -> AnyElement {
    let is_selected = selected == appearance;
    let icon_color = match appearance {
        Appearance::System => cx.theme().primary,
        Appearance::Light => rgb(0xf59e0b).into(),
        Appearance::Dark => rgb(0x8b5cf6).into(),
    };
    Button::new(ElementId::Name(
        format!("appearance-{}", appearance.as_str()).into(),
    ))
    .h(px(104.))
    .w(px(178.))
    .when(is_selected, |button| button.primary())
    .when(!is_selected, |button| button.outline())
    .child(
        v_flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .w(px(42.))
                    .h(px(42.))
                    .rounded_lg()
                    .flex()
                    .items_center()
                    .justify_center()
                    .bg(if is_selected {
                        cx.theme().primary_foreground.opacity(0.14)
                    } else {
                        cx.theme().muted
                    })
                    .child(Icon::new(icon).text_color(icon_color)),
            )
            .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label)),
    )
    .on_click(move |_, window, cx| {
        selected_state.set(appearance);
        change_appearance(appearance, window, cx);
    })
    .into_any_element()
}

fn apply_font_settings(
    font_select: &Entity<SelectState<Vec<String>>>,
    font_size: &Entity<InputState>,
    line_height: &Entity<InputState>,
    current_font: &Rc<RefCell<(String, u32, u32)>>,
    change_font: &Rc<FontCallback>,
    window: &mut Window,
    cx: &mut App,
) {
    let current = current_font.borrow();
    let family = font_select
        .read(cx)
        .selected_value()
        .cloned()
        .unwrap_or_else(|| current.0.clone());
    let size = font_size
        .read(cx)
        .value()
        .parse::<u32>()
        .unwrap_or(current.1)
        .clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE);
    let height = (line_height
        .read(cx)
        .value()
        .parse::<f32>()
        .unwrap_or(current.2 as f32 / 100.)
        * 100.)
        .round() as u32;
    let height = height.clamp(MIN_TERMINAL_LINE_HEIGHT, MAX_TERMINAL_LINE_HEIGHT);
    drop(current);
    *current_font.borrow_mut() = (family.clone(), size, height);
    change_font(family, size, height, window, cx);
    cx.refresh_windows();
}

fn font_page(
    font_select: Entity<SelectState<Vec<String>>>,
    font_size: Entity<InputState>,
    line_height: Entity<InputState>,
    current_font: Rc<RefCell<(String, u32, u32)>>,
    palette: Palette,
    cx: &mut App,
) -> AnyElement {
    let current = current_font.borrow();
    let family = font_select
        .read(cx)
        .selected_value()
        .cloned()
        .unwrap_or_else(|| current.0.clone());
    let size = font_size
        .read(cx)
        .value()
        .parse::<u32>()
        .unwrap_or(current.1)
        .clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE);
    let height = (line_height
        .read(cx)
        .value()
        .parse::<f32>()
        .unwrap_or(current.2 as f32 / 100.)
        * 100.)
        .round() as u32;
    let height = height.clamp(MIN_TERMINAL_LINE_HEIGHT, MAX_TERMINAL_LINE_HEIGHT);
    drop(current);

    v_flex()
        .id("settings-font-page")
        .test_support()
        .gap_5()
        .child(
            v_flex()
                .gap_1()
                .child(
                    div()
                        .text_lg()
                        .font_weight(FontWeight::SEMIBOLD)
                        .child(t!("Font")),
                )
                .child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Customize the terminal font, size, and line height.")),
                ),
        )
        .child(
            v_flex()
                .id("terminal-font-family-section")
                .test_support()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t!("Font family")),
                )
                .child(
                    Select::new(&font_select)
                        .id("terminal-font-family")
                        .w(px(300.)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!(
                            "Only monospace fonts installed on this computer are listed."
                        )),
                ),
        )
        .child(
            h_flex()
                .id("terminal-font-metrics")
                .test_support()
                .gap_4()
                .child(
                    v_flex()
                        .flex_1()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(t!("Font size")),
                        )
                        .child(Input::new(&font_size).id("terminal-font-size").w(px(120.)))
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("In pixels.")),
                        ),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .gap_2()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child(t!("Line height")),
                        )
                        .child(
                            Input::new(&line_height)
                                .id("terminal-line-height")
                                .w(px(120.)),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("A multiple of the font size.")),
                        ),
                ),
        )
        .child(
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t!("Preview")),
                )
                .child(
                    div()
                        .id("terminal-font-preview")
                        .test_support()
                        .w_full()
                        .min_h(px(154.))
                        .p_4()
                        .rounded_lg()
                        .border_1()
                        .border_color(cx.theme().border)
                        .bg(palette.background_fill())
                        .text_color(to_hsla(palette.foreground))
                        .font(font(family))
                        .text_size(px(size as f32))
                        .line_height(px(size as f32 * height as f32 / 100.))
                        .child(
                            v_flex()
                                .whitespace_nowrap()
                                .child("ABCDEFGHIJKLMNOPQRSTUVWXYZ")
                                .child("abcdefghijklmnopqrstuvwxyz")
                                .child("0123456789 00 11 []{}<>/~")
                                .child(
                                    div()
                                        .text_color(to_hsla(palette.ansi[2]))
                                        .child("中文预览：你好，世界！"),
                                )
                                .child("root@web-01:~# tail -f /var/log/syslog"),
                        ),
                ),
        )
        .into_any_element()
}

fn color_scheme_page(
    selected: TerminalScheme,
    selected_state: Rc<Cell<TerminalScheme>>,
    change_scheme: Rc<SchemeCallback>,
    search: Entity<InputState>,
    compact: bool,
    cx: &mut App,
) -> AnyElement {
    let query = search.read(cx).value().to_lowercase();
    let schemes: Vec<_> = TerminalScheme::available()
        .into_iter()
        .filter(|scheme| {
            query.is_empty()
                || scheme.as_str().contains(&query)
                || scheme.label().to_lowercase().contains(&query)
        })
        .collect();
    v_flex()
        .id("settings-colors-page")
        .test_support()
        .w_full()
        .flex_1()
        .min_h_0()
        .gap(if compact { px(8.) } else { px(12.) })
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap_1()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t!("Terminal color scheme")),
                        )
                        .when(!compact, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(selected.label()),
                            )
                        }),
                )
                .child(
                    Button::new("reset-terminal-scheme")
                        .outline()
                        .small()
                        .disabled(selected == TerminalScheme::default())
                        .icon(IconName::RotateCcw)
                        .label(t!("Restore default"))
                        .on_click({
                            let selected_state = selected_state.clone();
                            let change_scheme = change_scheme.clone();
                            move |_, window, cx| {
                                selected_state.set(TerminalScheme::default());
                                change_scheme(TerminalScheme::default(), window, cx);
                            }
                        }),
                ),
        )
        .child(
            Input::new(&search)
                .id("terminal-scheme-search")
                .small()
                .cleanable(true)
                .prefix(Icon::new(IconName::Search).small()),
        )
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .gap(if compact { px(12.) } else { px(16.) })
                .child(
                    v_flex()
                        .id("terminal-scheme-list")
                        .test_support()
                        .w(if compact { px(208.) } else { px(276.) })
                        .flex_1()
                        .min_h_0()
                        .gap_1()
                        .overflow_y_scroll()
                        .children(schemes.into_iter().map(|scheme| {
                            scheme_option(
                                scheme,
                                selected,
                                selected_state.clone(),
                                change_scheme.clone(),
                                cx,
                            )
                        })),
                )
                .child(
                    v_flex()
                        .id("terminal-color-preview")
                        .test_support()
                        .flex_1()
                        .w_full()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .gap(if compact { px(8.) } else { px(12.) })
                        .when(!compact, |this| {
                            this.child(
                                h_flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Icon::new(IconName::Palette)
                                            .small()
                                            .text_color(cx.theme().primary),
                                    )
                                    .child(
                                        div()
                                            .text_sm()
                                            .font_weight(FontWeight::MEDIUM)
                                            .child(t!("Preview")),
                                    )
                                    .child(
                                        div()
                                            .text_xs()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(selected.label()),
                                    ),
                            )
                        })
                        .child(
                            div()
                                .id("terminal-preview-viewport")
                                .test_support()
                                .flex_1()
                                .min_h_0()
                                .child(terminal_preview(selected, compact, cx)),
                        )
                        .when(!compact, |this| {
                            this.child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(t!(
                                        "Changes apply to every open terminal and are saved automatically."
                                    )),
                            )
                        }),
                ),
        )
        .into_any_element()
}

fn scheme_option(
    scheme: TerminalScheme,
    selected: TerminalScheme,
    selected_state: Rc<Cell<TerminalScheme>>,
    change_scheme: Rc<SchemeCallback>,
    cx: &mut App,
) -> AnyElement {
    let palette = scheme.palette();
    let is_selected = scheme == selected;
    div()
        .id(ElementId::Name(
            format!("terminal-scheme-{}", scheme.as_str()).into(),
        ))
        .test_support()
        .w_full()
        .h(px(62.))
        .px_3()
        .rounded_md()
        .border_1()
        .border_color(if is_selected {
            cx.theme().primary
        } else {
            visual::divider(cx)
        })
        .bg(if is_selected {
            visual::selected(cx)
        } else {
            visual::surface(cx)
        })
        .cursor_pointer()
        .hover(|this| this.bg(visual::hover(cx)))
        .on_click(move |_, window, cx| {
            selected_state.set(scheme);
            change_scheme(scheme, window, cx);
        })
        .child(
            h_flex()
                .h_full()
                .items_center()
                .justify_between()
                .child(
                    v_flex()
                        .gap_1p5()
                        .overflow_hidden()
                        .child(
                            div()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(if is_selected {
                                    cx.theme().primary
                                } else {
                                    cx.theme().foreground
                                })
                                .child(scheme.label()),
                        )
                        .child(h_flex().gap_1().children((1..6).map(|index| {
                            div()
                                .w(px(14.))
                                .h(px(14.))
                                .rounded_sm()
                                .bg(to_hsla(palette.ansi[index]))
                        }))),
                )
                .when(is_selected, |this| {
                    this.child(
                        Icon::new(IconName::Check)
                            .small()
                            .text_color(cx.theme().primary),
                    )
                }),
        )
        .into_any_element()
}

fn terminal_preview(scheme: TerminalScheme, compact: bool, cx: &mut App) -> AnyElement {
    let palette = scheme.palette();
    v_flex()
        .id("terminal-preview-content")
        .test_support()
        .size_full()
        .rounded_lg()
        .border_1()
        .border_color(visual::divider(cx))
        .overflow_x_hidden()
        .overflow_y_scrollbar()
        .bg(palette.background_fill())
        .text_color(to_hsla(palette.foreground))
        .font(font(cx.theme().mono_font_family.clone()))
        .text_xs()
        .child(
            v_flex()
                .p(if compact { px(12.) } else { px(16.) })
                .gap_1p5()
                .child(preview_line("user@server:~$ uname -a", palette, 2))
                .child(preview_line(
                    "Linux server 6.8.0 #1 SMP x86_64 GNU/Linux",
                    palette,
                    7,
                ))
                .child(preview_line("user@server:~$ cargo test", palette, 2))
                .child(preview_line("running 95 tests", palette, 7))
                .child(preview_line("test result: ok. 95 passed", palette, 2))
                .child(preview_line("warning: check configuration", palette, 3))
                .child(preview_line("error: connection interrupted", palette, 1)),
        )
        .child(
            v_flex()
                .mt_2()
                .px(if compact { px(12.) } else { px(16.) })
                .pb(if compact { px(12.) } else { px(16.) })
                .gap_1()
                .children((0..2).map(|row| {
                    h_flex().w_full().gap_1().children((0..8).map(|column| {
                        let index = row * 8 + column;
                        div()
                            .id(ElementId::Name(format!("terminal-ansi-{index}").into()))
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .h(px(25.))
                            .rounded_sm()
                            .flex()
                            .items_center()
                            .justify_center()
                            .bg(to_hsla(palette.ansi[index]))
                            .text_color(if is_light(palette.ansi[index]) {
                                to_hsla(palette.background)
                            } else {
                                to_hsla(palette.foreground)
                            })
                            .child(index.to_string())
                    }))
                })),
        )
        .into_any_element()
}

fn preview_line(text: &'static str, palette: Palette, ansi: usize) -> AnyElement {
    div()
        .text_color(to_hsla(palette.ansi[ansi]))
        .child(text)
        .into_any_element()
}

fn is_light(color: Rgb) -> bool {
    (u32::from(color.r) * 299 + u32::from(color.g) * 587 + u32::from(color.b) * 114) > 140_000
}

fn to_hsla(color: Rgb) -> Hsla {
    rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}
