use super::*;
use crate::settings::{MAX_TERMINAL_FONT_SIZE, MIN_TERMINAL_FONT_SIZE};
use crate::sync::dialog::SyncForm;
use crate::visual::ToolbarButton as _;
use gpui_kit::component::{
    popover::Popover,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
};

const SUN: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><circle cx="12" cy="12" r="4"/><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.5 1.5m11 11L19 19M5 19l1.5-1.5m11-11L19 5"/></svg>"#;
const MOON: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M20 15A9 9 0 0 1 9 4a9 9 0 1 0 11 11Z"/></svg>"#;
const SYSTEM: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><rect x="2" y="4" width="20" height="14" rx="2"/><path d="M12 18v3m-4 0h8"/></svg>"#;
const CLOUD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M7 19a6 6 0 1 1 10-9 4.5 4.5 0 1 1 0 9H7Z"/></svg>"#;
const CONTROLS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M3 7h9m6 0h3M3 17h3m6 0h9"/><circle cx="15" cy="7" r="3"/><circle cx="9" cy="17" r="3"/></svg>"#;

#[derive(Default)]
pub(super) struct QuickControls {
    pub(super) updates: settings_dialog::QuickUpdates,
    sync: Option<Entity<SyncForm>>,
    watch: Option<Subscription>,
    background_slider: Option<(Entity<SliderState>, Subscription)>,
}

impl Workspace {
    fn refresh_quick_preferences(&self, cx: &mut App) {
        if self.settings_window.is_some() {
            self.quick
                .updates
                .set(Some(settings_dialog::QuickPreferences {
                    appearance: self.appearance,
                    font_size: self.terminal_font_size,
                    background_brightness: self.terminal_visuals.background_brightness,
                    opacity: self.terminal_visuals.opacity,
                    highlight: self.highlights.enabled,
                    address: self.host_panel.read(cx).show_host_address,
                }));
            cx.refresh_windows();
        }
    }

    pub(super) fn quick_popover(&self, sync: bool, cx: &mut Context<Self>) -> Popover {
        let (id, trigger, label, icon) = if sync {
            (
                "quick-sync",
                "quick-sync-trigger",
                t!("Connection sync"),
                CLOUD,
            )
        } else {
            (
                "quick-controls",
                "quick-controls-trigger",
                t!("Quick controls"),
                CONTROLS,
            )
        };
        let owner = cx.entity().downgrade();
        Popover::new(id)
            .anchor(Anchor::TopRight)
            .trigger(
                Button::new(trigger)
                    .tool()
                    .small()
                    .loading(
                        sync && self
                            .quick
                            .sync
                            .as_ref()
                            .is_some_and(|form| form.read(cx).busy()),
                    )
                    .icon(Icon::default().data(icon).size(px(16.)))
                    .tooltip(label.clone())
                    .accessibility_label(label.clone()),
            )
            .on_open_change(cx.listener(move |this, open, window, cx| {
                if sync {
                    if !this
                        .quick
                        .sync
                        .as_ref()
                        .is_some_and(|form| form.read(cx).busy())
                    {
                        this.quick.sync = if *open {
                            SyncForm::quick(this.store.clone(), this.secrets.clone(), window, cx)
                        } else {
                            None
                        };
                        this.quick.watch = this
                            .quick
                            .sync
                            .as_ref()
                            .map(|form| cx.observe(form, |_, _, cx| cx.notify()));
                    }
                } else if *open {
                    let image = this.terminal_background_image.is_some();
                    let visuals = &this.terminal_visuals;
                    let slider = cx.new(|_| {
                        if image {
                            SliderState::new().default_value(f32::from(visuals.opacity))
                        } else {
                            SliderState::new()
                                .min(60.)
                                .max(120.)
                                .default_value(f32::from(visuals.background_brightness))
                        }
                    });
                    let sub =
                        cx.subscribe_in(&slider, window, move |this, _, event, window, cx| {
                            if let SliderEvent::Change(SliderValue::Single(value)) = event {
                                let mut next = this.current_settings(cx);
                                if image {
                                    next.terminal_visuals.opacity = *value as u8;
                                } else {
                                    next.terminal_visuals.background_brightness = *value as u8;
                                }
                                this.apply_extended_settings(next, window, cx);
                                this.refresh_quick_preferences(cx);
                            }
                        });
                    this.quick.background_slider = Some((slider, sub));
                } else {
                    this.quick.background_slider = None;
                }
                cx.notify();
            }))
            .content(move |_, _, cx| {
                let Some(workspace) = owner.upgrade() else {
                    return div().into_any_element();
                };
                let this = workspace.read(cx);
                let popup = cx.entity().downgrade();
                let settings_owner = workspace.clone();
                let settings = Button::new("quick-settings")
                    .small()
                    .tool_action(IconName::Settings, false)
                    .tooltip(t!("Open settings"))
                    .accessibility_label(t!("Open settings"))
                    .on_click(move |_, window, cx| {
                        let _ = popup.update(cx, |state, cx| state.dismiss(window, cx));
                        settings_owner.update(cx, |this, cx| {
                            this.open_settings_section(
                                sync.then_some(settings_dialog::SettingsSection::Sync),
                                window,
                                cx,
                            )
                        });
                    });
                let panel = v_flex()
                    .id(if sync { "sync-popup" } else { "controls-popup" })
                    .test_support()
                    .p_2()
                    .text_sm();
                let title = div().font_weight(FontWeight::SEMIBOLD).child(label.clone());
                if sync {
                    let content = if let Some(form) = &this.quick.sync {
                        form.clone().into_any_element()
                    } else {
                        div()
                            .child(t!("Cannot locate the local sync folder."))
                            .into_any_element()
                    };
                    panel
                        .w(px(282.))
                        .gap_3()
                        .child(title)
                        .child(content)
                        .child(
                            div()
                                .border_t_1()
                                .border_color(visual::divider(cx))
                                .pt_2()
                                .child(settings.w_full().label(t!("Sync settings"))),
                        )
                        .into_any_element()
                } else {
                    panel
                        .w(px(320.))
                        .gap_2()
                        .rounded_xl()
                        .bg(cx.theme().muted)
                        .child(
                            h_flex()
                                .px_1()
                                .items_center()
                                .justify_between()
                                .child(title)
                                .child(settings),
                        )
                        .child(this.quick_preferences(&workspace, cx))
                        .into_any_element()
                }
            })
    }

    fn quick_preferences(&self, owner: &Entity<Self>, cx: &App) -> AnyElement {
        let row = || h_flex().items_center().justify_between().gap_2();
        let card = || v_flex().rounded(px(10.)).p_3().bg(visual::chrome(cx));
        let accent = visual::icon(cx);
        let muted = cx.theme().muted_foreground;
        let image = self.terminal_background_image.is_some();
        let size = self.terminal_font_size;
        let step = |id: &'static str, label: &'static str, next: u32| {
            let owner = owner.clone();
            Button::new(id)
                .small()
                .outline()
                .label(label)
                .disabled(!(MIN_TERMINAL_FONT_SIZE..=MAX_TERMINAL_FONT_SIZE).contains(&next))
                .on_click(move |_, window, cx| {
                    owner.update(cx, |this, cx| {
                        this.set_terminal_font(
                            this.terminal_font.clone(),
                            next,
                            this.terminal_line_height,
                            window,
                            cx,
                        );
                        this.refresh_quick_preferences(cx);
                    })
                })
        };
        let toggle = |id: &'static str, label: String, checked: bool, highlight: bool| {
            let owner = owner.clone();
            let icon = if highlight {
                IconName::FileCode
            } else {
                IconName::Server
            };
            card()
                .id(id)
                .test_support()
                .flex_1()
                .min_w_0()
                .gap_2()
                .cursor_pointer()
                .hover(|s| s.bg(visual::selected(cx)))
                .child(
                    h_flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_center()
                                .size(px(30.))
                                .rounded_full()
                                .bg(if checked {
                                    cx.theme().primary
                                } else {
                                    cx.theme().muted
                                })
                                .text_color(if checked {
                                    cx.theme().primary_foreground
                                } else {
                                    muted
                                })
                                .child(Icon::new(icon).size(px(16.))),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(if checked { accent } else { muted })
                                .child(if checked {
                                    t!("Quick on")
                                } else {
                                    t!("Quick off")
                                }),
                        ),
                )
                .child(label)
                .on_click(move |_, window, cx| {
                    owner.update(cx, |this, cx| {
                        let mut next = this.current_settings(cx);
                        if highlight {
                            next.highlights.enabled = !next.highlights.enabled;
                        } else {
                            next.show_host_address = !next.show_host_address;
                        }
                        this.apply_extended_settings(next, window, cx);
                        this.refresh_quick_preferences(cx);
                    })
                })
        };
        v_flex()
            .gap_2()
            .child(
                card().p_1().child(
                    h_flex().gap_1().children(
                        [
                            ("quick-light", Appearance::Light, t!("Light"), SUN),
                            ("quick-dark", Appearance::Dark, t!("Dark"), MOON),
                            ("quick-system", Appearance::System, t!("System"), SYSTEM),
                        ]
                        .into_iter()
                        .map(|(id, mode, label, icon)| {
                            let owner = owner.clone();
                            let active = self.appearance == mode;
                            h_flex()
                                .id(id)
                                .test_support()
                                .cursor_pointer()
                                .flex_1()
                                .justify_center()
                                .items_center()
                                .gap_1()
                                .h(px(32.))
                                .rounded_lg()
                                .when(active, |item| {
                                    item.bg(visual::selected(cx)).text_color(accent)
                                })
                                .when(!active, |item| item.hover(|s| s.bg(cx.theme().muted)))
                                .child(Icon::default().data(icon).size(px(16.)))
                                .child(label)
                                .on_click(move |_, window, cx| {
                                    owner.update(cx, |this, cx| {
                                        this.set_appearance(mode, window, cx);
                                        this.refresh_quick_preferences(cx);
                                    })
                                })
                        }),
                    ),
                ),
            )
            .child(
                card().child(
                    row()
                        .child(
                            h_flex()
                                .items_center()
                                .gap_2()
                                .child(div().text_color(accent).child("Aa"))
                                .child(t!("Terminal font size")),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .items_center()
                                .child(step("quick-smaller", "−", size.saturating_sub(1)))
                                .child(size.to_string())
                                .child(step("quick-larger", "+", size + 1)),
                        ),
                ),
            )
            .when_some(
                self.quick.background_slider.as_ref(),
                |body, (slider, _)| {
                    let (label, value) = if image {
                        (t!("Image opacity"), self.terminal_visuals.opacity)
                    } else {
                        (
                            t!("Background brightness"),
                            self.terminal_visuals.background_brightness,
                        )
                    };
                    body.child(
                        card()
                            .gap_2()
                            .child(
                                row()
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .items_center()
                                            .child(
                                                div().text_color(accent).child(
                                                    if image {
                                                        Icon::new(IconName::Image)
                                                    } else {
                                                        Icon::default().data(SUN)
                                                    }
                                                    .size(px(16.)),
                                                ),
                                            )
                                            .child(label),
                                    )
                                    .child(div().text_color(muted).child(format!("{value}%"))),
                            )
                            .child(
                                div()
                                    .id(if image {
                                        "quick-opacity"
                                    } else {
                                        "quick-brightness"
                                    })
                                    .test_support()
                                    .child(Slider::new(slider).horizontal().w_full()),
                            ),
                    )
                },
            )
            .child(
                h_flex()
                    .gap_2()
                    .child(toggle(
                        "quick-highlight",
                        t!("Keyword highlighting").into_owned(),
                        self.highlights.enabled,
                        true,
                    ))
                    .child(toggle(
                        "quick-address",
                        t!("Show host address").into_owned(),
                        self.host_panel.read(cx).show_host_address,
                        false,
                    )),
            )
            .into_any_element()
    }
}
