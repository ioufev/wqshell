use gpui_kit::{App, Global, KeyBinding, Menu, MenuItem, Window, actions};
use objc2::MainThreadMarker;
use objc2_app_kit::NSApplication;

use crate::{i18n::t, shortcuts::OpenSettings};

actions!(
    wqshell_macos,
    [About, Hide, HideOthers, ShowAll, Quit, Minimize, Zoom]
);

struct MenuInstalled;
impl Global for MenuInstalled {}

pub fn init(cx: &mut App) {
    cx.set_global(MenuInstalled);
    cx.bind_keys([
        KeyBinding::new("cmd-h", Hide, None),
        KeyBinding::new("cmd-alt-h", HideOthers, None),
        KeyBinding::new("cmd-q", Quit, None),
        KeyBinding::new("cmd-m", Minimize, None),
    ]);
    cx.on_action(|_: &About, cx| {
        if let Some(handle) = cx
            .active_window()
            .or_else(|| cx.windows().into_iter().next())
        {
            cx.defer(move |cx| {
                let _ = handle.update(cx, |_, window, cx| {
                    crate::settings_dialog::open_about(window, cx);
                });
            });
        } else if let Some(main_thread) = MainThreadMarker::new() {
            NSApplication::sharedApplication(main_thread).orderFrontStandardAboutPanel(None);
        }
    });
    cx.on_action(|_: &Hide, cx| cx.hide());
    cx.on_action(|_: &HideOthers, cx| cx.hide_other_apps());
    cx.on_action(|_: &ShowAll, cx| cx.unhide_other_apps());
    cx.on_action(|_: &Quit, cx| cx.quit());
    cx.on_action(|_: &Minimize, cx| with_active_window(cx, Window::minimize_window));
    cx.on_action(|_: &Zoom, cx| with_active_window(cx, Window::zoom_window));
    refresh(cx);
}

fn with_active_window(cx: &mut App, action: impl FnOnce(&Window) + 'static) {
    if let Some(handle) = cx.active_window() {
        cx.defer(move |cx| {
            let _ = handle.update(cx, |_, window, _| action(window));
        });
    }
}

pub(crate) fn refresh(cx: &App) {
    if cx.try_global::<MenuInstalled>().is_none() {
        return;
    }
    cx.set_menus([
        Menu::new("wqshell").items([
            MenuItem::action(t!("About wqshell"), About),
            MenuItem::separator(),
            MenuItem::action(t!("Settings"), OpenSettings),
            MenuItem::separator(),
            MenuItem::action(t!("Hide wqshell"), Hide),
            MenuItem::action(t!("Hide others"), HideOthers),
            MenuItem::action(t!("Show all"), ShowAll),
            MenuItem::separator(),
            MenuItem::action(t!("Quit wqshell"), Quit),
        ]),
        Menu::new(t!("Window")).items([
            MenuItem::action(t!("Minimize window"), Minimize),
            MenuItem::action(t!("Zoom window"), Zoom),
        ]),
    ]);
    if let Some(main_thread) = MainThreadMarker::new() {
        let app = NSApplication::sharedApplication(main_thread);
        let windows = app
            .mainMenu()
            .and_then(|bar| bar.itemAtIndex(1))
            .and_then(|item| item.submenu());
        app.setWindowsMenu(windows.as_deref());
    }
}
