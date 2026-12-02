use std::cell::{Cell, RefCell};
use std::rc::Rc;

use alacritty_terminal::vte::ansi::Rgb;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme, Disableable, FocusableExt as _, Icon, IndexPath, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectState},
    v_flex,
};
use gpui_kit::prelude::{FluentBuilder as _, Styled as _};
use gpui_kit::*;

use crate::i18n::{Language, t};
use crate::settings::{
    AccentColor, Appearance, MAX_TERMINAL_FONT_SIZE, MAX_TERMINAL_LINE_HEIGHT,
    MIN_TERMINAL_FONT_SIZE, MIN_TERMINAL_LINE_HEIGHT, Settings, installed_chinese_fonts,
    installed_monospace_fonts,
};
use crate::settings_pages::{self, BackgroundEditor, HighlightRulesEditor, ShortcutsEditor};
use crate::terminal::theme::{Palette, TerminalScheme};
use crate::terminal::view::{measure_cell_width, uses_chinese_font};
use crate::visual;

type LanguageCallback = dyn Fn(Language, &mut Window, &mut App);
type AppearanceCallback = dyn Fn(Appearance, &mut Window, &mut App);
type SchemeCallback = dyn Fn(TerminalScheme, &mut Window, &mut App);
type FontCallback = dyn Fn(String, u32, u32, &mut Window, &mut App);
type ExtendedCallback = dyn Fn(Settings, &mut Window, &mut App);

pub struct SettingsCallbacks {
    pub language: Rc<LanguageCallback>,
    pub appearance: Rc<AppearanceCallback>,
    pub scheme: Rc<SchemeCallback>,
    pub font: Rc<FontCallback>,
    pub extended: Rc<ExtendedCallback>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
enum SettingsSection {
    General,
    TerminalFont,
    TerminalColors,
    TerminalBackground,
    TerminalInteraction,
    Transfers,
    KeywordHighlighting,
    KeyboardShortcuts,
}

pub fn open(window: &mut Window, cx: &mut App, settings: Settings, callbacks: SettingsCallbacks) {
    let SettingsCallbacks {
        language: change_language_inner,
        appearance: change_appearance,
        scheme: change_scheme_inner,
        font: change_font,
        extended: change_extended,
    } = callbacks;
    let section = Rc::new(Cell::new(SettingsSection::General));
    let terminal_expanded = Rc::new(Cell::new(true));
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
    let extended_settings = Rc::new(RefCell::new(settings.clone()));
    let extended_for_callback = extended_settings.clone();
    let on_extended_change = Rc::new(move |next: Settings, window: &mut Window, cx: &mut App| {
        *extended_for_callback.borrow_mut() = next.clone();
        change_extended(next, window, cx);
        cx.refresh_windows();
    });
    let background_editor = BackgroundEditor::new(
        extended_settings.clone(),
        on_extended_change.clone(),
        window,
        cx,
    );
    let highlight_editor = HighlightRulesEditor::new(
        extended_settings.clone(),
        on_extended_change.clone(),
        window,
        cx,
    );
    let shortcut_editor = ShortcutsEditor::new(
        extended_settings.clone(),
        on_extended_change.clone(),
        window,
        cx,
    );
    let dialog_window = window.window_handle();
    let download_directory = cx.new(|cx| {
        InputState::new(window, cx).default_value(
            settings
                .effective_download_directory()
                .display()
                .to_string(),
        )
    });
    let download_for_subscription = download_directory.clone();
    let download_settings = extended_settings.clone();
    let download_callback = on_extended_change.clone();
    subscriptions
        .borrow_mut()
        .push(cx.subscribe(&download_directory, move |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                let path = download_for_subscription.read(cx).value().to_string();
                let mut next = download_settings.borrow().clone();
                next.download_directory = path.into();
                let _ = cx.update_window(dialog_window, |_, window, cx| {
                    download_callback(next, window, cx);
                });
            }
        }));
    let change_language: Rc<LanguageCallback> = Rc::new(
        move |language: Language, window: &mut Window, cx: &mut App| {
            change_language_inner(language, &mut *window, &mut *cx);
            rebuild_search(window, cx);
        },
    );
    let scheme_settings = extended_settings.clone();
    let change_scheme = Rc::new(
        move |scheme: TerminalScheme, window: &mut Window, cx: &mut App| {
            scheme_settings.borrow_mut().terminal_scheme = scheme;
            change_scheme_inner(scheme, window, cx);
            cx.refresh_windows();
        },
    );
    let fonts = installed_monospace_fonts(cx);
    let selected_font_index = fonts
        .iter()
        .position(|font| font.eq_ignore_ascii_case(&settings.terminal_font))
        .unwrap_or(0);
    let font_select =
        cx.new(|cx| SelectState::new(fonts, Some(IndexPath::new(selected_font_index)), window, cx));
    let chinese_fonts = installed_chinese_fonts(cx);
    let chinese_index = settings.terminal_cjk_font.as_ref().and_then(|family| {
        chinese_fonts
            .iter()
            .position(|name| name.eq_ignore_ascii_case(family))
            .map(IndexPath::new)
    });
    let chinese_font_select =
        cx.new(|cx| SelectState::new(chinese_fonts, chinese_index, window, cx).searchable(true));
    {
        let state = extended_settings.clone();
        let apply = on_extended_change.clone();
        subscriptions
            .borrow_mut()
            .push(cx.subscribe(&chinese_font_select, move |_, event, cx| {
                let SelectEvent::Confirm(value) = event;
                let mut next = state.borrow().clone();
                next.terminal_cjk_font = value.clone();
                let _ = cx.update_window(dialog_window, |_, window, cx| apply(next, window, cx));
            }));
    }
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

    let on_extended_change = on_extended_change.clone();
    window.open_dialog(cx, move |dialog, window, _| {
        let viewport = window.viewport_size();
        let width = (viewport.width.as_f32() - 48.).clamp(640., 900.);
        let compact = width < 760.;
        let section = section.clone();
        let terminal_expanded = terminal_expanded.clone();
        let selected_language = selected_language.clone();
        let selected_appearance = selected_appearance.clone();
        let selected_scheme = selected_scheme.clone();
        let font_select = font_select.clone();
        let chinese_font_select = chinese_font_select.clone();
        let font_size = font_size.clone();
        let line_height = line_height.clone();
        let current_font = current_font.clone();
        let search_state = search_state.clone();
        let subscriptions = subscriptions.clone();
        let extended_settings = extended_settings.clone();
        let highlight_editor = highlight_editor.clone();
        let background_editor = background_editor.clone();
        let shortcut_editor = shortcut_editor.clone();
        let download_directory = download_directory.clone();
        let change_language = change_language.clone();
        let change_appearance = change_appearance.clone();
        let change_scheme = change_scheme.clone();
        dialog.title(t!("Settings")).width(px(width)).content({
            let subscriptions = subscriptions.clone();
            let on_extended_change = on_extended_change.clone();
            move |content, window, cx| {
                let _subscriptions = subscriptions.clone();
                let on_extended_change_for_content = on_extended_change.clone();
                let search = search_state.borrow().clone();
                let height = (window.viewport_size().height.as_f32() - 190.).clamp(320., 560.);
                content.child(
                    h_flex()
                        .id("settings-layout")
                        .test_support()
                        .h(px(height))
                        .overflow_hidden()
                        .child(settings_navigation(
                            section.clone(),
                            terminal_expanded.clone(),
                            cx,
                        ))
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
                                        .child(match section.get() {
                                            SettingsSection::General => general_page(
                                                selected_language.get(),
                                                selected_language.clone(),
                                                change_language.clone(),
                                                selected_appearance.get(),
                                                selected_appearance.clone(),
                                                change_appearance.clone(),
                                                accent_controls(
                                                    extended_settings.clone(),
                                                    on_extended_change_for_content.clone(),
                                                    cx,
                                                ),
                                                cx,
                                            ),
                                            SettingsSection::TerminalFont => font_page(
                                                font_select.clone(),
                                                chinese_font_select.clone(),
                                                font_size.clone(),
                                                line_height.clone(),
                                                current_font.clone(),
                                                selected_scheme.get().palette(),
                                                cx,
                                            ),
                                            SettingsSection::TerminalColors => color_scheme_page(
                                                selected_scheme.get(),
                                                selected_scheme.clone(),
                                                change_scheme.clone(),
                                                search.clone(),
                                                compact,
                                                cx,
                                            ),
                                            SettingsSection::TerminalBackground => {
                                                background_editor.clone().into_any_element()
                                            }
                                            SettingsSection::TerminalInteraction => {
                                                settings_pages::interaction_page(
                                                    extended_settings.borrow().clone(),
                                                    on_extended_change_for_content.clone(),
                                                    cx,
                                                )
                                            }
                                            SettingsSection::Transfers => {
                                                settings_pages::transfer_page(
                                                    download_directory.clone(),
                                                    extended_settings.clone(),
                                                    on_extended_change_for_content.clone(),
                                                    cx,
                                                )
                                            }
                                            SettingsSection::KeywordHighlighting => v_flex()
                                                .size_full()
                                                .child(highlight_editor.clone())
                                                .into_any_element(),
                                            SettingsSection::KeyboardShortcuts => v_flex()
                                                .size_full()
                                                .child(shortcut_editor.clone())
                                                .into_any_element(),
                                        })
                                        .map(|page| {
                                            if section.get() == SettingsSection::TerminalColors {
                                                page.overflow_hidden().into_any_element()
                                            } else {
                                                page.overflow_y_scrollbar().into_any_element()
                                            }
                                        }),
                                ),
                        ),
                )
            }
        })
    });
}

fn settings_navigation(
    section: Rc<Cell<SettingsSection>>,
    terminal_expanded: Rc<Cell<bool>>,
    cx: &App,
) -> AnyElement {
    let item = |id, label, destination, indented| {
        let section = section.clone();
        navigation_button(id, label, None, indented, section.get() == destination, cx).on_click(
            move |_, _, cx| {
                section.set(destination);
                cx.refresh_windows();
            },
        )
    };
    let expanded = terminal_expanded.get();
    v_flex()
        .id("settings-navigation")
        .w(px(164.))
        .h_full()
        .flex_none()
        .p_2()
        .gap_1()
        .border_r_1()
        .border_color(visual::divider(cx))
        .bg(cx.theme().sidebar)
        .child(item(
            "settings-general",
            t!("General"),
            SettingsSection::General,
            false,
        ))
        .child(item(
            "settings-transfers",
            t!("Transfers"),
            SettingsSection::Transfers,
            false,
        ))
        .child(
            navigation_button(
                "settings-terminal-group",
                t!("Terminal"),
                Some(if expanded {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                }),
                false,
                false,
                cx,
            )
            .toggled(expanded)
            .on_click(move |_, _, cx| {
                terminal_expanded.set(!terminal_expanded.get());
                cx.refresh_windows();
            }),
        )
        .when(expanded, |this| {
            this.child(item(
                "settings-terminal-interaction",
                t!("Cursor"),
                SettingsSection::TerminalInteraction,
                true,
            ))
            .child(item(
                "settings-terminal-font",
                t!("Font"),
                SettingsSection::TerminalFont,
                true,
            ))
            .child(item(
                "settings-terminal-colors",
                t!("Color scheme"),
                SettingsSection::TerminalColors,
                true,
            ))
            .child(item(
                "settings-terminal-background",
                t!("Background image"),
                SettingsSection::TerminalBackground,
                true,
            ))
            .child(item(
                "settings-keyword-highlighting",
                t!("Keyword highlighting"),
                SettingsSection::KeywordHighlighting,
                true,
            ))
            .child(item(
                "settings-shortcuts",
                t!("Keyboard shortcuts"),
                SettingsSection::KeyboardShortcuts,
                true,
            ))
        })
        .into_any_element()
}

fn navigation_button(
    id: &'static str,
    label: std::borrow::Cow<'static, str>,
    disclosure: Option<IconName>,
    indented: bool,
    selected: bool,
    cx: &App,
) -> Button {
    Button::new(id)
        .ghost()
        .small()
        .w_full()
        .when(selected, |button| button.bg(visual::selected(cx)))
        .accessibility_label(label.clone())
        .child(
            h_flex()
                .w_full()
                .min_w_0()
                .gap_1()
                .child(
                    div()
                        .w(px(if indented { 21. } else { 12. }))
                        .flex_none()
                        .when_some(disclosure, |space, icon| {
                            space.child(
                                Icon::new(icon)
                                    .size(px(12.))
                                    .text_color(cx.theme().muted_foreground),
                            )
                        }),
                )
                .child(div().min_w_0().truncate().child(label)),
        )
}

fn general_page(
    selected_language: Language,
    selected_language_state: Rc<Cell<Language>>,
    change_language: Rc<LanguageCallback>,
    selected: Appearance,
    selected_state: Rc<Cell<Appearance>>,
    change_appearance: Rc<AppearanceCallback>,
    accent_controls: AnyElement,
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
        .child(accent_controls)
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
                            "Appearance and terminal settings are saved automatically on this device."
                        )),
                ),
        )
        .into_any_element()
}

fn accent_controls(
    settings: Rc<RefCell<Settings>>,
    apply: Rc<ExtendedCallback>,
    cx: &App,
) -> AnyElement {
    let selected = settings.borrow().accent_color;
    v_flex()
        .gap_2()
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::MEDIUM)
                .child(t!("Accent color")),
        )
        .child(
            h_flex().gap_2().children(
                [
                    (AccentColor::Blue, t!("Blue")),
                    (AccentColor::Green, t!("Green")),
                ]
                .into_iter()
                .map(|(accent, label)| {
                    let settings = settings.clone();
                    let apply = apply.clone();
                    Button::new(ElementId::Name(
                        format!("accent-{}", accent.as_str()).into(),
                    ))
                    .outline()
                    .small()
                    .toggled(selected == accent)
                    .when(selected == accent, |button| button.bg(visual::selected(cx)))
                    .accessibility_label(label.clone())
                    .child(
                        h_flex()
                            .gap_2()
                            .child(
                                div()
                                    .size(px(12.))
                                    .rounded_full()
                                    .bg(visual::accent_swatch(accent, cx)),
                            )
                            .child(label),
                    )
                    .on_click(move |_, window, cx| {
                        let mut next = settings.borrow().clone();
                        next.accent_color = accent;
                        apply(next, window, cx);
                    })
                }),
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
    preference_option(
        format!("language-{}", language.as_str().to_ascii_lowercase()),
        label,
        icon,
        selected == language,
        cx,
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
    preference_option(
        format!("appearance-{}", appearance.as_str()),
        label,
        icon,
        selected == appearance,
        cx,
    )
    .on_click(move |_, window, cx| {
        selected_state.set(appearance);
        change_appearance(appearance, window, cx);
    })
    .into_any_element()
}

fn preference_option(
    id: String,
    label: std::borrow::Cow<'static, str>,
    icon: IconName,
    selected: bool,
    cx: &App,
) -> Button {
    let icon_color = match icon {
        IconName::Globe => rgb(0x0ea5e9).into(),
        IconName::Languages => rgb(0xef4444).into(),
        IconName::Sun => rgb(0xf59e0b).into(),
        IconName::Moon => rgb(0x8b5cf6).into(),
        _ if selected => cx.theme().primary_foreground,
        _ => cx.theme().muted_foreground,
    };
    Button::new(ElementId::Name(id.into()))
        .h(px(104.))
        .flex_1()
        .min_w_0()
        .when(selected, |button| button.primary())
        .when(!selected, |button| button.outline())
        .toggled(selected)
        .accessibility_label(label.clone())
        .child(
            v_flex()
                .items_center()
                .gap_2()
                .child(
                    h_flex()
                        .size(px(26.))
                        .justify_center()
                        .rounded_md()
                        .bg(if selected {
                            cx.theme().primary_foreground.opacity(0.14)
                        } else {
                            cx.theme().muted
                        })
                        .child(Icon::new(icon).size(px(14.)).text_color(icon_color)),
                )
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(label)),
        )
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
    chinese_font_select: Entity<SelectState<Vec<String>>>,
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
    let chinese_family = chinese_font_select.read(cx).selected_value();
    let chinese_preview_text = "中文预览：你好，世界！";
    let chinese_preview = StyledText::new(chinese_preview_text).with_font_family_overrides(
        chinese_family.into_iter().flat_map(|family| {
            chinese_preview_text
                .char_indices()
                .filter_map(move |(offset, ch)| {
                    uses_chinese_font(ch)
                        .then(|| (offset..offset + ch.len_utf8(), family.clone().into()))
                })
        }),
    );
    let mixed_preview = mixed_font_preview(
        font(family.clone()),
        chinese_family.cloned(),
        px(size as f32),
        px(size as f32 * height as f32 / 100.),
        to_hsla(palette.foreground),
    );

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
                        .child(t!("Primary font (monospace)")),
                )
                .child(
                    Select::new(&font_select)
                        .focus_ring(false)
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
            v_flex()
                .gap_2()
                .child(
                    div()
                        .text_sm()
                        .font_weight(FontWeight::MEDIUM)
                        .child(t!("Chinese font")),
                )
                .child(
                    Select::new(&chinese_font_select)
                        .focus_ring(false)
                        .id("terminal-cjk-font-family")
                        .placeholder(t!("Automatic"))
                        .cleanable(true)
                        .w(px(300.)),
                )
                .child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Clear the selection to use automatic font fallback.")),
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
                                        .child(chinese_preview),
                                )
                                .child(
                                    div()
                                        .id("terminal-font-mixed-preview")
                                        .test_support()
                                        .overflow_hidden()
                                        .child(mixed_preview),
                                )
                                .child("root@web-01:~# tail -f /var/log/syslog"),
                        ),
                ),
        )
        .into_any_element()
}

fn mixed_font_preview(
    main_font: Font,
    chinese_family: Option<String>,
    font_size: Pixels,
    line_height: Pixels,
    foreground: Hsla,
) -> impl IntoElement {
    const SAMPLE: &str = "INFO  连接成功  [OK]  123";
    canvas(
        move |_, window, _| {
            let cell_width = measure_cell_width(main_font.clone(), font_size, window);
            let mut text = String::new();
            let mut runs = Vec::new();
            for ch in SAMPLE.chars() {
                let mut selected = main_font.clone();
                let is_han = uses_chinese_font(ch);
                if is_han && let Some(family) = &chinese_family {
                    selected.family = family.clone().into();
                }
                text.push(ch);
                runs.push(TextRun {
                    len: ch.len_utf8(),
                    font: selected,
                    color: foreground,
                    background_color: None,
                    underline: None,
                    strikethrough: None,
                });
                if is_han {
                    // The terminal grid also has a spacer cell after a wide glyph.
                    text.push(' ');
                    runs.push(TextRun {
                        len: 1,
                        font: main_font.clone(),
                        color: foreground,
                        background_color: None,
                        underline: None,
                        strikethrough: None,
                    });
                }
            }
            window
                .text_system()
                .shape_line(text.into(), font_size, &runs, Some(cell_width))
        },
        move |bounds, line, window, cx| {
            let _ = line.paint(
                bounds.origin,
                line_height,
                TextAlign::Left,
                None,
                window,
                cx,
            );
        },
    )
    .w_full()
    .h(line_height)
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
        .size_full()
        .min_h_0()
        .gap(if compact { px(8.) } else { px(12.) })
        .child(
            h_flex()
                .flex_none()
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
            div().flex_none().child(
                Input::new(&search)
                    .id("terminal-scheme-search")
                    .small()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).small()),
            ),
        )
        .child(
            h_flex()
                .flex_1()
                .min_h_0()
                .gap(if compact { px(12.) } else { px(16.) })
                .child(
                    div()
                        .id("terminal-scheme-list")
                        .test_support()
                        .w(if compact { px(208.) } else { px(276.) })
                        .flex_1()
                        .h_full()
                        .min_w_0()
                        .min_h_0()
                        .child(
                            v_flex()
                                .size_full()
                                .min_h_0()
                                .gap_1()
                                .overflow_y_scrollbar()
                                .id("terminal-scheme-list-scroll")
                                .children(schemes.into_iter().map(|scheme| {
                                    scheme_option(
                                        scheme,
                                        selected,
                                        selected_state.clone(),
                                        change_scheme.clone(),
                                        cx,
                                    )
                                })),
                        ),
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
        .flex_none()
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
