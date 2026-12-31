use super::*;
use crate::workspace::Workspace;
use gpui_kit::component::{
    Icon, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    h_flex,
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::{FluentBuilder as _, Styled as _};
use gpui_kit::*;
use std::sync::Arc;
fn zh() -> bool {
    rust_i18n::locale().starts_with("zh")
}
use crate::i18n::t;
#[derive(Default, serde::Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    policy: status::Signed,
    cached: Option<CachedOffer>,
    install_interrupted: bool,
    source: Source,
    last: u64,
    skip: String,
}
// Restore a verified offer across restarts without making another request.
#[derive(serde::Serialize, Deserialize)]
struct CachedOffer {
    manifest: String,
    signature: Vec<u8>,
    source: Source,
}
impl Prefs {
    fn offer(&self) -> Option<Release> {
        let c = self.cached.as_ref()?;
        if !self.source.order().contains(&c.source) {
            return None;
        }
        let mut r = verify(c.manifest.as_bytes().to_vec(), c.signature.clone(), KEY).ok()?;
        r.source = c.source;
        r.fallback = self.source == Source::Auto;
        (r.version != self.skip && status::Policy::cached(&self.policy).allows(&r.version))
            .then_some(r)
    }
    fn due(&self, time: u64) -> bool {
        self.last == 0 || time < self.last || time - self.last >= 86400
    }
}
struct State {
    policy: status::Policy,
    prompted: bool,
    owner: WeakEntity<Workspace>,
    prefs: Prefs,
    checking: bool,
    remote: Option<Release>,
    progress: Option<Arc<Progress>>,
    ready: Option<install::Prepared>,
    on_exit: bool,
    confirm: Option<(usize, usize)>,
    msg: String,
    chinese: bool,
    failed: bool,
    download_failed: bool,
}
impl Global for State {}
fn now() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs()
}
fn save(s: &mut State) {
    if let Err(e) = std::fs::write(
        root().join("updates.json"),
        serde_json::to_vec(&s.prefs).unwrap(),
    ) {
        s.msg = e.to_string()
    }
}
pub fn init(owner: WeakEntity<Workspace>, cx: &mut App) {
    let mut prefs: Prefs = std::fs::read(root().join("updates.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let interrupted = std::mem::take(&mut prefs.install_interrupted);
    let failed = std::env::var_os("WQSHELL_UPDATE_FAILED").is_some();
    let remote = prefs.offer();
    cx.set_global(State {
        policy: status::Policy::cached(&prefs.policy),
        prompted: false,
        owner,
        prefs,
        checking: false,
        remote,
        progress: None,
        ready: None,
        on_exit: false,
        confirm: None,
        msg: if failed {
            t!("Update failed. Check for updates to try again.")
                .into_owned()
                .into()
        } else if interrupted {
            t!("Installation was skipped on quit. Download again when tasks have finished.")
                .into_owned()
        } else {
            String::new()
        },
        chinese: zh(),
        failed,
        download_failed: false,
    });
    if interrupted {
        save(cx.global_mut::<State>());
    }
    cx.on_app_quit(|cx| {
        if cx.global::<State>().on_exit && (blocked(cx) || !handoff(cx, false)) {
            let s = cx.global_mut::<State>();
            s.prefs.install_interrupted = true;
            save(s);
        }
        async {}
    })
    .detach();
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(15))
            .await;
        cx.update(|cx| {
            let s = cx.global::<State>();
            if !interrupted && !s.failed && s.prefs.due(now()) {
                run(cx, false)
            }
        });
    })
    .detach();
}
// A critical notice is shown at most once per launch. Never interrupt another dialog.
pub(crate) fn prompt_if_critical(w: &mut Window, cx: &mut App) {
    let Some(s) = cx.try_global::<State>() else {
        return;
    };
    if s.prompted
        || s.checking
        || !s
            .policy
            .notice(VERSION)
            .is_some_and(|e| e.severity == status::Severity::Critical)
        || !w.is_window_active()
        || w.has_active_dialog(cx)
    {
        return;
    }
    cx.global_mut::<State>().prompted = true;
    w.defer(cx, |w, cx| {
        if !w.has_active_dialog(cx) {
            open(w, cx, false)
        } else {
            cx.global_mut::<State>().prompted = false;
        }
    });
}
pub(crate) fn available(cx: &App) -> bool {
    cx.try_global::<State>().is_some_and(|s| {
        s.policy.notice(VERSION).is_some()
            || s.failed
            || s.remote.as_ref().is_some_and(|r| r.version != s.prefs.skip)
    })
}
fn run(cx: &mut App, manual: bool) {
    let s = cx.global_mut::<State>();
    if s.checking || s.progress.is_some() || s.ready.is_some() {
        return;
    }
    s.prefs.last = now();
    s.prefs.cached = None;
    save(s);
    let source = s.prefs.source;
    s.checking = true;
    // A previous offer must not survive a failed or pending recheck.
    s.remote = None;
    s.msg.clear();
    s.download_failed = false;
    s.failed = false;

    let policy = s.policy.clone();
    let task = cx.background_executor().spawn(async move {
        let policy = policy.refresh();
        let result = check(source, &policy);
        (policy, result)
    });
    cx.spawn(async move |cx| {
        let (policy, result) = task.await;
        cx.update(|cx| {
            let s = cx.global_mut::<State>();
            s.checking = false;
            s.prefs.policy = policy.signed.clone();
            s.policy = policy;
            save(s);
            match result {
                Ok(r) => {
                    if manual {
                        s.prefs.skip.clear();
                    }
                    let r = r.filter(|r| r.version != s.prefs.skip);
                    s.prefs.cached = r.as_ref().and_then(|r| {
                        Some(CachedOffer {
                            manifest: String::from_utf8(r.raw.clone()).ok()?,
                            signature: r.sig.clone(),
                            source: r.source,
                        })
                    });
                    save(s);
                    s.remote = r;
                    if manual && s.remote.is_none() && s.policy.notice(VERSION).is_none() {
                        s.msg = format!("✓ {}", t!("Up to date"))
                    }
                }
                Err(_) if manual => {
                    s.msg = if zh() {
                        "检查失败，请重试或切换下载渠道。"
                    } else {
                        "Check failed. Retry or change the download channel."
                    }
                    .into()
                }
                Err(_) => {}
            }
            cx.refresh_windows();
        })
    })
    .detach();
    cx.refresh_windows();
}
fn begin(cx: &mut App) {
    let s = cx.global_mut::<State>();
    let Some(r) = s.remote.clone() else { return };
    if s.ready.is_some() || s.progress.is_some() || s.checking {
        return;
    }
    let p = Arc::new(Progress::default());
    s.progress = Some(p.clone());
    s.msg.clear();
    s.download_failed = false;
    let policy = s.policy.clone();
    let worker = p.clone();
    let task = cx.background_executor().spawn(async move {
        let policy = policy.refresh();
        let result = policy.allows(&r.version).then(|| download(&r, &worker));
        (policy, result)
    });
    cx.spawn(async move |cx| {
        let (policy, result) = task.await;
        cx.update(|cx| {
            let s = cx.global_mut::<State>();
            // A cancelled worker can finish after a replacement download starts.
            if !s
                .progress
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, &p))
            {
                return;
            }
            s.progress = None;
            s.prefs.policy = policy.signed.clone();
            s.policy = policy;
            let Some(result) = result else {
                s.remote = None;
                s.prefs.cached = None;
                s.msg = t!("This update has been withdrawn. Check again.").into_owned();
                s.failed = true;
                save(s);
                cx.refresh_windows();
                return;
            };
            save(s);
            match result {
                Ok(dir) => s.ready = Some(dir),
                Err(e) => {
                    s.download_failed = true;
                    s.msg = format!(
                        "{} · {e}",
                        t!("Could not download or prepare the update").into_owned()
                    )
                }
            }
            cx.refresh_windows()
        })
    })
    .detach();
    cx.spawn(async move |cx| {
        loop {
            cx.background_executor()
                .timer(Duration::from_millis(300))
                .await;
            if !cx.update(|cx| {
                if cx.global::<State>().progress.is_none() {
                    return false;
                }
                cx.refresh_windows();
                true
            }) {
                break;
            }
        }
    })
    .detach();
    cx.refresh_windows()
}
fn blocked(cx: &App) -> bool {
    crate::sync::busy()
        || cx
            .global::<State>()
            .owner
            .upgrade()
            .is_some_and(|o| o.read(cx).update_blocked(cx))
}
fn handoff(cx: &mut App, restart: bool) -> bool {
    let s = cx.global_mut::<State>();
    let Some(ready) = s.ready.as_mut() else {
        return false;
    };
    match ready.start(restart) {
        Ok(()) => {
            s.on_exit = false;
            s.ready.take().unwrap().keep();
            true
        }
        Err(e) => {
            s.msg = format!("{} · {e}", t!("Unable to start updater"));
            false
        }
    }
}
fn schedule(cx: &mut App) {
    let busy = blocked(cx);
    let s = cx.global_mut::<State>();
    s.confirm = None;
    s.msg.clear();
    if !s.on_exit && busy {
        s.msg = t!("Finish syncing and transfers and close other windows first.").into_owned();
    } else {
        s.on_exit = !s.on_exit;
    }
    cx.refresh_windows();
}
fn restart(cx: &mut App) {
    let activity = cx
        .global::<State>()
        .owner
        .upgrade()
        .map(|o| o.read(cx).update_activity(cx))
        .unwrap_or_default();
    let busy = blocked(cx);
    let s = cx.global_mut::<State>();
    s.msg.clear();
    let confirmed = s.confirm.take() == Some(activity);
    if busy {
        s.msg = t!("Finish syncing and transfers and close other windows first.").into_owned();
    } else if !confirmed && activity != (0, 0) {
        s.confirm = Some(activity);
    } else if handoff(cx, true) {
        cx.quit();
        return;
    }
    cx.refresh_windows()
}
fn action(id: &'static str, label: String, f: fn(&mut App)) -> Button {
    Button::new(id)
        .small()
        .outline()
        .label(label)
        .on_click(move |_, _, cx| {
            f(cx);
            cx.refresh_windows()
        })
}
pub(crate) fn version_label(arch: String, cx: &App) -> impl IntoElement + use<> {
    use gpui_kit::component::ActiveTheme;
    use gpui_kit::component::menu::{ContextMenuExt as _, PopupMenuItem};
    let version = VERSION.split('+').next().unwrap_or(VERSION);
    div()
        .text_sm()
        .text_color(cx.theme().muted_foreground)
        .child(format!("{version}   ·   {arch}"))
        .id("version-row")
        .context_menu(|menu, _, _| {
            menu.item(
                PopupMenuItem::new(if zh() {
                    "复制完整版本号"
                } else {
                    "Copy full version"
                })
                .on_click(|_, _, cx| {
                    cx.write_to_clipboard(ClipboardItem::new_string(VERSION.to_string()))
                }),
            )
        })
}

pub(crate) fn buttons(cx: &App) -> impl IntoElement + use<> {
    use gpui_kit::component::{
        ActiveTheme, Disableable,
        menu::{DropdownMenu as _, PopupMenuItem},
    };
    let state = cx.try_global::<State>();
    let busy = state.is_some_and(|s| s.checking || s.progress.is_some() || s.ready.is_some());
    let source = state.map_or(Source::Auto, |s| s.prefs.source);
    let channels = [
        (Source::Auto, if zh() { "自动选择" } else { "Automatic" }),
        (Source::Cnb, "CNB"),
        (Source::Github, "GitHub"),
    ];
    let current = channels.iter().find(|p| p.0 == source).unwrap().1;
    let mut card = v_flex().w_full().gap_2().text_sm().child(
        h_flex()
            .items_center()
            .justify_center()
            .gap_2()
            .flex_wrap()
            .child(
                Button::new("updates")
                    .icon(gpui_kit::assets::IconName::RefreshCw)
                    .small()
                    .outline()
                    .disabled(busy || state.is_none())
                    .label(if state.is_some_and(|s| s.checking) {
                        t!("Checking…").into_owned()
                    } else {
                        t!("Check for updates").into_owned()
                    })
                    .on_click(|_, _, cx| run(cx, true)),
            )
            .child(
                Button::new("notes")
                    .icon(gpui_kit::assets::IconName::FileText)
                    .small()
                    .outline()
                    .disabled(state.is_none())
                    .label(t!("Release notes").into_owned())
                    .on_click(|_, w, cx| open(w, cx, true)),
            )
            .child(
                Button::new("update-source")
                    .small()
                    .outline()
                    .disabled(busy || state.is_none())
                    .tooltip(if zh() {
                        "下载渠道"
                    } else {
                        "Download channel"
                    })
                    .label(current)
                    .child(Icon::new(gpui_kit::assets::IconName::ChevronDown).size(px(12.)))
                    .dropdown_menu_with_anchor(Anchor::TopRight, move |mut menu, _, _| {
                        for (value, label) in channels {
                            menu = menu.item(
                                PopupMenuItem::new(label).checked(source == value).on_click(
                                    move |_, _, cx| {
                                        let s = cx.global_mut::<State>();
                                        if s.prefs.source == value
                                            || s.checking
                                            || s.ready.is_some()
                                            || s.progress.is_some()
                                        {
                                            return;
                                        }
                                        s.prefs.source = value;
                                        s.prefs.cached = None;
                                        s.remote = None;
                                        s.msg.clear();
                                        s.download_failed = false;
                                        save(s);
                                        cx.refresh_windows();
                                    },
                                ),
                            );
                        }
                        menu
                    }),
            )
            .when_some(
                state.filter(|s| s.remote.is_none() && !s.msg.is_empty() && !s.failed),
                |row, s| {
                    row.child(
                        div()
                            .text_color(cx.theme().muted_foreground)
                            .child(s.msg.clone()),
                    )
                },
            ),
    );
    if let Some(s) = state
        && (s.remote.is_some() || s.failed || s.policy.notice(VERSION).is_some())
    {
        card = card.child(offer(s, cx, true));
    }
    card
}
pub(crate) fn shortcut() -> Button {
    Button::new("new-version")
        .small()
        .ghost()
        .label(t!("View software update").into_owned())
        .on_click(|_, w, cx| open(w, cx, false))
}
fn open(w: &mut Window, cx: &mut App, history: bool) {
    cx.global_mut::<State>().chinese = zh();
    w.open_dialog(cx, move |d, _, _| {
        let d = crate::overlay::panel(d);
        d.title(if history {
            t!("Release notes").into_owned()
        } else {
            t!("Software update").into_owned()
        })
        .width(px(490.))
        .content(move |body, _, cx| body.child(panel(cx, history)))
    });
}
fn panel(cx: &App, history: bool) -> impl IntoElement {
    let s = cx.global::<State>();
    let mut b = v_flex().gap_3().text_sm();
    let notes = if history {
        Some(if s.chinese {
            include_str!(concat!(env!("OUT_DIR"), "/changes-zh-CN.md"))
        } else {
            include_str!(concat!(env!("OUT_DIR"), "/changes-en.md"))
        })
    } else {
        s.remote.as_ref().map(|r| {
            if s.chinese {
                r.zh.as_str()
            } else {
                r.en.as_str()
            }
        })
    };
    if let Some(text) = notes {
        b = b
            .child(
                h_flex()
                    .justify_between()
                    .child(if history {
                        "WqShell".to_owned()
                    } else {
                        format!("WqShell {}", s.remote.as_ref().unwrap().version)
                    })
                    .child(action(
                        "lang",
                        if s.chinese { "English" } else { "简体中文" }.to_owned(),
                        |cx| {
                            let s = cx.global_mut::<State>();
                            s.chinese = !s.chinese
                        },
                    )),
            )
            .child(
                v_flex()
                    .id("release-text")
                    .max_h(px(260.))
                    .gap_1()
                    .children(text.lines().filter(|l| !l.is_empty()).map(|l| {
                        div()
                            .when(l.starts_with('#'), |d| {
                                d.font_weight(FontWeight::BOLD).mt_1()
                            })
                            .child(l.trim_start_matches('#').trim().to_string())
                    }))
                    .overflow_y_scrollbar(),
            );
    }
    if !history {
        b = b.child(offer(s, cx, false));
    }
    b
}
fn offer(s: &State, cx: &App, inline: bool) -> impl IntoElement + use<> {
    use gpui_kit::component::ActiveTheme;
    let mut b = v_flex()
        .gap_2()
        .rounded_md()
        .p_2()
        .bg(cx.theme().primary.opacity(0.08));
    if let Some(entry) = s.policy.notice(VERSION) {
        let reason = &entry.reason[if zh() { "zh-CN" } else { "en" }];
        let title = if zh() {
            format!("当前版本 {VERSION} 已停止分发")
        } else {
            format!("Version {VERSION} has been withdrawn")
        };
        b = b
            .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
            .child(reason.clone());
        if let Some(v) = &entry.replacement
            && s.remote.is_none()
        {
            b = b.child(if zh() {
                format!("建议检查更新并升级至 {v} 或更高版本。")
            } else {
                format!("Check for updates to install {v} or later.")
            });
        }
        if s.remote.is_none() && !s.checking {
            b = b.child(h_flex().child(action(
                "withdrawn-recheck",
                t!("Check for updates").into_owned(),
                |cx| run(cx, true),
            )));
        }
    }
    if !s.msg.is_empty() {
        b = b.child(s.msg.clone());
    }
    if inline && let Some(r) = &s.remote {
        b = b.child(
            h_flex()
                .gap_2()
                .flex_wrap()
                .child(format!("{}  {}", t!("New version available"), r.version))
                .child(
                    Button::new("review")
                        .small()
                        .ghost()
                        .label(if zh() {
                            "更新说明"
                        } else {
                            "Release details"
                        })
                        .on_click(|_, w, cx| open(w, cx, false)),
                ),
        );
    }
    {
        if let Some(r) = &s.remote
            && !s.checking
        {
            if let Some(p) = &s.progress {
                b = b.child(
                    h_flex()
                        .gap_2()
                        .child(if p.preparing.load(Ordering::Relaxed) {
                            t!("Preparing update…").into_owned()
                        } else {
                            let n = p.bytes.load(Ordering::Relaxed);
                            format!(
                                "{}% · {:.1} / {:.1} MiB",
                                100 * n / r.asset.size,
                                n as f64 / 1048576.,
                                r.asset.size as f64 / 1048576.
                            )
                        })
                        .child(action("cancel", t!("Cancel download").into_owned(), |cx| {
                            let s = cx.global_mut::<State>();
                            if let Some(p) = s.progress.take() {
                                p.cancel.store(true, Ordering::Relaxed);
                                s.msg = t!("Download cancelled").into_owned()
                            }
                        })),
                );
            } else if s.ready.is_some() {
                if let Some((tabs, rules)) = s.confirm {
                    b = b
                        .child(format!(
                            "{} {tabs} · {} {rules}",
                            t!("Sessions to disconnect"),
                            t!("Forwards to stop")
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(action("cancel-restart", t!("Cancel").into_owned(), |cx| {
                                    cx.global_mut::<State>().confirm = None;
                                    cx.refresh_windows()
                                }))
                                .child(
                                    action(
                                        "confirm-restart",
                                        t!("Disconnect and restart").into_owned(),
                                        restart,
                                    )
                                    .primary(),
                                ),
                        );
                } else {
                    b = b
                        .child(
                            if s.on_exit {
                                t!("Will install on quit. Minimizing does not quit.")
                            } else {
                                t!("Update verified and ready.")
                            }
                            .into_owned(),
                        )
                        .child(
                            h_flex()
                                .gap_2()
                                .child(
                                    action(
                                        "restart",
                                        t!("Restart and install").into_owned(),
                                        restart,
                                    )
                                    .primary(),
                                )
                                .child(action(
                                    "schedule",
                                    if s.on_exit {
                                        t!("Cancel scheduled install")
                                    } else {
                                        t!("Install on quit")
                                    }
                                    .into_owned(),
                                    schedule,
                                )),
                        );
                }
            } else {
                b = b.child(
                    h_flex()
                        .gap_2()
                        .child(
                            action("download", t!("Download update").into_owned(), begin).primary(),
                        )
                        .child(action("skip", t!("Skip version").into_owned(), |cx| {
                            let s = cx.global_mut::<State>();
                            if let Some(r) = s.remote.take() {
                                s.prefs.cached = None;
                                s.download_failed = false;
                                s.prefs.skip = r.version;
                                save(s);
                                s.msg = t!("Version skipped").into_owned()
                            }
                        })),
                );
            }
        }
        if s.download_failed || s.failed {
            b = b.child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .when(s.prefs.source != Source::Github, |row| {
                        row.child(action("manual-cnb", "CNB ↗".into(), |cx| {
                            cx.open_url(CNB)
                        }))
                    })
                    .when(s.prefs.source != Source::Cnb, |row| {
                        row.child(action("manual", "GitHub ↗".into(), |cx| {
                            cx.open_url(RELEASES)
                        }))
                    }),
            );
        }
    }
    b
}

#[cfg(test)]
mod settings_tests {
    use super::{Prefs, Source};
    #[test]
    fn invalid_cached_offer_is_ignored() {
        let prefs = Prefs {
            cached: Some(super::CachedOffer {
                manifest: "{}".into(),
                signature: vec![0; 64],
                source: Source::Github,
            }),
            ..Default::default()
        };
        assert!(prefs.offer().is_none());
        assert!(prefs.due(1));
    }
    #[test]
    fn old_preferences_default_to_auto() {
        let mut prefs: Prefs =
            serde_json::from_str(r#"{"disabled":true,"beta":true,"last":50,"skip":"0.1.1"}"#)
                .unwrap();
        assert_eq!(prefs.source, Source::Auto);
        assert!(!prefs.due(50 + 86399));
        assert!(prefs.due(50 + 86400));
        let saved = serde_json::to_string(&prefs).unwrap();
        assert!(!saved.contains("beta") && !saved.contains("disabled"));
        prefs.source = Source::Cnb;
        let stored: Prefs = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(stored.source, Source::Cnb);
    }
}
