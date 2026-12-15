use super::*;
use crate::settings::{MAX_TERMINAL_FONT_SIZE, MIN_TERMINAL_FONT_SIZE};
use crate::sync::dialog::SyncForm;
use gpui_kit::component::{
    Selectable as _,
    popover::Popover,
    slider::{Slider, SliderEvent, SliderState, SliderValue},
    switch::Switch,
};

const CLOUD: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M7 19a6 6 0 1 1 10-9 4.5 4.5 0 1 1 0 9H7Z"/></svg>"#;
const CONTROLS: &[u8] = br#"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.8" stroke-linecap="round"><path d="M3 7h9m6 0h3M3 17h3m6 0h9"/><circle cx="15" cy="7" r="3"/><circle cx="9" cy="17" r="3"/></svg>"#;

#[derive(Default)]
pub(super) struct QuickControls {
    pub(super) updates: settings_dialog::QuickUpdates,
    sync: Option<Entity<SyncForm>>,
    watch: Option<Subscription>,
    opacity: Option<(Entity<SliderState>, Subscription)>,
}

impl Workspace {
    fn refresh_quick_preferences(&self, cx: &mut App) {
        if self.settings_window.is_some() {
            self.quick
                .updates
                .set(Some(settings_dialog::QuickPreferences {
                    appearance: self.appearance,
                    font_size: self.terminal_font_size,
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
                    .ghost()
                    .small()
                    .loading(
                        sync && self
                            .quick
                            .sync
                            .as_ref()
                            .is_some_and(|form| form.read(cx).busy()),
                    )
                    .icon(
                        Icon::default()
                            .data(icon)
                            .size(px(16.))
                            .text_color(visual::icon(cx)),
                    )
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
                    let value = this.terminal_visuals.opacity;
                    let slider = cx.new(|_| SliderState::new().default_value(f32::from(value)));
                    let sub = cx.subscribe_in(&slider, window, |this, _, event, window, cx| {
                        if let SliderEvent::Change(SliderValue::Single(value)) = event {
                            let mut next = this.current_settings(cx);
                            next.terminal_visuals.opacity = *value as u8;
                            this.apply_extended_settings(next, window, cx);
                            this.refresh_quick_preferences(cx);
                        }
                    });
                    this.quick.opacity = Some((slider, sub));
                } else {
                    this.quick.opacity = None;
                }
                cx.notify();
            }))
            .content(move |_, _, cx| {
                let Some(workspace) = owner.upgrade() else {
                    return div().into_any_element();
                };
                let this = workspace.read(cx);
                let mut panel = v_flex()
                    .id(if sync { "sync-popup" } else { "controls-popup" })
                    .test_support()
                    .w(px(282.))
                    .p_2()
                    .gap_3()
                    .text_sm()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(label.clone()));
                if sync {
                    panel = if let Some(form) = &this.quick.sync {
                        panel.child(form.clone())
                    } else {
                        panel.child(t!("Cannot locate the local sync folder."))
                    };
                } else {
                    panel = panel.child(this.quick_preferences(&workspace, cx));
                }
                let popup = cx.entity().downgrade();
                panel
                    .child(
                        div()
                            .border_t_1()
                            .border_color(visual::divider(cx))
                            .pt_2()
                            .child(
                                Button::new("quick-settings")
                                    .ghost()
                                    .small()
                                    .w_full()
                                    .icon(IconName::Settings)
                                    .label(if sync {
                                        t!("Sync settings")
                                    } else {
                                        t!("Open settings")
                                    })
                                    .on_click(move |_, window, cx| {
                                        let _ =
                                            popup.update(cx, |state, cx| state.dismiss(window, cx));
                                        workspace.update(cx, |this, cx| {
                                            this.open_settings_section(
                                                sync.then_some(
                                                    settings_dialog::SettingsSection::Sync,
                                                ),
                                                window,
                                                cx,
                                            )
                                        });
                                    }),
                            ),
                    )
                    .into_any_element()
            })
    }

    fn quick_preferences(&self, owner: &Entity<Self>, cx: &App) -> AnyElement {
        let row = || h_flex().items_center().justify_between().gap_2();
        let divider = || div().h(px(1.)).bg(visual::divider(cx));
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
            row().child(label.clone()).child(
                Switch::new(id)
                    .small()
                    .checked(checked)
                    .accessibility_label(label)
                    .on_click(move |value, window, cx| {
                        owner.update(cx, |this, cx| {
                            let mut next = this.current_settings(cx);
                            if highlight {
                                next.highlights.enabled = *value;
                            } else {
                                next.show_host_address = *value;
                            }
                            this.apply_extended_settings(next, window, cx);
                            this.refresh_quick_preferences(cx);
                        })
                    }),
            )
        };
        v_flex()
            .gap_3()
            .child(
                h_flex().gap_1().children(
                    [
                        ("quick-light", Appearance::Light, t!("Light")),
                        ("quick-dark", Appearance::Dark, t!("Dark")),
                        ("quick-system", Appearance::System, t!("System")),
                    ]
                    .into_iter()
                    .map(|(id, mode, label)| {
                        let owner = owner.clone();
                        Button::new(id)
                            .small()
                            .outline()
                            .flex_1()
                            .selected(mode == self.appearance)
                            .label(label)
                            .on_click(move |_, window, cx| {
                                owner.update(cx, |this, cx| {
                                    this.set_appearance(mode, window, cx);
                                    this.refresh_quick_preferences(cx);
                                })
                            })
                    }),
                ),
            )
            .child(divider())
            .child(
                row().child(t!("Terminal font size")).child(
                    h_flex()
                        .gap_2()
                        .items_center()
                        .child(step("quick-smaller", "−", size.saturating_sub(1)))
                        .child(size.to_string())
                        .child(step("quick-larger", "+", size + 1)),
                ),
            )
            .when_some(self.quick.opacity.as_ref(), |body, (slider, _)| {
                body.child(
                    v_flex()
                        .gap_1()
                        .child(
                            row()
                                .child(t!("Image opacity"))
                                .child(format!("{}%", self.terminal_visuals.opacity)),
                        )
                        .child(
                            Slider::new(slider)
                                .horizontal()
                                .w_full()
                                .disabled(self.terminal_visuals.image.is_none()),
                        ),
                )
            })
            .child(divider())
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
            ))
            .into_any_element()
    }
}
