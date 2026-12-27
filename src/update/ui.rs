use super::*;
use crate::workspace::Workspace;
use gpui_kit::component::Disableable;
use gpui_kit::component::{
    Sizable, WindowExt,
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
    disabled: bool,
    beta: bool,
    source: Source,
    last: u64,
    skip: String,
}
struct State {
    owner: WeakEntity<Workspace>,
    prefs: Prefs,
    checking: bool,
    remote: Option<Release>,
    progress: Option<Arc<Progress>>,
    ready: Option<tempfile::TempDir>,
    msg: String,
    chinese: bool,
    failed: bool,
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
    let prefs = std::fs::read(root().join("updates.json"))
        .ok()
        .and_then(|b| serde_json::from_slice(&b).ok())
        .unwrap_or_default();
    let failed = std::env::var_os("WQSHELL_UPDATE_FAILED").is_some();
    cx.set_global(State {
        owner,
        prefs,
        checking: false,
        remote: None,
        progress: None,
        ready: None,
        msg: if failed {
            t!("Installation failed. Previous version restored. Download manually.")
                .into_owned()
                .into()
        } else {
            String::new()
        },
        chinese: zh(),
        failed,
    });
    cx.spawn(async move |cx| {
        cx.background_executor()
            .timer(Duration::from_secs(15))
            .await;
        loop {
            cx.update(|cx| {
                let s = cx.global::<State>();
                if !s.failed && !s.prefs.disabled && now().saturating_sub(s.prefs.last) >= 86400 {
                    run(cx, false)
                }
            });
            cx.background_executor()
                .timer(Duration::from_secs(1800))
                .await;
        }
    })
    .detach();
}
pub(crate) fn available(cx: &App) -> bool {
    cx.try_global::<State>()
        .is_some_and(|s| s.failed || s.remote.as_ref().is_some_and(|r| r.version != s.prefs.skip))
}
fn run(cx: &mut App, manual: bool) {
    let s = cx.global_mut::<State>();
    if s.checking || s.progress.is_some() || s.ready.is_some() {
        return;
    }
    let beta = s.prefs.beta;
    let source = s.prefs.source;
    s.checking = true;
    // A previous offer must not survive a failed or pending recheck.
    s.remote = None;
    s.msg.clear();
    s.failed = false;

    let task = cx
        .background_executor()
        .spawn(async move { check(beta, source) });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let s = cx.global_mut::<State>();
            s.checking = false;
            match result {
                Ok(r) => {
                    if manual {
                        s.prefs.skip.clear();
                    }
                    s.prefs.last = now();
                    save(s);
                    s.remote = r;
                    if s.remote.is_none() {
                        s.msg = t!("Up to date").into_owned()
                    }
                }
                Err(e) => s.msg = format!("{} · {e}", t!("Check failed").into_owned()),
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
    if s.progress.is_some() || s.checking {
        return;
    }
    let p = Arc::new(Progress::default());
    s.progress = Some(p.clone());
    s.msg.clear();
    let worker = p.clone();
    let task = cx
        .background_executor()
        .spawn(async move { download(&r, &worker) });
    cx.spawn(async move |cx| {
        let result = task.await;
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
            match result {
                Ok(dir) => s.ready = Some(dir),
                Err(e) => {
                    s.msg = format!(
                        "{} · {e}",
                        t!("Download or verification failed").into_owned()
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
fn restart(cx: &mut App) {
    let s = cx.global::<State>();
    if s.owner
        .upgrade()
        .is_none_or(|o| o.read(cx).update_blocked(cx))
    {
        cx.global_mut::<State>().msg=t!("Save edits, close sessions and other windows, finish transfers and stop forwarding first.").into_owned();
    } else if let Some(dir) = &s.ready {
        match install::start(dir.path()) {
            Ok(()) => {
                let _ = cx.global_mut::<State>().ready.take().unwrap().keep();
                cx.quit();
                return;
            }
            Err(e) => cx.global_mut::<State>().msg = e.to_string(),
        }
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
pub(crate) fn preferences(cx: &App) -> impl IntoElement + use<> {
    use gpui_kit::component::{ActiveTheme, switch::Switch};
    let Some(s) = cx.try_global::<State>() else {
        return div().into_any_element();
    };
    let mut panel = v_flex()
        .w_full()
        .rounded_lg()
        .bg(cx.theme().muted)
        .p_3()
        .gap_2()
        .text_sm()
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(t!("Check daily for updates"))
                .child(
                    Switch::new("update-daily")
                        .small()
                        .checked(!s.prefs.disabled)
                        .on_click(|on, _, cx| {
                            let s = cx.global_mut::<State>();
                            s.prefs.disabled = !*on;
                            save(s);
                            cx.refresh_windows()
                        }),
                ),
        )
        .child(
            h_flex()
                .items_center()
                .justify_between()
                .child(if zh() {
                    "更新来源"
                } else {
                    "Update source"
                })
                .child(
                    h_flex().gap_1().children(
                        [
                            (Source::Auto, if zh() { "自动" } else { "Auto" }),
                            (Source::Cnb, if zh() { "CNB 国内" } else { "CNB" }),
                            (Source::Github, "GitHub"),
                        ]
                        .into_iter()
                        .map(|(source, label)| {
                            Button::new(label)
                                .small()
                                .label(label)
                                .when(source == s.prefs.source, |b| b.primary())
                                .disabled(s.checking || s.progress.is_some() || s.ready.is_some())
                                .on_click(move |_, _, cx| {
                                    let s = cx.global_mut::<State>();
                                    if s.prefs.source == source {
                                        return;
                                    }
                                    s.prefs.source = source;
                                    s.remote = None;
                                    s.msg.clear();
                                    s.prefs.skip.clear();
                                    s.prefs.last = 0;
                                    s.failed = false;
                                    save(s);
                                    cx.refresh_windows();
                                })
                        }),
                    ),
                ),
        )
        .when(s.prefs.source == Source::Cnb, |panel| {
            panel.child(if zh() {
                "CNB 仅提供正式版"
            } else {
                "CNB provides stable releases only"
            })
        })
        .when(s.prefs.source != Source::Cnb, |panel| {
            panel.child(
                h_flex()
                    .items_center()
                    .justify_between()
                    .child(t!("Include prereleases"))
                    .child(
                        Switch::new("update-preview")
                            .small()
                            .checked(s.prefs.beta)
                            .disabled(s.checking || s.progress.is_some() || s.ready.is_some())
                            .on_click(|on, _, cx| {
                                let s = cx.global_mut::<State>();
                                s.prefs.beta = *on;
                                s.remote = None;
                                s.prefs.skip.clear();
                                s.msg.clear();
                                s.prefs.last = 0;
                                save(s);
                                cx.refresh_windows()
                            }),
                    ),
            )
        });
    if s.checking {
        panel = panel.child(t!("Checking for updates…"))
    } else if let Some(r) = &s.remote
        && r.version != s.prefs.skip
    {
        panel = panel.child(format!("{}  {}", t!("New version available"), r.version))
    } else if !s.msg.is_empty() {
        panel = panel.child(s.msg.clone())
    }
    panel.into_any_element()
}
pub(crate) fn buttons() -> impl IntoElement {
    h_flex()
        .gap_2()
        .child(
            Button::new("updates")
                .small()
                .primary()
                .label(t!("Check for updates").into_owned())
                .on_click(|_, w, cx| {
                    run(cx, true);
                    open(w, cx, false)
                }),
        )
        .child(
            Button::new("notes")
                .small()
                .outline()
                .label(t!("Release notes").into_owned())
                .on_click(|_, w, cx| open(w, cx, true)),
        )
}
pub(crate) fn shortcut() -> Button {
    Button::new("new-version")
        .small()
        .primary()
        .label(t!("View software update").into_owned())
        .on_click(|_, w, cx| open(w, cx, false))
}
fn open(w: &mut Window, cx: &mut App, history: bool) {
    cx.global_mut::<State>().chinese = zh();
    w.open_dialog(cx, move |d, _, _| {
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
    let busy = s.checking || s.progress.is_some() || s.ready.is_some();
    let mut b = v_flex()
        .gap_3()
        .text_sm()
        .child(format!("WqShell {VERSION}"));
    if !history {
        if !busy {
            b = b.child(action("check", t!("Check again").into_owned(), |cx| {
                run(cx, true)
            }));
        }
        if s.checking {
            b = b.child(t!("Checking…").into_owned())
        }
        if !s.msg.is_empty() {
            b = b.child(s.msg.clone())
        }
    }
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
                        VERSION.into()
                    } else {
                        format!("→ {}", s.remote.as_ref().unwrap().version)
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
        if let Some(r) = &s.remote
            && !s.checking
        {
            if let Some(p) = &s.progress {
                b = b.child(
                    h_flex()
                        .gap_2()
                        .child(format!(
                            "{}%",
                            100 * p.bytes.load(Ordering::Relaxed) / r.asset.size
                        ))
                        .child(action("cancel", t!("Cancel download").into_owned(), |cx| {
                            let s = cx.global_mut::<State>();
                            if let Some(p) = s.progress.take() {
                                p.cancel.store(true, Ordering::Relaxed);
                                s.msg = t!("Download cancelled").into_owned()
                            }
                        })),
                );
            } else if s.ready.is_some() {
                b = b
                    .child(
                        t!("Verified. Restarting will quit the app and install the update.")
                            .into_owned(),
                    )
                    .child(
                        action("restart", t!("Restart and install").into_owned(), restart)
                            .primary(),
                    );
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
                                s.prefs.skip = r.version;
                                save(s);
                                s.msg = t!("Version skipped").into_owned()
                            }
                        })),
                );
            }
        }
        if s.prefs.source != Source::Github {
            b = b.child(action(
                "manual-cnb",
                if zh() {
                    "从 CNB 下载".into()
                } else {
                    "Download on CNB".into()
                },
                |cx| cx.open_url(CNB),
            ));
        }
        if s.prefs.source != Source::Cnb {
            b = b.child(action(
                "manual",
                t!("Download on GitHub").into_owned(),
                |cx| cx.open_url(RELEASES),
            ));
        }
    }
    b
}

#[cfg(test)]
mod settings_tests {
    use super::{Prefs, Source};
    #[test]
    fn old_preferences_default_to_auto() {
        let mut prefs: Prefs =
            serde_json::from_str(r#"{"disabled":true,"beta":true,"last":50,"skip":"0.1.1"}"#)
                .unwrap();
        assert_eq!(prefs.source, Source::Auto);
        assert!(prefs.disabled && prefs.beta);
        prefs.source = Source::Cnb;
        let stored: Prefs = serde_json::from_slice(&serde_json::to_vec(&prefs).unwrap()).unwrap();
        assert_eq!(stored.source, Source::Cnb);
    }
}
