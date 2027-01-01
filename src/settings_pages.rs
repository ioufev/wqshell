use crate::visual::ToolbarButton as _;
use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, Disableable, Icon, Selectable as _, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    checkbox::Checkbox,
    h_flex,
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    kbd::Kbd,
    menu::{DropdownMenu as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
    tooltip::Tooltip,
    v_flex,
};
use gpui_kit::prelude::{FluentBuilder as _, Styled as _};
use gpui_kit::*;

use crate::dialog_input::focus_name_on_open;
use crate::file_icons::FileIconTheme;
use crate::i18n::t;
use crate::settings::{
    BackgroundFit, CursorStyle, HighlightPreset, HighlightRule, Settings, TerminalVisuals,
    parse_hex_color,
};
use crate::shortcuts;
use crate::terminal::{background, highlight::HighlightSet};
use crate::visual;

fn to_hsla(color: alacritty_terminal::vte::ansi::Rgb) -> gpui_kit::Hsla {
    gpui_kit::rgb(((color.r as u32) << 16) | ((color.g as u32) << 8) | color.b as u32).into()
}

type Change = Rc<dyn Fn(Settings, &mut Window, &mut App)>;

pub struct BackgroundEditor {
    settings: Rc<RefCell<Settings>>,
    change: Change,
    image: Option<std::sync::Arc<RenderImage>>,
    opacity: Entity<SliderState>,
    background_brightness: Entity<SliderState>,
    brightness: Entity<SliderState>,
    choosing: bool,
    _subscriptions: [Subscription; 3],
}

impl BackgroundEditor {
    pub(crate) fn set_background_brightness(&self, value: u8, window: &mut Window, cx: &mut App) {
        self.background_brightness.update(cx, |slider, cx| {
            slider.set_value(f32::from(value), window, cx)
        });
    }

    pub(crate) fn set_opacity(&self, value: u8, window: &mut Window, cx: &mut App) {
        self.opacity.update(cx, |slider, cx| {
            slider.set_value(f32::from(value), window, cx)
        });
    }

    pub fn new(
        settings: Rc<RefCell<Settings>>,
        change: Change,
        window: &Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let visuals = settings.borrow().terminal_visuals.clone();
        cx.new(|cx: &mut Context<Self>| {
            let opacity = cx.new(|_| SliderState::new().default_value(f32::from(visuals.opacity)));
            let brightness = cx.new(|_| {
                SliderState::new()
                    .min(50.)
                    .max(150.)
                    .default_value(f32::from(visuals.brightness))
            });
            let background_brightness = cx.new(|_| {
                SliderState::new()
                    .min(60.)
                    .max(120.)
                    .default_value(f32::from(visuals.background_brightness))
            });
            let subscriptions = [
                cx.subscribe_in(
                    &background_brightness,
                    window,
                    |this, _, event, window, cx| {
                        if let SliderEvent::Change(SliderValue::Single(value)) = event {
                            let mut next = this.settings.borrow().clone();
                            next.terminal_visuals.background_brightness = *value as u8;
                            (this.change)(next, window, cx);
                        }
                    },
                ),
                cx.subscribe_in(&opacity, window, |this, _, event, window, cx| {
                    if let SliderEvent::Change(SliderValue::Single(value)) = event {
                        let mut next = this.settings.borrow().clone();
                        next.terminal_visuals.opacity = *value as u8;
                        (this.change)(next, window, cx);
                    }
                }),
                cx.subscribe_in(&brightness, window, |this, _, event, window, cx| {
                    if let SliderEvent::Change(SliderValue::Single(value)) = event {
                        let mut next = this.settings.borrow().clone();
                        next.terminal_visuals.brightness = *value as u8;
                        (this.change)(next, window, cx);
                    }
                }),
            ];
            cx.on_release_in(window, |this, window, cx| {
                if let Some(image) = this.image.take() {
                    cx.drop_image(image, Some(window));
                }
            })
            .detach();
            Self {
                settings,
                change,
                image: visuals
                    .image
                    .as_deref()
                    .and_then(|name| background::load(name).ok()),
                opacity,
                background_brightness,
                brightness,
                choosing: false,
                _subscriptions: subscriptions,
            }
        })
    }

    fn choose_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.choosing {
            return;
        }
        self.choosing = true;
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("Choose a terminal background image").into()),
        });
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match prompt.await {
                Ok(Ok(Some(paths))) => {
                    if let Some(path) = paths.into_iter().next() {
                        executor
                            .spawn(async move {
                                background::import(&path, &background::directory()?).map(Some)
                            })
                            .await
                    } else {
                        Ok(None)
                    }
                }
                Ok(Ok(None)) | Err(_) => Ok(None),
                Ok(Err(error)) => Err(error),
            };
            let imported_name = result
                .as_ref()
                .ok()
                .and_then(|value| value.as_ref())
                .map(|(name, _)| name.clone());
            if this
                .update_in(cx, |this, window, cx| {
                    this.choosing = false;
                    match result {
                        Ok(Some((name, image))) => {
                            let mut next = this.settings.borrow().clone();
                            next.terminal_visuals.image = Some(name);
                            if let Some(old) = this.image.replace(image) {
                                cx.drop_image(old, Some(window));
                            }
                            (this.change)(next, window, cx);
                        }
                        Ok(None) => {}
                        Err(error) => window.push_notification(
                            t!("Could not import background image: {error}", error = error),
                            cx,
                        ),
                    }
                    cx.notify();
                })
                .is_err()
                && let Some(name) = imported_name
            {
                background::remove(&name);
            }
        })
        .detach();
        cx.notify();
    }
}

impl Render for BackgroundEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings.borrow().clone();
        let visuals = &settings.terminal_visuals;
        let has_image = self.image.is_some();
        let palette = settings.terminal_scheme.palette();
        let brightness = visuals.brightness;
        let text_outline = background::outline_strength(&palette);
        let preview_font = settings.terminal_font.clone();
        let preview_size = px(settings.terminal_font_size as f32);
        let preview_row = preview_size * settings.terminal_line_height();
        v_flex()
            .id("terminal-background-page")
            .test_support()
            .gap_4()
            .child(page_title(
                t!("Background image"),
                t!("Customize the background and text brightness for all terminals."),
            ))
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        Button::new("choose-terminal-background")
                            .outline()
                            .small()
                            .label(t!("Choose image…"))
                            .disabled(self.choosing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.choose_image(window, cx)),
                            ),
                    )
                    .child(
                        Button::new("remove-terminal-background")
                            .destructive_tool(cx)
                            .small()
                            .label(t!("Remove image"))
                            .disabled(visuals.image.is_none() || self.choosing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let mut next = this.settings.borrow().clone();
                                next.terminal_visuals.image = None;
                                if let Some(image) = this.image.take() {
                                    cx.drop_image(image, Some(window));
                                }
                                (this.change)(next, window, cx);
                            })),
                    ),
            )
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("wqshell keeps a local copy of the chosen image.")),
            )
            .child(
                v_flex().gap_2().child(label(t!("Image fit"))).child(
                    h_flex().gap_2().children(
                        [
                            (BackgroundFit::Cover, "background-cover", t!("Fill")),
                            (BackgroundFit::Contain, "background-contain", t!("Fit")),
                            (BackgroundFit::Tile, "background-tile", t!("Tile")),
                        ]
                        .into_iter()
                        .map(|(fit, id, name)| {
                            let selected = visuals.fit == fit;
                            Button::new(id)
                                .small()
                                .outline()
                                .label(name)
                                .disabled(!has_image)
                                .toggled(selected)
                                .when(selected, |button| button.bg(visual::selected(cx)))
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let mut next = this.settings.borrow().clone();
                                    next.terminal_visuals.fit = fit;
                                    (this.change)(next, window, cx);
                                }))
                        }),
                    ),
                ),
            )
            .child(if has_image {
                visual_slider(
                    "terminal-opacity-slider",
                    t!("Image opacity"),
                    visuals.opacity,
                    &self.opacity,
                    false,
                )
            } else {
                visual_slider(
                    "terminal-background-brightness-slider",
                    t!("Background brightness"),
                    visuals.background_brightness,
                    &self.background_brightness,
                    false,
                )
            })
            .child(visual_slider(
                "terminal-brightness-slider",
                t!("Text brightness"),
                visuals.brightness,
                &self.brightness,
                false,
            ))
            .child(
                v_flex().gap_2().child(label(t!("Live preview"))).child(
                    v_flex()
                        .id("terminal-background-preview")
                        .test_support()
                        .relative()
                        .overflow_hidden()
                        .rounded_md()
                        .bg(palette
                            .adjusted_fill(visuals.background_brightness, self.image.is_some()))
                        .when_some(
                            self.image.clone().filter(|_| visuals.opacity > 0),
                            |preview, image| preview.child(background::layer(image, visuals)),
                        )
                        .child(
                            div().p_3().child(
                                canvas(
                                    move |_, window, _| {
                                        let samples: [&[_]; 2] = [
                                            &[("tester@web:~$ ls --color", palette.foreground)],
                                            &[
                                                ("logs   ", palette.ansi[4]),
                                                ("deploy.sh   ", palette.ansi[2]),
                                                ("backup.tar.gz", palette.ansi[1]),
                                            ],
                                        ];
                                        let font = font(preview_font);
                                        samples.map(|parts| {
                                            let text = parts
                                                .iter()
                                                .map(|&(text, _)| text)
                                                .collect::<String>();
                                            let runs = parts
                                                .iter()
                                                .map(|&(text, color)| TextRun {
                                                    len: text.len(),
                                                    font: font.clone(),
                                                    color: background::adjust_text(
                                                        to_hsla(color),
                                                        brightness,
                                                    ),
                                                    background_color: None,
                                                    underline: None,
                                                    strikethrough: None,
                                                })
                                                .collect::<Vec<_>>();
                                            background::TerminalTextLine::shape(
                                                window,
                                                text.into(),
                                                preview_size,
                                                &runs,
                                                None,
                                                text_outline,
                                            )
                                        })
                                    },
                                    move |bounds, lines, window, cx| {
                                        for (row, line) in lines.iter().enumerate() {
                                            line.paint(
                                                point(
                                                    bounds.left(),
                                                    bounds.top() + preview_row * row as f32,
                                                ),
                                                preview_row,
                                                window,
                                                cx,
                                            );
                                        }
                                    },
                                )
                                .w_full()
                                .h(preview_row * 2.),
                            ),
                        ),
                ),
            )
            .child(
                h_flex().justify_end().child(
                    Button::new("reset-terminal-background")
                        .ghost()
                        .small()
                        .label(t!("Reset to default"))
                        .disabled(*visuals == TerminalVisuals::default() || self.choosing)
                        .on_click(cx.listener(|this, _, window, cx| {
                            let mut next = this.settings.borrow().clone();
                            next.terminal_visuals = TerminalVisuals::default();
                            this.set_background_brightness(
                                next.terminal_visuals.background_brightness,
                                window,
                                cx,
                            );
                            this.opacity.update(cx, |state, cx| {
                                state.set_value(
                                    f32::from(next.terminal_visuals.opacity),
                                    window,
                                    cx,
                                )
                            });
                            this.brightness.update(cx, |state, cx| {
                                state.set_value(
                                    f32::from(next.terminal_visuals.brightness),
                                    window,
                                    cx,
                                )
                            });
                            if let Some(image) = this.image.take() {
                                cx.drop_image(image, Some(window));
                            }
                            (this.change)(next, window, cx);
                        })),
                ),
            )
    }
}

fn visual_slider(
    id: &'static str,
    title: impl Into<String>,
    value: u8,
    state: &Entity<SliderState>,
    disabled: bool,
) -> AnyElement {
    v_flex()
        .gap_2()
        .child(
            h_flex()
                .justify_between()
                .child(label(title))
                .child(div().text_sm().child(format!("{value}%"))),
        )
        .child(
            div()
                .id(id)
                .test_support()
                .w_full()
                .child(Slider::new(state).horizontal().disabled(disabled).w_full()),
        )
        .into_any_element()
}

pub fn transfer_page(
    mark: impl Fn(Div, &'static str) -> AnyElement,
    settings: Rc<RefCell<Settings>>,
    change: Change,
    cx: &App,
) -> AnyElement {
    let defaults = Settings::default().effective_download_directory();
    let (path, ask, icon_theme) = {
        let current = settings.borrow();
        (
            current.effective_download_directory(),
            current.ask_download_destination,
            current.file_icon_theme,
        )
    };
    let path_display = path.display().to_string();
    let full_path = path_display.clone();
    let is_default = path == defaults;
    let set_directory = {
        let change = change.clone();
        let settings = settings.clone();
        move |path: PathBuf, window: &mut Window, cx: &mut App| {
            let mut next = settings.borrow().clone();
            next.download_directory = path;
            change(next, window, cx);
        }
    };

    use crate::settings::TransferMode;
    let mode = settings.borrow().transfer_mode;
    let upload_settings = settings.clone();
    let change_upload = change.clone();
    let modes = [
        (TransferMode::Auto, t!("Smart transfer (recommended)")),
        (TransferMode::Direct, t!("Direct transfer (SFTP)")),
        (TransferMode::Tar, t!("Bundle without compression (tar)")),
        (TransferMode::Gzip, t!("Compressed transfer (tar.gz)")),
    ];
    let icon_settings = settings.clone();
    let change_icons = change.clone();
    v_flex()
        .id("settings-transfers-page")
        .test_support()
        .gap_3()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(t!("Transfers")),
        )
        .child(h_flex().gap_3().child(div().w(px(148.)).flex_none().text_sm()
            .child(t!("Folder transfers")).map(|row|mark(row,"Transfers")))
            .child(Button::new("upload-mode").small().outline().icon(IconName::ChevronDown)
                .label(modes.iter().find(|(m, _)| *m == mode).unwrap().1.clone())
                .dropdown_menu(move |menu, _, _| {
                    modes.iter().fold(menu, |menu, (kind, label)| {
                        let state = upload_settings.clone();
                        let apply = change_upload.clone();
                        let kind = *kind;
                        menu.item(PopupMenuItem::new(label.clone()).checked(kind == mode)
                            .on_click(move |_, window, cx| {
                                let mut next = state.borrow().clone();
                                next.transfer_mode = kind;
                                apply(next, window, cx);
                            }))
                    })
                })))
        .child(div().text_xs().text_color(cx.theme().muted_foreground)
            .child(t!("Uploads and downloads share this setting. Smart mode considers count, size and type. Single files always use SFTP.")))
        .child(
            h_flex()
                .min_h(px(36.))
                .items_center()
                .gap_3()
                .child(
                    div()
                        .id("download-directory-label")
                        .test_support()
                        .w(px(148.))
                        .flex_none()
                        .text_sm()
                        .child(mark(div().child(t!("Download directory")),"Download directory")),
                )
                .child(
                    div()
                        .id("download-directory-path")
                        .min_w_0()
                        .text_sm()
                        .overflow_hidden()
                        .whitespace_nowrap()
                        .text_ellipsis_middle()
                        .text_color(cx.theme().muted_foreground)
                        .tooltip(move |_, cx| cx.new(|_| Tooltip::new(full_path.clone())).into())
                        .child(path_display)
                        .test_support(),
                )
                .child(
                    Button::new("download-directory-choose")
                        .ghost()
                        .small()
                        .flex_none()
                        .label(t!("Choose folder"))
                        .on_click({
                            let choose = set_directory.clone();
                            move |_, window, cx| {
                                choose_download_directory(choose.clone(), window, cx)
                            }
                        }),
                )
                .when(!is_default, |row| {
                    row.child(
                        Button::new("download-directory-default")
                            .tool()
                            .small()
                            .flex_none()
                            .icon(IconName::RotateCcw)
                            .tooltip(t!("Restore default directory"))
                            .accessibility_label(t!("Restore default directory"))
                            .on_click(move |_, window, cx| {
                                set_directory(defaults.clone(), window, cx)
                            }),
                    )
                }),
        )
        .child(
            h_flex()
                .min_h(px(36.))
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(148.))
                        .flex_none()
                        .text_sm()
                        .child(t!("Ask where to save")),
                )
                .child(
                    Switch::new("ask-download-destination")
                        .checked(ask)
                        .accessibility_label(t!("Ask for a save location on every download"))
                        .on_click(move |enabled, window, cx| {
                            let mut next = settings.borrow().clone();
                            next.ask_download_destination = *enabled;
                            change(next, window, cx);
                        }),
                ),
        )
        .child(
            h_flex()
                .min_h(px(36.))
                .items_center()
                .gap_3()
                .child(
                    div()
                        .w(px(148.))
                        .flex_none()
                        .text_sm()
                        .child(t!("File icon theme")),
                )
                .child(
                    Button::new("file-icon-theme")
                        .small()
                        .outline()
                        .icon(IconName::ChevronDown)
                        .label(icon_theme.label())
                        .accessibility_label(t!("File icon theme"))
                        .dropdown_menu(move |menu, _, _| {
                            FileIconTheme::ALL.into_iter().fold(menu, |menu, theme| {
                                let settings = icon_settings.clone();
                                let apply = change_icons.clone();
                                menu.item(
                                    PopupMenuItem::new(theme.label())
                                        .checked(theme == icon_theme)
                                        .on_click(move |_, window, cx| {
                                            let mut next = settings.borrow().clone();
                                            next.file_icon_theme = theme;
                                            apply(next, window, cx);
                                        }),
                                )
                            })
                        }),
                ),
        )
        .into_any_element()
}

pub(crate) fn choose_download_directory(
    apply: impl Fn(PathBuf, &mut Window, &mut App) + 'static,
    window: &mut Window,
    cx: &mut App,
) {
    let prompt = cx.prompt_for_paths(PathPromptOptions {
        files: false,
        directories: true,
        multiple: false,
        prompt: Some(t!("Choose a download directory").into()),
    });
    window
        .spawn(cx, async move |cx| {
            if let Ok(result) = prompt.await {
                let _ = cx.update(|window, cx| match result {
                    Ok(Some(paths)) => {
                        if let Some(path) = paths.into_iter().next() {
                            apply(path, window, cx);
                        }
                    }
                    Ok(None) => {}
                    Err(error) => window.push_notification(error.to_string(), cx),
                });
            }
        })
        .detach();
}

pub fn interaction_page(settings: Settings, change: Change, cx: &mut App) -> AnyElement {
    v_flex()
        .id("settings-interaction-page")
        .test_support()
        .gap_5()
        .child(page_title(
            t!("Cursor"),
            t!("Customize the terminal cursor."),
        ))
        .child(
            v_flex()
                .gap_2()
                .child(label(t!("Cursor style")))
                .child(
                    h_flex()
                        .gap_2()
                        .children(CursorStyle::ALL.into_iter().map(|style| {
                            let selected = settings.cursor_style == style;
                            let change = change.clone();
                            let settings = settings.clone();
                            let label = style.label();
                            Button::new(ElementId::Name(format!("cursor-{style:?}").into()))
                                .small()
                                .outline()
                                .when(selected, |button| button.bg(visual::selected(cx)))
                                .toggled(selected)
                                .accessibility_label(label.clone())
                                .child(
                                    h_flex()
                                        .gap_2()
                                        .child(cursor_sample(style, &settings))
                                        .child(label),
                                )
                                .on_click(move |_, window, cx| {
                                    let mut next = settings.clone();
                                    next.cursor_style = style;
                                    change(next, window, cx);
                                })
                        })),
                ),
        )
        .child(
            h_flex().child(
                Switch::new("cursor-blinking-switch")
                    .label(t!("Blink the cursor").into_owned())
                    .checked(settings.cursor_blinking)
                    .on_click(move |enabled, window, cx| {
                        let mut next = settings.clone();
                        next.cursor_blinking = *enabled;
                        change(next, window, cx);
                    }),
            ),
        )
        .into_any_element()
}

struct RuleInputs {
    pattern_valid: bool,
    color_valid: bool,
    pattern: Entity<InputState>,
    note: Entity<InputState>,
    color: Entity<InputState>,
}

fn cursor_sample(style: CursorStyle, settings: &Settings) -> Div {
    let palette = settings.terminal_scheme.palette();
    let (width, height, top) = match style {
        CursorStyle::Block => (7., 12., 2.),
        CursorStyle::Underline => (7., 2., 12.),
        CursorStyle::Beam => (2., 12., 2.),
    };
    div()
        .relative()
        .w(px(15.))
        .h(px(16.))
        .rounded_sm()
        .bg(to_hsla(palette.background))
        .child(
            div()
                .id(ElementId::Name(
                    format!("cursor-sample-{}", style.as_str()).into(),
                ))
                .test_support()
                .absolute()
                .left(px(4.))
                .top(px(top))
                .w(px(width))
                .h(px(height))
                .bg(to_hsla(palette.cursor)),
        )
}

pub struct HighlightRulesEditor {
    settings: Rc<RefCell<Settings>>,
    change: Change,
    rules: Vec<RuleInputs>,
    builtins_expanded: bool,
    sample: Entity<TextareaState>,
    show_sample: bool,
    test_rule: Option<usize>,
    scroll: ScrollHandle,
    rule_anchor: ScrollAnchor,
    anchor_index: Option<usize>,
    _sample_subscription: Subscription,
    subscriptions: Vec<Subscription>,
    revision: Rc<Cell<usize>>,
    error: Option<String>,
    window: AnyWindowHandle,
}

impl HighlightRulesEditor {
    pub fn new(
        settings: Rc<RefCell<Settings>>,
        change: Change,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let sample = cx.new(|cx| {
            TextareaState::new(window, cx)
                .auto_grow(2, 4)
                .placeholder(t!("Paste a few lines of terminal output"))
        });
        let scroll = ScrollHandle::new();
        let editor = cx.new(|cx| Self {
            _sample_subscription: cx.subscribe(&sample, |_, _, event, cx| {
                if matches!(event, InputEvent::Change) {
                    cx.notify();
                }
            }),
            sample,
            show_sample: false,
            test_rule: None,
            rule_anchor: ScrollAnchor::for_handle(scroll.clone()),
            scroll,
            anchor_index: None,
            settings,
            change,
            rules: Vec::new(),
            builtins_expanded: false,
            subscriptions: Vec::new(),
            revision: Rc::new(Cell::new(0)),
            error: None,
            window: window.window_handle(),
        });
        editor.update(cx, |this, cx| this.sync_inputs(window, cx));
        editor
    }

    fn sync_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.revision.set(self.revision.get() + 1);
        self.test_rule = None;
        self.anchor_index = None;
        self.subscriptions.clear();
        self.rules = self
            .settings
            .borrow()
            .highlights
            .rules
            .iter()
            .map(|rule| RuleInputs {
                pattern_valid: rule.valid_pattern(),
                color_valid: rule.valid_color(),
                pattern: cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(rule.pattern.clone())
                        .placeholder(t!("Regular expression"))
                }),
                note: cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(rule.note.clone())
                        .placeholder(t!("Note (optional)"))
                }),
                color: cx.new(|cx| {
                    InputState::new(window, cx)
                        .default_value(rule.color.clone())
                        .placeholder("#e14646")
                }),
            })
            .collect();
        for (index, inputs) in self.rules.iter().enumerate() {
            for source in [&inputs.pattern, &inputs.note, &inputs.color] {
                let entity = cx.entity().downgrade();
                let revision = self.revision.clone();
                let expected_revision = revision.get();
                let subscription = cx.subscribe(source, move |_, _, event, cx| {
                    if !matches!(event, InputEvent::Change) {
                        return;
                    }
                    let entity = entity.clone();
                    let revision = revision.clone();
                    cx.defer(move |cx| {
                        if revision.get() != expected_revision {
                            return;
                        }
                        let _ = entity.update(cx, |this, cx| this.input_changed(index, cx));
                    });
                });
                self.subscriptions.push(subscription);
            }
        }
    }

    fn input_changed(&mut self, index: usize, cx: &mut Context<Self>) {
        let mut next = self.settings.borrow().clone();
        let Some(rule) = next.highlights.rules.get_mut(index) else {
            return;
        };
        let inputs = &mut self.rules[index];
        rule.pattern = inputs.pattern.read(cx).value().to_string();
        rule.note = inputs.note.read(cx).value().to_string();
        rule.color = inputs.color.read(cx).value().to_string();
        inputs.pattern_valid = rule.valid_pattern();
        inputs.color_valid = rule.valid_color();
        self.error = if rule.pattern.len() > 500 {
            Some(t!("Regular expressions are limited to 500 characters.").into_owned())
        } else if !inputs.pattern_valid {
            Some(t!("Invalid regular expression.").into_owned())
        } else if !inputs.color_valid {
            Some(t!("Use a six-digit hex color, for example #e14646.").into_owned())
        } else {
            None
        };
        if self.error.is_none() {
            *self.settings.borrow_mut() = next.clone();
            let window = self.window;
            let change = self.change.clone();
            let _ = cx.update_window(window, |_, window, cx| change(next, window, cx));
        }
        cx.notify();
    }

    fn add_rule(&mut self, mut rule: HighlightRule, window: &mut Window, cx: &mut Context<Self>) {
        rule.notify = false;
        let mut next = self.settings.borrow().clone();
        let index = next.highlights.rules.len();
        next.highlights.rules.push(rule);
        self.commit(next, window, cx);
        self.sync_inputs(window, cx);
        self.builtins_expanded = false;
        self.anchor_index = Some(index);
        let anchor = self.rule_anchor.clone();
        window.on_next_frame(move |window, cx| anchor.scroll_to(window, cx));
        focus_name_on_open(&self.rules[index].pattern, None, window, cx);
        cx.notify();
    }

    fn commit(&self, next: Settings, window: &mut Window, cx: &mut App) {
        *self.settings.borrow_mut() = next.clone();
        (self.change)(next, window, cx);
        cx.refresh_windows();
    }
}

impl Render for HighlightRulesEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings.borrow().clone();
        let enabled = settings.highlights.enabled;
        let rules = settings.highlights.rules.clone();
        let change = self.change.clone();
        let count = rules.len();
        let has_custom_rules = rules
            .iter()
            .any(|rule| rule.enabled && rule.valid_pattern() && rule.valid_color());
        let sample = self.sample.read(cx).value();
        let samples = preview_lines(if self.show_sample { &sample } else { "" });
        let content = v_flex()
            .flex_none()
            .id("highlight-rules-editor")
            .test_support()
            .w_full()
            .gap_4()
            .child(page_title(t!("Keyword highlighting"), t!("Highlight matching terminal output and optionally show a notification.")))
            .child(setting_row(
                "highlight-enabled",
                t!("Enable keyword highlighting"),
                String::new(),
                enabled,
                {
                    let settings = settings.clone();
                    let change = change.clone();
                    move |value, window, cx| {
                        let mut next = settings.clone();
                        next.highlights.enabled = value;
                        if value && !has_custom_rules {
                            next.highlights.builtins_enabled = true;
                        }
                        change(next, window, cx);
                    }
                },
                cx,
            ))
            .child(self.render_builtins(&settings, cx))
            .when(enabled && !settings.highlights.builtins_enabled
                && !has_custom_rules,
                |content| {
                    content.child(h_flex().gap_2().items_center().flex_wrap()
                        .child(div().text_sm().text_color(cx.theme().muted_foreground)
                            .child(t!("Highlighting is on, but no rules are active.")))
                        .child(Button::new("highlight-enable-builtins")
                            .small()
                            .outline()
                            .label(t!("Enable built-in highlighting rules"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                let mut next = this.settings.borrow().clone();
                                next.highlights.builtins_enabled = true;
                                this.commit(next, window, cx);
                            }))))
                },
            )
            .child(self.render_preview(&settings, &samples, cx))
            .child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(t!("Custom rules run from top to bottom and take priority over built-in rules. Full-screen apps such as vim, less, and tmux are excluded.")),
            )
            .child(
                v_flex()
                    .rounded_lg()
                    .border_1()
                    .border_color(visual::divider(cx))
                    .child(
                        h_flex()
                            .justify_between()
                            .px_3()
                            .py_2()
                            .child(label(t!("Custom rules ({count})", count = count)))
                            .child(
                                Button::new("highlight-add")
                                    .small()
                                    .icon(IconName::Plus)
                                    .label(t!("New blank rule"))
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.add_rule(HighlightRule::new(""), window, cx);
                                    })),
                            ),
                    )
                    .when(count == 0, |table| {
                        table.child(
                            Button::new("highlight-browse-presets")
                                .small()
                                .tool_action(IconName::Copy, false)
                                .label(t!("Copy from a preset"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.builtins_expanded = true;
                                    this.scroll.set_offset(point(px(0.), px(0.)));
                                    cx.notify();
                                })),
                        )
                    })
                    .when(count > 0, |table| {
                        let heading = |text| div().truncate().child(text).into_any_element();
                        table.child(
                            highlight_rule_columns([
                                heading(t!("Enabled")),
                                heading(t!("Regular expression")),
                                heading(t!("Rule note")),
                                heading(t!("Color")),
                                heading(t!("Notify")),
                                Empty.into_any_element(),
                            ])
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .bg(cx.theme().muted.opacity(0.35)),
                        )
                        .children(rules.iter().enumerate().map(|(index, rule)| {
                            v_flex()
                                .child(self.render_rule(index, rule, index + 1 == count, cx))
                                .when(self.test_rule == Some(index), |row| {
                                    row.child(self.render_rule_test(index, rule, &settings, &samples, cx))
                                })
                        }))
                    }),
            )
            .when_some(self.error.clone(), |page, error| {
                page.child(div().text_xs().text_color(cx.theme().danger).child(error))
            });
        div()
            .id("highlight-settings-scroll")
            .test_support()
            .size_full()
            .min_h_0()
            .relative()
            .overflow_hidden()
            .child(
                v_flex()
                    .id("highlight-scroll-area")
                    .size_full()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .child(content),
            )
            .vertical_scrollbar(&self.scroll)
    }
}

impl HighlightRulesEditor {
    fn render_builtins(&self, settings: &Settings, cx: &mut Context<Self>) -> impl IntoElement {
        let language = crate::i18n::Language::parse(&rust_i18n::locale());
        let rules: Vec<_> = settings.highlights.preset.rules(language).collect();
        let preset = settings.highlights.preset;
        v_flex()
            .rounded_md()
            .border_1()
            .border_color(visual::divider(cx))
            .child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .child(
                        v_flex()
                            .flex_1()
                            .gap_1()
                            .child(label(t!("Built-in rules ({count})", count = rules.len())))
                            .child(
                                Button::new("highlight-preset")
                                    .small()
                                    .outline()
                                    .icon(IconName::ChevronDown)
                                    .label(preset.label())
                                    .dropdown_menu({
                                        let editor = cx.entity().downgrade();
                                        move |menu, _, _| {
                                            HighlightPreset::ALL.into_iter().fold(
                                                menu,
                                                |menu, choice| {
                                                    let editor = editor.clone();
                                                    menu.item(
                                                        PopupMenuItem::new(choice.label())
                                                            .checked(choice == preset)
                                                            .on_click(move |_, window, cx| {
                                                                let _ = editor.update(
                                                                    cx,
                                                                    |editor, cx| {
                                                                        let mut next = editor
                                                                            .settings
                                                                            .borrow()
                                                                            .clone();
                                                                        next.highlights.preset =
                                                                            choice;
                                                                        editor.commit(
                                                                            next, window, cx,
                                                                        );
                                                                    },
                                                                );
                                                            }),
                                                    )
                                                },
                                            )
                                        }
                                    }),
                            ),
                    )
                    .child(
                        Button::new("highlight-builtins-details")
                            .xsmall()
                            .ghost()
                            .icon(if self.builtins_expanded {
                                IconName::ChevronDown
                            } else {
                                IconName::ChevronRight
                            })
                            .label(if self.builtins_expanded {
                                t!("Hide rules")
                            } else {
                                t!("View rules")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.builtins_expanded = !this.builtins_expanded;
                                cx.notify();
                            })),
                    )
                    .child(
                        Switch::new("highlight-builtins-switch")
                            .checked(settings.highlights.builtins_enabled)
                            .accessibility_label(t!("Enable built-in highlighting rules"))
                            .on_click(cx.listener(|this, enabled: &bool, window, cx| {
                                let mut next = this.settings.borrow().clone();
                                next.highlights.builtins_enabled = *enabled;
                                this.commit(next, window, cx);
                            })),
                    ),
            )
            .when(self.builtins_expanded, |panel| {
                panel.child(
                    v_flex()
                        .id("highlight-builtins-list")
                        .test_support()
                        .border_t_1()
                        .border_color(visual::divider(cx))
                        .px_3()
                        .py_1()
                        .children(
                            rules
                                .into_iter()
                                .enumerate()
                                .map(|(index, (rule, example))| {
                                    h_flex()
                                        .items_center()
                                        .gap_2()
                                        .py_1()
                                        .child(div().size(px(10.)).rounded_full().flex_none().bg(
                                            rgb(parse_hex_color(&rule.color).unwrap_or_default()),
                                        ))
                                        .child(
                                            div()
                                                .w(px(128.))
                                                .flex_none()
                                                .truncate()
                                                .text_xs()
                                                .child(rule.note.clone()),
                                        )
                                        .child(
                                            div()
                                                .flex_1()
                                                .min_w_0()
                                                .truncate()
                                                .font_family(settings.terminal_font.clone())
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(example),
                                        )
                                        .child(
                                            Button::new(("highlight-copy-rule", index))
                                                .xsmall()
                                                .tool_action(IconName::Copy, false)
                                                .label(t!("Copy as custom rule"))
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        this.add_rule(rule.clone(), window, cx);
                                                    },
                                                )),
                                        )
                                }),
                        ),
                )
            })
    }

    fn render_rule(
        &self,
        index: usize,
        rule: &HighlightRule,
        last: bool,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let inputs = &self.rules[index];
        let pattern = inputs.pattern.clone();
        let note = inputs.note.clone();
        let color = inputs.color.clone();
        let enabled = rule.enabled;
        let actions = h_flex()
            .child(
                Button::new(("highlight-test-rule", index))
                    .tool()
                    .xsmall()
                    .icon(IconName::FlaskConical)
                    .tooltip(t!("Test this rule"))
                    .toggled(self.test_rule == Some(index))
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.test_rule = if this.test_rule == Some(index) {
                            None
                        } else {
                            Some(index)
                        };
                        cx.notify();
                    })),
            )
            .child(
                Button::new(ElementId::Name(format!("highlight-rule-up-{index}").into()))
                    .tool()
                    .xsmall()
                    .icon(IconName::ArrowUp)
                    .tooltip(t!("Move rule up"))
                    .disabled(index == 0)
                    .on_click(cx.listener(move |this, _, window, cx| {
                        let mut next = this.settings.borrow().clone();
                        next.highlights.rules.swap(index, index - 1);
                        this.commit(next, window, cx);
                        this.sync_inputs(window, cx);
                    })),
            )
            .child(
                Button::new(ElementId::Name(
                    format!("highlight-rule-down-{index}").into(),
                ))
                .tool()
                .xsmall()
                .icon(IconName::ArrowDown)
                .tooltip(t!("Move rule down"))
                .disabled(last)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let mut next = this.settings.borrow().clone();
                    if index + 1 < next.highlights.rules.len() {
                        next.highlights.rules.swap(index, index + 1);
                        this.commit(next, window, cx);
                        this.sync_inputs(window, cx);
                    }
                })),
            )
            .child(
                Button::new(ElementId::Name(
                    format!("highlight-rule-delete-{index}").into(),
                ))
                .destructive_icon(IconName::Delete, cx)
                .xsmall()
                .tooltip(t!("Delete rule"))
                .on_click(cx.listener(move |this, _, window, cx| {
                    let mut next = this.settings.borrow().clone();
                    next.highlights.rules.remove(index);
                    this.commit(next, window, cx);
                    this.sync_inputs(window, cx);
                })),
            );
        highlight_rule_columns([
            Checkbox::new(format!("highlight-rule-enabled-{index}"))
                .checked(enabled)
                .on_click(cx.listener(move |this, value, window, cx| {
                    let mut next = this.settings.borrow().clone();
                    next.highlights.rules[index].enabled = *value;
                    this.commit(next, window, cx);
                }))
                .into_any_element(),
            crate::dialog_input::validated_preference(
                &pattern,
                cx,
                Input::new(&pattern)
                    .id(ElementId::Name(format!("highlight-pattern-{index}").into()))
                    .small(),
                inputs.pattern_valid,
            )
            .into_any_element(),
            crate::dialog_input::preference_input(
                &note,
                cx,
                Input::new(&note)
                    .id(ElementId::Name(format!("highlight-note-{index}").into()))
                    .small(),
            )
            .into_any_element(),
            h_flex()
                .gap_1()
                .child(
                    div()
                        .size(px(12.))
                        .flex_none()
                        .rounded_sm()
                        .bg(parse_hex_color(&rule.color)
                            .map(|color| rgb(color).into())
                            .unwrap_or(cx.theme().muted)),
                )
                .child(
                    div()
                        .flex_1()
                        .min_w_0()
                        .child(crate::dialog_input::validated_preference(
                            &color,
                            cx,
                            Input::new(&color)
                                .id(ElementId::Name(format!("highlight-color-{index}").into()))
                                .small(),
                            inputs.color_valid,
                        )),
                )
                .into_any_element(),
            Checkbox::new(format!("highlight-notify-{index}"))
                .checked(rule.notify)
                .on_click(cx.listener(move |this, value, window, cx| {
                    let mut next = this.settings.borrow().clone();
                    next.highlights.rules[index].notify = *value;
                    this.commit(next, window, cx);
                }))
                .into_any_element(),
            actions.into_any_element(),
        ])
        .id(ElementId::Name(format!("highlight-rule-{index}").into()))
        .anchor_scroll((self.anchor_index == Some(index)).then(|| self.rule_anchor.clone()))
        .test_support()
        .border_t_1()
        .border_color(visual::divider(cx))
        .into_any_element()
    }
}

fn highlight_rule_columns(
    [enabled, pattern, note, color, notify, actions]: [AnyElement; 6],
) -> Div {
    h_flex()
        .w_full()
        .min_w_0()
        .gap_2()
        .px_3()
        .py_1()
        .child(div().w(px(49.)).flex_none().child(enabled))
        .child(div().flex_1().min_w_0().child(pattern))
        .child(
            div()
                .flex_basis(px(120.))
                .flex_shrink(1.)
                .min_w(px(54.))
                .child(note),
        )
        .child(div().w(px(88.)).flex_none().child(color))
        .child(div().w(px(39.)).flex_none().child(notify))
        .child(div().w(px(96.)).flex_none().child(actions))
}

fn preview_lines(sample: &str) -> Vec<String> {
    let sample = if sample.trim().is_empty() {
        "09:12:03 INFO  service READY at 192.0.2.10:8080\n09:12:41 WARN  request slow (12 MiB)\n09:13:07 ERROR connection refused\n09:13:08 INFO  link UP 00:1a:2b:3c:4d:5e"
    } else {
        sample
    };
    sample
        .lines()
        .take(12)
        .map(|line| line.chars().take(512).collect())
        .collect()
}

impl HighlightRulesEditor {
    fn render_preview(
        &self,
        settings: &Settings,
        samples: &[String],
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active = HighlightSet::from_settings(&settings.highlights, settings.language);
        let status = if !settings.highlights.enabled {
            Some(t!("Highlighting is off"))
        } else if active.is_empty() {
            Some(t!("No active rules"))
        } else {
            None
        };
        v_flex()
            .gap_2()
            .child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(label(t!("Live preview")))
                    .child(
                        Button::new("highlight-sample-toggle")
                            .ghost()
                            .xsmall()
                            .label(if self.show_sample {
                                t!("Use example output")
                            } else {
                                t!("Use my output")
                            })
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_sample = !this.show_sample;
                                cx.notify();
                            })),
                    ),
            )
            .when(self.show_sample, |preview| {
                preview.child(
                    div()
                        .id("highlight-sample")
                        .test_support()
                        .child(Textarea::new(&self.sample)),
                )
            })
            .when_some(status, |preview, status| {
                preview.child(
                    div()
                        .id("highlight-preview-status")
                        .test_support()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(status),
                )
            })
            .child(highlight_preview_output(
                "highlight-live-preview",
                settings,
                samples,
                &active,
            ))
            .into_any_element()
    }

    fn render_rule_test(
        &self,
        index: usize,
        rule: &HighlightRule,
        settings: &Settings,
        samples: &[String],
        cx: &App,
    ) -> impl IntoElement {
        let inputs = &self.rules[index];
        let draft = HighlightRule {
            enabled: true,
            notify: false,
            pattern: inputs.pattern.read(cx).value().to_string(),
            color: inputs.color.read(cx).value().to_string(),
            ..rule.clone()
        };
        let active = HighlightSet::new(&[draft]);
        let status = if active.is_empty() {
            Some(t!("Enter a valid expression and color to test this rule."))
        } else if !active.rows(samples).iter().flatten().any(Option::is_some) {
            Some(t!("This rule did not match the sample."))
        } else {
            None
        };
        v_flex()
            .p_3()
            .gap_2()
            .child(label(t!("Testing this rule only")))
            .when_some(status, |preview, status| {
                preview.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(status),
                )
            })
            .child(highlight_preview_output(
                "highlight-single-rule-preview",
                settings,
                samples,
                &active,
            ))
    }
}

fn highlight_preview_output(
    id: &'static str,
    settings: &Settings,
    samples: &[String],
    active: &HighlightSet,
) -> AnyElement {
    let palette = settings.terminal_scheme.palette();
    let colors = active.rows_for_palette(samples, &palette);
    v_flex()
        .id(id)
        .test_support()
        .p_3()
        .rounded_lg()
        .overflow_hidden()
        .bg(palette.background_fill())
        .font_family(settings.terminal_font.clone())
        .text_xs()
        .gap_1()
        .children(samples.iter().enumerate().map(|(row, text)| {
            let characters = text.chars().collect::<Vec<_>>();
            let mut runs = Vec::new();
            let mut start = 0;
            while start < characters.len() {
                let color = colors
                    .get(row)
                    .and_then(|columns| columns.get(start))
                    .copied()
                    .flatten();
                let mut end = start + 1;
                while end < characters.len()
                    && colors
                        .get(row)
                        .and_then(|columns| columns.get(end))
                        .copied()
                        .flatten()
                        == color
                {
                    end += 1;
                }
                runs.push(
                    div()
                        .text_color(
                            color
                                .map(to_hsla)
                                .unwrap_or_else(|| to_hsla(palette.foreground)),
                        )
                        .child(characters[start..end].iter().collect::<String>()),
                );
                start = end;
            }
            h_flex().children(runs)
        }))
        .into_any_element()
}

pub struct ShortcutsEditor {
    settings: Rc<RefCell<Settings>>,
    change: Change,
    search: Entity<InputState>,
    capture: Option<usize>,
    recorder: FocusHandle,
    previous: Option<FocusHandle>,
    intercept: Option<Subscription>,
    _blur: Subscription,
    subscription: Option<Subscription>,
}

impl ShortcutsEditor {
    pub fn new(
        settings: Rc<RefCell<Settings>>,
        change: Change,
        window: &mut Window,
        cx: &mut App,
    ) -> Entity<Self> {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search shortcuts…")));
        let entity = cx.new(|cx: &mut Context<Self>| {
            let recorder = cx.focus_handle();
            let blur = cx.on_blur(&recorder, window, |this, _, cx| this.stop(cx));
            Self {
                settings,
                change,
                search,
                capture: None,
                recorder,
                previous: None,
                intercept: None,
                _blur: blur,
                subscription: None,
            }
        });
        let search = entity.read(cx).search.clone();
        let subscription = cx.subscribe(&search, |_, event, cx| {
            if matches!(event, InputEvent::Change) {
                cx.refresh_windows();
            }
        });
        entity.update(cx, |this, _| this.subscription = Some(subscription));
        entity
    }

    fn start(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        self.previous = window.focused(cx);
        self.capture = Some(index);
        self.recorder.focus(window, cx);
        // Capture before key bindings so recording a shortcut cannot execute it.
        let editor = cx.weak_entity();
        let focus = self.recorder.clone();
        self.intercept = Some(cx.intercept_keystrokes(move |event, window, cx| {
            if focus.is_focused(window) {
                cx.stop_propagation();
                let _ = editor.update(cx, |this, cx| this.record(&event.keystroke, window, cx));
            }
        }));
        cx.notify();
    }

    fn stop(&mut self, cx: &mut Context<Self>) {
        if self.capture.take().is_some() {
            self.intercept = None;
            self.previous = None;
            cx.notify();
        }
    }

    fn record(&mut self, stroke: &Keystroke, window: &mut Window, cx: &mut Context<Self>) {
        let Some(index) = self.capture else { return };
        let key = stroke.key.as_str();
        if matches!(key, "shift" | "control" | "alt" | "platform" | "function") {
            return;
        }
        let modifiers = stroke.modifiers;
        if key != "escape" || modifiers.modified() {
            let function = key
                .strip_prefix('f')
                .and_then(|n| n.parse::<u8>().ok())
                .is_some_and(|n| (1..=12).contains(&n));
            let editing = modifiers.shift
                && matches!(
                    key,
                    "insert" | "delete" | "home" | "end" | "pageup" | "pagedown"
                );
            if !(modifiers.platform || modifiers.control || modifiers.alt || function || editing) {
                window.push_notification(t!("Use a modifier key or F1–F12."), cx);
                return;
            }
            let keys = stroke.unparse(cx.platform_info().os);
            let mut next = self.settings.borrow().clone();
            if let Err(error) = shortcuts::validate(
                cx.platform_info().os,
                index,
                &keys,
                &next.shortcut_overrides,
            ) {
                window.push_notification(error, cx);
                return;
            }
            let spec = &shortcuts::SHORTCUTS[index];
            if keys == spec.default_keys() {
                next.shortcut_overrides.remove(spec.id);
            } else {
                next.shortcut_overrides.insert(spec.id.into(), Some(keys));
            }
            next.disabled_shortcut_keys.remove(spec.id);
            self.commit(next, window, cx);
        }
        let previous = self.previous.take();
        self.stop(cx);
        if let Some(focus) = previous {
            focus.focus(window, cx);
        } else {
            window.blur(cx);
        }
    }

    fn toggle_shortcut(&mut self, index: usize, enabled: bool, window: &mut Window, cx: &mut App) {
        let spec = &shortcuts::SHORTCUTS[index];
        let mut next = self.settings.borrow().clone();
        if enabled {
            let saved = next.disabled_shortcut_keys.remove(spec.id);
            let keys = saved.as_deref().unwrap_or_else(|| spec.default_keys());
            if let Err(error) =
                shortcuts::validate(cx.platform_info().os, index, keys, &next.shortcut_overrides)
            {
                window.push_notification(error, cx);
                cx.refresh_windows();
                return;
            }
            if let Some(keys) = saved {
                next.shortcut_overrides.insert(spec.id.into(), Some(keys));
            } else {
                next.shortcut_overrides.remove(spec.id);
            }
        } else {
            if let Some(Some(keys)) = next.shortcut_overrides.insert(spec.id.into(), None) {
                next.disabled_shortcut_keys.insert(spec.id.into(), keys);
            }
        }
        self.commit(next, window, cx);
    }

    fn commit(&self, next: Settings, window: &mut Window, cx: &mut App) {
        shortcuts::apply(&next.shortcut_overrides, cx);
        *self.settings.borrow_mut() = next.clone();
        (self.change)(next, window, cx);
        cx.refresh_windows();
    }
}

impl Render for ShortcutsEditor {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let settings = self.settings.borrow().clone();
        let capture = self.capture;
        let query = self.search.read(cx).value().trim().to_lowercase();
        v_flex()
            .id("shortcuts-editor")
            .test_support()
            .size_full()
            .min_h_0()
            .gap_4()
            .child(page_title(
                t!("Keyboard shortcuts"),
                t!("Click a shortcut and press new keys to save. Esc cancels."),
            ))
            .child(crate::dialog_input::field_input(
                &self.search,
                cx,
                Input::new(&self.search)
                    .id("shortcut-search")
                    .prefix(Icon::new(IconName::Search).small()),
            ))
            .child(
                div()
                    .id("shortcut-list")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_hidden()
                    .child(
                        v_flex()
                            .size_full()
                            .gap_3()
                            .overflow_y_scrollbar()
                            .children(shortcut_groups(
                                &settings,
                                &query,
                                capture,
                                &self.recorder,
                                cx,
                            )),
                    ),
            )
    }
}

fn shortcut_groups(
    settings: &Settings,
    query: &str,
    capture: Option<usize>,
    recorder: &FocusHandle,
    cx: &mut Context<ShortcutsEditor>,
) -> Vec<AnyElement> {
    ["General", "Tabs", "Terminal", "Editor"]
        .into_iter()
        .filter_map(|group| {
            let rows = shortcuts::SHORTCUTS
                .iter()
                .enumerate()
                .filter(|(_, spec)| spec.group == group)
                .filter_map(|(index, spec)| {
                    let active = spec.keys(&settings.shortcut_overrides);
                    let keys = active
                        .as_deref()
                        .or_else(|| {
                            settings
                                .disabled_shortcut_keys
                                .get(spec.id)
                                .map(String::as_str)
                        })
                        .unwrap_or_else(|| spec.default_keys());
                    let stroke = Keystroke::parse_with_os(keys, cx.platform_info().os).ok();
                    let matches = query.is_empty()
                        || t!(spec.label).to_lowercase().contains(query)
                        || keys.to_lowercase().contains(query)
                        || stroke
                            .as_ref()
                            .is_some_and(|key| Kbd::format(key).to_lowercase().contains(query));
                    matches.then(|| {
                        shortcut_row(
                            settings,
                            capture == Some(index),
                            recorder,
                            index,
                            stroke,
                            active.is_some(),
                            cx,
                        )
                    })
                })
                .collect::<Vec<_>>();
            if rows.is_empty() {
                return None;
            }
            Some(
                v_flex()
                    .gap_2()
                    .child(
                        div()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(cx.theme().muted_foreground)
                            .child(t!(group).into_owned()),
                    )
                    .child(
                        v_flex()
                            .rounded_md()
                            .border_1()
                            .border_color(visual::divider(cx))
                            .bg(visual::surface(cx))
                            .overflow_hidden()
                            .children(rows),
                    )
                    .into_any_element(),
            )
        })
        .collect()
}

fn shortcut_keycaps(stroke: &Keystroke, cx: &App) -> Div {
    let modifiers = stroke.modifiers;
    let keys = [
        (modifiers.function, "fn"),
        (modifiers.control, "ctrl"),
        (modifiers.alt, "alt"),
        (modifiers.shift, "shift"),
        (modifiers.platform, "cmd"),
        (true, stroke.key.as_str()),
    ];
    let mut row = h_flex().items_center().gap_1();
    for (index, (_, key)) in keys.into_iter().filter(|(pressed, _)| *pressed).enumerate() {
        if index > 0 {
            row = row.child(
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child("+"),
            );
        }
        row = row.child(
            div().id(("shortcut-key", index)).test_support().child(
                Kbd::new(Keystroke {
                    key: key.into(),
                    ..Keystroke::default()
                })
                .outline(),
            ),
        );
    }
    row
}

fn shortcut_row(
    settings: &Settings,
    editing: bool,
    recorder: &FocusHandle,
    index: usize,
    stroke: Option<Keystroke>,
    enabled: bool,
    cx: &mut Context<ShortcutsEditor>,
) -> AnyElement {
    let spec = &shortcuts::SHORTCUTS[index];
    let label = t!(spec.label);
    let is_default = !settings.shortcut_overrides.contains_key(spec.id);

    let toggle_label = if enabled {
        t!("Disable shortcut")
    } else {
        t!("Enable shortcut")
    };
    let key_display = if editing {
        div()
            .on_mouse_down_out(cx.listener(|this, _, window, cx| {
                this.stop(cx);
                if this.recorder.is_focused(window) {
                    window.blur(cx);
                }
            }))
            .id(ElementId::Name(format!("shortcut-recorder-{index}").into()))
            .test_support()
            .track_focus(recorder)
            .h_8()
            .min_w(rems(8.))
            .px_2()
            .flex()
            .items_center()
            .rounded(cx.theme().radius)
            .border_1()
            .border_color(cx.theme().ring)
            .bg(cx.theme().background)
            .text_sm()
            .text_color(cx.theme().muted_foreground)
            .child(t!("Press keys…"))
            .into_any_element()
    } else {
        Button::new(ElementId::Name(format!("shortcut-edit-{index}").into()))
            .ghost()
            .small()
            .tooltip(t!("Edit"))
            .accessibility_label(label.clone())
            .child(if let Some(stroke) = stroke.filter(|_| enabled) {
                shortcut_keycaps(&stroke, cx).into_any_element()
            } else {
                div()
                    .text_color(cx.theme().muted_foreground)
                    .child("—")
                    .into_any_element()
            })
            .on_click(cx.listener(move |this, _, window, cx| this.start(index, window, cx)))
            .into_any_element()
    };

    h_flex()
        .id(ElementId::Name(format!("shortcut-row-{index}").into()))
        .test_support()
        .items_center()
        .px_3()
        .gap_2()
        .min_h(px(40.))
        .hover(|row| row.bg(visual::hover(cx)))
        .child(
            div()
                .flex_1()
                .min_w_0()
                .truncate()
                .text_sm()
                .child(label.clone()),
        )
        .child(key_display)
        .child(
            Button::new(ElementId::Name(format!("shortcut-enabled-{index}").into()))
                .small()
                .ghost()
                .icon(IconName::Ban)
                .selected(!enabled)
                .accessibility_label(toggle_label.clone())
                .tooltip(toggle_label)
                .on_click(cx.listener(move |this, _, window, cx| {
                    this.toggle_shortcut(index, !enabled, window, cx);
                })),
        )
        .child(
            Button::new(ElementId::Name(format!("shortcut-reset-{index}").into()))
                .xsmall()
                .tool()
                .icon(IconName::RotateCcw)
                .tooltip(t!("Reset"))
                .accessibility_label(t!("Reset"))
                .disabled(is_default)
                .on_click(cx.listener(move |this, _, window, cx| {
                    let mut next = this.settings.borrow().clone();
                    if let Err(error) = shortcuts::validate(
                        cx.platform_info().os,
                        index,
                        spec.default_keys(),
                        &next.shortcut_overrides,
                    ) {
                        window.push_notification(error, cx);
                        return;
                    }
                    next.shortcut_overrides.remove(spec.id);
                    next.disabled_shortcut_keys.remove(spec.id);
                    this.stop(cx);
                    this.commit(next, window, cx);
                })),
        )
        .into_any_element()
}

fn page_title(title: impl Into<String>, description: impl Into<String>) -> AnyElement {
    let title = title.into();
    let description = description.into();
    v_flex()
        .gap_1()
        .child(
            div()
                .text_lg()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title),
        )
        .child(div().text_sm().child(description))
        .into_any_element()
}

fn label(text: impl Into<String>) -> AnyElement {
    div()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .child(text.into())
        .into_any_element()
}

fn setting_row(
    id: &'static str,
    title: impl Into<String>,
    description: impl Into<String>,
    checked: bool,
    change: impl Fn(bool, &mut Window, &mut App) + 'static,
    cx: &mut App,
) -> AnyElement {
    let title = title.into();
    let description: String = description.into();
    h_flex()
        .id(id)
        .test_support()
        .items_center()
        .gap_4()
        .child(
            v_flex()
                .flex_1()
                .gap_1()
                .child(div().text_sm().font_weight(FontWeight::MEDIUM).child(title))
                .when(!description.is_empty(), |this| {
                    this.child(
                        div()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(description),
                    )
                }),
        )
        .child(
            Switch::new(ElementId::Name(format!("{id}-switch").into()))
                .checked(checked)
                .on_click(move |value, window, cx| change(*value, window, cx)),
        )
        .into_any_element()
}
