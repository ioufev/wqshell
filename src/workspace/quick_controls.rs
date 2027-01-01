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

#[derive(Default)]
pub(super) struct QuickControls {
    pub(super) updates: settings_dialog::QuickUpdates,
    sync_page: bool,
    sync: Option<Entity<SyncForm>>,
    watch: Option<Subscription>,
    proxy: Option<crate::sync::proxy::Endpoint>,
    detecting: bool,
    detection: Option<Task<()>>,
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

    fn sync_page(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        self.quick.sync_page = open;
        if let Some(form) = self.quick.sync.clone()
            && form.read(cx).retain_quick()
        {
            form.update(cx, |form, cx| form.set_quick_visible(open, window, cx));
        } else {
            let owner = cx.entity().downgrade();
            let preferences = Rc::new(move |network: bool, window: &mut Window, cx: &mut App| {
                let _ = owner.update(cx, |this, cx| {
                    this.quick.sync = None;
                    this.quick.watch = None;
                    this.quick.sync_page = false;
                    let section = if network {
                        settings_dialog::SettingsSection::Network
                    } else {
                        settings_dialog::SettingsSection::Sync
                    };
                    this.open_settings_section(Some(section), window, cx);
                    cx.notify();
                });
            });
            self.quick.sync = if open {
                SyncForm::quick(
                    self.store.clone(),
                    self.secrets.clone(),
                    preferences,
                    window,
                    cx,
                )
            } else {
                None
            };
            self.quick.watch = self
                .quick
                .sync
                .as_ref()
                .map(|form| cx.observe(form, |_, _, cx| cx.notify()));
        }
        cx.notify();
    }
    pub(super) fn quick_popover(&self, cx: &mut Context<Self>) -> Popover {
        let (id, trigger, label, icon) = (
            "quick-controls",
            "quick-controls-trigger",
            t!("Quick controls"),
            IconName::SlidersHorizontal,
        );
        let owner = cx.entity().downgrade();
        let status = self
            .quick
            .sync
            .as_ref()
            .and_then(|form| form.read(cx).issue());
        let hint = status.map_or_else(|| label.to_string(), |s| format!("{label} · {}", s.label()));
        let issue = status.map(|s| s.color(cx)).or_else(|| {
            (crate::update::ui::available(cx)
                || self.quick.sync.as_ref().is_some_and(|f| f.read(cx).busy()))
            .then_some(cx.theme().primary)
        });
        crate::overlay::toolbar_popover(id)
            .trigger(
                Button::new(trigger)
                    .tool()
                    .small()
                    .icon(Icon::new(icon).size(px(16.)))
                    .when_some(issue, |button, color| button.relative().child(
                        div().absolute().right(px(2.)).top(px(2.)).size(px(6.)).rounded_full().bg(color)))
                    .tooltip(hint.clone())
                    .accessibility_label(hint),
            )
            .on_open_change(cx.listener(move |this, open: &bool, window, cx| {
                if !*open && this.quick.sync_page {this.sync_page(false,window,cx);}
                if *open {
                    this.quick.proxy = None;
                    this.quick.detecting = true;
                    let executor = cx.background_executor().clone();
                    this.quick.detection = Some(cx.spawn(async move |owner,cx| {
                        let proxy=executor.spawn(async {crate::sync::proxy::Settings::configured_endpoint().ok()}).await;
                        let _=owner.update(cx, |this,cx| {
                            this.quick.proxy=proxy;
                            this.quick.detecting=false;
                            cx.notify();
                        });
                    }));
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
                let sync = this.quick.sync_page;
                let popup = cx.entity().downgrade();
                let proxy_popup=popup.clone();
                let settings_owner = workspace.clone();
                let open_settings = move |_: &ClickEvent, window: &mut Window, cx: &mut App| {
                    let _ = popup.update(cx, |state, cx| state.dismiss(window, cx));
                    settings_owner.update(cx, |this, cx| {
                        this.open_settings_section(
                            sync.then_some(settings_dialog::SettingsSection::Sync),
                            window,
                            cx,
                        )
                    });
                };
                let settings = Button::new("quick-settings")
                    .small()
                    .tool_action(IconName::Settings, false)
                    .tooltip(t!("Open settings"))
                    .accessibility_label(t!("Open settings"))
                    .on_click(open_settings.clone());
                let panel = v_flex()
                    .id(if sync { "sync-popup" } else { "controls-popup" })
                    .test_support()
                    .p_2()
                    .text_sm();
                let title = div().font_weight(FontWeight::SEMIBOLD).child(if sync{t!("Connection sync")}else{label.clone()});
                if sync {
                    let back = workspace.clone();
                    let back_button = Button::new("quick-sync-back")
                        .tool().small().icon(IconName::ChevronLeft)
                        .tooltip(t!("Quick controls"))
                        .accessibility_label(t!("Quick controls"))
                        .on_click(move |_, w, cx| back.update(cx, |ws, cx| ws.sync_page(false, w, cx)));
                    let mut panel = panel.w(px(320.)).p_3().gap(px(10.))
                        .child(h_flex().items_center().gap_1().child(back_button)
                            .child(title).child(div().flex_1()).child(settings));
                    if let Some(form) = &this.quick.sync {
                        panel = panel.child(form.clone());
                        if let Some((label, icon)) = form.read(cx).settings_action(cx) {
                            panel = panel.child(crate::sync::dialog::quick_action("quick-sync-configure", cx)
                                .icon(icon).label(label).on_click(open_settings));
                        }
                    } else {
                        panel = panel.child(t!("Cannot locate the local sync folder."));
                    }
                    panel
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
                        .when(crate::update::ui::available(cx),|p|p.child(crate::update::ui::shortcut()))
.child(this.quick_preferences(&workspace, cx))
                        .when_some(this.active_tab.and_then(|i|this.tabs.get(i)).and_then(|tab|match &tab.state{
                            TabState::Open(view) if view.read(cx).terminal.read(cx).is_connected()=>Some((view.clone(),{
                                use crate::monitor::detail::tr;
                                let name=if tab.alias.is_some(){format!("{} · {}",tab.label(),tab.default_label())}else{tab.label()};
                                this.terminal_splits.iter().find(|s|s.tabs.contains(&tab.id)).map(|s|{
                                    let side=if s.tabs[0]==tab.id{tr("左侧终端","Left pane")}else{tr("右侧终端","Right pane")};
                                    format!("{side} · {name}")
                                }).unwrap_or(name)
                            })),
                            _=>None,
                        }),|panel,(view,name)|{
 let failed=view.read(cx).proxy_failed(cx);
                            let active=view.read(cx).proxy_endpoint();
                            let pending=view.read(cx).proxy_pending();
                            let configured=this.quick.proxy;
                            let detecting=this.quick.detecting && active.is_none();
                            let popup=proxy_popup.clone();
                            let configure=workspace.clone();
                            let info=if pending{t!("Starting…").into_owned()}
                                else if detecting{t!("Detecting proxy…").into_owned()}
                                else if let Some(endpoint)=active.or(configured){crate::sync::proxy::endpoint_label(endpoint)}
                                else{t!("No local proxy detected").into_owned()};
                            let toggle=gpui_kit::component::switch::Switch::new("quick-terminal-proxy").small()
                                .checked(active.is_some()).disabled(pending||detecting||active.or(configured).is_none())
                                .accessibility_label(t!("Terminal proxy"))
                                .on_click(move|enabled,window,cx|{
                                    let _=popup.update(cx,|state,cx|state.dismiss(window,cx));
                                    view.update(cx,|this,cx|this.request_proxy(if *enabled{configured}else{None},window,cx));
                                });
                            panel.child(v_flex().rounded_lg().bg(cx.theme().background).p_2().gap_1()
                                .child(h_flex().items_center().justify_between().child(t!("Terminal proxy")).child(toggle))
.child(div().truncate().text_sm().child(name))
.when(failed,|row|row.child(div().text_xs().text_color(cx.theme().danger).child(crate::monitor::detail::tr("启动失败，请检查代理配置后重试","Start failed. Check proxy settings and retry."))))
                                .child(div().text_xs().text_color(cx.theme().muted_foreground).child(if active.is_some(){t!("Temporary shell uses this computer’s proxy via SSH.")}else{crate::monitor::detail::tr("仅当前终端通过 SSH 使用本机代理。","Use the local proxy via SSH in this pane only.").into()}))
                                .child(h_flex().items_center().justify_between().child(div().text_xs().child(info))
                                    .child(Button::new("quick-network-settings").xsmall().tool().label(t!("Configure"))
                                        .on_click(move|_,window,cx|{
                                            let _=proxy_popup.update(cx,|state,cx|state.dismiss(window,cx));
                                            configure.update(cx,|this,cx|this.open_settings_section(Some(settings_dialog::SettingsSection::Network),window,cx));
                                        }))))
                        })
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
                IconName::Cloud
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
                        .when(highlight, |row| {
                            row.child(
                                div()
                                    .text_xs()
                                    .text_color(if checked { accent } else { muted })
                                    .child(if checked {
                                        t!("Quick on")
                                    } else {
                                        t!("Quick off")
                                    }),
                            )
                        })
                        .when(!highlight, |row| {
                            row.child(div().flex_1())
                                .when_some(self.quick.sync.as_ref(), |r, f| {
                                    let form = f.read(cx);
                                    use crate::monitor::detail::tr;
                                    if form.busy() {
                                        r.child(
                                            div()
                                                .text_xs()
                                                .text_color(accent)
                                                .child(tr("同步中…", "Syncing…")),
                                        )
                                    } else if let Some(issue) = form.issue() {
                                        r.child(
                                            div()
                                                .text_xs()
                                                .text_color(issue.color(cx))
                                                .child(issue.label()),
                                        )
                                    } else {
                                        r
                                    }
                                })
                                .child(Icon::new(IconName::ChevronRight).small().text_color(muted))
                        }),
                )
                .child(label)
                .on_click(move |_, window, cx| {
                    owner.update(cx, |this, cx| {
                        if !highlight {
                            this.sync_page(true, window, cx);
                            return;
                        }
                        let mut next = this.current_settings(cx);
                        next.highlights.enabled = !next.highlights.enabled;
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
                        "quick-sync-trigger",
                        t!("Connection sync").into_owned(),
                        false,
                        false,
                    )),
            )
            .into_any_element()
    }
}
