use super::*;
use crate::workspace::Workspace;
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
fn tr(a: &'static str, b: &'static str) -> &'static str {
    if zh() { a } else { b }
}
#[derive(Default, serde::Serialize, Deserialize)]
#[serde(default)]
struct Prefs {
    disabled: bool,
    beta: bool,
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
            tr(
                "安装失败，已返回原版本。请手动下载。",
                "Installation failed. Previous version restored. Download manually.",
            )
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
    s.checking = true;
    s.msg.clear();
    s.failed = false;
    if manual {
        s.prefs.skip.clear()
    }
    s.prefs.last = now();
    save(s);
    let task = cx.background_executor().spawn(async move { check(beta) });
    cx.spawn(async move |cx| {
        let result = task.await;
        cx.update(|cx| {
            let s = cx.global_mut::<State>();
            s.checking = false;
            match result {
                Ok(r) => {
                    s.remote = r;
                    if s.remote.is_none() {
                        s.msg = tr("已是最新版本", "Up to date").into()
                    }
                }
                Err(e) => s.msg = format!("{} · {e}", tr("检查失败", "Check failed")),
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
                        tr("下载或校验失败", "Download or verification failed")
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
        cx.global_mut::<State>().msg=tr("请先保存编辑，关闭所有会话和其他窗口，完成传输并停止转发。","Save edits, close sessions and other windows, finish transfers and stop forwarding first.").into();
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
fn action(id: &'static str, label: &'static str, f: fn(&mut App)) -> Button {
    Button::new(id)
        .small()
        .outline()
        .label(label)
        .on_click(move |_, _, cx| {
            f(cx);
            cx.refresh_windows()
        })
}
pub(crate) fn buttons() -> impl IntoElement {
    h_flex()
        .gap_2()
        .child(
            Button::new("updates")
                .small()
                .outline()
                .label(tr("检查更新", "Check for updates"))
                .on_click(|_, w, cx| {
                    run(cx, true);
                    open(w, cx, false)
                }),
        )
        .child(
            Button::new("notes")
                .small()
                .outline()
                .label(tr("更新日志", "Release notes"))
                .on_click(|_, w, cx| open(w, cx, true)),
        )
}
pub(crate) fn shortcut() -> Button {
    Button::new("new-version")
        .small()
        .primary()
        .label(tr("查看软件更新", "View software update"))
        .on_click(|_, w, cx| open(w, cx, false))
}
fn open(w: &mut Window, cx: &mut App, history: bool) {
    cx.global_mut::<State>().chinese = zh();
    w.open_dialog(cx, move |d, _, _| {
        d.title(if history {
            tr("更新日志", "Release notes")
        } else {
            tr("软件更新", "Software update")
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
        b = b.child(
            h_flex()
                .gap_2()
                .child(action(
                    "auto",
                    if s.prefs.disabled {
                        tr("每日检查 · 关", "Daily checks · Off")
                    } else {
                        tr("每日检查 · 开", "Daily checks · On")
                    },
                    |cx| {
                        let s = cx.global_mut::<State>();
                        s.prefs.disabled = !s.prefs.disabled;
                        save(s)
                    },
                ))
                .when(!busy, |b| {
                    b.child(action(
                        "beta",
                        if s.prefs.beta {
                            tr("含预发布版", "Include previews")
                        } else {
                            tr("仅正式版", "Stable only")
                        },
                        |cx| {
                            let s = cx.global_mut::<State>();
                            s.prefs.beta = !s.prefs.beta;
                            s.remote = None;
                            run(cx, true)
                        },
                    ))
                    .child(action(
                        "check",
                        tr("重新检查", "Check again"),
                        |cx| run(cx, true),
                    ))
                }),
        );
        if s.checking {
            b = b.child(tr("正在检查…", "Checking…"))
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
                        if s.chinese { "English" } else { "简体中文" },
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
                        .child(action(
                            "cancel",
                            tr("取消下载", "Cancel download"),
                            |cx| {
                                let s = cx.global_mut::<State>();
                                if let Some(p) = s.progress.take() {
                                    p.cancel.store(true, Ordering::Relaxed);
                                    s.msg = tr("下载已取消", "Download cancelled").into()
                                }
                            },
                        )),
                );
            } else if s.ready.is_some() {
                b = b
                    .child(tr(
                        "校验通过。重启将退出当前应用并安装更新。",
                        "Verified. Restarting will quit the app and install the update.",
                    ))
                    .child(
                        action("restart", tr("重启并安装", "Restart and install"), restart)
                            .primary(),
                    );
            } else {
                b = b.child(
                    h_flex()
                        .gap_2()
                        .child(
                            action("download", tr("下载更新", "Download update"), begin).primary(),
                        )
                        .child(action("skip", tr("跳过此版本", "Skip version"), |cx| {
                            let s = cx.global_mut::<State>();
                            if let Some(r) = s.remote.take() {
                                s.prefs.skip = r.version;
                                save(s);
                                s.msg = tr("已跳过此版本", "Version skipped").into()
                            }
                        })),
                );
            }
        }
        b = b.child(action(
            "manual",
            tr("前往 GitHub 手动下载", "Download on GitHub"),
            |cx| cx.open_url(RELEASES),
        ));
    }
    b
}
