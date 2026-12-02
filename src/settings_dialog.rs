use std::cell::{Cell, RefCell};
use std::rc::Rc;

use alacritty_terminal::vte::ansi::Rgb;
use gpui_kit::assets::IconName;
use gpui_kit::component::scroll::ScrollableElement as _;
use gpui_kit::component::{
    ActiveTheme, Disableable, FocusableExt as _, Icon, IndexPath, Selectable as _, Sizable,
    WindowExt,
    button::{Button, ButtonGroup, ButtonVariants as _},
    dialog::{DialogClose, DialogFooter},
    h_flex,
    input::{Input, InputEvent, InputState},
    select::{Select, SelectEvent, SelectItem, SelectState},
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
type ImportCallback = dyn Fn(Settings, &mut Window, &mut App) -> anyhow::Result<()>;

#[derive(Clone)]
pub struct SettingsCallbacks {
    pub language: Rc<LanguageCallback>,
    pub appearance: Rc<AppearanceCallback>,
    pub scheme: Rc<SchemeCallback>,
    pub font: Rc<FontCallback>,
    pub extended: Rc<ExtendedCallback>,
    pub imported: Rc<ImportCallback>,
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
        appearance: change_appearance_inner,
        scheme: change_scheme_inner,
        font: change_font_inner,
        extended: change_extended,
        imported: _,
    } = callbacks.clone();
    let section = Rc::new(Cell::new(SettingsSection::General));
    let terminal_expanded = Rc::new(Cell::new(true));
    let language_index = Language::ALL
        .iter()
        .position(|language| *language == settings.language);
    let language_select = cx.new(|cx| {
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
        let language_select = language_select.clone();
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
        let change_appearance = change_appearance.clone();
        let change_scheme = change_scheme.clone();
        let callbacks = callbacks.clone();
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
                                                &language_select,
                                                selected_appearance.get(),
                                                selected_appearance.clone(),
                                                change_appearance.clone(),
                                                accent_controls(
                                                    extended_settings.clone(),
                                                    on_extended_change_for_content.clone(),
                                                    cx,
                                                ),
                                                backup_controls(
                                                    extended_settings.clone(),
                                                    callbacks.clone(),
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
                                            if matches!(
                                                section.get(),
                                                SettingsSection::TerminalColors
                                                    | SettingsSection::KeyboardShortcuts
                                                    | SettingsSection::KeywordHighlighting
                                            ) {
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

fn general_page(
    language_select: &Entity<SelectState<Vec<LanguageOption>>>,
    selected: Appearance,
    selected_state: Rc<Cell<Appearance>>,
    change_appearance: Rc<AppearanceCallback>,
    accent_controls: AnyElement,
    backup_controls: AnyElement,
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
        .child(preference_row(
            t!("Interface language"),
            div().w(px(228.)).h(px(28.)).flex_none().child(
                Select::new(language_select)
                    .id("settings-language-select")
                    .accessibility_label(t!("Interface language"))
                    .small()
                    .w_full()
                    .focus_ring(false),
            ),
        ))
        .child(preference_row(t!("Appearance"), appearance))
        .child(accent_controls)
        .child(backup_controls)
        .into_any_element()
}

fn backup_controls(
    settings: Rc<RefCell<Settings>>,
    callbacks: SettingsCallbacks,
    cx: &App,
) -> AnyElement {
    let source = settings.clone();
    div()
        .border_t_1()
        .border_color(visual::divider(cx))
        .pt_3()
        .child(preference_row(
            t!("Configuration"),
            h_flex()
                .gap_2()
                .child(
                    Button::new("export-settings")
                        .outline()
                        .small()
                        .label(t!("Export settings…"))
                        .on_click(move |_, window, cx| {
                            export_settings(source.borrow().clone(), window, cx)
                        }),
                )
                .child(
                    Button::new("import-settings")
                        .outline()
                        .small()
                        .label(t!("Import settings…"))
                        .on_click(move |_, window, cx| {
                            import_settings(Rc::downgrade(&settings), callbacks.clone(), window, cx)
                        }),
                ),
        ))
        .into_any_element()
}

fn export_settings(settings: Settings, window: &mut Window, cx: &mut App) {
    let directory = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_default();
    let prompt = cx.prompt_for_new_path(&directory, Some("rssh-settings.toml"));
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let result = async {
                let Some(path) = prompt.await?? else {
                    return Ok(false);
                };
                executor
                    .spawn(async move { crate::settings_backup::Backup::export(settings, &path) })
                    .await?;
                Ok::<_, anyhow::Error>(true)
            }
            .await;
            let _ = cx.update(|window, cx| match result {
                Ok(true) => window.push_notification(t!("Settings exported."), cx),
                Ok(false) => {}
                Err(error) => {
                    backup_error("Could not export settings: {error}", &error, window, cx)
                }
            });
        })
        .detach();
}

fn import_settings(
    settings: std::rc::Weak<RefCell<Settings>>,
    callbacks: SettingsCallbacks,
    window: &mut Window,
    cx: &mut App,
) {
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t!("Import settings…").into()),
    });
    let executor = cx.background_executor().clone();
    window
        .spawn(cx, async move |cx| {
            let result = async {
                let Some(path) = prompt.await??.and_then(|paths| paths.into_iter().next()) else {
                    return Ok(None);
                };
                executor
                    .spawn(async move { crate::settings_backup::Backup::read(&path) })
                    .await
                    .map(Some)
            }
            .await;
            let _ = cx.update(|window, cx| {
                let Some(settings) = settings.upgrade() else {
                    return;
                };
                match result {
                    Ok(Some(backup)) => {
                        confirm_import(Rc::new(backup), settings, callbacks, window, cx)
                    }
                    Ok(None) => {}
                    Err(error) => {
                        backup_error("Could not import settings: {error}", &error, window, cx)
                    }
                }
            });
        })
        .detach();
}

fn confirm_import(
    backup: Rc<crate::settings_backup::Backup>,
    settings: Rc<RefCell<Settings>>,
    callbacks: SettingsCallbacks,
    window: &mut Window,
    cx: &mut App,
) {
    window.open_dialog(cx, move |dialog, _, _| {
        let categories = backup.categories();
        let backup = backup.clone();
        let settings = settings.clone();
        let callbacks = callbacks.clone();
        dialog
            .title(t!("Import settings"))
            .width(px(480.))
            .content(move |content, _, _| {
                content
                    .child(div().text_sm().child(t!(
                        "Import replaces the settings included in these sections."
                    )))
                    .children(
                        categories
                            .iter()
                            .map(|category| div().text_sm().child(t!(*category).into_owned())),
                    )
                    .child(
                        div()
                            .text_xs()
                            .child(t!("Your download directory stays the same.")),
                    )
            })
            .footer(
                DialogFooter::new()
                    .child(
                        DialogClose::new().child(
                            Button::new("cancel-settings-import")
                                .outline()
                                .label(t!("Cancel")),
                        ),
                    )
                    .child(
                        Button::new("confirm-settings-import")
                            .primary()
                            .label(t!("Import"))
                            .on_click(move |_, window, cx| {
                                let current = settings.borrow().clone();
                                let result = backup.merge(current.clone()).and_then(|mut next| {
                                    next.normalize_terminal_font(cx);
                                    if let Err(error) =
                                        (callbacks.imported)(next.clone(), window, cx)
                                    {
                                        if next.terminal_visuals.image
                                            != current.terminal_visuals.image
                                            && let Some(name) = next.terminal_visuals.image
                                        {
                                            crate::terminal::background::remove(&name);
                                        }
                                        return Err(error);
                                    }
                                    Ok(next)
                                });
                                match result {
                                    Ok(next) => {
                                        window.close_dialog(cx);
                                        window.close_dialog(cx);
                                        open(window, cx, next, callbacks.clone());
                                        window.push_notification(t!("Settings imported."), cx);
                                    }
                                    Err(error) => backup_error(
                                        "Could not import settings: {error}",
                                        &error,
                                        window,
                                        cx,
                                    ),
                                }
                            }),
                    ),
            )
    });
}

fn backup_error(key: &str, error: &anyhow::Error, window: &mut Window, cx: &mut App) {
    let error = format!("{error:#}").chars().take(400).collect::<String>();
    window.push_notification(t!(key, error = error), cx);
}

fn preference_row(label: impl Into<SharedString>, control: impl IntoElement) -> impl IntoElement {
    h_flex()
        .items_center()
        .gap_3()
        .min_h(px(36.))
        .child(div().w(px(132.)).flex_none().text_sm().child(label.into()))
        .child(control)
}

fn accent_controls(
    settings: Rc<RefCell<Settings>>,
    apply: Rc<ExtendedCallback>,
    cx: &App,
) -> AnyElement {
    let selected = settings.borrow().accent_color;
    let colors = ButtonGroup::new("settings-accent-options")
        .small()
        .outline()
        .w(px(152.))
        .children(
            [
                (AccentColor::Blue, t!("Blue")),
                (AccentColor::Green, t!("Green")),
            ]
            .into_iter()
            .map(|(accent, label)| {
                let settings = settings.clone();
                let apply = apply.clone();
                preference_segment(
                    format!("accent-{}", accent.as_str()),
                    selected == accent,
                    cx,
                )
                .accessibility_label(label.clone())
                .child(
                    h_flex()
                        .items_center()
                        .gap_1p5()
                        .child(
                            div()
                                .size(px(9.))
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
        );
    preference_row(t!("Accent color"), colors).into_any_element()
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
