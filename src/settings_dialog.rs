pub(crate) mod host_keys;
mod search;
use crate::visual::ToolbarButton as _;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use alacritty_terminal::vte::ansi::Rgb;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme, FocusableExt as _, Icon, IndexPath, Root, Selectable as _, Sizable, WindowExt,
    button::{Button, ButtonGroup, ButtonVariants as _},
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectItem, SelectState},
    switch::Switch,
    v_flex,
};
use gpui_kit::prelude::{FluentBuilder as _, Styled as _};
use gpui_kit::*;

use crate::i18n::{Language, t};
use crate::settings::{
    Appearance, HostIconStyle, HostMark, MAX_TERMINAL_FONT_SIZE, MAX_TERMINAL_LINE_HEIGHT,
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
type HttpForwardPortCallback = dyn Fn(u16, &mut Window, &mut App) -> bool;
type ExtendedCallback = dyn Fn(Settings, &mut Window, &mut App);

#[derive(Clone)]
pub struct SettingsCallbacks {
    pub language: Rc<LanguageCallback>,
    pub appearance: Rc<AppearanceCallback>,
    pub scheme: Rc<SchemeCallback>,
    pub font: Rc<FontCallback>,
    pub extended: Rc<ExtendedCallback>,
    pub open_forwarding: Rc<dyn Fn(&mut App)>,
    pub http_forward_port: Rc<HttpForwardPortCallback>,
    pub sync: Option<Rc<dyn Fn(bool, &mut Window, &mut App) -> AnyElement>>,
}

#[derive(Clone, Copy, Eq, PartialEq)]
pub(crate) enum SettingsSection {
    General,
    Appearance,
    Hosts,
    About,
    Network,
    Sync,
    TerminalFont,
    TerminalColors,
    TerminalBackground,
    ShellIntegration,
    TerminalInteraction,
    Transfers,
    PortForwarding,
    KeywordHighlighting,
    KeyboardShortcuts,
}

pub fn open(window: &mut Window, cx: &mut App, settings: Settings, callbacks: SettingsCallbacks) {
    let content = build_settings(
        window,
        cx,
        settings,
        callbacks,
        Rc::new(Cell::new(SettingsSection::General)),
        Default::default(),
    );
    window.open_dialog(cx, move |dialog, window, _| {
        let dialog = crate::overlay::panel(dialog);
        let width = (window.viewport_size().width.as_f32() - 48.).clamp(640., 900.);
        dialog.title(t!("Settings")).width(px(width)).content({
            let content = content.clone();
            move |body, window, cx| body.child(content(window, cx, false))
        })
    });
}

#[derive(Clone, Copy)]
pub(crate) struct QuickPreferences {
    pub appearance: Appearance,
    pub font_size: u32,
    pub opacity: u8,
    pub background_brightness: u8,
    pub highlight: bool,
    pub address: bool,
}

pub(crate) type QuickUpdates = Rc<Cell<Option<QuickPreferences>>>;

type SettingsContent = Rc<dyn Fn(&mut Window, &mut App, bool) -> AnyElement>;

struct SettingsView(SettingsContent);

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .bg(cx.theme().background)
            .child((self.0)(window, cx, true))
    }
}

pub(crate) fn open_window(
    cx: &mut App,
    settings: Settings,
    callbacks: SettingsCallbacks,
    section: Rc<Cell<SettingsSection>>,
    quick_updates: QuickUpdates,
) -> anyhow::Result<WindowHandle<Root>> {
    cx.open_window_sync(
        WindowOptions {
            titlebar: Some(TitlebarOptions {
                title: Some(t!("Settings").into_owned().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(740.), px(520.)),
                cx,
            ))),
            window_min_size: Some(size(px(640.), px(400.))),
            ..Default::default()
        },
        |window, cx| {
            let content = build_settings(window, cx, settings, callbacks, section, quick_updates);
            let view = cx.new(|_| SettingsView(content));
            cx.new(|cx| Root::new(view, window, cx))
        },
    )
}

fn build_settings(
    window: &mut Window,
    cx: &mut App,
    settings: Settings,
    callbacks: SettingsCallbacks,
    section: Rc<Cell<SettingsSection>>,
    quick_updates: QuickUpdates,
) -> SettingsContent {
    let SettingsCallbacks {
        language: change_language_inner,
        appearance: change_appearance_inner,
        scheme: change_scheme_inner,
        font: change_font_inner,
        extended: change_extended,
        open_forwarding,
        http_forward_port: change_http_forward_port,
        sync,
    } = callbacks;
    let http_port = cx.new(|cx| {
        InputState::new(window, cx).default_value(settings.http_forward_port.to_string())
    });
    let terminal_expanded = Rc::new(Cell::new(true));
    let language_index = Language::ALL
        .iter()
        .position(|language| *language == settings.language);
    let language_select = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(
            Language::ALL.into_iter().map(LanguageOption).collect(),
            language_index.map(IndexPath::new),
            window,
            cx,
        )
        .searchable(Language::ALL.len() > 6)
    });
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
        let subscriptions = Rc::downgrade(&subscriptions);
        move |window: &mut Window, cx: &mut App| {
            let search =
                cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search color schemes…")));
            if let Some(subscriptions) = subscriptions.upgrade() {
                subscriptions
                    .borrow_mut()
                    .push(cx.subscribe(&search, |_, event, cx| {
                        if matches!(event, InputEvent::Change) {
                            cx.refresh_windows();
                        }
                    }));
            }
            *search_state.borrow_mut() = search;
        }
    };
    let extended_settings = Rc::new(RefCell::new(settings.clone()));
    let appearance_settings = extended_settings.clone();
    let change_appearance: Rc<AppearanceCallback> = Rc::new(move |value, window, cx| {
        appearance_settings.borrow_mut().appearance = value;
        change_appearance_inner(value, window, cx);
    });
    let font_settings = extended_settings.clone();
    let change_font: Rc<FontCallback> = Rc::new(move |family, size, height, window, cx| {
        let mut settings = font_settings.borrow_mut();
        settings.terminal_font = family.clone();
        settings.terminal_font_size = size;
        settings.terminal_line_height = height;
        drop(settings);
        change_font_inner(family, size, height, window, cx);
    });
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
    {
        let state = extended_settings.clone();
        subscriptions
            .borrow_mut()
            .push(cx.subscribe(&language_select, move |_, event, cx| {
                let SelectEvent::Confirm(Some(language)) = *event else {
                    return;
                };
                state.borrow_mut().language = language;
                let _ = cx.update_window(dialog_window, |_, window, cx| {
                    change_language_inner(language, window, cx);
                    rebuild_search(window, cx);
                    cx.refresh_windows();
                });
            }));
    }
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
    let font_select = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(
            fonts.clone(),
            Some(IndexPath::new(selected_font_index)),
            window,
            cx,
        )
    });
    let chinese_fonts = installed_chinese_fonts(cx);
    let chinese_index = settings.terminal_cjk_font.as_ref().and_then(|family| {
        chinese_fonts
            .iter()
            .position(|name| name.eq_ignore_ascii_case(family))
            .map(IndexPath::new)
    });
    let chinese_font_select = crate::dialog_input::new_select(window, cx, |window, cx| {
        SelectState::new(chinese_fonts.clone(), chinese_index, window, cx).searchable(true)
    });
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
    let change_font_for_subscription = change_font.clone();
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

    let default_settings = Settings::default();
    let default_font = crate::settings::resolve_terminal_font(&default_settings.terminal_font, cx);
    let reset_font: Rc<dyn Fn(&mut Window, &mut App)> = {
        let font_select = font_select.clone();
        let chinese_font_select = chinese_font_select.clone();
        let font_size = font_size.clone();
        let line_height = line_height.clone();
        let default_font = default_font.clone();
        let defaults = default_settings.clone();
        let current_font = current_font.clone();
        let settings = extended_settings.clone();
        let change_extended = on_extended_change.clone();
        Rc::new(move |window, cx| {
            font_select.update(cx, |select, cx| {
                select.set_selected_value(&default_font, window, cx);
            });
            chinese_font_select.update(cx, |select, cx| {
                let family = defaults.terminal_cjk_font.clone().unwrap_or_default();
                select.set_selected_value(&family, window, cx);
            });
            font_size.update(cx, |input, cx| {
                input.set_value(defaults.terminal_font_size.to_string(), window, cx);
            });
            line_height.update(cx, |input, cx| {
                input.set_value(
                    format!("{:.2}", defaults.terminal_line_height()),
                    window,
                    cx,
                );
            });
            apply_font_settings(
                &font_select,
                &font_size,
                &line_height,
                &current_font,
                &change_font,
                window,
                cx,
            );
            let mut next = settings.borrow().clone();
            if next.terminal_cjk_font != defaults.terminal_cjk_font {
                next.terminal_cjk_font = defaults.terminal_cjk_font.clone();
                change_extended(next, window, cx);
            }
        })
    };
    let preview_section = section.clone();
    subscriptions
        .borrow_mut()
        .push(cx.intercept_keystrokes(move |event, window, cx| {
            if window.window_handle() == dialog_window
                && preview_section.get() == SettingsSection::TerminalFont
                && matches!(
                    event.keystroke.key.as_str(),
                    "up" | "down" | "escape" | "enter"
                )
            {
                window.defer(cx, |_, cx| cx.refresh_windows());
            }
        }));

    let saved = visual::Confirmation::default();
    let finder = search::Finder::new(section.clone(), terminal_expanded.clone(), window, cx);
    Rc::new(move |window, cx, standalone| {
        let _subscriptions = &subscriptions;
        if let Some(update) = quick_updates.take() {
            let mut state = extended_settings.borrow_mut();
            selected_appearance.set(update.appearance);
            state.appearance = update.appearance;
            state.show_host_address = update.address;
            state.highlights.enabled = update.highlight;
            if state.terminal_visuals.background_brightness != update.background_brightness {
                state.terminal_visuals.background_brightness = update.background_brightness;
                background_editor.update(cx, |editor, cx| {
                    editor.set_background_brightness(update.background_brightness, window, cx)
                });
            }
            if state.terminal_visuals.opacity != update.opacity {
                state.terminal_visuals.opacity = update.opacity;
                background_editor.update(cx, |editor, cx| {
                    editor.set_opacity(update.opacity, window, cx)
                });
            }
            if state.terminal_font_size != update.font_size {
                state.terminal_font_size = update.font_size;
                current_font.borrow_mut().1 = update.font_size;
                font_size.update(cx, |input, cx| {
                    input.set_value(update.font_size.to_string(), window, cx)
                });
            }
        }
        let viewport = window.viewport_size();
        let width = if standalone {
            viewport.width.as_f32()
        } else {
            (viewport.width.as_f32() - 48.).clamp(640., 900.)
        };
        let compact = width < 760.;
        let height = if standalone {
            viewport.height.as_f32()
        } else {
            (viewport.height.as_f32() - 190.).clamp(320., 560.)
        };
        let on_extended_change_for_content = on_extended_change.clone();
        let search = search_state.borrow().clone();
        h_flex()
            .id("settings-layout")
            .test_support()
            .h(px(height))
            .overflow_hidden()
            .child(settings_navigation(&finder,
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
                    .child(if let Some(results)=finder.results(cx){results}else{v_flex().id(("settings-page",section.get() as usize))
                            .size_full()
                            .p_5()
                            .gap_4()
                            .child(match section.get() {
                                SettingsSection::General => general_page(&finder,
                                    &language_select,
                                    selected_appearance.get(),
                                    selected_appearance.clone(),
                                    change_appearance.clone(),
                                    extended_settings.clone(),
                                    on_extended_change.clone(),
                                    cx,
                                ),
                                SettingsSection::Hosts => {
                                    let current_icon_style = {
                                        let settings = extended_settings.borrow();
                                        settings.host_icon_style
                                    };
                                    let icon_styles = ButtonGroup::new("settings-host-icon-style")
                                        .small()
                                        .outline()
                                        .children([
                                            ("host-icon-style-brand", HostIconStyle::Brand, t!("System icons")),
                                            ("host-icon-style-generic", HostIconStyle::Generic, t!("Default icon")),
                                        ].into_iter().map(|(id, style, label)| {
                                            let settings = extended_settings.clone();
                                            let change = on_extended_change.clone();
                                            preference_segment(id.to_owned(), current_icon_style == style, cx)
                                                .label(label)
                                                .on_click(move |_, window, cx| {
                                                    let mut next = settings.borrow().clone();
                                                    next.host_icon_style = style;
                                                    change(next, window, cx);
                                                })
                                        }));
                                    let settings = extended_settings.clone();
                                    let change = on_extended_change.clone();
                                    let address = Switch::new("show-host-address")
                                        .small()
                                        .checked(extended_settings.borrow().show_host_address)
                                        .accessibility_label(t!("Show host address"))
                                        .on_click(move |show, window, cx| {
                                            let mut next = settings.borrow().clone();
                                            next.show_host_address = *show;
                                            change(next, window, cx);
                                        });
                                    v_flex()
                                        .gap_3()
                                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(t!("Hosts")))
                                        .child(finder.mark(preference_row(t!("Show host address"), address),"Show host address",cx))
                                        .child(finder.mark(preference_row(t!("Host icons"), icon_styles),"Host icons",cx))
                                        .when(current_icon_style == HostIconStyle::Brand, |page| {
                                            let state = extended_settings.clone();
                                            let apply = on_extended_change.clone();
                                            page.child(preference_row(t!("System icons"),
                                                Button::new("choose-host-icons").small().outline()
                                                    .label(t!("Choose icons"))
                                                    .on_click(move |_, window, cx| open_host_icons(state.clone(), apply.clone(), window, cx))))
                                        })
                                        .child(finder.mark(preference_row(t!("Host fingerprints"),
                                            Button::new("manage-host-keys").small().outline()
                                                .label(t!("Manage"))
                                                .on_click(|_, window, cx| host_keys::open(window, cx, String::new()))),"Host fingerprints",cx))
                                        .into_any_element()
                                }
                                SettingsSection::Appearance => {
                                    let size = extended_settings.borrow().interface_font_size;
                                    let controls = ButtonGroup::new("settings-interface-font-size")
                                        .small()
                                        .outline()
                                        .children([13, 14, 15, 16].into_iter().map(|value| {
                                            let settings = extended_settings.clone();
                                            let change = on_extended_change.clone();
                                            preference_segment(
                                                format!("interface-font-size-{value}"),
                                                size == value,
                                                cx,
                                            )
                                            .label(value.to_string())
                                            .on_click(move |_, window, cx| {
                                                let mut next = settings.borrow().clone();
                                                next.interface_font_size = value;
                                                change(next, window, cx);
                                            })
                                        }));
                                    v_flex()
                                        .gap_3()
                                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(t!("Appearance")))
                                        .child(finder.mark(preference_row(t!("Interface font size"), controls),"Interface font size",cx))
                                        .child(
                                            v_flex()
                                                .gap(px(2.))
                                                .pt(px(6.))
                                                .child(finder.mark(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Bottom tabs")),"Bottom tabs",cx))
                                                .child(div().text_sm().text_color(cx.theme().muted_foreground)
                                                    .child(t!("Files, Transfers and Processes are always shown.")))
                                                .children(crate::workspace::ToolKind::ALL.into_iter().filter(|kind| kind.optional()).map(|kind| {
                                                    let settings = extended_settings.clone();
                                                    let change = on_extended_change.clone();
                                                    let checked = !settings.borrow().hidden_tool_tabs.contains(kind.id());
                                                    preference_row(kind.label(), Switch::new(ElementId::Name(format!("show-bottom-tab-{}", kind.id()).into()))
                                                        .small()
                                                        .checked(checked)
                                                        .accessibility_label(kind.label())
                                                        .on_click(move |show, window, cx| {
                                                            let mut next = settings.borrow().clone();
                                                            if *show {
                                                                next.hidden_tool_tabs.remove(kind.id());
                                                            } else {
                                                                next.hidden_tool_tabs.insert(kind.id().into());
                                                            }
                                                            change(next, window, cx);
                                                        })).min_h(px(28.))
                                                })),
                                        )
                                        .id("appearance-settings-scroll")
                                        .min_h_0()
                                        .overflow_y_scroll()
                                        .into_any_element()
                                }
                                SettingsSection::Network => v_flex().gap_3()
                                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(t!("Connection and network")).map(|row|finder.mark(row,"Proxy",cx)))
                                    .children(sync.as_ref().map(|page| page(true, window, cx)))
                                    .into_any_element(),
                                SettingsSection::Sync => v_flex()
                                    .gap_3()
                                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(t!("Connection sync")).map(|row|finder.mark(row,"Sync",cx)))
                                    .children(sync.as_ref().map(|page| page(false, window, cx)))
                                    .into_any_element(),
                                SettingsSection::About => about_content(Some(&finder),cx).into_any_element(),
                                SettingsSection::TerminalFont => font_page(&finder,
                                    font_select.clone(),
                                    chinese_font_select.clone(),
                                    font_size.clone(),
                                    line_height.clone(),
                                    current_font.clone(),
                                    (&fonts, &chinese_fonts),
                                    selected_scheme.get().palette(),
                                    Button::new("reset-terminal-font")
                                        .small()
                                        .label(t!("Restore default"))
                                        .tool_action(IconName::RotateCcw, {
                                            let saved = extended_settings.borrow();
                                            saved.terminal_font == default_font
                                                && saved.terminal_cjk_font
                                                    == default_settings.terminal_cjk_font
                                                && font_size.read(cx).value()
                                                    == default_settings
                                                        .terminal_font_size
                                                        .to_string()
                                                && line_height.read(cx).value()
                                                    == format!(
                                                        "{:.2}",
                                                        default_settings.terminal_line_height()
                                                    )
                                        })
                                        .on_click({
                                            let reset_font = reset_font.clone();
                                            move |_, window, cx| reset_font(window, cx)
                                        }),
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
                                SettingsSection::ShellIntegration => {
                                    let settings = extended_settings.clone();
                                    let change = on_extended_change_for_content.clone();
                                    let enabled = settings.borrow().shell_integration;
                                    let toggle = Switch::new("enable-shell-integration").small()
                                        .checked(enabled)
                                        .accessibility_label(t!("Enable shell integration"))
                                        .on_click(move |enabled, window, cx| {
                                            let mut next = settings.borrow().clone();
                                            next.shell_integration = *enabled;
                                            change(next, window, cx);
                                        });
                                    v_flex().gap_3()
                                        .child(div().text_lg().font_weight(FontWeight::SEMIBOLD).child(t!("Shell integration")))
                                        .child(preference_row(t!("Enable shell integration"), toggle))
                                        .child(div().text_sm().text_color(cx.theme().muted_foreground)
                                            .child(t!("Shell integration behavior")))
                                        .into_any_element()
                                }
                                SettingsSection::TerminalInteraction => {
                                    settings_pages::interaction_page(
                                        extended_settings.borrow().clone(),
                                        on_extended_change_for_content.clone(),
                                        cx,
                                    )
                                }
                                SettingsSection::Transfers => settings_pages::transfer_page(|row,key|finder.mark(row,key,cx).into_any_element(),
                                    extended_settings.clone(),
                                    on_extended_change_for_content.clone(),
                                    cx,
                                ),
                                SettingsSection::PortForwarding => v_flex()
                                    .gap_3()
                                    .child(div().text_lg().font_weight(FontWeight::SEMIBOLD)
                                        .child(t!("Port forwarding")))
                                    .child(finder.mark(preference_row(t!("Forwarding manager"),
                                        Button::new("settings-open-forwarding").small().outline()
                                            .label(t!("Open manager"))
                                            .on_click({
                                                let open = open_forwarding.clone();
                                                move |_, _, cx| open(cx)
                                            })),"Manager",cx))
                                    .child(finder.mark(preference_row(t!("Port forwarding shortcut"),
                                        Switch::new("show-forwarding-button").small()
                                            .checked(extended_settings.borrow().show_forwarding_button)
                                            .accessibility_label(t!("Port forwarding shortcut"))
                                            .on_click({
                                                let settings = extended_settings.clone();
                                                let change = on_extended_change_for_content.clone();
                                                move |show, window, cx| {
                                                    let mut next = settings.borrow().clone();
                                                    next.show_forwarding_button = *show;
                                                    change(next, window, cx);
                                                }
                                            })),"Shortcut",cx))
                                    .child(div().my_1().h(px(1.)).bg(visual::divider(cx)))
                                    .child(finder.mark(div().text_sm().font_weight(FontWeight::MEDIUM).child(t!("HTTP mapping")),"HTTP mapping",cx))
                                    .child(h_flex()
                                        .gap_3()
                                        .items_center()
                                        .child(div().text_sm().child(t!("Local listening port")))
                                        .child(div().w(px(104.)).child(
                                            crate::dialog_input::form_input(&http_port, window, cx, |input| {
                                                input.id("http-forward-listening-port")
                                            }),
                                        ))
                                        .child(Button::new("save-http-forward-port")
                                            .outline()
                                            .small()
                                            .label(if saved.active(){crate::monitor::detail::tr("已保存","Saved").to_owned()}else{t!("Save").into_owned()})
                                            .on_click({
                                                let saved=saved.clone();let http_port = http_port.clone();
                                                let change_http_forward_port = change_http_forward_port.clone();
                                                let applied = extended_settings.clone();
                                                move |_, window, cx| {
                                                    let port = http_port.read(cx).value().trim().parse::<u16>();
                                                    let Ok(port @ 1..=u16::MAX) = port else {
                                                        window.push_notification(t!("Enter a port between 1 and 65535.").into_owned(), cx);
                                                        return;
                                                    };
                                                    if change_http_forward_port(port, window, cx) {
                                                        applied.borrow_mut().http_forward_port = port;
                                                        http_port.update(cx, |input, cx| input.set_value(port.to_string(), window, cx));
                                                        saved.show(window,cx);
                                                    }
                                                }
                                            })))
                                    .child(div().text_sm().text_color(cx.theme().muted_foreground)
                                        .child(t!("All HTTP mappings share this port. Stop active HTTP mappings before starting them on the new port.")))
                                    .into_any_element(),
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
                                if matches!(
                                    section.get(),
                                    SettingsSection::TerminalColors
                                        | SettingsSection::KeyboardShortcuts
                                        | SettingsSection::KeywordHighlighting
                                ) {
                                    page.overflow_hidden().into_any_element()
                                } else {
                                    page.overflow_y_scroll().track_scroll(&finder.scroll).vertical_scrollbar(&finder.scroll).into_any_element()
                                }
                            })},
                    ),
            )
            .into_any_element()
    })
}

fn settings_navigation(
    finder: &search::Finder,
    section: Rc<Cell<SettingsSection>>,
    terminal_expanded: Rc<Cell<bool>>,
    cx: &App,
) -> AnyElement {
    let item = |id, label, destination, indented| {
        let section = section.clone();
        let find = finder.clone();
        navigation_button(id, label, None, indented, section.get() == destination, cx).on_click(
            move |_, w, cx| {
                find.reset(w, cx);
                section.set(destination);
                cx.refresh_windows();
            },
        )
    };
    let expanded = terminal_expanded.get();
    v_flex()
        .id("settings-navigation")
        .w(px(196.))
        .h_full()
        .flex_none()
        .p_2()
        .gap_1()
        .border_r_1()
        .border_color(visual::divider(cx))
        .bg(cx.theme().sidebar)
        .child(finder.field(cx))
        .child(item(
            "settings-general",
            t!("General"),
            SettingsSection::General,
            false,
        ))
        .child(item(
            "settings-appearance",
            t!("Appearance"),
            SettingsSection::Appearance,
            false,
        ))
        .child(item(
            "settings-hosts",
            t!("Hosts"),
            SettingsSection::Hosts,
            false,
        ))
        .child(item(
            "settings-transfers",
            t!("Transfers"),
            SettingsSection::Transfers,
            false,
        ))
        .child(item(
            "settings-port-forwarding",
            t!("Port forwarding"),
            SettingsSection::PortForwarding,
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
                "settings-shell-integration",
                t!("Shell integration"),
                SettingsSection::ShellIntegration,
                true,
            ))
            .child(item(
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
        .child(item(
            "settings-network",
            t!("Connection and network"),
            SettingsSection::Network,
            false,
        ))
        .child(item(
            "settings-sync",
            t!("Sync"),
            SettingsSection::Sync,
            false,
        ))
        .child(item(
            "settings-about",
            t!("About"),
            SettingsSection::About,
            false,
        ))
        .overflow_y_scrollbar()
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
        .tooltip(label.clone())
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
                .child(div().min_w_0().truncate().child(label))
                .when(
                    id == "settings-about" && crate::update::ui::available(cx),
                    |row| row.child(div().size(px(6.)).rounded_full().bg(rgb(0x317afa))),
                ),
        )
}

#[derive(Clone, Copy)]
struct LanguageOption(Language);

impl SelectItem for LanguageOption {
    type Value = Language;

    fn title(&self) -> SharedString {
        match self.0 {
            Language::System => t!("Follow system").into_owned().into(),
            Language::English => "English".into(),
            Language::SimplifiedChinese => "简体中文".into(),
        }
    }

    fn value(&self) -> &Language {
        &self.0
    }
}

fn open_host_icons(
    settings: Rc<RefCell<Settings>>,
    change: Rc<ExtendedCallback>,
    window: &mut Window,
    cx: &mut App,
) {
    use crate::system_icons::{SYSTEMS, category};
    use HostMark::*;
    let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search systems…")));
    let watch = Rc::new(cx.subscribe(&search, |_, event, cx| {
        if matches!(event, InputEvent::Change) {
            cx.refresh_windows();
        }
    }));
    let filter = Rc::new(std::cell::Cell::new(0usize));
    window.open_dialog(cx, move |dialog, window, cx| {
        let dialog = crate::overlay::panel(dialog);
        let _keep_subscription = &watch;
        let search = search.clone();
        let filter = filter.clone();
        let active = filter.get();
        let query = search.read(cx).value().trim().to_lowercase();
        let height = (window.viewport_size().height - px(272.)).clamp(px(100.), px(420.));
        let reset_state = settings.clone();
        let reset_change = change.clone();
        let state = settings.clone();
        let apply = change.clone();
        let hint = cx.theme().muted_foreground;
        dialog
            .title(t!("System icons"))
            .width((window.viewport_size().width - px(40.)).min(px(510.)))
            .content(move |body, _, cx| {
                let rows = SYSTEMS
                    .iter()
                    .filter(|&&(family, name)| {
                        (active == 0 || active == category(family))
                            && (name.to_lowercase().contains(&query) || family.contains(&query))
                    })
                    .map(|&(family, name)| {
                        let selected = state
                            .borrow()
                            .host_icons
                            .get(family)
                            .copied()
                            .unwrap_or_default();
                        let options = [
                            ("mark", Mark, t!("Original mark")),
                            ("circle", Circle, t!("Circle badge")),
                            ("square", Square, t!("Square badge")),
                            ("soft", Soft, t!("Soft badge")),
                            ("mono", Mono, t!("Monochrome")),
                            ("classic", Classic, t!("Ubuntu classic")),
                            ("heritage", Heritage, t!("Ubuntu heritage")),
                        ];
                        h_flex()
                            .w_full()
                            .flex_none()
                            .py_1()
                            .gap_1()
                            .border_b_1()
                            .border_color(crate::visual::subtle_divider(cx))
                            .child(
                                div()
                                    .flex_1()
                                    .max_w(px(164.))
                                    .min_w_0()
                                    .truncate()
                                    .text_sm()
                                    .child(name),
                            )
                            .children(
                                options
                                    .into_iter()
                                    .filter(|(_, mark, _)| {
                                        if family == "ubuntu" {
                                            *mark != Mono
                                        } else {
                                            !matches!(mark, Classic | Heritage)
                                        }
                                    })
                                    .map(|(suffix, mark, label)| {
                                        let active = mark == selected;
                                        let state = state.clone();
                                        let apply = apply.clone();
                                        let label = format!("{name} · {label}");
                                        let hover = crate::visual::hover(cx);
                                        h_flex()
                                            .id(SharedString::from(format!("{family}-{suffix}")))
                                            .test_support()
                                            .aria_label(label.clone())
                                            .size(px(36.))
                                            .flex_none()
                                            .justify_center()
                                            .rounded_md()
                                            .border_1()
                                            .border_color(transparent_black())
                                            .cursor_pointer()
                                            .when(active, |tile| {
                                                tile.bg(crate::visual::selected(cx))
                                                    .border_color(cx.theme().primary)
                                            })
                                            .when(!active, |tile| tile.hover(move |s| s.bg(hover)))
                                            .tooltip(move |_, cx| {
                                                cx.new(|_| {
                                                    gpui_kit::component::tooltip::Tooltip::new(
                                                        label.clone(),
                                                    )
                                                })
                                                .into()
                                            })
                                            .child(crate::host_panel::system_icon(
                                                family,
                                                mark,
                                                px(22.),
                                                cx,
                                            ))
                                            .on_click(move |_, window, cx| {
                                                let mut next = state.borrow().clone();
                                                if mark == Mark {
                                                    next.host_icons.remove(family);
                                                } else {
                                                    next.host_icons.insert(family.into(), mark);
                                                }
                                                apply(next, window, cx);
                                            })
                                    }),
                            )
                    });
                body.child(
                    v_flex()
                        .gap_2()
                        .child(crate::dialog_input::field_input(
                            &search,
                            cx,
                            Input::new(&search)
                                .id("system-icon-search")
                                .small()
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search).small()),
                        ))
                        .child(
                            h_flex().gap_1().children(
                                [
                                    t!("All systems"),
                                    t!("Common systems"),
                                    t!("Chinese systems"),
                                    "NAS".into(),
                                    t!("Other systems"),
                                ]
                                .into_iter()
                                .enumerate()
                                .map(|(i, label)| {
                                    let filter = filter.clone();
                                    preference_segment(
                                        format!("system-filter-{i}"),
                                        i == active,
                                        cx,
                                    )
                                    .small()
                                    .label(label)
                                    .on_click(
                                        move |_, window, _| {
                                            filter.set(i);
                                            window.refresh();
                                        },
                                    )
                                }),
                            ),
                        )
                        .child(div().text_xs().text_color(hint).child(t!(
                            "Choose an icon for each system. Changes apply immediately."
                        )))
                        .child(
                            v_flex()
                                .id(SharedString::from(format!("system-icon-list-{active}")))
                                .h(height)
                                .pr_3()
                                .overflow_y_scrollbar()
                                .children(rows),
                        ),
                )
            })
            .footer(
                gpui_kit::component::dialog::DialogFooter::new().child(
                    Button::new("reset-host-icons")
                        .small()
                        .outline()
                        .label(t!("Restore default"))
                        .on_click(move |_, window, cx| {
                            let mut next = reset_state.borrow().clone();
                            next.host_icons.clear();
                            reset_change(next, window, cx);
                        }),
                ),
            )
    });
}

fn general_page(
    finder: &search::Finder,
    language_select: &Entity<SelectState<Vec<LanguageOption>>>,
    selected: Appearance,
    selected_state: Rc<Cell<Appearance>>,
    change_appearance: Rc<AppearanceCallback>,
    settings: Rc<RefCell<Settings>>,
    change: Rc<ExtendedCallback>,
    cx: &mut App,
) -> AnyElement {
    let appearance = ButtonGroup::new("settings-appearance-options")
        .small()
        .outline()
        .w(px(228.))
        .children(
            [
                (Appearance::Light, t!("Light")),
                (Appearance::System, t!("System")),
                (Appearance::Dark, t!("Dark")),
            ]
            .into_iter()
            .map(|(appearance, label)| {
                let state = selected_state.clone();
                let change = change_appearance.clone();
                preference_segment(
                    format!("appearance-{}", appearance.as_str()),
                    selected == appearance,
                    cx,
                )
                .label(label)
                .on_click(move |_, window, cx| {
                    state.set(appearance);
                    change(appearance, window, cx);
                })
            }),
        );
    v_flex()
        .id("settings-general-page")
        .test_support()
        .gap_3()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t!("General")),
        )
        .child(
            finder.mark(
                preference_row(
                    t!("Interface language"),
                    div().w(px(228.)).h(px(28.)).flex_none().child(
                        Select::new(language_select)
                            .id("settings-language-select")
                            .accessibility_label(t!("Interface language"))
                            .small()
                            .w_full()
                            .focus_ring(false),
                    ),
                ),
                "Language",
                cx,
            ),
        )
        .child(finder.mark(
            preference_row(t!("Appearance"), appearance),
            "Appearance",
            cx,
        ))
        .child(finder.mark(
            preference_row(t!("Preview multiline paste"), {
                let state = settings.clone();
                let change = change.clone();
                Switch::new("preview-paste")
                    .small()
                    .checked(settings.borrow().preview_paste)
                    .on_click(move |on, window, cx| {
                        let mut next = state.borrow().clone();
                        next.preview_paste = *on;
                        change(next, window, cx);
                    })
            }),
            "Preview multiline paste",
            cx,
        ))
        .child(
            finder.mark(
                preference_row(
                    t!("On startup"),
                    ButtonGroup::new("settings-startup-action")
                        .small()
                        .outline()
                        .w(px(260.))
                        .children(
                            [(false, t!("Open home")), (true, t!("Restore last session"))]
                                .into_iter()
                                .map(|(restore, label)| {
                                    let state = settings.clone();
                                    let change = change.clone();
                                    preference_segment(
                                        format!("startup-action-{restore}"),
                                        settings.borrow().restore_last_session == restore,
                                        cx,
                                    )
                                    .label(label)
                                    .on_click(
                                        move |_, window, cx| {
                                            let mut next = state.borrow().clone();
                                            next.restore_last_session = restore;
                                            change(next, window, cx);
                                        },
                                    )
                                }),
                        ),
                ),
                "On startup",
                cx,
            ),
        )
        .child(
            finder.mark(
                preference_row(
                    t!("When closing the main window"),
                    ButtonGroup::new("settings-close-action")
                        .small()
                        .outline()
                        .w(px(if cfg!(windows) { 280. } else { 228. }))
                        .children(
                            [
                                (false, t!("Close")),
                                (
                                    true,
                                    if cfg!(windows) {
                                        t!("Minimize to tray")
                                    } else {
                                        t!("Minimize window")
                                    },
                                ),
                            ]
                            .into_iter()
                            .map(|(minimize, label)| {
                                let state = settings.clone();
                                let change = change.clone();
                                preference_segment(
                                    format!("close-action-{minimize}"),
                                    settings.borrow().minimize_on_close == minimize,
                                    cx,
                                )
                                .label(label)
                                .on_click(move |_, window, cx| {
                                    let mut next = state.borrow().clone();
                                    next.minimize_on_close = minimize;
                                    change(next, window, cx);
                                })
                            }),
                        ),
                ),
                "When closing the main window",
                cx,
            ),
        )
        .into_any_element()
}

#[cfg(target_os = "macos")]
pub(crate) fn open_about(window: &mut Window, cx: &mut App) {
    window.open_dialog(cx, |dialog, window, _| {
        let dialog = crate::overlay::panel(dialog);
        let width = (window.viewport_size().width - px(48.)).min(px(570.));
        dialog
            .title(t!("About wqshell"))
            .width(width)
            .content(|body, window, cx| {
                body.child(
                    div()
                        .id("about-scroll")
                        .max_h((window.viewport_size().height - px(120.)).max(px(100.)))
                        .overflow_y_scroll()
                        .child(about_content(None, cx)),
                )
            })
    });
}

pub(crate) fn app_icon() -> std::sync::Arc<RenderImage> {
    static ICON: std::sync::OnceLock<std::sync::Arc<RenderImage>> = std::sync::OnceLock::new();
    let icon = ICON.get_or_init(|| {
        let mut pixels = image::load_from_memory(include_bytes!("../assets/icon.png"))
            .expect("valid embedded wqshell application icon")
            .thumbnail(192, 192)
            .into_rgba8();
        for pixel in pixels.pixels_mut() {
            pixel.0.swap(0, 2);
        }
        std::sync::Arc::new(RenderImage::new([image::Frame::new(pixels)]))
    });
    icon.clone()
}

fn about_content(finder: Option<&search::Finder>, cx: &App) -> impl IntoElement + use<> {
    let dark = cx.theme().is_dark();
    let muted = cx.theme().muted_foreground;
    let arch = match (std::env::consts::OS, std::env::consts::ARCH) {
        ("macos", "aarch64") => "macOS · Apple Silicon".to_owned(),
        ("macos", _) => "macOS · Intel".to_owned(),
        ("windows", "x86_64") => "Windows · x64".to_owned(),
        (os, arch) => format!("{os} · {arch}"),
    };
    let link = |id: &'static str, label: SharedString, path: &'static str| {
        Button::new(id)
            .small()
            .ghost()
            .label(label)
            .on_click(move |_, _, cx| {
                let prefix = if rust_i18n::locale().starts_with("zh") {
                    ""
                } else {
                    "en/"
                };
                cx.open_url(&format!("https://ioufev.github.io/wqshell/{prefix}{path}"))
            })
    };
    v_flex()
        .id("wqshell-about-content")
        .test_support()
        .items_center()
        .gap_3()
        .w_full()
        .child(
            v_flex()
                .w_full()
                .items_center()
                .gap_1()
                .py_3()
                .rounded_xl()
                .bg(linear_gradient(
                    155.,
                    linear_color_stop(Hsla::from(rgb(if dark { 0x28253f } else { 0xf3eeff })), 0.),
                    linear_color_stop(Hsla::from(rgb(if dark { 0x192b3b } else { 0xeaf5ff })), 1.),
                ))
                .child(
                    div()
                        .id("wqshell-about-icon")
                        .test_support()
                        .size(px(66.))
                        .child(img(app_icon()).size_full().object_fit(ObjectFit::Contain)),
                )
                .child(
                    div()
                        .text_size(px(26.))
                        .font_weight(FontWeight::BOLD)
                        .child(crate::workspace::home::home_wordmark(dark)),
                )
                .child(div().text_sm().text_center().px_3().child(t!(
                    "A cross-platform SSH client with remote file and Docker management."
                )))
                .child(crate::update::ui::version_label(arch, cx)),
        )
        .child(
            div()
                .child(crate::update::ui::buttons(cx))
                .map(|row| match finder {
                    Some(f) => f.mark(row, "Updates", cx).into_any_element(),
                    None => row.into_any_element(),
                }),
        )
        .child(
            h_flex()
                .items_center()
                .justify_center()
                .flex_wrap()
                .gap_1()
                .child(link("website", t!("Website").into(), ""))
                .child(
                    Button::new("repository")
                        .small()
                        .ghost()
                        .label("GitHub")
                        .on_click(|_, _, cx| cx.open_url("https://github.com/ioufev/wqshell")),
                )
                .child(link("docs", t!("Documentation").into(), "guide/"))
                .child(link("privacy", t!("Privacy").into(), "guide/privacy.html")),
        )
        .child(
            Button::new("open-about-projects")
                .small()
                .ghost()
                .text_color(muted)
                .label(t!("Technology & open source"))
                .child(Icon::new(IconName::ChevronRight).small())
                .on_click(|_, w, cx| open_technology(w, cx)),
        )
        .child(
            div()
                .child(
                    Button::new("project-license")
                        .ghost()
                        .small()
                        .text_color(muted)
                        .label(t!("Licensed under GNU GPL v3"))
                        .on_click(|_, w, cx| {
                            open_license_notice(
                                "WqShell",
                                "GPL-3.0-only",
                                include_str!("../LICENSE"),
                                w,
                                cx,
                            )
                        }),
                )
                .map(|row| match finder {
                    Some(f) => f.mark(row, "License", cx).into_any_element(),
                    None => row.into_any_element(),
                }),
        )
}

const CORE: &[(&str, &str, &[u8], u32, u32)] = &[
    (
        "Rust",
        "https://www.rust-lang.org/",
        include_bytes!("../assets/tech/rust.svg"),
        0xa34520,
        0xffab82,
    ),
    (
        "GPUI Kit",
        "https://github.com/longbridge/gpui-kit",
        include_bytes!("../assets/tech/gpui.svg"),
        0x345de0,
        0x8ab4ff,
    ),
    (
        "Alacritty",
        "https://github.com/alacritty/alacritty",
        include_bytes!("../assets/tech/alacritty.svg"),
        0xce4936,
        0xff9884,
    ),
    (
        "libgit2",
        "https://github.com/libgit2/libgit2",
        include_bytes!("../assets/tech/git.svg"),
        0xd44521,
        0xff9569,
    ),
    (
        "OpenSSL",
        "https://github.com/openssl/openssl",
        include_bytes!("../assets/tech/ssl.svg"),
        0x058273,
        0x56dfc7,
    ),
    (
        "Ghostty",
        "https://github.com/ghostty-org/ghostty",
        include_bytes!("../assets/tech/ghost.svg"),
        0x6357d5,
        0xb4aaff,
    ),
];
fn project_tile(
    name: &'static str,
    url: &'static str,
    cx: &App,
) -> impl ParentElement + IntoElement + use<> {
    let hover = crate::visual::selected(cx);
    let color = cx.theme().primary;
    h_flex()
        .id(SharedString::from(format!("about-project-{name}")))
        .test_support()
        .group(name)
        .w_full()
        .min_w_0()
        .h(px(62.))
        .rounded_lg()
        .px_2()
        .gap_2()
        .items_center()
        .relative()
        .text_sm()
        .bg(cx.theme().muted.opacity(0.58))
        .cursor_pointer()
        .hover(move |v| v.bg(hover).text_color(color))
        .tooltip(move |_, cx| {
            cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(url))
                .into()
        })
        .on_click(move |_, _, cx| cx.open_url(url))
        .child(
            div()
                .absolute()
                .right_1()
                .top_1()
                .opacity(0.)
                .group_hover(name, |v| v.opacity(1.))
                .child(
                    Icon::new(IconName::ExternalLink)
                        .size(px(10.))
                        .text_color(color),
                ),
        )
}

fn technology_content(page: usize, cx: &App) -> Div {
    const FONTS: &[(&str, &str, &str)] = &[
        (
            "DejaVu Fonts",
            "DejaVu Sans Mono",
            "https://github.com/dejavu-fonts/dejavu-fonts",
        ),
        (
            "Nerd Fonts",
            "DejaVuSansM Nerd Font Mono",
            "https://github.com/ryanoasis/nerd-fonts",
        ),
        (
            "Cascadia Code",
            "Cascadia Mono",
            "https://github.com/microsoft/cascadia-code",
        ),
        ("IBM Plex", "IBM Plex Mono", "https://github.com/IBM/plex"),
        (
            "JetBrains Mono",
            "JetBrains Mono NL",
            "https://github.com/JetBrains/JetBrainsMono",
        ),
    ];

    let muted = cx.theme().muted_foreground;
    let dark = cx.theme().is_dark();
    if page == 0 {
        return div()
            .grid()
            .grid_cols(2)
            .gap_3()
            .w_full()
            .children(CORE.iter().map(|&(name, url, mark, light, night)| {
                let purpose = match name {
                    "Rust" => t!("Programming language"),
                    "GPUI Kit" => t!("Native interface components"),
                    "Alacritty" => t!("Terminal emulation"),
                    "libgit2" => t!("Git operations"),
                    "OpenSSL" => t!("TLS and cryptography"),
                    _ => t!("Terminal color schemes"),
                };
                project_tile(name, url, cx)
                    .child(
                        Icon::default()
                            .data(mark)
                            .size(px(26.))
                            .text_color(rgb(if dark { night } else { light })),
                    )
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().font_weight(FontWeight::SEMIBOLD).child(name))
                            .child(div().truncate().text_color(muted).child(purpose)),
                    )
            }));
    }
    v_flex()
        .gap_2()
        .w_full()
        .children(FONTS.iter().map(|&(name, family, url)| {
            project_tile(name, url, cx)
                .child(div().w(px(176.)).truncate().child(family))
                .child(
                    div()
                        .font_family(family)
                        .flex_1()
                        .truncate()
                        .text_size(px(16.))
                        .child("AaBbCc  0123456789  0O1l"),
                )
        }))
        .child(
            h_flex()
                .items_center()
                .gap_3()
                .p_2()
                .text_sm()
                .child(t!("Host system icons"))
                .children(
                    [
                        (
                            include_bytes!("../assets/host-icons/ubuntu.svg").as_slice(),
                            0xed602b,
                        ),
                        (
                            include_bytes!("../assets/host-icons/debian-compact.svg").as_slice(),
                            0xe94b70,
                        ),
                        (
                            include_bytes!("../assets/host-icons/fedora.svg").as_slice(),
                            0x4889d5,
                        ),
                    ]
                    .into_iter()
                    .map(|(data, color)| {
                        Icon::default()
                            .data(data)
                            .size(px(21.))
                            .text_color(rgb(color))
                    }),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .gap_3()
                .p_2()
                .text_sm()
                .child("Nerd Fonts")
                .child(
                    div()
                        .font_family("DejaVuSansM Nerd Font Mono")
                        .text_size(px(18.))
                        .child("            "),
                ),
        )
}

macro_rules! license_text {
    ($path:literal) => {
        include_str!(concat!(env!("CARGO_MANIFEST_DIR"), "/", $path))
    };
}

type NoticeList = &'static [(&'static str, &'static str, &'static str)];
fn license_groups() -> [(std::borrow::Cow<'static, str>, IconName, u32, NoticeList); 5] {
    [
        (
            t!("Application and core components"),
            IconName::Boxes,
            0x8756df,
            &[
                ("WqShell", "GPL-3.0", license_text!("LICENSE")),
                (
                    "Rust dependencies",
                    "MIT · Apache-2.0 · …",
                    license_text!("assets/licenses/rust-dependencies.txt"),
                ),
                (
                    "wqshell-hosts",
                    "MIT",
                    license_text!("crates/wqshell-hosts/LICENSE"),
                ),
                (
                    "wqshell-ssh",
                    "MIT",
                    license_text!("crates/wqshell-ssh/LICENSE"),
                ),
                (
                    "wqshell-sftp",
                    "MIT",
                    license_text!("crates/wqshell-sftp/LICENSE"),
                ),
            ],
        ),
        (
            t!("Terminal and libraries"),
            IconName::Terminal,
            0x367ce6,
            &[
                (
                    "GPUI",
                    "Apache-2.0",
                    license_text!("vendor/gpui/LICENSE-APACHE"),
                ),
                (
                    "russh-sftp",
                    "Apache-2.0",
                    license_text!("vendor/russh-sftp/LICENSE"),
                ),
                (
                    "libgit2",
                    "GPL-2.0 + linking exception",
                    license_text!("assets/licenses/libgit2-GPL2-linking-exception.txt"),
                ),
                (
                    "OpenSSL",
                    "Apache-2.0",
                    license_text!("assets/licenses/openssl-Apache-2.0.txt"),
                ),
                (
                    "Tree-sitter Nginx",
                    "MIT",
                    license_text!("assets/licenses/tree-sitter-nginx-MIT.txt"),
                ),
            ],
        ),
        (
            t!("Typefaces"),
            IconName::FileText,
            0x099b8c,
            &[
                (
                    "Bundled fonts",
                    "OFL · Bitstream Vera · …",
                    license_text!("assets/fonts/licenses/README.md"),
                ),
                (
                    "Cascadia Mono",
                    "SIL OFL 1.1",
                    license_text!("assets/fonts/licenses/CascadiaMono-OFL.txt"),
                ),
                (
                    "DejaVu Sans Mono",
                    "Bitstream Vera · Public Domain",
                    license_text!("assets/fonts/licenses/DejaVu-LICENSE.txt"),
                ),
                (
                    "IBM Plex Mono",
                    "SIL OFL 1.1",
                    license_text!("assets/fonts/licenses/IBMPlexMono-OFL.txt"),
                ),
                (
                    "JetBrains Mono NL",
                    "SIL OFL 1.1",
                    license_text!("assets/fonts/licenses/JetBrainsMonoNL-OFL.txt"),
                ),
                (
                    "Nerd Fonts",
                    "Bitstream Vera · MIT · OFL · …",
                    concat!(
                        license_text!("assets/fonts/licenses/NerdFonts-DejaVu-LICENSE.txt"),
                        "\n\n",
                        license_text!("assets/fonts/licenses/NerdFonts-DejaVu-README.md"),
                        "\n\n",
                        license_text!("assets/fonts/licenses/NerdFonts-Glyph-Sources.md"),
                        "\n\n",
                        license_text!("assets/fonts/licenses/NerdFonts-License-Audit.md"),
                    ),
                ),
                (
                    "Hack",
                    "MIT · Bitstream Vera",
                    license_text!("assets/fonts/licenses/Hack.txt"),
                ),
            ],
        ),
        (
            t!("Icons and resources"),
            IconName::Image,
            0xdc801b,
            &[
                (
                    "Host system icons",
                    "CC BY-SA 3.0 · CC0 · …",
                    concat!(
                        license_text!("ACKNOWLEDGMENTS.md"),
                        "\n\n",
                        license_text!("assets/licenses/CC-BY-SA-3.0.txt"),
                        "\n\n",
                        license_text!("assets/licenses/CC0-1.0.txt"),
                    ),
                ),
                (
                    "Codicons",
                    "CC BY 4.0",
                    license_text!("assets/fonts/licenses/Codicons.txt"),
                ),
                (
                    "Devicon",
                    "MIT",
                    license_text!("assets/fonts/licenses/Devicon.txt"),
                ),
                (
                    "Font Awesome",
                    "CC BY 4.0 · OFL · MIT",
                    license_text!("assets/fonts/licenses/Font-Awesome.txt"),
                ),
                (
                    "Font Logos",
                    "Unlicense",
                    license_text!("assets/fonts/licenses/Font-Logos.txt"),
                ),
                (
                    "IEC Power Symbols",
                    "MIT",
                    license_text!("assets/fonts/licenses/IEC-Power-Symbols.txt"),
                ),
                (
                    "Material Design",
                    "Pictogrammers Free License",
                    license_text!("assets/fonts/licenses/Material-Design.txt"),
                ),
                (
                    "Octicons",
                    "MIT",
                    license_text!("assets/fonts/licenses/Octicons.txt"),
                ),
                (
                    "Pomicons",
                    "SIL OFL 1.1",
                    license_text!("assets/fonts/licenses/Pomicons.txt"),
                ),
                (
                    "Powerline",
                    "MIT",
                    license_text!("assets/fonts/licenses/Powerline.txt"),
                ),
                (
                    "Powerline Extra",
                    "MIT",
                    license_text!("assets/fonts/licenses/Powerline-Extra.txt"),
                ),
                (
                    "Seti UI",
                    "MIT",
                    license_text!("assets/fonts/licenses/Seti-UI.txt"),
                ),
                (
                    "Weather Icons",
                    "SIL OFL 1.1",
                    license_text!("assets/fonts/licenses/Weather-Icons.txt"),
                ),
            ],
        ),
        (
            t!("General licenses"),
            IconName::File,
            0x7888a1,
            &[(
                "Apache 2.0",
                "Apache-2.0",
                license_text!("assets/fonts/licenses/Apache-2.0.txt"),
            )],
        ),
    ]
}

struct LicenseBrowser {
    tab: usize,
    search: Entity<InputState>,
}

fn open_technology(window: &mut Window, cx: &mut App) {
    let view = cx.new(|cx: &mut Context<LicenseBrowser>| {
        let search = cx
            .new(|cx| InputState::new(window, cx).placeholder(t!("Search projects or licenses…")));
        cx.observe(&search, |_, _, cx| cx.notify()).detach();
        LicenseBrowser { search, tab: 0 }
    });
    window.open_dialog(cx, move |dialog, window, _| {
        let dialog = crate::overlay::panel(dialog);
        dialog
            .title(t!("Technology & open source"))
            .width((window.viewport_size().width - px(48.)).min(px(720.)))
            .child(view.clone())
    });
}

impl Render for LicenseBrowser {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let height = (window.viewport_size().height - px(145.)).clamp(px(150.), px(485.));
        let panel = v_flex()
            .id("wqshell-about-projects")
            .test_support()
            .gap_3()
            .h(height)
            .child(
                h_flex().flex_wrap().gap_1().children(
                    [
                        ("tech-stack", t!("Core technologies")),
                        ("tech-fonts", t!("Fonts & icons")),
                        ("open-source-licenses", t!("Open-source licenses")),
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, (id, title))| {
                        Button::new(id)
                            .small()
                            .ghost()
                            .selected(index == self.tab)
                            .label(title)
                            .on_click(cx.listener(move |this, _, w, cx| {
                                w.blur(cx);
                                this.tab = index;
                                cx.notify()
                            }))
                    }),
                ),
            );
        if self.tab != 2 {
            return panel
                .child(
                    div()
                        .id("technology-scroll")
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .child(technology_content(self.tab, cx)),
                )
                .into_any_element();
        }
        panel.child(self.licenses(window, cx)).into_any_element()
    }
}
impl LicenseBrowser {
    fn licenses(&self, window: &Window, cx: &App) -> impl IntoElement + use<> {
        let query = self.search.read(cx).value().trim().to_lowercase();
        let mut list = v_flex()
            .id("open-source-license-projects")
            .test_support()
            .gap_4()
            .pr_2()
            .pb_2()
            .max_h((window.viewport_size().height - px(246.)).clamp(px(68.), px(385.)))
            .overflow_y_scroll();
        let mut count = 0;
        for (title, icon, color, entries) in license_groups() {
            let items = entries
                .iter()
                .filter(|(name, kind, _)| {
                    name.to_lowercase().contains(&query)
                        || kind
                            .to_lowercase()
                            .replace('-', " ")
                            .contains(&query.replace('-', " "))
                })
                .collect::<Vec<_>>();
            if items.is_empty() {
                continue;
            }
            count += items.len();
            let ink = Hsla::from(rgb(color));
            let muted = cx.theme().muted_foreground;
            let selected = visual::selected(cx);
            let primary = cx.theme().primary;
            list = list.child(
                v_flex()
                    .flex_none()
                    .gap_2()
                    .child(
                        h_flex()
                            .gap_2()
                            .items_center()
                            .child(
                                h_flex()
                                    .size(px(24.))
                                    .items_center()
                                    .justify_center()
                                    .rounded_md()
                                    .bg(ink.opacity(0.13))
                                    .child(Icon::new(icon).small().text_color(ink)),
                            )
                            .child(
                                div()
                                    .text_sm()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(title),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(muted)
                                    .child(items.len().to_string()),
                            ),
                    )
                    .child(h_flex().flex_wrap().gap_2().children(items.into_iter().map(
                        |&(name, kind, text)| {
                            Button::new(SharedString::from(format!("license-project-{name}")))
                                .small()
                                .rounded(px(6.))
                                .h(px(28.))
                                .label(name)
                                .tooltip(kind)
                                .custom(
                                    gpui_kit::component::button::ButtonCustomVariant::new(cx)
                                        .color(muted.opacity(0.65))
                                        .hover(selected)
                                        .hover_foreground(primary)
                                        .active(selected),
                                )
                                .on_click(move |_, w, cx| {
                                    open_license_notice(name, kind, text, w, cx)
                                })
                        },
                    ))),
            );
        }
        v_flex()
            .gap_3()
            .child(
                h_flex()
                    .items_center()
                    .gap_3()
                    .child(
                        div().flex_1().child(crate::dialog_input::field_input(
                            &self.search,
                            cx,
                            Input::new(&self.search)
                                .id("license-search")
                                .cleanable(true)
                                .prefix(Icon::new(IconName::Search).small()),
                        )),
                    )
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(count.to_string()),
                    ),
            )
            .child(list)
            .when(count == 0, |v| {
                v.child(
                    div()
                        .text_sm()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("No matching licenses")),
                )
            })
    }
}

fn open_license_notice(
    project: &'static str,
    kind: &'static str,
    text: &'static str,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, window, _| {
        let dialog = crate::overlay::panel(dialog);
        let viewport = window.viewport_size();
        let width = (viewport.width - px(48.)).min(px(680.));
        let height = (viewport.height - px(175.)).clamp(px(48.), px(440.));
        dialog
            .title(format!("{project}  ·  {kind}"))
            .width(width)
            .content(move |body, _, cx| {
                body.child(
                    div()
                        .bg(cx.theme().muted)
                        .rounded_lg()
                        .font_family(cx.theme().mono_font_family.clone())
                        .line_height(px(21.))
                        .id("open-source-notices")
                        .test_support()
                        .h(height)
                        .child(
                            div()
                                .size_full()
                                .p_3()
                                .text_sm()
                                .child(text)
                                .overflow_y_scrollbar(),
                        ),
                )
            })
            .footer(
                gpui_kit::component::dialog::DialogFooter::new().child(
                    Button::new("copy-open-source-notices")
                        .outline()
                        .small()
                        .icon(IconName::Copy)
                        .label(t!("Copy license text"))
                        .on_click(move |_, _, cx| {
                            cx.write_to_clipboard(ClipboardItem::new_string(text.to_owned()))
                        }),
                ),
            )
    });
}

fn preference_row(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    h_flex()
        .items_center()
        .gap_3()
        .min_h(px(36.))
        .child(div().w(px(132.)).flex_none().text_sm().child(label.into()))
        .child(control)
}

fn preference_segment(id: String, selected: bool, cx: &App) -> Button {
    Button::new(ElementId::Name(id.into()))
        .flex_1()
        .px_2()
        .selected(selected)
        .when(selected, |button| {
            button
                .bg(visual::selected(cx))
                .text_color(cx.theme().foreground)
        })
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
    finder: &search::Finder,
    font_select: Entity<SelectState<Vec<String>>>,
    chinese_font_select: Entity<SelectState<Vec<String>>>,
    font_size: Entity<InputState>,
    line_height: Entity<InputState>,
    current_font: Rc<RefCell<(String, u32, u32)>>,
    font_lists: (&[String], &[String]),
    palette: Palette,
    reset_button: Button,
    cx: &mut App,
) -> AnyElement {
    let current = current_font.borrow();
    let family = font_select
        .read(cx)
        .selected_index(cx)
        .and_then(|index| font_lists.0.get(index.row))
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
    let chinese_family = chinese_font_select
        .read(cx)
        .selected_index(cx)
        .and_then(|index| font_lists.1.get(index.row));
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
                    h_flex()
                        .items_center()
                        .justify_between()
                        .child(
                            div()
                                .text_lg()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(t!("Font")),
                        )
                        .child(reset_button),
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
                        .child(t!("Primary font (monospace)"))
                        .map(|row| finder.mark(row, "Primary font", cx)),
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
                        .child(t!("Chinese font"))
                        .map(|row| finder.mark(row, "Chinese font", cx)),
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
                .w(px(300.))
                .max_w_full()
                .items_start()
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
                                .child(t!("Font size"))
                                .map(|row| finder.mark(row, "Font size", cx)),
                        )
                        .child(crate::dialog_input::preference_input(
                            &font_size,
                            cx,
                            Input::new(&font_size).id("terminal-font-size").w_full(),
                        ))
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
                                .child(t!("Line height"))
                                .map(|row| finder.mark(row, "Line height", cx)),
                        )
                        .child(crate::dialog_input::preference_input(
                            &line_height,
                            cx,
                            Input::new(&line_height).id("terminal-line-height").w_full(),
                        ))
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
                        .aria_label(family.clone())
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
                        .small()
                        .tool_action(IconName::RotateCcw, selected == TerminalScheme::default())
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
                crate::dialog_input::field_input(&search, cx, Input::new(&search)
                    .id("terminal-scheme-search")
                    .small()
                    .cleanable(true)
                    .prefix(Icon::new(IconName::Search).small())),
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
