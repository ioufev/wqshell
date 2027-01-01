use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::test::TestWindowExt;
use gpui_kit::{
    AppContext as _, Context, ElementId, Entity, InputEvent as _, InteractiveElement as _,
    IntoElement, Modifiers, MouseButton, MouseDownEvent, ParentElement as _, Render, ScrollDelta,
    Styled as _, TestAppContext, TestSupportExt as _, Window, component::ActiveTheme as _,
    component::Root, component::button::Button, component::h_flex, component::v_flex, div, point,
    px, size,
};
use wqshell::host_panel::HostPanel;
use wqshell::i18n::Language;
use wqshell::settings::{Appearance, Settings};
use wqshell::settings_dialog;
use wqshell::terminal::theme::TerminalScheme;
use wqshell::terminal::{Terminal, TerminalView};
use wqshell::workspace::Workspace;
use wqshell_hosts::{
    AuthMethod, Credential, CredentialKind, ForwardDirection, Host, MemorySecretStore,
    SecretStore as _, Store, credential_passphrase_key, credential_password_key,
    host_key_passphrase_key, host_password_key, key_passphrase_key,
};

// Locale is process-wide. Even tests that only click controls depend on
// stable translated widths between rendering a frame and hit testing it.
fn init_ui_test(cx: &mut TestAppContext) -> std::sync::MutexGuard<'static, ()> {
    static UI: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = UI.lock().unwrap_or_else(|e| e.into_inner());
    cx.update(gpui_kit::init);
    cx.update(|_| Language::SimplifiedChinese.apply());
    guard
}

struct TerminalLayoutHarness {
    view: Entity<TerminalView>,
}

impl Render for TerminalLayoutHarness {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        h_flex()
            .size_full()
            .items_stretch()
            .child(div().id("sidebar").w(px(280.)).h_full().test_support())
            .child(
                v_flex()
                    .flex_1()
                    .child(div().id("tab-bar").h(px(32.)).test_support())
                    .child(self.view.clone()),
            )
    }
}

struct HostPanelHarness {
    panel: Entity<HostPanel>,
    visible: Rc<Cell<bool>>,
}

impl Render for HostPanelHarness {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
            .size_full()
            .when(self.visible.get(), |this| this.child(self.panel.clone()))
    }
}

fn open_new_host(window: &mut Window, cx: &mut gpui_kit::App) {
    window.click("new-host", cx);
    window.render_frame(cx);
    window.press("down", cx);
    window.press("enter", cx);
}

fn open_host_details(cx: &mut TestAppContext, handle: gpui_kit::WindowHandle<Root>, row: &str) {
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(row.to_owned(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
}

fn release_context_menu(window: &mut Window, cx: &mut gpui_kit::App, target: &str) {
    let position = window
        .find(ElementId::Name(target.to_owned().into()))
        .bounds()
        .center();
    window.dispatch_event(
        MouseDownEvent {
            button: MouseButton::Right,
            position,
            modifiers: Modifiers::none(),
            click_count: 1,
            first_mouse: false,
        }
        .to_platform_input(),
        cx,
    );
    // The component retains its menu through a subscription cycle; clear it before teardown.
    window.remove_window();
}

struct SettingsHarness {
    language: Rc<Cell<Language>>,
    appearance: Rc<Cell<Appearance>>,
    terminal_scheme: Rc<Cell<TerminalScheme>>,
    terminal_font: Rc<RefCell<(String, u32, u32)>>,
    settings: Rc<RefCell<Settings>>,
}

impl SettingsHarness {
    fn open_settings(
        &mut self,
        _: &gpui_kit::ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let callback_language = self.language.clone();
        let callback_appearance = self.appearance.clone();
        let callback_scheme = self.terminal_scheme.clone();
        let callback_font = self.terminal_font.clone();
        let callback_settings = self.settings.clone();
        let callback_forwarding = self.settings.clone();
        let (family, size, line_height) = callback_font.borrow().clone();
        let mut next_settings = callback_settings.borrow().clone();
        next_settings.language = self.language.get();
        next_settings.appearance = self.appearance.get();
        next_settings.terminal_scheme = self.terminal_scheme.get();
        next_settings.terminal_font = family;
        next_settings.terminal_font_size = size;
        next_settings.terminal_line_height = line_height;
        settings_dialog::open(
            window,
            cx,
            next_settings,
            settings_dialog::SettingsCallbacks {
                open_forwarding: Rc::new(|_| {}),
                sync: None,
                language: Rc::new(move |value, _, cx| {
                    callback_language.set(value);
                    value.apply();
                    cx.refresh_windows();
                }),
                appearance: Rc::new(move |value, _, cx| {
                    callback_appearance.set(value);
                    cx.refresh_windows();
                }),
                scheme: Rc::new(move |value, _, cx| {
                    callback_scheme.set(value);
                    cx.refresh_windows();
                }),
                font: Rc::new(move |family, size, line_height, _, cx| {
                    *callback_font.borrow_mut() = (family, size, line_height);
                    cx.refresh_windows();
                }),
                http_forward_port: Rc::new(move |port, _, _| {
                    callback_forwarding.borrow_mut().http_forward_port = port;
                    true
                }),
                extended: Rc::new(move |next, _, cx| {
                    *callback_settings.borrow_mut() = next;
                    cx.refresh_windows();
                }),
            },
        );
    }
}

impl Render for SettingsHarness {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(
            Button::new("open-settings")
                .label("Settings")
                .on_click(cx.listener(Self::open_settings)),
        )
    }
}

#[gpui_kit::test]
fn creates_a_host_through_the_dialog(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let store_check = store.clone();
    let secrets_check = Arc::clone(&secrets);

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    let short_name_height = std::cell::Cell::new(px(0.));
    let select_all = if cfg!(target_os = "macos") {
        "cmd-a"
    } else {
        "ctrl-a"
    };
    let limit_name = "主".repeat(64);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings").is_some());
        assert!(window.try_find("new-host").is_some());
        assert!(window.try_find("new-group").is_none());
        assert!(window.try_find("credentials").is_none());
        assert!(window.try_find("import-config").is_none());
        open_new_host(window, cx);
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_some(),
            "the new-host dialog opens"
        );
        let address = window.find("host-address").bounds();
        let port = window.find("host-port").bounds();
        let username = window.find("host-username").bounds();
        short_name_height.set(window.find("host-name").bounds().size.height);
        assert_eq!(address.top(), port.top());
        assert!(address.right() < port.left());
        assert!(port.size.width >= px(100.));
        assert!(port.size.width < address.size.width / 3.);
        assert_eq!(window.find("host-port").value().as_deref(), Some("22"));
        assert!(username.top() > address.bottom());
        assert_eq!(username.left(), address.left());
        let password = window.find("host-password").bounds();
        assert_eq!(username.top(), password.top());
        assert!(username.right() < password.left());
        assert_eq!(password.right(), port.right());
        assert!(window.try_find("host-http-alias").is_none());
        window.click("host-advanced", cx);
        window.render_frame(cx);
        assert!(window.try_find("host-http-alias").is_some());
        assert!(window.try_find("host-system-icon").is_some());
        window.click("host-advanced", cx);
        window.render_frame(cx);

        // Negative case: saving with empty required fields keeps the dialog open.
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_some(),
            "empty form is rejected"
        );

        window.click("host-name", cx);
        window.input("web-1", cx);
        assert!(window.try_find("host-tests").is_some());
        window.click("host-address", cx);
        window.input("10.0.0.5", cx);
        window.click("host-port", cx);
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            cx,
        );
        window.input("10220", cx);
        window.click("host-username", cx);
        window.input("deploy", cx);
        window.click("host-password", cx);
        window.input("s3cret", cx);
        window.click("host-name", cx);
        window.press(select_all, cx);
        window.input(&limit_name, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.input("超", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("host-name").value().as_deref(),
            Some(limit_name.as_str())
        );
        let paste = if cfg!(target_os = "macos") {
            "cmd-v"
        } else {
            "ctrl-v"
        };
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("长名称".into()));
        window.press(paste, cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("host-name").value().as_deref(),
            Some(limit_name.as_str())
        );
        assert!(window.find("host-name").bounds().size.height > short_name_height.get());
        window.press(select_all, cx);
        window.input("web-1", cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_none(),
            "the dialog closes after saving"
        );
    })
    .unwrap();

    let hosts = store_check.hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].name, "web-1");
    assert_eq!(hosts[0].address, "10.0.0.5");
    assert_eq!(hosts[0].username, "deploy");
    assert_eq!(hosts[0].port, 10220);
    assert_eq!(
        secrets_check
            .get(&host_password_key(&hosts[0].id))
            .unwrap()
            .as_deref(),
        Some("s3cret"),
        "the password goes to the secret store, not the database"
    );

    // The host context menu opens details with a Connect button.
    let row_id = format!("host-{}", hosts[0].id);
    open_host_details(cx, handle, &row_id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("connect").is_some(),
            "the host detail view appears"
        );
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        window.render_frame(cx);
        release_context_menu(window, cx, &row_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_context_menu_has_no_browse_files_item(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let host = Host::new("web-1", "10.0.0.5", "deploy");
    store.save_host(&host).unwrap();
    let row_id = format!("host-{}", host.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.press("down", cx);
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_some(),
            "the third menu item is Edit, not Browse files"
        );
        assert!(window.try_find("host-tests").is_some());
        window.click("cancel", cx);
        window.render_frame(cx);
        release_context_menu(window, cx, &row_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_dialog_saves_a_private_key_passphrase(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let store_check = store.clone();
    let secrets_check = Arc::clone(&secrets);

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        open_new_host(window, cx);
        window.render_frame(cx);
        window.click("host-auth-key", cx);
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("host-name", cx);
        window.input("key-host", cx);
        window.click("host-address", cx);
        window.input("10.0.0.8", cx);
        window.click("host-username", cx);
        window.input("deploy", cx);
        assert!(window.try_find("host-key-path").is_none());
        window.click("host-choose-key", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec!["/tmp/id_ed25519".into()])
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("host-passphrase", cx);
        window.input("key-secret", cx);
        window.click("ok", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let hosts = store_check.hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(
        hosts[0].auth,
        AuthMethod::Key {
            path: "/tmp/id_ed25519".into()
        }
    );
    let host_id = hosts[0].id.clone();
    assert_eq!(
        secrets_check
            .get(&key_passphrase_key("/tmp/id_ed25519"))
            .unwrap()
            .as_deref(),
        Some("key-secret")
    );
    assert_eq!(
        secrets_check
            .get(&host_key_passphrase_key(&host_id))
            .unwrap(),
        None
    );
    assert_eq!(
        secrets_check.get(&host_password_key(&host_id)).unwrap(),
        None
    );

    open_host_details(cx, handle, &format!("host-{host_id}"));
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("edit-host", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("host-name").focused(), Some(true));
        window.input("key-host-2", cx);
        assert_eq!(
            window.find("host-name").value().as_deref(),
            Some("key-host-2")
        );
        window.click("ok", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        store_check.host(&host_id).unwrap().unwrap().name,
        "key-host-2"
    );

    assert_eq!(
        secrets_check
            .get(&key_passphrase_key("/tmp/id_ed25519"))
            .unwrap()
            .as_deref(),
        Some("key-secret"),
        "editing without a new passphrase keeps the saved value"
    );
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        release_context_menu(window, cx, &format!("host-{host_id}"));
    })
    .unwrap();
}

#[gpui_kit::test]
fn dragging_hosts_and_groups_changes_their_saved_order(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let first_group = store.create_group("A", None).unwrap();
    let second_group = store.create_group("B", None).unwrap();
    let mut first_host = Host::new("A", "first.test", "user");
    let mut second_host = Host::new("B", "second.test", "user");
    first_host.group_id = Some(first_group.id.clone());
    second_host.group_id = Some(first_group.id.clone());
    store.save_host(&first_host).unwrap();
    store.save_host(&second_host).unwrap();

    let panel_store = store.clone();
    let handle = cx.open_window(size(px(420.), px(680.)), |window, cx| {
        let panel = cx.new(|cx| {
            HostPanel::new(
                panel_store,
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            )
        });
        let harness = cx.new(|_| HostPanelHarness {
            panel,
            visible: Rc::new(Cell::new(true)),
        });
        Root::new(harness, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let first = window
            .find(ElementId::Name(format!("group-{}", first_group.id).into()))
            .bounds();
        let second = window
            .find(ElementId::Name(format!("group-{}", second_group.id).into()))
            .bounds();
        window.drag(
            second.center(),
            point(first.center().x, first.top() + px(2.)),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(store.groups().unwrap()[0].id, second_group.id);

        let first = window
            .find(ElementId::Name(format!("host-{}", first_host.id).into()))
            .bounds();
        let second = window
            .find(ElementId::Name(format!("host-{}", second_host.id).into()))
            .bounds();
        window.drag(
            first.center(),
            point(second.center().x, second.bottom() - px(2.)),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(store.hosts().unwrap()[0].id, second_host.id);

        let destination = window
            .find(ElementId::Name(format!("group-{}", second_group.id).into()))
            .bounds();
        let host = window
            .find(ElementId::Name(format!("host-{}", first_host.id).into()))
            .bounds();
        window.drag(
            host.center(),
            point(destination.center().x, destination.top() + px(2.)),
            cx,
        );
        window.render_frame(cx);
        assert_eq!(
            store.host(&first_host.id).unwrap().unwrap().group_id,
            Some(second_group.id.clone())
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn creates_a_group_through_the_dialog(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let store_check = store.clone();
    let visible = Rc::new(Cell::new(true));

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let panel = cx.new(|cx| HostPanel::new(store.clone(), secrets.clone(), window, cx));
        let harness = cx.new(|_| HostPanelHarness {
            panel,
            visible: visible.clone(),
        });
        Root::new(harness, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("host-tree-blank", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.press("down", cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("group-name").is_some());

        window.input("Production", cx);
        assert_eq!(
            window.find("group-name").value().as_deref(),
            Some("Production")
        );
        window.press("cmd-a", cx);
        window.press("backspace", cx);

        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("group-name").is_some(),
            "an empty name is rejected"
        );

        window.input("Production", cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.try_find("group-name").is_none());
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, "host-tree-blank");
    })
    .unwrap();

    let groups = store_check.groups().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "Production");
}

#[gpui_kit::test]
fn folder_context_creates_a_host_in_that_group(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let parent = store.create_group("Production", None).unwrap();
    let group = store.create_group("Web", Some(&parent.id)).unwrap();
    let group_row = format!("group-{}", group.id);
    let handle = cx.open_window(size(px(850.), px(600.)), |window, cx| {
        let view = cx.new(|cx| {
            Workspace::new(
                store.clone(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            )
        });
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(group_row.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("host-notes", cx);
        window.input("Production", cx);
        window.click("host-address", cx);
        window.input("server.example", cx);
        window.click("ok", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let host = store.hosts().unwrap().pop().unwrap();
    assert_eq!(host.name, "server.example");
    assert_eq!(host.notes, "Production");
    assert_eq!(host.group_id.as_deref(), Some(group.id.as_str()));
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, &group_row);
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_context_can_move_a_host_to_the_top_level(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let parent = store.create_group("Production", None).unwrap();
    let group = store.create_group("Web", Some(&parent.id)).unwrap();
    let mut host = Host::new("web-1", "server.example", "deploy");
    host.group_id = Some(group.id);
    store.save_host(&host).unwrap();
    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| {
            Workspace::new(
                store.clone(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            )
        });
        Root::new(view, window, cx)
    });
    let host_row = format!("host-{}", host.id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(host_row.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        for _ in 0..5 {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("move-host-group", cx);
        window.render_frame(cx);
        window.press("up", cx);
        window.press("up", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.click("ok", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let moved = store.host(&host.id).unwrap().unwrap();
    assert_eq!(moved.group_id, None);
    assert_eq!(moved.address, host.address);
    assert_eq!(moved.auth, host.auth);
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, &host_row);
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_row_context_menu_keeps_host_actions(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let host = Host::new("web-1", "192.0.2.1", "deploy");
    store.save_host(&host).unwrap();
    let row_id = format!("host-{}", host.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("tab-bar").is_some(),
            "the first host action opens a connection tab"
        );
        assert!(window.try_find("popup-menu").is_none());
        assert!(window.try_find("host-name").is_none());
        release_context_menu(window, cx, &row_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_clipboard_shortcuts_select_and_copy(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let host = Host::new("web-1", "127.0.0.1", "deploy");
    let terminal = cx.new(|_| Terminal::new(40, 10));
    terminal.update(cx, |terminal, _| {
        terminal.feed(b"hello terminal\r\nsecond line");
    });
    let terminal_check = terminal.clone();
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| TerminalView::new(host, terminal.clone(), cx));
        let harness = cx.new(|_| TerminalLayoutHarness { view });
        Root::new(harness, window, cx)
    });
    cx.update(|cx| {
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("pasted text".into()));
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("pasted text")
        );
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("terminal-view", cx);
        window.press("cmd-v", cx);
        window.press("cmd-a", cx);
        window.press("cmd-c", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("hello terminal\nsecond line")
        );

        let bounds = window.find("terminal-view").bounds();
        window.drag(
            point(bounds.left() + px(25.), bounds.top() + px(13.)),
            point(bounds.right() - px(25.), bounds.top() + px(13.)),
            cx,
        );
        window.render_frame(cx);
        window.click("terminal-selection-copy", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("hello terminal")
        );
    })
    .unwrap();

    terminal_check.update(cx, |terminal, _| {
        terminal.clear_screen();
        let (start, end) = terminal.select_all_range();
        assert_eq!(
            terminal.selected_text(start, end).as_deref(),
            Some("second line")
        );
    });
}

#[gpui_kit::test]
fn terminal_view_fills_the_remaining_tab_space(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let host = Host::new("web-1", "127.0.0.1", "deploy");

    let terminal = cx.new(|_| Terminal::new(40, 10));
    terminal.update(cx, |terminal, _| {
        terminal.feed(b"wqshell terminal ready\r\n");
    });
    let terminal_check = terminal.clone();
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| TerminalView::new(host, terminal.clone(), cx));
        let harness = cx.new(|_| TerminalLayoutHarness { view });
        Root::new(harness, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.render_frame(cx);
        window.render_frame(cx);
        let sidebar = window.find("sidebar");
        let tab_bar = window.find("tab-bar");
        let terminal = window.find("terminal-view");
        assert!(terminal.visible());
        assert_eq!(terminal.bounds().origin.x, sidebar.bounds().right());
        assert_eq!(terminal.bounds().origin.y, tab_bar.bounds().bottom());
        assert_eq!(terminal.bounds().right(), px(960.));
        assert_eq!(terminal.bounds().bottom(), px(640.));
    })
    .unwrap();

    terminal_check.update(cx, |terminal, _| {
        let size = terminal.size();
        assert!(size.columns > 40, "the grid expands to fill the view");
        assert!(size.rows > 10, "the grid expands below the tab bar");
        let term = terminal.term().lock();
        let first_line: String = term
            .renderable_content()
            .display_iter
            .take_while(|indexed| indexed.point.line.0 == 0)
            .map(|indexed| indexed.cell.c)
            .collect();
        assert!(first_line.starts_with("wqshell terminal ready"));
    });
}

#[gpui_kit::test]
fn connected_workspace_has_monitoring_connections_and_split_tools(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let host = Host::new("web-1", "203.0.113.10", "deploy");
    let store = Store::open_in_memory().unwrap();
    store.save_host(&host).unwrap();
    let terminal = cx.new(|_| Terminal::new(80, 24));
    terminal.update(cx, |terminal, _| {
        terminal.status = wqshell::terminal::TerminalStatus::Connected;
        terminal.feed(b"\x1b]0;remote-hostname\x07wqshell split terminal ready\r\n");
    });
    let terminal_view = cx.new(|cx| TerminalView::new(host.clone(), terminal.clone(), cx));

    let mut workspace_check = None;
    let (_root, cx) = cx.add_window_view(|window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                store.clone(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            workspace.insert_terminal_for_layout_test(host.clone(), terminal_view.clone(), cx);
            workspace
        });
        workspace_check = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    let workspace = workspace_check.unwrap();
    cx.simulate_resize(size(px(1100.), px(1000.)));

    cx.update(|window, cx| {
        workspace.update(cx, |workspace, cx| {
            workspace.insert_monitor_output_for_layout_test(
                "hostname=web-1\nos=Linux 6.8.0\nos_name=Ubuntu 24.04\nos_id=ubuntu\nip=10.0.0.8\nmodel=PowerEdge R650\ncpu_model=Intel Xeon\ncores=16\narch=x86_64\nuptime=90061\nload=0.10 0.20 0.30\ncpu=4.0\nmemory=1073741824 4294967296\nswap=0 2147483648\nlatency=12.5\ninterface=eth0 1048576 2097152\ninterface=eth1 4096 8192\nmount=1073741824\t53687091200\t/\nmount=1073741824\t2147483648\t/mnt/Team Share\nprocess=2048\t55.0\tjava -jar app.jar\tdeploy\t123\t123456\nprocess=1024\t82.5\tpython worker.py\n",
                cx,
            );
        });
        for _ in 0..4 {
            window.render_frame(cx);
        }
        assert_eq!(
            store.host_systems().unwrap().get(&host.id),
            Some(&("ubuntu".into(), "Ubuntu 24.04".into())),
        );
        assert_eq!(
            window.find(ElementId::Name(format!("host-os-{}", host.id).into())).label(),
            Some("Ubuntu 24.04"),
        );
        let sidebar = window.find("connection-sidebar");
        let monitor = window.find("system-monitor");
        let connections = window.find("connections-panel");
        let terminal = window.find("terminal-panel");
        let tools = window.find("tools-panel");
        assert!(monitor.visible());
        let cpu_track = window.find("monitor-usage-track-cpu").bounds();
        let resource_card = window.find("monitor-resource-card").bounds();
        assert_eq!(cpu_track.left() - resource_card.left(), px(67.));
        assert_eq!(
            window.find("monitor-usage-percent-cpu").bounds().left() - cpu_track.left(),
            px(6.)
        );
        for (track_id, total_id) in [
            ("monitor-usage-track-memory", "monitor-usage-total-memory"),
            ("monitor-usage-track-swap", "monitor-usage-total-swap"),
        ] {
            let track = window.find(track_id).bounds();
            assert_eq!(track.left(), cpu_track.left());
            assert_eq!(track.right(), cpu_track.right());
            let total = window.find(total_id).bounds();
            let resource = track_id.rsplit('-').next().unwrap();
            let percent = window.find(format!("monitor-usage-percent-{resource}")).bounds();
            let detail = window.find(format!("monitor-usage-detail-{resource}")).bounds();
            assert!(detail.left() - percent.right() >= px(8.));
            assert_eq!(cpu_track.right() - total.right(), px(6.));
            assert_eq!(resource_card.right() - track.right(), px(9.));
        }
        assert!(connections.visible());
        assert!(terminal.visible());
        let screen = window.find("terminal-screen").bounds();
        let viewport = window.find("terminal-view").bounds();
        assert_eq!(screen, terminal.bounds());
        assert_eq!(viewport.top(), screen.top());
        assert_eq!(screen.right() - viewport.right(), px(8.));
        assert_eq!(viewport.left() - screen.left(), px(1.));
        assert_eq!(screen.bottom() - viewport.bottom(), px(1.));
        assert!(tools.visible());
        assert_eq!(window.find("tab-0").label(), Some("web-1"));
        assert_eq!(monitor.bounds().origin.y, window.find("sidebar-titlebar").bounds().bottom());
        assert_eq!(monitor.bounds().bottom(), connections.bounds().origin.y);
        let split = point(connections.bounds().center().x, connections.bounds().top());
        window.drag(split, point(split.x, px(900.)), cx);
        window.render_frame(cx);
        assert!(window.find("system-monitor").bounds().size.height > px(640.));
        assert!(window.find("connections-panel").bounds().size.height >= px(240.));
        window.drag(point(split.x, window.find("connections-panel").bounds().top()), split, cx);
        window.render_frame(cx);
        assert_eq!(connections.bounds().bottom(), px(1000.));
        assert_eq!(terminal.bounds().origin.x, sidebar.bounds().right());
        assert_eq!(terminal.bounds().right(), px(1100.));
        assert!(terminal.bounds().bottom() <= tools.bounds().origin.y);
        assert!(tools.bounds().origin.y > px(300.));
        assert!(tools.bounds().origin.y < px(850.));
        assert_eq!(tools.bounds().bottom(), px(1000.));
        assert!(window.try_find("copy-monitor-ip").is_some());
        assert_eq!(
            window.find("monitor-ip-address").value().as_deref(),
            Some("203.0.113.10")
        );
        assert!(window.try_find("show-system-info").is_some());
        assert!(window.try_find("refresh-monitor").is_none());
        let network_card = window.find("monitor-interface-card").bounds();
        let interface = window.find("monitor-interface-select").bounds();
        let history = window.find("network-history").bounds();
        let latency = window.find("network-latency-history").bounds();
        let download = window.find("network-traffic-history").bounds();
        let upload = window.find("network-upload-history").bounds();
        assert!(interface.bottom() <= latency.top());
        assert!(latency.bottom() <= download.top());
        assert!(download.bottom() <= upload.top());
        assert_eq!(interface.right(), history.right());
        assert!(history.bottom() <= network_card.bottom());
        assert!(window.try_find(("monitor-mount", 0usize)).is_some());
        let mount_path = window.find(("monitor-mount-path", 0usize)).bounds();
        let mount_bar = window.find(("monitor-mount-usage", 0usize)).bounds();
        assert!((mount_path.center().y - mount_bar.center().y).as_f32().abs() <= 1.);
        assert!(mount_path.right() < mount_bar.left());
        let divider = window.find("monitor-mount-column-divider").bounds().center();
        window.drag(divider, point(divider.x + px(40.), divider.y), cx);
        window.render_frame(cx);
        let wider_path = window.find(("monitor-mount-path", 0usize)).bounds();
        let narrower_bar = window.find(("monitor-mount-usage", 0usize)).bounds();
        assert!(wider_path.size.width > mount_path.size.width + px(24.));
        assert_eq!(narrower_bar.right(), mount_bar.right());
        assert!(window.try_find("monitor-process-header").is_some());
        assert!(window.try_find("process-cpu-0").is_some());
        assert_eq!(
            window.find("monitor-open-processes").bounds().left(),
            window.find(("monitor-process-name", 0usize)).bounds().left(),
        );
        for (header, cell) in [
            (
                window.find("monitor-sort-memory").bounds(),
                window.find(("monitor-process-memory", 0usize)).bounds(),
            ),
            (
                window.find("monitor-sort-cpu").bounds(),
                window.find("process-cpu-0").bounds(),
            ),
        ] {
            assert_eq!(header.left(), cell.left());
            assert_eq!(header.size.width, cell.size.width);
        }
        assert_eq!(window.find(("monitor-process-name", 0usize)).label(), Some("java -jar app.jar"));
        window.click("monitor-sort-cpu", cx);
        window.click("monitor-sort-cpu", cx);
        assert_eq!(window.find(("monitor-process-name", 0usize)).label(), Some("python worker.py"));
        window.click("monitor-sort-memory", cx);
        assert_eq!(window.find(("monitor-process-name", 0usize)).label(), Some("java -jar app.jar"));
        assert!(window.try_find("processes-panel").is_none());
        window.click("terminal-tools-toggle", cx);
        assert!(window.try_find("tools-panel").is_none());
        window.double_click(("monitor-process-name", 0usize), cx);
        window.render_frame(cx);
        assert!(window.find("process-details").visible());
        assert!(window.try_find("tools-panel").is_none());
        window.press("escape", cx);
        window.click_at("monitor-process-card", point(px(4.), px(4.)), cx);
        assert!(window.try_find("tools-panel").is_none());
        window.click("monitor-open-processes", cx);
        assert!(window.find("processes-panel").visible());
        assert!(
            window.find("monitor-process-header").bounds().origin.y
                < window.find("network-history").bounds().origin.y
        );
        assert!(window.try_find("system-info-preview").is_none());
        window.click("copy-monitor-ip", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("203.0.113.10")
        );

        Language::English.apply();
        assert!(window.try_find("monitor-diagnostics").is_none());
        for card in ["monitor-resource-card", "network-history"] {
            window.click(card, cx);
            window.render_frame(cx);
            assert!(window.try_find("monitor-body").is_none());
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(window.try_find("monitor-body").is_some(), "{card}");
            if card == "monitor-resource-card" {
                use wqshell::settings::Appearance;
                window.click("5 min", cx);
                window.click("pause-monitor", cx);
                window.render_frame(cx);
                for (language, appearance, state) in [
                    (Language::English, Appearance::Light, "300 s · Paused"),
                    (Language::SimplifiedChinese, Appearance::Dark, "300 s · 已暂停"),
                ] {
                    language.apply();
                    appearance.apply(window, cx);
                    window.render_frame(cx);
                    if appearance == Appearance::Dark {
                        let grip = window.find("detail-resize").bounds().center();
                        window.drag(grip, gpui_kit::point(grip.x - px(42.), grip.y - px(50.)), cx);
                        window.render_frame(cx);
                        assert!(window.find("monitor-body").bounds().size.width < px(716.));
                    }
                    let before = window.find("monitor-body").bounds();
                    assert_eq!(window.find("monitor-body").value().as_deref(), Some(state));
                    window.click("monitor-diagnostics", cx);
                    window.render_frame(cx);
                    assert!(window.find("check-again").visible());
                    assert!(window.try_find("pause-monitor").is_none());
                    assert_eq!(window.find("monitor-body").bounds(), before);
                    window.click("diagnostics-back", cx);
                    window.render_frame(cx);
                    assert!(window.find("pause-monitor").visible());
                    assert_eq!(window.find("monitor-body").bounds(), before);
                    assert_eq!(window.find("monitor-body").value().as_deref(), Some(state));
                }
                Language::English.apply();
                Appearance::System.apply(window, cx);
            } else {
                assert!(window.try_find("monitor-diagnostics").is_none());
            }
            gpui_kit::component::WindowExt::close_dialog(window, cx);
            window.render_frame(cx);
        }
        window.double_click("monitor-mount-columns", cx);
        window.render_frame(cx);
        assert!(window.find("disk-overview").visible());
        gpui_kit::component::WindowExt::close_dialog(window,cx);
        window.render_frame(cx);
        window.double_click(("monitor-mount", 0usize), cx);
        window.render_frame(cx);
        assert!(window.try_find("disk-overview").is_none());
        window.click("all-disks",cx);
        window.render_frame(cx);
        assert!(window.find("disk-overview").visible());
        window.render_frame(cx);
        assert!(window.try_find("monitor-body").is_some());
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        window.render_frame(cx);
        window.click("show-system-info", cx);
        window.render_frame(cx);
        assert!(window.try_find("system-info-preview").is_some());
        assert!(window.try_find("copy-system-info").is_some());
        assert!(window.try_find("system-info-done").is_none());
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some("203.0.113.10"),
            "opening the preview does not copy system information"
        );

        window.click("copy-system-info", cx);
        let system_info = concat!(
            "OS: Ubuntu 24.04\n",
            "Kernel: Linux 6.8.0\n",
            "Architecture: x86_64\n\n",
            "Host\n",
            "IP: 203.0.113.10\n",
            "Hostname: web-1\n\n",
            "Hardware\n",
            "CPU: Intel Xeon\n",
            "Logical CPUs: 16\n",
            "Total memory: 4.0 GiB\n",
            "Machine model: PowerEdge R650\n\n",
            "Runtime\n",
            "Uptime: 1d 1h\n",
            "Load average: 0.10, 0.20, 0.30\n",
            "Memory: 1.0 GiB / 4.0 GiB"
        );
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(system_info)
        );
        assert!(window.try_find("system-info-preview").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("system-info-preview").is_none());
        Language::SimplifiedChinese.apply();
        window.click("show-system-info", cx);
        window.click("copy-system-info", cx);
        let translated = cx.read_from_clipboard().and_then(|item| item.text()).unwrap();
        assert!(translated.contains("操作系统：Ubuntu 24.04"));
        assert!(translated.contains("逻辑处理器：16"));
        window.press("escape", cx);
        Language::English.apply();
    });

    let (divider_x, divider_y) = cx.update(|window, _| {
        let sidebar = window.find("connection-sidebar");
        let monitor = window.find("system-monitor");
        (
            sidebar.bounds().origin.x + px(100.),
            monitor.bounds().bottom(),
        )
    });
    cx.simulate_mouse_down(
        point(divider_x, divider_y - px(1.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        point(divider_x, divider_y + px(6.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_move(
        point(divider_x, divider_y + px(60.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.simulate_mouse_up(
        point(divider_x, divider_y + px(60.)),
        MouseButton::Left,
        Modifiers::none(),
    );
    cx.update(|window, cx| {
        for _ in 0..4 {
            window.render_frame(cx);
        }
        let monitor = window.find("system-monitor");
        let connections = window.find("connections-panel");
        assert!(monitor.bounds().bottom() >= divider_y + px(40.));
        assert_eq!(monitor.bounds().bottom(), connections.bounds().origin.y);
        assert_eq!(connections.bounds().bottom(), px(1000.));
    });

    terminal.update(cx, |terminal, _| {
        assert!(terminal.size().columns > 80);
        assert!(terminal.size().rows > 10);
        let content: String = terminal
            .term()
            .lock()
            .renderable_content()
            .display_iter
            .take_while(|indexed| indexed.point.line.0 == 0)
            .map(|indexed| indexed.cell.c)
            .collect();
        assert!(content.starts_with("wqshell split terminal ready"));
    });
    cx.update(|window, cx| {
        let bounds = window.find("terminal-view").bounds();
        window.drag(
            point(bounds.left() + px(25.), bounds.top() + px(13.)),
            point(bounds.left() + px(260.), bounds.top() + px(13.)),
            cx,
        );
        window.render_frame(cx);
        window.click("terminal-selection-paste", cx);
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-panel").is_none());
        assert!(terminal_view.read(cx).focus_handle().is_focused(window));
        window.press("tab", cx);
        assert!(terminal_view.read(cx).focus_handle().is_focused(window));
        window.press("shift-tab", cx);
        assert!(terminal_view.read(cx).focus_handle().is_focused(window));
    });
    cx.update(|window, cx| {
        window.click("tool-command", cx);
        window.render_frame(cx);
        assert!(window.try_find("command-history-search").is_some());
        assert!(window.try_find("remote-command-bar").is_none());
        let bounds = window.find("terminal-view").bounds();
        window.drag(
            point(bounds.left() + px(25.), bounds.top() + px(13.)),
            point(bounds.left() + px(260.), bounds.top() + px(13.)),
            cx,
        );
        window.render_frame(cx);
        window.click("terminal-selection-paste", cx);
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(terminal_view.read(cx).focus_handle().is_focused(window));
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        let bounds = window.find("connection-sidebar").bounds();
        if bounds.size.width < px(248.) {
            assert!(window.try_find(("monitor-process-user", 0usize)).is_none());
            let divider = point(bounds.right(), bounds.top() + px(100.));
            window.drag(divider, divider + point(px(100.), px(0.)), cx);
            window.render_frame(cx);
            window.render_frame(cx);
        }
    });
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(
            window.find("connection-sidebar").bounds().size.width >= px(248.),
            "after drag {:?}",
            window.find("connection-sidebar").bounds()
        );
        assert_eq!(
            window.find(("monitor-process-user", 0usize)).label(),
            Some("deploy")
        );
    });
}

#[gpui_kit::test]
fn settings_offer_system_light_and_dark_appearance(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let mut workspace_check = None;
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let workspace = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        workspace_check = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    let workspace = workspace_check.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let settings_button = window.try_find("settings").expect("settings button exists");
        assert!(settings_button.visible(), "settings button is visible");
        assert!(settings_button.bounds().size.width > px(0.));
        assert!(settings_button.bounds().size.height > px(0.));
        window.click("settings", cx);
    })
    .unwrap();

    let settings_window = cx
        .windows()
        .into_iter()
        .find(|window| *window != handle.into())
        .unwrap();
    cx.update_window(settings_window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("appearance-system").is_some());
        assert!(window.try_find("appearance-light").is_some());
        assert!(window.try_find("appearance-dark").is_some());

        workspace.update(cx, |workspace, cx| {
            workspace.apply_appearance_for_layout_test(
                wqshell::settings::Appearance::Light,
                window,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(!cx.theme().is_dark());
        assert_eq!(cx.theme().primary, gpui_kit::rgb(0x2563eb).into());
        assert_eq!(
            workspace.read(cx).appearance_for_layout_test(),
            wqshell::settings::Appearance::Light
        );

        workspace.update(cx, |workspace, cx| {
            workspace.apply_appearance_for_layout_test(
                wqshell::settings::Appearance::Dark,
                window,
                cx,
            );
        });
        window.render_frame(cx);
        assert!(cx.theme().is_dark());
        assert_eq!(
            workspace.read(cx).appearance_for_layout_test(),
            wqshell::settings::Appearance::Dark
        );

        assert!(window.try_find("open-source-licenses").is_none());

        window.click("settings-appearance", cx);
        window.render_frame(cx);
        assert!(window.try_find("interface-font-size-13").is_some());
        assert!(window.try_find("interface-font-size-16").is_some());
        assert!(window.try_find("interface-font-size-18").is_none());
        for id in [
            "forwarding",
            "network",
            "route-trace",
            "command",
            "docker",
            "container-files",
        ] {
            assert!(
                window
                    .try_find(ElementId::Name(format!("show-bottom-tab-{id}").into()))
                    .is_some()
            );
        }
        for id in ["files", "transfers", "processes"] {
            assert!(
                window
                    .try_find(ElementId::Name(format!("show-bottom-tab-{id}").into()))
                    .is_none()
            );
        }

        window.click("settings-search", cx);
        window.input("no-such-preference", cx);
        window.render_frame(cx);
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(
            window
                .try_find(ElementId::Name("show-bottom-tab-network".into()))
                .is_some()
        );
        for (query, target) in [
            ("行高", "terminal-line-height"),
            ("download directory", "download-directory-label"),
        ] {
            window.click("settings-search", cx);
            window.input(query, cx);
            window.render_frame(cx);
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(window.find(target).visible(), "{query}");
            assert_ne!(window.find("settings-search").focused(), Some(true));
        }
        window.click("settings-search", cx);
        window.input("SSH 指纹", cx);
        window.render_frame(cx);
        window.press("enter", cx);
        window.render_frame(cx);
        for id in ["host-icon-style-generic", "host-icon-style-brand"] {
            assert!(window.find(ElementId::Name(id.into())).visible());
        }
        window.click("settings-network", cx);
        window.render_frame(cx);
        assert!(window.find("sync-proxy-auto").visible());
        assert!(window.find("terminal-system").visible());
        assert!(window.find("test-terminal-proxy").visible());
        assert!(window.find("test-sync-proxy").visible());
        window.click("settings-sync", cx);
        window.render_frame(cx);
        assert!(window.try_find("test-sync-proxy").is_none());
        window.render_frame(cx);
        assert!(window.find("sync-form").visible());
        assert!(window.try_find("sync-history").is_none());
        assert!(window.try_find("copy-saved-sync-password").is_none());
        assert!(window.try_find("open-connection-sync").is_none());

        window.click("settings-about", cx);
        window.render_frame(cx);
        assert!(window.try_find("wqshell-about-content").is_some());
        assert!(window.try_find("wqshell-about-icon").is_some());
        assert!(window.try_find("about-project-GPUI Kit").is_none());
        window.click("open-about-projects", cx);
        window.render_frame(cx);
        assert!(window.try_find("about-project-GPUI Kit").is_some());
        window.click("open-source-licenses", cx);
        window.render_frame(cx);
        assert!(window.find("open-source-license-projects").visible());
        assert!(window.try_find("open-source-notices").is_none());
        window.click("license-search", cx);
        window.input("apache", cx);
        window.render_frame(cx);
        assert!(window.try_find("license-project-Cascadia Mono").is_none());
        window.click("license-project-GPUI", cx);
        window.render_frame(cx);
        assert!(window.find("open-source-notices").visible());
        assert!(window.find("copy-open-source-notices").visible());
        window.click("copy-open-source-notices", cx);
        assert_eq!(
            cx.read_from_clipboard()
                .and_then(|item| item.text())
                .as_deref(),
            Some(include_str!("../vendor/gpui/LICENSE-APACHE"))
        );
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("open-source-notices").is_none());
        assert!(window.find("open-source-license-projects").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("wqshell-about-content").is_some());

        window.click("open-about-projects", cx);
        window.render_frame(cx);
        window.click("tech-fonts", cx);
        window.render_frame(cx);
        assert!(window.try_find("wqshell-about-projects").is_some());
        assert!(window.try_find("about-project-Nerd Fonts").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("wqshell-about-projects").is_none());
        assert!(window.try_find("wqshell-about-content").is_some());
        window.click("settings-general", cx);
        window.render_frame(cx);
        assert!(window.try_find("wqshell-about-content").is_none());
        assert!(window.try_find("settings-general-page").is_some());

        assert!(window.try_find("settings-done").is_none());
        window.remove_window();
    })
    .unwrap();
}

#[gpui_kit::test]
fn application_theme_provides_component_and_semantic_colors_in_both_modes(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let handle = cx.open_window(size(px(800.), px(600.)), |window, cx| {
        let store = Store::open_in_memory().unwrap();
        let secrets = Arc::new(MemorySecretStore::default());
        let workspace = cx.new(|cx| Workspace::new(store, secrets, window, cx));
        Root::new(workspace, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        for (appearance, primary, selection) in [
            (Appearance::Light, 0x2563eb, 0xeaf2ff),
            (Appearance::Dark, 0x60a5fa, 0x243850),
        ] {
            appearance.apply(window, cx);
            let expected: gpui_kit::Hsla = gpui_kit::rgb(primary).into();
            let theme = cx.theme();
            assert_eq!(theme.sidebar_accent, gpui_kit::rgb(selection).into());
            assert_eq!(theme.tokens.primary.color, expected);
            assert!(theme.selection.a >= 0.29);
            assert_eq!(theme.tokens.button_primary.color, expected);
            assert_eq!(theme.semantic_tokens().colors.ring, expected);
            assert_eq!(theme.semantic_tokens().colors.primary, expected);
            assert_eq!(
                gpui_kit::base::Theme::global(cx).tokens.colors.ring,
                expected
            );
        }
        Appearance::System.apply(window, cx);
        let primary = if cx.theme().is_dark() {
            0x60a5fa
        } else {
            0x2563eb
        };
        assert_eq!(cx.theme().primary, gpui_kit::rgb(primary).into());
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_switch_interface_language_immediately(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let language = Rc::new(Cell::new(Language::System));
    let appearance = Rc::new(Cell::new(Appearance::System));
    let terminal_scheme = Rc::new(Cell::new(TerminalScheme::WQSHELL));
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let harness = cx.new(|_| SettingsHarness {
            language: language.clone(),
            appearance: appearance.clone(),
            terminal_scheme: terminal_scheme.clone(),
            terminal_font: Rc::new(RefCell::new((
                Settings::default().terminal_font,
                Settings::default().terminal_font_size,
                Settings::default().terminal_line_height,
            ))),
            settings: Rc::new(RefCell::new(Settings::default())),
        });
        Root::new(harness, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-settings", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-language-select").is_some());
        assert_eq!(window.find("settings-general").label(), Some("常规"));

        window.click("settings-terminal-interaction", cx);
        window.render_frame(cx);
        assert_eq!(window.find("cursor-Block").label(), Some("方块"));
        let block = window.find("cursor-sample-block").bounds().size;
        let underline = window.find("cursor-sample-underline").bounds().size;
        let beam = window.find("cursor-sample-beam").bounds().size;
        assert!(block.height > underline.height && block.width > beam.width);

        window.click("settings-general", cx);
        window.render_frame(cx);
        window.click("settings-language-select", cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            language.get(),
            Language::English,
            "picker value {:?}",
            window.find("settings-language-select").value()
        );
        assert!(
            gpui_kit::base::active_focus_trap(window, cx)
                .unwrap()
                .is_focused(window)
        );
        assert_eq!(&*rust_i18n::locale(), "en");
        assert_eq!(window.find("settings-general").label(), Some("General"));

        window.click("settings-terminal-interaction", cx);
        window.render_frame(cx);
        assert_eq!(window.find("cursor-Block").label(), Some("Block"));
        assert_eq!(window.find("cursor-Underline").label(), Some("Underline"));
        assert_eq!(window.find("cursor-Beam").label(), Some("Beam"));
        window.click("settings-general", cx);
        window.render_frame(cx);
        window.click("settings-language-select", cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(language.get(), Language::SimplifiedChinese);
        assert_eq!(&*rust_i18n::locale(), "zh-CN");
        assert_eq!(window.find("settings-general").label(), Some("常规"));

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-general-page").is_none());
    })
    .unwrap();
    cx.update(|_| Language::SimplifiedChinese.apply());
}

#[gpui_kit::test]
fn terminal_color_settings_search_preview_and_reset(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let language = Rc::new(Cell::new(Language::System));
    let appearance = Rc::new(Cell::new(Appearance::System));
    let terminal_scheme = Rc::new(Cell::new(TerminalScheme::WQSHELL));
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let harness = cx.new(|_| SettingsHarness {
            language: language.clone(),
            appearance: appearance.clone(),
            terminal_scheme: terminal_scheme.clone(),
            terminal_font: Rc::new(RefCell::new((
                Settings::default().terminal_font,
                Settings::default().terminal_font_size,
                Settings::default().terminal_line_height,
            ))),
            settings: Rc::new(RefCell::new(Settings::default())),
        });
        Root::new(harness, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-settings", cx);
        assert!(gpui_kit::component::WindowExt::has_active_dialog(
            window, cx
        ));
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("settings-general-page").is_some());
        assert!(window.try_find("appearance-system").is_some());
        window.click("settings-terminal-colors", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-colors-page").is_some());
        assert!(window.try_find("terminal-scheme-list").is_some());
        assert!(window.try_find("terminal-color-preview").is_some());
        assert!(window.try_find("terminal-scheme-wqshell").is_some());
        assert!(window.try_find("terminal-scheme-ghostty").is_some());
        assert!(window.try_find("terminal-scheme-molokai").is_some());
        assert!(window.try_find("terminal-scheme-nord").is_some());

        window.click("terminal-scheme-wqshell-dark", cx);
        window.render_frame(cx);
        assert_eq!(terminal_scheme.get(), TerminalScheme::WQSHELL_DARK);
        window.click("terminal-scheme-wqshell-light", cx);
        window.render_frame(cx);
        assert_eq!(terminal_scheme.get(), TerminalScheme::WQSHELL_LIGHT);
        window.click("terminal-scheme-wqshell", cx);
        window.render_frame(cx);
        assert_eq!(terminal_scheme.get(), TerminalScheme::default());

        window.click("terminal-scheme-ghostty", cx);
        window.render_frame(cx);
        assert_eq!(terminal_scheme.get(), TerminalScheme::GHOSTTY);

        window.click("terminal-scheme-search", cx);
        window.input("molokai", cx);
        window.render_frame(cx);
        assert!(window.try_find("terminal-scheme-ghostty").is_none());
        assert!(window.try_find("terminal-scheme-molokai").is_some());

        window.click("terminal-scheme-molokai", cx);
        window.render_frame(cx);
        assert_eq!(terminal_scheme.get(), TerminalScheme::MOLOKAI);
        window.click("reset-terminal-scheme", cx);
        window.render_frame(cx);
        assert_eq!(terminal_scheme.get(), TerminalScheme::default());

        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-colors-page").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_font_settings_apply_and_clamp_immediately(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let language = Rc::new(Cell::new(Language::System));
    let appearance = Rc::new(Cell::new(Appearance::System));
    let terminal_scheme = Rc::new(Cell::new(TerminalScheme::WQSHELL));
    let default = Settings::default();
    let family =
        cx.update(|cx| wqshell::settings::resolve_terminal_font(&default.terminal_font, cx));
    let fonts = cx.update(|cx| wqshell::settings::installed_monospace_fonts(&*cx));
    let terminal_font = Rc::new(RefCell::new((
        family.clone(),
        default.terminal_font_size,
        default.terminal_line_height,
    )));
    let chinese_fonts = cx.update(|cx| wqshell::settings::installed_chinese_fonts(cx));
    let settings = Rc::new(RefCell::new(Settings::default()));
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let harness = cx.new(|_| SettingsHarness {
            language: language.clone(),
            appearance: appearance.clone(),
            terminal_scheme: terminal_scheme.clone(),
            terminal_font: terminal_font.clone(),
            settings: settings.clone(),
        });
        Root::new(harness, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-settings", cx);
        window.click("settings-terminal-font", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-font-page").is_some());
        assert!(window.try_find("terminal-font-family").is_some());
        assert!(window.try_find("terminal-cjk-font-family").is_some());
        assert!(window.try_find("terminal-font-mixed-preview").is_some());
        let metrics = window.find("terminal-font-metrics").bounds();
        let size = window.find("terminal-font-size").bounds();
        let height = window.find("terminal-line-height").bounds();
        assert_eq!(size.top(), height.top());
        assert_eq!(size.left(), metrics.left());
        assert_eq!(height.right(), metrics.right());
        assert_eq!(metrics.size.width, px(300.));
        for id in ["terminal-font-size", "terminal-line-height"] {
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).focused(), Some(true));
            window.click("terminal-font-metrics", cx);
            window.render_frame(cx);
            assert_eq!(window.find(id).focused(), Some(false));
        }
        for key in ["enter", "escape"] {
            window.click("terminal-font-size", cx);
            window.render_frame(cx);
            window.press(key, cx);
            window.render_frame(cx);
            assert_eq!(window.find("terminal-font-size").focused(), Some(false));
        }
        assert!(window.try_find("terminal-font-size").is_some());
        assert!(window.try_find("terminal-line-height").is_some());
        assert!(window.try_find("terminal-font-preview").is_some());
    })
    .unwrap();
    cx.run_until_parked();

    if fonts.len() > 1 {
        let index = fonts.iter().position(|font| font == &family).unwrap();
        let (key, next) = if index + 1 < fonts.len() {
            ("down", index + 1)
        } else {
            ("up", index - 1)
        };
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("terminal-font-family", cx);
            window.press(key, cx);
            assert_eq!(
                window.find("terminal-font-preview").label(),
                Some(fonts[next].as_str())
            );
            assert_eq!(terminal_font.borrow().0, family);
            window.press("escape", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert_eq!(
                window.find("terminal-font-preview").label(),
                Some(family.as_str())
            );
            assert!(
                gpui_kit::base::active_focus_trap(window, cx)
                    .unwrap()
                    .is_focused(window)
            );
            window.click("terminal-font-family", cx);
            window.render_frame(cx);
            window.click("terminal-font-metrics", cx);
            window.render_frame(cx);
            assert!(
                gpui_kit::base::active_focus_trap(window, cx)
                    .unwrap()
                    .is_focused(window)
            );
        })
        .unwrap();
    }

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("terminal-font-size", cx);
        window.press("cmd-a", cx);
        window.input("999", cx);
        window.click("terminal-line-height", cx);
        window.press("cmd-a", cx);
        window.input("0.20", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, _, _| {
        let current = terminal_font.borrow();
        assert_eq!(current.0, family);
        assert_eq!(current.1, wqshell::settings::MAX_TERMINAL_FONT_SIZE);
        assert_eq!(current.2, wqshell::settings::MIN_TERMINAL_LINE_HEIGHT);
    })
    .unwrap();

    if !chinese_fonts.is_empty() {
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("terminal-cjk-font-family", cx);
            window.render_frame(cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        assert!(
            settings
                .borrow()
                .terminal_cjk_font
                .as_ref()
                .is_some_and(|font| chinese_fonts.contains(font))
        );
        assert_eq!(terminal_font.borrow().0, family);
    }

    if fonts.len() > 1 {
        cx.update_window(handle.into(), |_, window, cx| {
            window.click("terminal-font-family", cx);
            window.render_frame(cx);
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, _, _| {
            assert_ne!(terminal_font.borrow().0, family);
        })
        .unwrap();
    }
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("reset-terminal-font", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("terminal-font-preview").label(),
            Some(family.as_str())
        );
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        *terminal_font.borrow(),
        (
            family,
            default.terminal_font_size,
            default.terminal_line_height
        )
    );
    assert_eq!(
        settings.borrow().terminal_cjk_font,
        default.terminal_cjk_font
    );
    cx.update_window(handle.into(), |_, window, cx| {
        window.within("dialog-close").click("close", cx);
    })
    .unwrap();
    cx.run_until_parked();
}

#[gpui_kit::test]
fn terminal_font_changes_refresh_open_and_new_sessions(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let family = cx.update(|cx| {
        wqshell::settings::resolve_terminal_font(&Settings::default().terminal_font, cx)
    });
    let alpha = Host::new("alpha", "127.0.0.1", "deploy");
    let beta = Host::new("beta", "127.0.0.2", "deploy");
    let gamma = Host::new("gamma", "127.0.0.3", "deploy");
    let alpha_view =
        cx.new(|cx| TerminalView::new(alpha.clone(), cx.new(|_| Terminal::new(80, 24)), cx));
    let beta_view =
        cx.new(|cx| TerminalView::new(beta.clone(), cx.new(|_| Terminal::new(80, 24)), cx));
    let gamma_view =
        cx.new(|cx| TerminalView::new(gamma.clone(), cx.new(|_| Terminal::new(80, 24)), cx));
    let mut workspace_check = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            workspace.insert_terminal_for_layout_test(alpha, alpha_view.clone(), cx);
            workspace.insert_terminal_for_layout_test(beta, beta_view.clone(), cx);
            workspace
        });
        workspace_check = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    let workspace = workspace_check.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        workspace.update(cx, |workspace, cx| {
            workspace.apply_terminal_font_for_layout_test(family.clone(), 19, 165, cx);
        });
        assert_eq!(
            workspace.read(cx).terminal_font_for_layout_test(),
            (family.as_str(), 19, 165)
        );
        assert_eq!(
            alpha_view.read(cx).terminal_font_for_layout_test(),
            (family.as_str(), 19, 165)
        );
        assert_eq!(
            beta_view.read(cx).terminal_font_for_layout_test(),
            (family.as_str(), 19, 165)
        );

        workspace.update(cx, |workspace, cx| {
            workspace.insert_terminal_for_layout_test(gamma, gamma_view.clone(), cx);
        });
        assert_eq!(
            gamma_view.read(cx).terminal_font_for_layout_test(),
            (family.as_str(), 19, 165)
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn workspace_starts_with_saved_appearance_and_terminal_scheme(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let settings = Settings {
        language: Language::System,
        appearance: Appearance::Dark,
        terminal_scheme: TerminalScheme::MOLOKAI,
        ..Settings::default()
    };
    let mut workspace_check = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| {
            Workspace::new_with_settings(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                settings,
                window,
                cx,
            )
        });
        workspace_check = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    let workspace = workspace_check.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(cx.theme().is_dark());
        assert_eq!(
            workspace.read(cx).appearance_for_layout_test(),
            Appearance::Dark
        );
        assert_eq!(
            workspace.read(cx).terminal_scheme_for_layout_test(),
            TerminalScheme::MOLOKAI
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn settings_scroll_and_fit_at_the_minimum_window_size(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let handle = cx.open_window(size(px(720.), px(480.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("settings", cx);
    })
    .unwrap();

    let settings_window = cx
        .windows()
        .into_iter()
        .find(|window| *window != handle.into())
        .unwrap();
    cx.update_window(settings_window, |_, window, cx| {
        Language::English.apply();
        window.render_frame(cx);
        let content = window.try_find("settings-content").unwrap();
        assert!(content.visible(), "content bounds: {:?}", content.bounds());
        for id in [
            "settings-language-select",
            "appearance-system",
            "appearance-light",
            "appearance-dark",
        ] {
            let option = window.find(id);
            assert!(option.visible(), "{id}");
            assert!(option.bounds().size.height <= px(32.), "{id}");
            assert!(
                option.bounds().right() <= content.bounds().right() + px(1.),
                "{id}"
            );
        }
        let language_picker = window.find("settings-language-select").bounds();
        let light = window.find("appearance-light").bounds();
        assert_eq!(language_picker.left(), light.left());
        assert!(language_picker.bottom() <= light.top());
        assert!(window.try_find("settings-accent-options").is_none());
        assert!(
            window
                .find("settings-keyword-highlighting")
                .bounds()
                .size
                .width
                >= px(176.)
        );
        assert!(window.try_find("export-settings").is_none());
        assert!(window.try_find("import-settings").is_none());

        window.click("settings-shortcuts", cx);
        window.render_frame(cx);
        let search = window.find("shortcut-search").bounds();
        let list = window.find("shortcut-list").bounds();
        let last_before = window.find("shortcut-row-6").bounds();
        if last_before.bottom() > list.bottom() {
            window.scroll("shortcut-list", ScrollDelta::Lines(point(0., -400.)), cx);
        }
        let last_row = window.find("shortcut-row-6");
        let last_after = last_row.bounds();
        let list_after = window.find("shortcut-list").bounds();
        assert!(last_row.visible());
        assert!(
            last_after.bottom() <= list_after.bottom() + px(1.),
            "last row {last_after:?}, list {list_after:?}"
        );
        assert_eq!(
            window.find("shortcut-search").bounds().bottom() - list_after.top(),
            search.bottom() - list.top()
        );

        window.click("settings-terminal-colors", cx);
        window.render_frame(cx);
        let preview = window.find("terminal-color-preview");
        let preview_viewport = window.find("terminal-preview-viewport");
        assert!(
            preview_viewport.visible(),
            "preview viewport bounds: {:?}",
            preview_viewport.bounds()
        );
        assert!(preview_viewport.bounds().size.height > px(0.));
        for index in 0..16 {
            let swatch = window.find(format!("terminal-ansi-{index}"));
            assert!(swatch.bounds().left() >= preview.bounds().left());
            assert!(swatch.bounds().right() <= preview.bounds().right() + px(1.));
        }
        let relative_top = |window: &Window, id: &str| {
            window.find(id.to_owned()).bounds().top()
                - window.find("settings-layout").bounds().top()
        };
        let search_top = relative_top(window, "terminal-scheme-search");
        let preview_top = relative_top(window, "terminal-preview-viewport");
        let first_top = relative_top(window, "terminal-scheme-wqshell");
        window.scroll(
            "terminal-scheme-list",
            ScrollDelta::Lines(point(0., -4.)),
            cx,
        );
        assert!(relative_top(window, "terminal-scheme-wqshell") < first_top);
        assert_eq!(relative_top(window, "terminal-scheme-search"), search_top);
        assert_eq!(
            relative_top(window, "terminal-preview-viewport"),
            preview_top
        );

        window.press("escape", cx);
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_scheme_changes_refresh_every_open_terminal(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let alpha = Host::new("alpha", "127.0.0.1", "deploy");
    let beta = Host::new("beta", "127.0.0.2", "deploy");
    let alpha_terminal = cx.new(|_| Terminal::new(80, 24));
    let beta_terminal = cx.new(|_| Terminal::new(80, 24));
    let alpha_view = cx.new(|cx| TerminalView::new(alpha.clone(), alpha_terminal.clone(), cx));
    let beta_view = cx.new(|cx| TerminalView::new(beta.clone(), beta_terminal.clone(), cx));
    let mut workspace_check = None;
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            workspace.insert_terminal_for_layout_test(alpha, alpha_view, cx);
            workspace.insert_terminal_for_layout_test(beta, beta_view, cx);
            workspace
        });
        workspace_check = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    let workspace = workspace_check.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        workspace.update(cx, |workspace, cx| {
            workspace.apply_terminal_scheme_for_layout_test(TerminalScheme::GHOSTTY, cx);
        });
        assert_eq!(
            workspace.read(cx).terminal_scheme_for_layout_test(),
            TerminalScheme::GHOSTTY
        );
        let expected = TerminalScheme::GHOSTTY.palette();
        assert_eq!(alpha_terminal.read(cx).palette(), expected);
        assert_eq!(beta_terminal.read(cx).palette(), expected);

        workspace.update(cx, |workspace, cx| {
            workspace.apply_terminal_scheme_for_layout_test(TerminalScheme::WQSHELL, cx);
        });
        let expected = TerminalScheme::WQSHELL.palette();
        assert_eq!(alpha_terminal.read(cx).palette(), expected);
        assert_eq!(beta_terminal.read(cx).palette(), expected);

        for appearance in [Appearance::Light, Appearance::Dark] {
            workspace.update(cx, |workspace, cx| {
                workspace.apply_appearance_for_layout_test(appearance, window, cx);
            });
            assert_eq!(alpha_terminal.read(cx).palette(), expected);
            assert_eq!(beta_terminal.read(cx).palette(), expected);
        }
    })
    .unwrap();
}

#[gpui_kit::test]
fn same_host_sessions_keep_tool_tabs_independent(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let host = Host::new("web-1", "127.0.0.1", "deploy");
    let first_terminal = cx.new(|_| Terminal::new(80, 24));
    let second_terminal = cx.new(|_| Terminal::new(80, 24));
    let first_view = cx.new(|cx| TerminalView::new(host.clone(), first_terminal, cx));
    let second_view = cx.new(|cx| TerminalView::new(host.clone(), second_terminal, cx));

    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            workspace.insert_terminal_for_layout_test(host.clone(), first_view, cx);
            workspace.insert_tool_tab_for_layout_test(host.clone(), cx);
            workspace.insert_terminal_for_layout_test(host.clone(), second_view, cx);
            workspace
        });
        Root::new(workspace, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("tab-0").is_some());
        assert!(window.try_find("tab-2").is_some());
        assert_eq!(window.find("tab-bar").bounds().size.height, px(38.));
        assert!(window.find("tab-0").bounds().size.width < px(130.));
        assert_eq!(window.find("tab-0").bounds().size.height, px(32.));

        assert!(window.try_find("connecting").is_none());
        window.click("tool-files", cx);
        window.render_frame(cx);
        assert!(window.try_find("connection-error").is_some());

        window.click("tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("connecting").is_some());
        assert!(window.try_find("connection-error").is_none());

        window.click("tab-2", cx);
        window.render_frame(cx);
        assert!(window.try_find("connection-error").is_some());

        window.click("tool-network", cx);
        window.render_frame(cx);
        assert!(window.try_find("network-panel").is_some());

        window.click("tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("network-panel").is_none());
        window.click("tool-command", cx);
        window.render_frame(cx);
        assert!(window.try_find("command-panel").is_some());

        window.click("tab-2", cx);
        window.render_frame(cx);
        assert!(window.try_find("network-panel").is_some());
        assert!(window.try_find("command-panel").is_none());

        window.click("tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("command-panel").is_some());
        assert!(window.try_find("network-panel").is_none());

        window.click("tab-2", cx);
        window.render_frame(cx);
        window.click("tool-files", cx);
        window.render_frame(cx);
        window.click("tab-0", cx);
        window.render_frame(cx);
        window.click("close-tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-0").is_none());
        assert!(window.try_find("tab-2").is_some());
        assert!(window.try_find("connection-error").is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn shell_tabs_switch_host_scoped_tool_tabs(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let mut alpha = Host::new("alpha", "127.0.0.1", "deploy");
    alpha.http_alias = Some("dev".into());
    let beta = Host::new(
        "beta production bastion with a deliberately long connection name",
        "127.0.0.2",
        "deploy",
    );
    let alpha_terminal = cx.new(|_| Terminal::new(80, 24));
    let beta_terminal = cx.new(|_| Terminal::new(80, 24));
    let alpha_view = cx.new(|cx| TerminalView::new(alpha.clone(), alpha_terminal, cx));
    let beta_view = cx.new(|cx| TerminalView::new(beta.clone(), beta_terminal, cx));
    let alpha_id = alpha.id.clone();
    let beta_id = beta.id.clone();

    let store = Store::open_in_memory().unwrap();
    let mut workspace_check = None;
    let handle = cx.open_window(size(px(1800.), px(800.)), |window, cx| {
        let workspace = cx.new(|cx| {
            store.save_host(&alpha).unwrap();
            store.save_host(&beta).unwrap();
            let mut workspace = Workspace::new_with_settings(
                store.clone(),
                Arc::new(MemorySecretStore::default()),
                Settings {
                    hidden_tool_tabs: Default::default(),
                    ..Settings::default()
                },
                window,
                cx,
            );
            workspace.insert_terminal_for_layout_test(alpha.clone(), alpha_view.clone(), cx);
            workspace.insert_tool_tab_for_layout_test(alpha.clone(), cx);
            workspace.insert_terminal_for_layout_test(beta.clone(), beta_view, cx);
            workspace.insert_tool_tab_for_layout_test(beta.clone(), cx);
            workspace
        });
        workspace_check = Some(workspace.clone());
        Root::new(workspace, window, cx)
    });
    let workspace_check = workspace_check.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("tab-0").is_some());
        assert!(window.try_find("tab-2").is_some());
        let short_tab = window.find("tab-0").bounds();
        let long_tab = window.find("tab-2").bounds();
        assert!(window.try_find(format!("session-host-{beta_id}")).is_some());
        assert!(short_tab.size.width < long_tab.size.width);
        assert!(long_tab.size.width > px(240.));
        assert!(window.find("close-tab-2").bounds().right() <= long_tab.right());
        assert!(window.try_find("tab-1").is_none());
        assert!(window.try_find("tab-3").is_none());
        assert!(window.try_find("tool-files").is_some());
        assert!(window.try_find("tool-transfers").is_some());
        assert!(window.try_find("tool-forwarding").is_some());
        assert!(window.try_find("tool-processes").is_some());
        assert!(window.try_find("tool-network").is_some());
        assert!(window.try_find("tool-command").is_some());
        assert!(window.try_find("close-tool-1").is_none());
        let tool_tabs = window.find("tool-tabs");
        assert!(window.try_find("tool-container-files").is_some());
        let files_tab = window.find("tool-files");
        assert_eq!(tool_tabs.bounds().size.height, px(36.));
        assert_eq!(files_tab.bounds().size.height, px(32.));
        assert!(files_tab.bounds().size.width < px(90.));
        assert_eq!(files_tab.bounds().bottom(), tool_tabs.bounds().bottom());

        window.click("tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find(format!("session-host-{alpha_id}")).is_some());
        assert!(window.try_find(format!("session-host-{beta_id}")).is_none());
        window.click("tool-network", cx);
        window.render_frame(cx);
        assert!(window.try_find("network-panel").is_some());
        assert!(window.try_find("remote-tool-toolbar").is_some());
        assert!(window.try_find("network-interface-summary").is_none());
        assert_eq!(
            window.find("tool-tabs").bounds().bottom(),
            window.find("remote-tool-toolbar").bounds().origin.y
        );

        window.click("tab-2", cx);
        window.render_frame(cx);
        assert!(window.try_find("tool-files").is_some());
        assert!(window.try_find("network-panel").is_none());

        window.click("tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("network-panel").is_some());

        window.click("tab-2", cx);
        window.render_frame(cx);
        window.click("close-tab-2", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-2").is_none());
        assert!(window.try_find("tab-0").is_some());
        assert!(window.try_find("tool-files").is_some());

        window.click("tool-files", cx);
        window.render_frame(cx);
        assert!(window.try_find("tool-files").is_some());
        assert!(window.try_find("network-panel").is_none());

        window.click("tool-transfers", cx);
        window.render_frame(cx);
        assert!(window.try_find("transfer-log").is_some());

        window.click("tool-forwarding", cx);
        window.render_frame(cx);
        assert!(window.try_find("forwarding-list").is_some());
        window.click("new-forward-rule", cx);
        assert!(window.try_find("rule-listen-port").is_some());
        assert!(window.try_find("forward-rules").is_none());
        window.click(("forward-direction", 1usize), cx);
        assert!(window.try_find("rule-listen-host").is_some());
        window.click(("forward-direction", 0usize), cx);
        assert!(window.try_find("rule-listen-host").is_none());
        window.click("rule-listen-port", cx);
        window.input("8080", cx);
        window.click("rule-target-port", cx);
        window.input("80", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("rule-listen-port").is_none());
        assert!(window.try_find("forward-row-0").is_some());

        window.click("new-forward-rule", cx);
        window.click(("forward-direction", 3usize), cx);
        assert!(window.try_find("rule-listen-port").is_none());
        window.click("rule-name", cx);
        window.input("Admin", cx);
        window.click("rule-domain", cx);
        window.input("admin", cx);
        window.render_frame(cx);
        assert!(window.try_find("http-forward-url-preview").is_some());
        assert!(window.try_find("http-forward-port-settings").is_some());
        window.click("rule-target-port", cx);
        window.input("3000", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-1").is_some());
        let mut changed_host = store.host(&alpha_id).unwrap().unwrap();
        changed_host.http_alias = Some("prod".into());
        store.save_host(&changed_host).unwrap();
        window.click(("edit-forward-rule", 1usize), cx);
        assert!(window.try_find("rule-domain").is_some());

        // An HTTP target must not silently become the target of a TCP rule.
        window.click(("forward-direction", 0usize), cx);
        assert!(window.try_find("rule-domain").is_none());
        window.click("rule-listen-port", cx);
        window.input("9090", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("rule-listen-port").is_some());

        // Switching back restores the HTTP draft, including its target port.
        window.click(("forward-direction", 3usize), cx);
        assert!(window.try_find("rule-listen-port").is_none());
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("rule-domain").is_none());
        let rules = store.forward_rules(&alpha_id).unwrap();
        let mapping = rules.iter().find(|rule| rule.direction == ForwardDirection::Http).unwrap();
        assert_eq!(mapping.listen_host, "admin.prod.localhost");

        workspace_check.update(cx, |workspace, cx| {
            workspace.insert_network_output_for_layout_test(
                &alpha_id,
                "---WQSHELL-IF---\neth0 UP 10.0.0.8/24\n---WQSHELL-ROUTE---\ndefault via 10.0.0.1 dev eth0\n---WQSHELL-SS---\ntcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:((\"sshd\",pid=42,fd=3))\ntcp ESTAB 0 0 10.0.0.8:22 10.0.0.20:51500 users:((\"sshd\",pid=42,fd=4))\n---WQSHELL-END---\n",
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("network-row-0-0").is_some());
        assert!(window.try_find("network-table-header").is_some());
        let pid = window.find("network-pid-header").bounds();
        let table = window.find("network-table").bounds();
        assert_eq!(pid.left() - table.left(), px(16.));
        assert_eq!(window.find("network-row-0-0").bounds().left(), pid.left());
        assert_eq!(window.find("network-count").bounds().left(), pid.left());
        assert!(window.find("network-search").bounds().left()>window.find("network-count").bounds().right());
        let name = window.find("network-name-header").bounds();
        assert_eq!(name.left() - pid.left(), px(104.));
        assert_eq!(window.find("network-protocol-header").bounds().size.width,
                   window.find("network-connections-header").bounds().size.width);
        let divider = point((pid.right() + name.left()) / 2., pid.center().y);
        window.drag(divider, point(divider.x + px(36.), divider.y), cx);
        window.render_frame(cx);
        assert!(window.find("network-name-header").bounds().left() > name.left() + px(24.));

        window.double_click("network-row-0-3", cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("network-details").visible());
        window.click("socket-peers", cx);
        window.render_frame(cx);
        assert!(window.try_find(("socket-cell", 10usize)).is_none());
        window.double_click(("socket-cell", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(("socket-cell", 5usize)).visible());
        assert!(window.try_find(("socket-cell", 10usize)).is_none());
        window.click("close-network-details", cx);
        window.render_frame(cx);
        window.right_click("network-row-0-3", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("network-details").visible());
        window.click("close-network-details", cx);
        window.render_frame(cx);
        workspace_check.update(cx, |workspace, cx| {
            workspace.insert_network_output_for_layout_test(&alpha_id, r#"---WQSHELL-SS---
tcp LISTEN 0 128 127.0.0.1:5000 0.0.0.0:* users:(("docker-proxy",pid=4242,fd=3))
tcp LISTEN 0 128 0.0.0.0:22 0.0.0.0:* users:(("sshd",pid=42,fd=3))
---WQSHELL-DOCKER---
ENGINE current local
{"id":"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa","name":"/whiteboard","image":"demo:1","state":"running","ports":{"80/tcp":[{"HostIp":"127.0.0.1","HostPort":"5000"}]}}
"#,cx);
        });
        window.render_frame(cx);
        window.click("network-search", cx);
        window.input("whiteboard", cx);
        window.render_frame(cx);
        assert!(window.find(("network-container",0usize)).visible());
        assert!(window.try_find("network-row-1-3").is_none());
        window.double_click("network-row-0-3",cx);
    }).unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("network-docker-card").visible());
        assert!(window.find(("container-name",0usize)).visible());
        assert!(window.find("socket-forward").visible());
        window.click(("container-name", 0usize), cx);
        window.render_frame(cx);
        assert!(window.find("docker-inspection").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("docker-inspection").is_none());
        assert!(window.find("network-docker-card").visible());
        window.click("close-network-details",cx);
        window.render_frame(cx);
        window.click("tool-route-trace", cx);
        window.render_frame(cx);
        assert!(window.find("route-trace-panel").visible());
        assert!(window.find("route-trace-toggle").visible());
        assert!(window.try_find("network-panel").is_none());

        window.click("tool-processes", cx);
        window.render_frame(cx);
        assert!(window.try_find("processes-panel").is_some());
        assert!(window.try_find("process-count").is_none());
        assert_eq!(
            window.find("tool-tabs").bounds().bottom(),
            window.find("remote-tool-toolbar").bounds().origin.y
        );
        workspace_check.update(cx, |workspace, cx| {
            workspace.insert_process_output_for_layout_test(
                &alpha_id,
                &format!(
                    "20\troot:0\t3.5\t2048\t1\tjava -jar app.jar\n10\tdeploy:100000:0:100000\t12.0\t4096\t2\tpython worker.py {}\n",
                    "--long-argument=value ".repeat(100)
                ),
                cx,
            );
        });
        window.render_frame(cx);
        assert!(window.try_find("process-resource-overview").is_none());
        assert!(window.try_find("process-summary-cpu").is_some());
        assert!(window.try_find("process-summary-memory").is_some());
        let terminal = window.find("terminal-panel").bounds();
        let divider = point(terminal.left() + px(100.), terminal.bottom());
        window.drag(divider, divider - point(px(0.), px(220.)), cx);
        window.render_frame(cx);
    }).unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("process-resource-overview").is_some());
        assert!(window.try_find("process-summary-cpu").is_none());
        let terminal = window.find("terminal-panel").bounds();
        let divider = point(terminal.left() + px(100.), terminal.bottom());
        window.drag(divider, divider + point(px(0.), px(220.)), cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("process-resource-overview").is_none());
        assert_eq!(window.find("process-search").bounds().size.height, px(32.));
        assert!(window.try_find("toggle-process-refresh").is_some());
        assert!(window.try_find("process-sort-memory").is_some());
        assert!(window.try_find("process-sort-cpu").is_some());
        assert_eq!(window.find("process-sort-cpu").bounds().size.width, px(72.));
        let table = window.find("process-table").bounds();
        let command = window.find(("process-command", 10u32)).bounds();
        assert_eq!(command.left() - table.left(), px(16.));
        assert_eq!(window.find("process-row-10").bounds().left(), table.left());
        assert!(command.right() <= table.right());
        let cpu = window.find("process-sort-cpu").bounds();
        let memory = window.find("process-sort-memory").bounds();
        let pid = window.find("process-sort-pid").bounds();
        assert!(command.right() <= cpu.left());
        assert!(cpu.right() <= memory.left());
        assert!(memory.right() <= pid.left());
        assert_eq!(
            command.size.width,
            window.find("process-sort-command").bounds().size.width
        );
        assert!(
            window.find("process-row-10").bounds().origin.y
                < window.find("process-row-20").bounds().origin.y
        );
        let name_divider = window
            .find(("process-column-divider", 0usize))
            .bounds()
            .center();
        window.drag(
            name_divider,
            point(name_divider.x + px(40.), name_divider.y),
            cx,
        );
        window.render_frame(cx);
        let wider_name = window.find(("process-command", 10u32)).bounds();
        assert!(wider_name.size.width > command.size.width + px(24.));
        assert_eq!(
            wider_name.size.width,
            window.find("process-sort-command").bounds().size.width
        );
        let cpu_divider = window
            .find(("process-column-divider", 1usize))
            .bounds()
            .center();
        window.drag(
            cpu_divider,
            point(cpu_divider.x + px(24.), cpu_divider.y),
            cx,
        );
        window.render_frame(cx);
        assert!(window.find("process-sort-cpu").bounds().size.width > px(90.));
        window.click("process-sort-memory", cx);
        window.render_frame(cx);
        assert!(
            window.find("process-row-20").bounds().origin.y
                < window.find("process-row-10").bounds().origin.y
        );

        window.double_click("process-row-20", cx);
        window.render_frame(cx);
        assert!(window.try_find("process-details").is_some());
        assert!(window.try_find("copy-process-detail-command").is_some());
        assert!(window.try_find("copy-process-detail-pid").is_some());
        assert!(window.try_find("process-uid-map").is_none());
        window.press("escape", cx);
        window.render_frame(cx);
        window.double_click("process-row-10", cx);
        window.render_frame(cx);
        assert!(window.try_find("process-uid-map").is_some());
        assert!(window.find("process-command-scroll").bounds().size.height <= px(124.));
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("process-details").is_none());

        window.click("tool-command", cx);
        window.render_frame(cx);
        assert!(window.try_find("command-panel").is_some());
        assert!(window.try_find("remote-command-bar").is_none());
        assert!(window.try_find("remote-command-input").is_none());
        assert_eq!(
            window.find("command-history-search").bounds().size.height,
            px(32.)
        );
        assert!(window.try_find("command-history-refresh").is_some());
        assert!(window.try_find("manage-quick-commands").is_none());

        workspace_check.update(cx, |workspace, cx| {
            workspace.replace_command_history_for_layout_test(
                &alpha_id,
                &[
                    "printf first\nprintf second",
                    "docker ps -a",
                    "df -h",
                    "docker logs -f api",
                ],
                cx,
            );
        });
        window.click("command-history-search", cx);
        window.render_frame(cx);
        assert_eq!(window.find("command-history-search").focused(), Some(true));
        window.click_at("command-panel", point(px(4.), px(16.)), cx);
        assert_eq!(window.find("command-history-search").focused(), Some(false));
        for (tab, search) in [
            ("tool-processes", "process-search"),
            ("tool-network", "network-search"),
        ] {
            window.click(tab, cx);
            window.click(search, cx);
            assert_eq!(window.find(search).focused(), Some(true));
            window.click_at("remote-tool-toolbar", point(px(4.), px(20.)), cx);
            assert_eq!(window.find(search).focused(), Some(false));
        }
        window.click("tool-command", cx);
        window.click("command-history-search", cx);
        assert!(window.try_find("command-history-search").is_some());
        assert!(window.try_find("command-history-item-0").is_some());
        assert!(window.try_find("command-history-item-1").is_some());
        assert!(window.try_find("command-history-item-2").is_some());
        let panel = window.find("command-panel").bounds();
        let list = window.find("command-history-list").bounds();
        let row = window.find(("command-history-row", 0usize)).bounds();
        assert!(panel.size.width <= px(720.));
        assert_eq!(row.size.height, px(30.));
        assert_eq!(
            list.left(),
            window.find("command-history-search").bounds().left()
        );
        assert!(window.try_find(("command-history-run", 0usize)).is_some());
        assert!(window.try_find(("command-history-run", 3usize)).is_none());
        assert!(window.try_find("command-history-item-3").is_some());
        window.click(("command-star", 0usize), cx);
        window.click("show-favorites", cx);
        window.render_frame(cx);
        assert!(window.try_find("command-history-item-0").is_some());
        assert!(window.try_find("command-history-item-1").is_none());
        window.click("new-favorite", cx);
        window.render_frame(cx);
        assert!(window.try_find("favorite-editor").is_some());
        window.click("favorite-cancel", cx);
        window.render_frame(cx);
        window.click(("command-star", 0usize), cx);
        window.render_frame(cx);
        assert!(window.try_find("command-history-item-0").is_none());
        window.click("show-recent", cx);
        window.click("command-history-search", cx);
    })
    .unwrap();

    cx.simulate_input(handle.into(), "docker");
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("command-history-item-0").is_some());
        assert!(window.try_find("command-history-item-1").is_some());
        assert!(window.try_find("command-history-item-2").is_none());

        window.click("command-history-item-0", cx);
        window.render_frame(cx);
        assert!(alpha_view.read(cx).focus_handle().is_focused(window));
        assert!(window.try_find("command-history-search").is_some());
        window.scroll("tool-tabs", ScrollDelta::Lines(point(-30., 0.)), cx);
        window.render_frame(cx);
        window.click("tool-container-files", cx);
        window.render_frame(cx);
        assert!(window.try_find("container-files-view").is_some());
        assert!(
            window.find("tool-docker").bounds().left()
                < window.find("tool-container-files").bounds().left()
        );
        window.click("tool-docker", cx);
        window.render_frame(cx);
        assert!(window.try_find("docker-overview").is_some());
        assert!(window.try_find("container-files-view").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn connect_without_a_secret_shows_an_error_tab(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let host = Host::new("web-1", "10.0.0.5", "deploy");
    store.save_host(&host).unwrap();
    let row_id = format!("host-{}", host.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("locate-current-host").is_none());
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    let manager = cx
        .update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(
                window.try_find("tab-bar").is_some(),
                "double-clicking connects immediately"
            );
            assert!(
                window.try_find("connection-error").is_some(),
                "a missing secret fails the tab immediately"
            );
            assert!(window.try_find("connection-diagnostics").is_some());
            assert!(window.try_find("connecting").is_none());

            let manager = window.find("host-search-manager").bounds();
            assert!(window.find("locate-current-host").bounds().right() <= manager.left());
            window.click("host-search", cx);
            window.input("no-such-host", cx);
            window.render_frame(cx);
            assert!(window.try_find(row_id.clone()).is_none());
            window.click("locate-current-host", cx);
            window.render_frame(cx);
            window.render_frame(cx);
            assert!(window.try_find(row_id.clone()).is_some());
            assert!(window.try_find("connection-error").is_some());

            window.click("host-search-manager", cx);
            manager
        })
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("manager-dialog").visible());
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("close-failed", cx);
        window.render_frame(cx);
        assert!(window.try_find("locate-current-host").is_none());
        assert_eq!(
            window.find("host-search-manager").bounds().right(),
            manager.right()
        );
        assert!(window.try_find("tab-bar").is_none(), "the tab closes");
        assert!(
            window.try_find("connection-manager").is_some(),
            "the manager returns"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn repeated_double_click_opens_independent_session_tabs(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    // The SSH runtime outlives the tab; its shutdown wakes a GPUI task from a
    // tokio thread, which the deterministic scheduler only permits with parking.
    cx.executor().allow_parking();
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    // TEST-NET address: the TCP connect stays pending so no cross-thread wake
    // reaches the deterministic test scheduler while the tab is open.
    let host = Host::new("web-1", "192.0.2.1", "deploy");
    store.save_host(&host).unwrap();
    secrets.set(&host_password_key(&host.id), "s3cret").unwrap();
    let row_id = format!("host-{}", host.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click(row_id.clone(), cx);
        window.render_frame(cx);
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("connecting").is_some(),
            "double-clicking starts the session immediately"
        );
        assert!(window.try_find("tab-0").is_some());
        assert!(window.try_find("tab-1").is_some());
        assert!(window.try_find("connection-error").is_none());

        window.click("tab-0", cx);
        window.render_frame(cx);
        window.click("close-tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-0").is_none());
        assert!(
            window.try_find("tab-1").is_some(),
            "closing one session keeps the other session open"
        );
        assert!(window.try_find("tab-bar").is_some());
        assert!(window.try_find("connecting").is_some());

        window.click("close-tab-1", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-bar").is_none(), "the last tab closes");
    })
    .unwrap();
}

#[gpui_kit::test]
fn forwarding_manager_opens_from_settings_without_shortcut(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let handle = cx.open_window(size(px(960.), px(680.)), |window, cx| {
        let view = cx.new(|cx| {
            Workspace::new_with_settings(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                Settings::default(),
                window,
                cx,
            )
        });
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("global-forwarding").is_none());
        window.click("settings", cx);
    })
    .unwrap();
    let settings = cx
        .windows()
        .into_iter()
        .find(|w| *w != handle.into())
        .unwrap();
    cx.update_window(settings, |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-port-forwarding", cx);
        window.render_frame(cx);
        window.click("settings-open-forwarding", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("forward-manager").is_some());
        assert!(window.try_find("forward-all").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn forwarding_overview_groups_saved_rules_and_filters_hosts(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let parent = store.create_group("Cloud", None).unwrap();
    let child = store.create_group("Dev", Some(&parent.id)).unwrap();
    let unused = store.create_group("Empty", None).unwrap();
    let mut idle = Host::new("idle", "10.1.0.1", "ops");
    idle.group_id = Some(unused.id.clone());
    store.save_host(&idle).unwrap();
    let mut web = Host::new("web", "10.1.0.2", "ops");
    web.http_alias = Some("dev".into());
    web.group_id = Some(child.id.clone());
    let other = Host::new("db", "10.1.0.3", "ops");
    for host in [&web, &other] {
        store.save_host(host).unwrap();
        store
            .save_forward_rule(&wqshell_hosts::ForwardRule {
                id: host.id.clone(),
                name: host.name.clone(),
                host_id: host.id.clone(),
                direction: if host == &web {
                    ForwardDirection::Http
                } else {
                    ForwardDirection::Local
                },
                listen_host: if host == &web {
                    "draw.old.localhost".into()
                } else {
                    "127.0.0.1".into()
                },
                listen_port: 8080,
                target_host: "127.0.0.1".into(),
                target_port: 5000,
                enabled: false,
            })
            .unwrap();
    }
    let check = store.clone();
    let handle = cx.open_window(size(px(1080.), px(760.)), |window, cx| {
        let view = cx.new(|cx| {
            Workspace::new_with_settings(
                store,
                Arc::new(MemorySecretStore::default()),
                Settings {
                    show_forwarding_button: true,
                    ..Settings::default()
                },
                window,
                cx,
            )
        });
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("global-forwarding", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-1").is_some());
        assert!(
            window
                .try_find(format!("forward-host-{}", idle.id))
                .is_none()
        );
        assert!(
            window
                .try_find(format!("forward-group-{}", unused.id))
                .is_none()
        );
        assert!(
            window
                .try_find(format!("forward-host-{}", web.id))
                .is_some()
        );
        window.click(format!("forward-group-{}", parent.id), cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-0").is_some());
        assert!(window.try_find("forward-row-1").is_none());
        window.click("forward-running", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-0").is_none());
        window.click("forward-all", cx);
        window.click("forward-search", cx);
        window.input("draw.dev.localhost", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-0").is_some());
        assert!(window.try_find("forward-row-1").is_none());
        window.click("new-forward-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-host-picker").is_some());
        window.click("forward-host-picker", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(200));
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.input("10.1.0.1", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("rule-listen-port", cx);
        window.input("19090", cx);
        window.click("rule-target-port", cx);
        window.input("9090", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert_eq!(
            check.forward_rules(&idle.id).unwrap().len(),
            1,
            "{:?}",
            check.all_forward_rules()
        );
        assert!(
            window
                .try_find(format!("forward-group-{}", unused.id))
                .is_some()
        );
        assert!(
            window
                .try_find(format!("forward-host-{}", idle.id))
                .is_some()
        );
        assert!(window.try_find("forward-row-1").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn forward_rules_are_managed_through_the_dialog(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let host = Host::new("web-1", "10.0.0.5", "deploy");
    store.save_host(&host).unwrap();
    let host_id = host.id.clone();
    let row_id = format!("host-{host_id}");
    let store_check = store.clone();

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    open_host_details(cx, handle, &row_id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-forwards", cx);
        window.render_frame(cx);
        assert!(window.find("forward-manager").visible());
        window.click("new-forward-rule", cx);
        window.render_frame(cx);
        // Negative case: a non-numeric port is rejected without saving.
        window.click("rule-listen-port", cx);
        window.input("abc", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-0").is_none());

        window.click("rule-listen-port", cx);
        window.press("cmd-a", cx);
        window.input("8080", cx);
        window.click("rule-target-host", cx);
        window.press("cmd-a", cx);
        window.input("db.internal", cx);
        window.click("rule-target-port", cx);
        window.input("5432", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("forward-row-0").is_some(),
            "the new rule is listed"
        );
    })
    .unwrap();

    let rules = store_check.forward_rules(&host_id).unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(rules[0].direction, ForwardDirection::Local);
    assert_eq!(rules[0].listen_port, 8080);
    assert_eq!(rules[0].target_host, "db.internal");
    assert_eq!(rules[0].target_port, 5432);
    assert_eq!(
        store_check.matching_forward_rules("DB.internal").unwrap(),
        vec![(host_id.clone(), rules[0].id.clone())]
    );
    assert_eq!(store_check.matching_forward_rules("8080").unwrap().len(), 1);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(!rules[0].enabled);
        window.click(("more-forward-actions", 0usize), cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-row-0").is_none());
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        window.render_frame(cx);
        assert!(window.try_find("forward-manager").is_none());
        assert!(window.try_find("global-forwarding").is_none());
    })
    .unwrap();
    assert!(store_check.forward_rules(&host_id).unwrap().is_empty());
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        release_context_menu(window, cx, &row_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn connect_through_a_jump_without_a_secret_fails_immediately(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let jump = Host::new("bastion", "192.0.2.10", "ops");
    store.save_host(&jump).unwrap();
    let mut target = Host::new("web-1", "192.0.2.1", "deploy");
    target.jump_host_id = Some(jump.id.clone());
    store.save_host(&target).unwrap();
    // The target has a secret, so only resolving the jump can fail this fast.
    secrets
        .set(&host_password_key(&target.id), "s3cret")
        .unwrap();
    let row_id = format!("host-{}", target.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("connection-error").is_some(),
            "the jump host's missing secret fails the tab"
        );
        assert!(window.try_find("connecting").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn a_jump_host_cycle_fails_the_tab(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let mut a = Host::new("a", "192.0.2.1", "u");
    let mut b = Host::new("b", "192.0.2.2", "u");
    store.save_host(&a).unwrap();
    b.jump_host_id = Some(a.id.clone());
    store.save_host(&b).unwrap();
    a.jump_host_id = Some(b.id.clone());
    store.save_host(&a).unwrap();
    for host in [&a, &b] {
        secrets.set(&host_password_key(&host.id), "s3cret").unwrap();
    }
    let row_id = format!("host-{}", a.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("connection-error").is_some(),
            "a jump cycle fails the tab instead of connecting"
        );
        assert!(window.try_find("connecting").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn sftp_without_a_secret_shows_an_error_tab(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let host = Host::new("web-1", "10.0.0.5", "deploy");
    store.save_host(&host).unwrap();
    let row_id = format!("host-{}", host.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    open_host_details(cx, handle, &row_id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-sftp", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-bar").is_some(), "sftp opens a tab");
        assert!(
            window.try_find("connection-error").is_some(),
            "a missing secret fails the tab immediately"
        );

        window.click("close-failed", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-bar").is_none(), "the tab closes");
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        release_context_menu(window, cx, &row_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn sftp_with_a_password_starts_a_connecting_tab(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    // The SSH runtime outlives the tab; its shutdown wakes a GPUI task from a
    // tokio thread, which the deterministic scheduler only permits with parking.
    cx.executor().allow_parking();
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    // TEST-NET address: the TCP connect stays pending so no cross-thread wake
    // reaches the deterministic test scheduler while the tab is open.
    let host = Host::new("web-1", "192.0.2.1", "deploy");
    store.save_host(&host).unwrap();
    secrets.set(&host_password_key(&host.id), "s3cret").unwrap();
    let row_id = format!("host-{}", host.id);

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    open_host_details(cx, handle, &row_id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-sftp", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("connecting").is_some(),
            "the tab shows the connecting state while SFTP negotiates"
        );
        assert!(window.try_find("connection-error").is_none());

        window.click("close-tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-bar").is_none(), "the tab closes");
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        release_context_menu(window, cx, &row_id);
    })
    .unwrap();
}

#[gpui_kit::test]
fn host_and_credential_tabs_manage_saved_credentials(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let credential = Credential {
        id: "cred-tab-test".into(),
        name: "deploy-key".into(),
        kind: CredentialKind::Key {
            path: "/tmp/deploy_key".into(),
        },
    };
    store.save_credential(&credential).unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let visible = Rc::new(Cell::new(true));

    let handle = cx.open_window(size(px(420.), px(680.)), |window, cx| {
        let panel = cx.new(|cx| HostPanel::new(store.clone(), secrets.clone(), window, cx));
        let harness = cx.new(|_| HostPanelHarness {
            panel,
            visible: visible.clone(),
        });
        Root::new(harness, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let hosts = window.find("hosts-panel-tab");
        let credentials = window.find("credentials-panel-tab");
        assert!(hosts.bounds().size.width < px(110.));
        assert!(credentials.bounds().size.width < px(136.));
        let settings = window.find("settings").bounds();
        let new_host = window.find("new-host").bounds();
        for action in [
            settings,
            new_host,
            window.find("monitor-panel-toggle").bounds(),
            window.find("connections-panel-toggle").bounds(),
        ] {
            assert_eq!(action.size, size(px(24.), px(24.)));
            assert!(action.top() >= hosts.bounds().top());
            assert!(action.bottom() <= hosts.bounds().bottom());
        }
        assert!(settings.left() >= credentials.bounds().right());
        assert!(new_host.left() >= settings.right());
        assert!(window.try_find("host-tree").is_some());
        window.click("credentials-panel-tab", cx);
        window.render_frame(cx);
        assert!(window.try_find("host-tree").is_none());
        assert!(window.try_find("credential-tree").is_some());
        assert_eq!(window.find("settings").bounds(), settings);
        assert_eq!(window.find("new-credential").bounds(), new_host);

        window.click("new-credential", cx);
        window.render_frame(cx);
        assert!(window.try_find("credential-list").is_none());
        assert_eq!(window.find("cred-name").value().as_deref(), Some(""));
        assert!(window.try_find("cred-choose-key").is_some());
        window.click("cred-generate-key", cx);
    })
    .unwrap();
    cx.run_until_parked();
    let generator = cx
        .windows()
        .into_iter()
        .find(|window| *window != handle.into())
        .unwrap();
    cx.update_window(generator, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("key-generator").visible());
        assert!(window.find("generate-key-passphrase").visible());
        assert!(window.find("confirm-key-passphrase").visible());
        window.scroll(
            "key-generator-content",
            ScrollDelta::Lines(point(0., -20.)),
            cx,
        );
        window.render_frame(cx);
        window.click("key-algorithm-rsa", cx);
        window.render_frame(cx);
        assert!(window.try_find("rsa-key-size").is_some());
        window.click("key-algorithm-ed25519", cx);
        window.render_frame(cx);
        assert!(window.try_find("rsa-key-size").is_none());
        window.scroll(
            "key-generator-content",
            ScrollDelta::Lines(point(0., 20.)),
            cx,
        );
        window.render_frame(cx);
        window.click("generate-key", cx);
        window.render_frame(cx);
        assert!(window.find("generated-public-key").visible());
        window.click("copy-generated-key", cx);
        let public = cx
            .read_from_clipboard()
            .and_then(|item| item.text())
            .unwrap();
        assert!(public.starts_with("ssh-ed25519 "));
        assert!(
            public
                .split_whitespace()
                .last()
                .unwrap()
                .starts_with("ed25519-key-")
        );
        window.click("key-comment", cx);
        window.press(
            if cfg!(target_os = "macos") {
                "cmd-a"
            } else {
                "ctrl-a"
            },
            cx,
        );
        window.input("deploy key", cx);
        window.render_frame(cx);
        assert_eq!(window.find("key-comment").focused(), Some(true));
        window.click_at("key-generator", point(px(4.), px(24.)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("key-comment").focused(), Some(false));
        window.click("generated-public-key", cx);
        window.render_frame(cx);
        assert_eq!(window.find("generated-public-key").focused(), Some(true));
        window.click_at("key-generator", point(px(4.), px(24.)), cx);
        window.render_frame(cx);
        assert_eq!(window.find("generated-public-key").focused(), Some(false));
        window.click("export-public-key", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    let export_dir = tempfile::tempdir().unwrap();
    let export_path = export_dir.path().join("test.pub");
    cx.simulate_new_path_selection(|_| Some(export_path.clone()));
    cx.run_until_parked();
    let exported = std::fs::read_to_string(&export_path).unwrap();
    assert!(exported.starts_with("ssh-ed25519 "));
    assert!(exported.trim_end().ends_with(" deploy key"));
    cx.update_window(generator, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("use-generated-key").is_none());
        assert!(window.try_find("saved-private-key-path").is_none());
        window.click("export-private-key", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_new_path());
    let private_path = export_dir.path().join("test-key");
    cx.simulate_new_path_selection(|_| Some(private_path.clone()));
    cx.run_until_parked();
    let private = wqshell_ssh::generated_key::GeneratedKey::load(&private_path, None).unwrap();
    assert_eq!(private.public_key().unwrap(), exported.trim());
    cx.update_window(generator, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("saved-private-key-path").visible());
        window.remove_window();
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("cred-choose-key").visible());
        window.click("cancel-edit", cx);
        window.render_frame(cx);
        assert!(window.try_find("cred-name").is_none());

        assert!(window.try_find("credential-row-cred-tab-test").is_some());
        window.click("credential-row-cred-tab-test", cx);
        window.render_frame(cx);
        assert!(window.try_find("cred-name").is_none());
        window.double_click("credential-row-cred-tab-test", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("cred-name").value().as_deref(),
            Some("deploy-key")
        );
        window.click("cancel-edit", cx);
        window.render_frame(cx);
        window.click("edit-credential-cred-tab-test", cx);
        window.render_frame(cx);
        assert!(window.try_find("credential-list").is_none());
        assert_eq!(
            window.find("cred-name").value().as_deref(),
            Some("deploy-key")
        );
        assert!(window.try_find("cred-key-path").is_none());
        assert!(window.try_find("cred-choose-key").is_some());
        assert!(window.try_find("done").is_none());
        window.within("dialog-close").click("close", cx);
        window.click("hosts-panel-tab", cx);
        window.render_frame(cx);
        assert!(window.try_find("host-tree").is_some());
        assert!(window.try_find("credential-tree").is_none());
    })
    .unwrap();
}

#[gpui_kit::test]
fn credentials_are_managed_through_the_dialog(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let store_check = store.clone();
    let secrets_check = Arc::clone(&secrets);
    let visible = Rc::new(Cell::new(true));

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let panel = cx.new(|cx| HostPanel::new(store.clone(), secrets.clone(), window, cx));
        let harness = cx.new(|_| HostPanelHarness {
            panel,
            visible: visible.clone(),
        });
        Root::new(harness, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("host-management-menu", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        for _ in 0..4 {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("credential-list").is_some(),
            "the credentials dialog opens"
        );

        // Opening from the menu must leave typing in the form, not the host list.
        window.input("draft", cx);
        window.render_frame(cx);
        assert_eq!(window.find("cred-name").value().as_deref(), Some("draft"));
        window.press("cmd-a", cx);
        window.press("backspace", cx);

        // Negative case: an empty name is rejected without saving.
        window.click("save-credential", cx);
        window.render_frame(cx);
        assert!(window.try_find("edit-cred-0").is_none());

        window.click("cred-name", cx);
        window.input("alpha", cx);
        window.click("cred-secret", cx);
        window.input("s3cret", cx);
        window.click("save-credential", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("edit-cred-0").is_some(),
            "the new credential is listed"
        );
    })
    .unwrap();

    let creds = store_check.credentials().unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0].name, "alpha");
    assert_eq!(creds[0].kind, CredentialKind::Password);
    let cred_id = creds[0].id.clone();
    assert_eq!(
        secrets_check
            .get(&credential_password_key(&cred_id))
            .unwrap()
            .as_deref(),
        Some("s3cret"),
        "the password goes to the secret store, not the database"
    );

    // Editing fills the form; a blank secret keeps the stored password.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("edit-cred-0", cx);
        window.render_frame(cx);
        assert_eq!(
            window.find("cred-name").value(),
            Some("alpha"),
            "the form is filled for editing"
        );
        let cancel = window.find("cancel-edit").bounds();
        let save = window.find("save-credential").bounds();
        assert!(cancel.right() <= save.left());
        assert_eq!(cancel.top(), save.top());
        assert_eq!(cancel.size, save.size);
        window.click("cred-name", cx);
        window.press("cmd-a", cx);
        window.input("alpha-2", cx);
        window.click("save-credential", cx);
        window.render_frame(cx);
    })
    .unwrap();
    let creds = store_check.credentials().unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0].name, "alpha-2");
    assert_eq!(
        secrets_check
            .get(&credential_password_key(&cred_id))
            .unwrap()
            .as_deref(),
        Some("s3cret"),
        "a blank secret on edit keeps the stored value"
    );

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("delete-cred-0", cx);
        window.render_frame(cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("edit-cred-0").is_none(),
            "the credential is removed from the list"
        );
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("done").is_none());
        window.within("dialog-close").click("close", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("credential-list").is_none(),
            "the dialog closes"
        );
    })
    .unwrap();
    assert!(store_check.credentials().unwrap().is_empty());
    assert_eq!(
        secrets_check
            .get(&credential_password_key(&cred_id))
            .unwrap(),
        None,
        "deleting removes the encrypted secret entry"
    );
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, "host-management-menu");
    })
    .unwrap();
}

#[gpui_kit::test]
fn key_credentials_store_passphrases_and_warn_about_usage(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let dir = tempfile::tempdir().unwrap();
    let key = wqshell_ssh::generated_key::GeneratedKey::generate().unwrap();
    let first = dir.path().join("beta_key");
    let second = dir.path().join("beta_key_2");
    key.write_private_key(std::fs::File::create(&first).unwrap(), "pp")
        .unwrap();
    key.write_private_key(std::fs::File::create(&second).unwrap(), "")
        .unwrap();
    let first = first.to_str().unwrap();
    let second = second.to_str().unwrap();
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let store_check = store.clone();
    let secrets_check = Arc::clone(&secrets);
    let visible = Rc::new(Cell::new(true));

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let panel = cx.new(|cx| HostPanel::new(store.clone(), secrets.clone(), window, cx));
        let harness = cx.new(|_| HostPanelHarness {
            panel,
            visible: visible.clone(),
        });
        Root::new(harness, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("host-management-menu", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        for _ in 0..4 {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);

        // Switch the kind to "Private key file" via the dropdown.
        window.click("cred-kind", cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();

    // The dropdown commits its selection when the window update ends; clicking
    // another control before that would cancel the pending selection.
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("cred-name", cx);
        window.input("beta", cx);
        assert!(window.try_find("cred-key-path").is_none());
        window.click("cred-choose-key", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![first.into()])
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("cred-secret", cx);
        window.input("pp", cx);
        window.click("save-credential", cx);
        window.render_frame(cx);
        assert!(window.try_find("edit-cred-0").is_some());
    })
    .unwrap();

    let creds = store_check.credentials().unwrap();
    assert_eq!(creds.len(), 1);
    assert_eq!(creds[0].kind, CredentialKind::Key { path: first.into() });
    let cred_id = creds[0].id.clone();
    assert_eq!(
        secrets_check
            .get(&key_passphrase_key(first))
            .unwrap()
            .as_deref(),
        Some("pp")
    );
    assert_eq!(
        secrets_check
            .get(&credential_passphrase_key(&cred_id))
            .unwrap(),
        None
    );
    assert_eq!(
        secrets_check
            .get(&credential_password_key(&cred_id))
            .unwrap(),
        None
    );

    secrets_check
        .set(&credential_passphrase_key(&cred_id), "legacy")
        .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("edit-cred-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("cred-key-path").is_none());
        window.click("cred-choose-key", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.files && !options.directories && !options.multiple);
        Some(vec![second.into()])
    });
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("save-credential", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert_eq!(
        store_check.credentials().unwrap()[0].kind,
        CredentialKind::Key {
            path: second.into()
        }
    );
    assert_eq!(
        secrets_check
            .get(&credential_passphrase_key(&cred_id))
            .unwrap(),
        None,
        "a legacy passphrase must not follow the credential to another key"
    );
    assert_eq!(
        secrets_check.get(&key_passphrase_key(second)).unwrap(),
        None
    );

    // A host reference blocks deletion until the login is reassigned.
    let mut host = Host::new("web-1", "10.0.0.5", "deploy");
    host.auth = AuthMethod::Credential {
        id: cred_id.clone(),
    };
    store_check.save_host(&host).unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("delete-cred-0", cx);
        window.render_frame(cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.try_find("edit-cred-0").is_some());
    })
    .unwrap();
    assert_eq!(store_check.credentials().unwrap().len(), 1);
    host.auth = AuthMethod::None;
    store_check.save_host(&host).unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("delete-cred-0", cx);
        window.render_frame(cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.try_find("edit-cred-0").is_none());
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("done").is_none());
        window.within("dialog-close").click("close", cx);
        window.render_frame(cx);
    })
    .unwrap();
    assert!(store_check.credentials().unwrap().is_empty());
    assert_eq!(
        secrets_check
            .get(&credential_passphrase_key(&cred_id))
            .unwrap(),
        None
    );
    assert_eq!(
        secrets_check
            .get(&key_passphrase_key(first))
            .unwrap()
            .as_deref(),
        Some("pp"),
        "the key-file passphrase remains available to other credentials"
    );
    let hosts = store_check.hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].auth, AuthMethod::None);
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, "host-management-menu");
    })
    .unwrap();
}

#[gpui_kit::test]
fn new_host_can_select_a_saved_key_from_login_methods(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let key = Credential {
        id: wqshell_hosts::new_id(),
        name: "Deploy key".into(),
        kind: CredentialKind::Key {
            path: "/tmp/deploy_ed25519".into(),
        },
    };
    store.save_credential(&key).unwrap();
    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        open_new_host(window, cx);
        window.render_frame(cx);
        window.click("host-auth-shared", cx);
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("host-credential", cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("host-name", cx);
        window.input("key-host", cx);
        window.click("host-address", cx);
        window.input("10.0.0.8", cx);
        window.click("host-username", cx);
        window.input("deploy", cx);
        window.click("ok", cx);
        window.render_frame(cx);
    })
    .unwrap();

    let hosts = store.hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(hosts[0].auth, AuthMethod::Credential { id: key.id });
}

#[gpui_kit::test]
fn host_can_reference_a_shared_credential(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let credential = Credential {
        id: wqshell_hosts::new_id(),
        name: "team".into(),
        kind: CredentialKind::Password,
    };
    store.save_credential(&credential).unwrap();
    secrets
        .set(&credential_password_key(&credential.id), "team-secret")
        .unwrap();
    for index in 0..200 {
        store
            .save_credential(&Credential {
                id: wqshell_hosts::new_id(),
                name: format!("z-key-{index:03}"),
                kind: CredentialKind::Key {
                    path: "/tmp/test-key".into(),
                },
            })
            .unwrap();
    }
    let store_check = store.clone();

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        open_new_host(window, cx);
        window.render_frame(cx);

        window.click("host-auth-shared", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("host-credential").is_some(),
            "the credential picker appears"
        );
        assert!(
            window.try_find("host-password").is_none(),
            "the host password field is hidden"
        );

        // Negative case: saving without picking a credential is rejected.
        window.click("host-name", cx);
        window.input("web-1", cx);
        window.click("host-address", cx);
        window.input("10.0.0.5", cx);
        window.click("host-username", cx);
        window.input("deploy", cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_some(),
            "the sentinel selection is rejected"
        );

        window.click("host-credential", cx);
        window.render_frame(cx);
        window.press("down", cx);
        window.press("enter", cx);
        window.render_frame(cx);
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.try_find("host-name").is_none(), "the host is saved");
    })
    .unwrap();

    let hosts = store_check.hosts().unwrap();
    assert_eq!(hosts.len(), 1);
    assert_eq!(
        hosts[0].auth,
        AuthMethod::Credential {
            id: credential.id.clone()
        }
    );
}

#[gpui_kit::test]
fn ssh_config_imports_hosts_with_jumps_and_dedup(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let existing = Host::new("old-db", "db.internal", "");
    store.save_host(&existing).unwrap();
    let store_check = store.clone();

    let dir = tempfile::tempdir().unwrap();
    let config = dir.path().join("config");
    std::fs::write(
        &config,
        "Host ignored-*\n  User ignored\n\
         Host bastion\n  HostName bastion.example.com\n  User ops\n  Port 2222\n  IdentityFile ~/.ssh/bastion_key\n\
         Host web-1\n  HostName 10.0.0.5\n  User deploy\n  ProxyJump ops@bastion:2222\n\
         Host web-copy\n  HostName 10.0.0.5\n  User deploy\n\
         Host db\n  HostName db.internal\n\
         Host cache\n  HostName cache.internal\n\
         Host loop-a\n  ProxyJump loop-b\n\
         Host loop-b\n  ProxyJump loop-a\n",
    )
    .unwrap();

    let mut workspace_entity = None;
    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        workspace_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace_entity.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let panel = workspace.read(cx).host_panel();
        wqshell::import_dialog::open_path(config.clone(), store.clone(), panel, window, cx);
        window.render_frame(cx);
        assert!(window.try_find("import-list").is_some(), "the dialog opens");

        // Candidates: bastion, web-1, web-copy, db, cache, loop-a, loop-b.
        // web-copy and db duplicate address+port+username and stay unchecked.
        for index in [0, 1, 4, 5, 6] {
            let snapshot = window
                .try_find(format!("import-check-{index}"))
                .unwrap_or_else(|| panic!("checkbox {index} exists"));
            assert_eq!(snapshot.checked(), Some(true), "candidate {index}");
        }
        for index in [2, 3] {
            let snapshot = window.try_find(format!("import-check-{index}")).unwrap();
            assert_eq!(snapshot.checked(), Some(false), "duplicate {index}");
        }
        // Disabled duplicates ignore clicks.
        window.click("import-check-2", cx);
        window.render_frame(cx);
        assert_eq!(
            window.try_find("import-check-2").unwrap().checked(),
            Some(false),
            "a duplicate cannot be checked"
        );

        // Uncheck cache so it is skipped, then import.
        window.click("import-check-4", cx);
        window.render_frame(cx);
        assert_eq!(
            window.try_find("import-check-4").unwrap().checked(),
            Some(false)
        );
        window.click("import", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("import-list").is_none(),
            "the dialog closes after importing"
        );
    })
    .unwrap();

    let hosts = store_check.hosts().unwrap();
    let names: Vec<_> = hosts.iter().map(|h| h.name.as_str()).collect();
    assert_eq!(names, ["old-db", "bastion", "web-1", "loop-a", "loop-b"]);

    let bastion = hosts.iter().find(|h| h.name == "bastion").unwrap();
    assert_eq!(bastion.address, "bastion.example.com");
    assert_eq!(bastion.port, 2222);
    assert_eq!(bastion.username, "ops");
    let home = std::env::var("HOME").unwrap();
    assert_eq!(
        bastion.auth,
        AuthMethod::Key {
            path: format!("{home}/.ssh/bastion_key")
        },
        "IdentityFile keeps the key path, with ~ expanded"
    );

    let web = hosts.iter().find(|h| h.name == "web-1").unwrap();
    assert_eq!(
        web.jump_host_id,
        Some(bastion.id.clone()),
        "ProxyJump resolves to the imported bastion"
    );

    let loop_a = hosts.iter().find(|h| h.name == "loop-a").unwrap();
    let loop_b = hosts.iter().find(|h| h.name == "loop-b").unwrap();
    assert_eq!(loop_a.jump_host_id, Some(loop_b.id.clone()));
    assert_eq!(
        loop_b.jump_host_id, None,
        "the reverse jump would create a cycle and is dropped"
    );

    // The panel reloaded and shows the imported hosts.
    let bastion_row = format!("host-{}", bastion.id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(bastion_row.clone()).is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn import_missing_config_shows_a_notification(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("missing-config");

    let mut workspace_entity = None;
    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        workspace_entity = Some(view.clone());
        Root::new(view, window, cx)
    });
    let workspace = workspace_entity.unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let panel = workspace.read(cx).host_panel();
        wqshell::import_dialog::open_path(missing.clone(), store.clone(), panel, window, cx);
        window.render_frame(cx);
        assert!(
            window.try_find("import-list").is_none(),
            "no dialog without a readable config"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn search_filters_hosts_by_name_address_and_user(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let group = store.create_group("Production", None).unwrap();
    let mut web = Host::new("web-1", "10.0.0.5", "deploy");
    web.group_id = Some(group.id.clone());
    store.save_host(&web).unwrap();
    let db = Host::new("db-1", "db.internal", "admin");
    store.save_host(&db).unwrap();
    let cache = Host::new("cache-1", "cache.internal", "deploy");
    store.save_host(&cache).unwrap();

    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    let web_row = format!("host-{}", web.id);
    let db_row = format!("host-{}", db.id);
    let cache_row = format!("host-{}", cache.id);
    let group_row = format!("group-{}", group.id);

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(web_row.clone()).is_some());
        assert!(window.try_find(db_row.clone()).is_some());
        assert!(window.try_find(cache_row.clone()).is_some());
        assert!(window.try_find(group_row.clone()).is_some());

        // Username matches flatten the tree to the matching hosts.
        window.click("host-search", cx);
        window.input("deploy", cx);
        window.render_frame(cx);
        assert!(window.try_find(web_row.clone()).is_some());
        assert!(window.try_find(cache_row.clone()).is_some());
        assert!(window.try_find(db_row.clone()).is_none());
        assert!(window.try_find(group_row.clone()).is_none());

        // Address substring narrows to a single host.
        window.press("cmd-a", cx);
        window.input("10.0.0", cx);
        window.render_frame(cx);
        assert!(window.try_find(web_row.clone()).is_some());
        assert!(window.try_find(cache_row.clone()).is_none());

        // No match shows the empty state.
        window.press("cmd-a", cx);
        window.input("zzz", cx);
        window.render_frame(cx);
        assert!(window.try_find(web_row.clone()).is_none());
        assert!(window.try_find(db_row.clone()).is_none());
        assert!(window.try_find(cache_row.clone()).is_none());

        // Clearing the query restores the grouped tree.
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        assert!(window.try_find(web_row.clone()).is_some());
        assert!(window.try_find(db_row.clone()).is_some());
        assert!(window.try_find(cache_row.clone()).is_some());
        assert!(window.try_find(group_row.clone()).is_some());
    })
    .unwrap();
}

#[gpui_kit::test]
fn extended_settings_pages_apply_and_persist_changes(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    cx.update(|_| Language::English.apply());
    let settings = Rc::new(RefCell::new(Settings {
        highlights: wqshell::settings::HighlightSettings {
            enabled: true,
            builtins_enabled: true,
            preset: Default::default(),
            rules: Vec::new(),
        },
        ..Settings::default()
    }));
    let language = Rc::new(Cell::new(Language::English));
    let appearance = Rc::new(Cell::new(Appearance::System));
    let terminal_scheme = Rc::new(Cell::new(TerminalScheme::WQSHELL));
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let harness = cx.new(|_| SettingsHarness {
            language: language.clone(),
            appearance: appearance.clone(),
            terminal_scheme: terminal_scheme.clone(),
            terminal_font: Rc::new(RefCell::new((
                Settings::default().terminal_font,
                Settings::default().terminal_font_size,
                Settings::default().terminal_line_height,
            ))),
            settings: settings.clone(),
        });
        Root::new(harness, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-settings", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        assert!(!settings.borrow().minimize_on_close);
        window.click("close-action-true", cx);
        window.render_frame(cx);
        assert!(settings.borrow().minimize_on_close);
        window.click("close-action-false", cx);
        window.render_frame(cx);
        assert!(!settings.borrow().minimize_on_close);
        window.click("settings-port-forwarding", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-open-forwarding").is_some());
        assert!(!settings.borrow().show_forwarding_button);
        window.click("show-forwarding-button", cx);
        window.render_frame(cx);
        assert!(settings.borrow().show_forwarding_button);
        window.click("settings-hosts", cx);
        window.render_frame(cx);
        assert!(window.try_find("host-icon-style-custom").is_none());
        window.click("choose-host-icons", cx);
        window.render_frame(cx);
        use wqshell::settings::HostMark;
        window.click("debian-circle", cx);
        window.render_frame(cx);
        for (id, choice) in [
            ("ubuntu-classic", HostMark::Classic),
            ("ubuntu-heritage", HostMark::Heritage),
            ("ubuntu-circle", HostMark::Circle),
            ("ubuntu-soft", HostMark::Soft),
            ("ubuntu-square", HostMark::Square),
            ("ubuntu-mark", HostMark::Mark),
        ] {
            assert!(window.find(id).visible());
            window.click(id, cx);
            window.render_frame(cx);
            assert_eq!(
                settings
                    .borrow()
                    .host_icons
                    .get("ubuntu")
                    .copied()
                    .unwrap_or_default(),
                choice
            );
            assert_eq!(settings.borrow().host_icons["debian"], HostMark::Circle);
        }
        window.click("reset-host-icons", cx);
        window.render_frame(cx);
        assert!(settings.borrow().host_icons.is_empty());
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("host-icon-style-generic", cx);
        window.render_frame(cx);
        assert!(window.try_find("ubuntu-mark").is_none());
        window.click("host-icon-style-brand", cx);
        window.render_frame(cx);
        window.click("settings-transfers", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-transfers-page").is_some());
        window.click("file-icon-theme", cx);
        for _ in 0..3 {
            window.press("down", cx);
        }
        window.press("enter", cx);
        assert_eq!(
            settings.borrow().file_icon_theme,
            wqshell::file_icons::FileIconTheme::Engineering
        );
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("file-icon-theme", cx);
        for _ in 0..4 {
            window.press("down", cx);
        }
        window.press("enter", cx);
        assert_eq!(
            settings.borrow().file_icon_theme,
            wqshell::file_icons::FileIconTheme::Warm
        );
        window.render_frame(cx);
        assert!(window.try_find("download-directory-input").is_none());
        let path = window.find("download-directory-path").bounds();
        let change = window.find("download-directory-choose").bounds();
        let label = window.find("download-directory-label").bounds();
        assert!(label.right() <= path.left() && path.right() <= change.left());
        assert!((path.center().y - change.center().y).abs() <= px(2.));
        assert_eq!(
            path.left(),
            window.find("ask-download-destination").bounds().left()
        );
        window.click("ask-download-destination", cx);
        assert!(settings.borrow().ask_download_destination);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        assert!(window.try_find("download-directory-default").is_none());
        window.click("download-directory-choose", cx);
    })
    .unwrap();
    cx.run_until_parked();

    let selected_directory = tempfile::tempdir().unwrap();
    let long_path = selected_directory
        .path()
        .join("long-folder-".repeat(9))
        .join("downloads");
    std::fs::create_dir_all(&long_path).unwrap();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|options| {
        assert!(options.directories && !options.files && !options.multiple);
        Some(vec![long_path.clone()])
    });
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(settings.borrow().download_directory, long_path);
        let path = window.find("download-directory-path").bounds();
        let choose = window.find("download-directory-choose").bounds();
        let reset = window.find("download-directory-default").bounds();
        assert!(path.right() <= choose.left());
        assert!(reset.right() <= window.find("settings-content").bounds().right());
        window.click("download-directory-default", cx);
        window.render_frame(cx);
        assert!(window.try_find("download-directory-default").is_none());
        assert_eq!(
            settings.borrow().download_directory,
            Settings::default().effective_download_directory()
        );

        window.click("settings-terminal-group", cx);
        window.render_frame(cx);
        assert!(window.try_find("settings-terminal-interaction").is_none());
        window.click("settings-terminal-group", cx);
        window.render_frame(cx);
        window.click("settings-shell-integration", cx);
        window.render_frame(cx);
        assert!(!settings.borrow().shell_integration);
        window.click("enable-shell-integration", cx);
        window.render_frame(cx);
        assert!(settings.borrow().shell_integration);
        window.click("settings-terminal-interaction", cx);
        window.render_frame(cx);
        let style = window.find("cursor-Block").bounds();
        let blink = window.find("cursor-blinking-switch").bounds();
        assert!(style.bottom() < blink.top());
        assert!((style.left() - blink.left()).abs() <= px(2.));
        window.click("cursor-Beam", cx);
        window.click("cursor-blinking-switch", cx);
        assert_eq!(
            settings.borrow().cursor_style,
            wqshell::settings::CursorStyle::Beam
        );
        assert!(!settings.borrow().cursor_blinking);

        window.click("settings-terminal-background", cx);
        window.render_frame(cx);
        assert!(window.find("terminal-background-preview").visible());
        assert!(window.try_find("choose-terminal-background").is_some());
        assert!(window.try_find("remove-terminal-background").is_some());
        let brightness = window.find("terminal-brightness-slider").bounds().size;
        window.click_at(
            "terminal-brightness-slider",
            point(brightness.width * 0.75, brightness.height / 2.),
            cx,
        );
        window.render_frame(cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        assert!(settings.borrow().terminal_visuals.brightness > 100);
        window.click("reset-terminal-background", cx);
        window.render_frame(cx);
        assert_eq!(settings.borrow().terminal_visuals.brightness, 100);

        window.click("settings-keyword-highlighting", cx);
    })
    .unwrap();
    cx.executor()
        .advance_clock(std::time::Duration::from_millis(300));
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("highlight-pattern-0").is_none());
        assert!(window.try_find("highlight-builtins-list").is_none());
        assert!(window.try_find("highlight-preview-status").is_none());
        window.click("highlight-preset", cx);
        for _ in 0..3 {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            settings.borrow().highlights.preset,
            wqshell::settings::HighlightPreset::Network
        );
        window.hover("highlight-builtins-details", cx);
        window.click("highlight-builtins-details", cx);
        window.render_frame(cx);
        assert!(window.try_find("highlight-builtins-list").is_some());
        window.click("highlight-builtins-details", cx);
        window.render_frame(cx);

        window.click("highlight-builtins-switch", cx);
        window.render_frame(cx);
        assert!(!settings.borrow().highlights.builtins_enabled);
        assert!(window.try_find("highlight-preview-status").is_some());
        window.click("highlight-enabled-switch", cx);
        window.click("highlight-enabled-switch", cx);
        assert!(settings.borrow().highlights.enabled);
        assert!(settings.borrow().highlights.builtins_enabled);
        window.click("highlight-sample-toggle", cx);
        assert!(window.try_find("highlight-sample").is_some());
        window.click("highlight-sample", cx);
        window.input("ERROR custom output", cx);
        window.click("highlight-sample-toggle", cx);
        window.click("highlight-builtins-details", cx);
        window.click(("highlight-copy-rule", 0usize), cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("highlight-builtins-list").is_none());
        assert_eq!(window.find("highlight-pattern-0").focused(), Some(true));
        assert!(
            settings.borrow().highlights.rules[0]
                .pattern
                .contains("ERROR")
        );
        assert!(!settings.borrow().highlights.rules[0].notify);
        window.scroll(
            "highlight-settings-scroll",
            ScrollDelta::Lines(point(0., -400.)),
            cx,
        );
        window.click(("highlight-test-rule", 0usize), cx);
        assert!(window.try_find("highlight-single-rule-preview").is_some());
        window.click(("highlight-test-rule", 0usize), cx);
        let preview = window.find("highlight-live-preview").bounds();
        let row = window.find("highlight-rule-0").bounds();
        assert!(preview.bottom() < row.top());
        assert!(row.size.height <= px(42.));
        assert_eq!(
            window.find("highlight-pattern-0").bounds().top(),
            window.find("highlight-note-0").bounds().top()
        );
        window.scroll(
            "highlight-settings-scroll",
            ScrollDelta::Lines(point(0., 400.)),
            cx,
        );
        window.click("highlight-enabled-switch", cx);
        assert!(!settings.borrow().highlights.enabled);
        window.click("highlight-add", cx);
        window.render_frame(cx);
        assert_eq!(settings.borrow().highlights.rules.len(), 2);
        window.scroll(
            "highlight-settings-scroll",
            ScrollDelta::Lines(point(0., -400.)),
            cx,
        );
        window.click("highlight-pattern-1", cx);
        window.press("cmd-a", cx);
        window.input("WARN", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        assert_eq!(settings.borrow().highlights.rules[1].pattern, "WARN");

        window.click("settings-shortcuts", cx);
        window.render_frame(cx);
        {
            let row = window.within("shortcut-row-0");
            let modifier = row.find(("shortcut-key", 0usize)).bounds();
            let key = row.find(("shortcut-key", 1usize)).bounds();
            assert!(modifier.right() < key.left());
            assert!(row.try_find(("shortcut-key", 2usize)).is_none());
        }
        window.click("shortcut-search", cx);
        window.input("cmd-s", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("shortcut-search").value().as_deref(),
            Some("cmd-s")
        );
        assert!(window.try_find("shortcut-row-0").is_none());
        for action in ["command-history", "reopen-tab", "save-file"] {
            let index = wqshell::shortcuts::SHORTCUTS
                .iter()
                .position(|s| s.id == action)
                .unwrap();
            assert!(
                window.try_find(format!("shortcut-row-{index}")).is_some(),
                "{action}"
            );
        }
        window.press("cmd-a", cx);
        window.press("backspace", cx);
        window.render_frame(cx);
        window.click("shortcut-edit-1", cx);
        window.press("cmd-shift-]", cx);
        window.render_frame(cx);
        assert!(window.try_find("shortcut-recorder-1").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("shortcut-edit-0", cx);
        window.press("a", cx);
        window.render_frame(cx);
        assert!(window.try_find("shortcut-recorder-0").is_some());
        window.press("escape", cx);
        window.render_frame(cx);
        assert!(window.try_find("shortcut-recorder-0").is_none());
        window.click("shortcut-edit-0", cx);
        window.render_frame(cx);
        window.click("shortcut-search", cx);
        window.render_frame(cx);
        assert!(window.try_find("shortcut-recorder-0").is_none());
        window.click("shortcut-edit-0", cx);
        window.press("cmd-alt-shift-k", cx);
        window.render_frame(cx);
        {
            let row = window.within("shortcut-row-0");
            for index in 0..4usize {
                assert!(row.find(("shortcut-key", index)).visible());
            }
            assert!(row.try_find(("shortcut-key", 4usize)).is_none());
        }
        assert!(window.try_find("shortcut-recorder-0").is_none());
        assert!(settings.borrow().shortcut_overrides["open-settings"].is_some());
        let custom = settings.borrow().shortcut_overrides["open-settings"].clone();
        window.click("shortcut-enabled-0", cx);
        assert_eq!(settings.borrow().shortcut_overrides["open-settings"], None);
        window.render_frame(cx);
        window.click("shortcut-enabled-0", cx);
        assert_eq!(
            settings.borrow().shortcut_overrides["open-settings"],
            custom
        );
        window.render_frame(cx);
        window.click("shortcut-reset-0", cx);
        assert!(
            !settings
                .borrow()
                .shortcut_overrides
                .contains_key("open-settings")
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.update(|_| Language::System.apply());
}

#[cfg(target_os = "macos")]
#[gpui_kit::test]
fn macos_settings_menu_works_unfocused_with_tabs_attached_to_terminal(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let host = Host::new("Preview", "127.0.0.1", "dev");
    let terminal = cx.new(|_| Terminal::new(80, 24));
    let view = cx.new(|cx| TerminalView::new(host.clone(), terminal, cx));
    let handle = cx.open_window(size(px(720.), px(480.)), |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            workspace.enable_macos_top_bar(window, cx);
            workspace.insert_terminal_for_layout_test(host, view, cx);
            workspace
        });
        Root::new(workspace, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        let tabs = window.find("tab-bar").bounds();
        let titlebar = window.find("sidebar-titlebar").bounds();
        let app_name = window.find("sidebar-app-name");
        assert_eq!(app_name.label(), Some("WqShell"));
        assert!(app_name.visible());
        assert!(app_name.bounds().right() <= titlebar.right());
        assert_eq!(tabs.top(), titlebar.top());
        assert_eq!(tabs.left(), titlebar.right());
        assert_eq!(tabs.bottom(), window.find("terminal-panel").bounds().top());
        assert_eq!(tabs.left(), window.find("terminal-panel").bounds().left());
        let split = point(tabs.left(), px(180.));
        window.drag(split, point(split.x + px(32.), split.y), cx);
        let moved_tabs = window.find("tab-bar").bounds();
        assert!(moved_tabs.left() > tabs.left());
        assert_eq!(
            moved_tabs.left(),
            window.find("terminal-panel").bounds().left()
        );
        window.click("terminal-tools-toggle", cx);
        assert!(window.try_find("tools-panel").is_none());
        window.click("terminal-tools-toggle", cx);
        assert!(window.find("tools-panel").visible());
        window.click("terminal-fullscreen-toggle", cx);
        assert!(window.try_find("sidebar-titlebar").is_none());
        window.click("terminal-fullscreen-toggle", cx);
        assert!(window.find("sidebar-titlebar").visible());
        window.blur(cx);
        window.dispatch_action(Box::new(wqshell::shortcuts::OpenSettings), cx);
    })
    .unwrap();
    let settings_window = cx
        .windows()
        .into_iter()
        .find(|window| *window != handle.into())
        .unwrap();
    cx.update_window(settings_window, |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("settings-content").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn group_menu_connects_nested_hosts_without_duplicate_tabs(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let group = store.create_group("Production", None).unwrap();
    let nested = store.create_group("Nested", Some(&group.id)).unwrap();
    for (name, group_id) in [
        ("Direct", Some(group.id.clone())),
        ("Nested host", Some(nested.id)),
        ("Outside", None),
    ] {
        let mut host = Host::new(name, "127.0.0.1", "dev");
        host.group_id = group_id;
        // A missing password exercises tab creation without opening a socket.
        host.auth = AuthMethod::Password;
        store.save_host(&host).unwrap();
    }
    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let workspace =
            cx.new(|cx| Workspace::new(store, Arc::new(MemorySecretStore::default()), window, cx));
        Root::new(workspace, window, cx)
    });
    for _ in 0..2 {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(format!("group-{}", group.id), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.press("down", cx);
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let names = [window.find("tab-0"), window.find("tab-1")];
            assert!(names.iter().any(|tab| tab.label() == Some("Direct")));
            assert!(names.iter().any(|tab| tab.label() == Some("Nested host")));
            assert!(window.try_find("tab-2").is_none());
        })
        .unwrap();
    }
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, &format!("group-{}", group.id));
    })
    .unwrap();
}

#[gpui_kit::test]
fn group_menu_opens_script_and_upload_without_terminal_tabs(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let group = store.create_group("Production", None).unwrap();
    let mut host = Host::new("Web", "127.0.0.1", "dev");
    host.group_id = Some(group.id.clone());
    host.auth = AuthMethod::Password;
    store.save_host(&host).unwrap();
    let mut other = Host::new("Database", "127.0.0.2", "dev");
    other.group_id = Some(group.id.clone());
    other.auth = AuthMethod::Password;
    store.save_host(&other).unwrap();
    let handle = cx.open_window(size(px(960.), px(800.)), |window, cx| {
        let workspace =
            cx.new(|cx| Workspace::new(store, Arc::new(MemorySecretStore::default()), window, cx));
        Root::new(workspace, window, cx)
    });
    let mut opened = Vec::new();
    for (presses, script) in [(2, true), (3, false)] {
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.right_click(format!("group-{}", group.id), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, window, cx| {
            for _ in 0..presses {
                window.press("down", cx);
            }
            window.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let task = cx
            .windows()
            .into_iter()
            .find(|window| *window != handle.into() && !opened.contains(window))
            .unwrap();
        opened.push(task);
        cx.update_window(task, |_, window, cx| {
            window.render_frame(cx);
            assert!(window.find("group-task").visible());
            let toolbar = window.find("group-task-toolbar").bounds();
            let content = window.find("group-task-content").bounds();
            let targets = window.find("group-targets-pane").bounds();
            assert!(toolbar.bottom() <= content.origin.y);
            assert!(content.right() <= targets.origin.x);
            assert_eq!(content.origin.y, targets.origin.y);
            assert!(window.find("group-start").visible());
            assert_eq!(window.try_find("group-command").is_some(), script);
            assert_eq!(window.try_find("group-files").is_some(), !script);
            assert_eq!(window.try_find("group-file-list").is_some(), !script);
            assert!(window.try_find("group-marker").is_none());
            assert_eq!(window.try_find("group-directory").is_some(), !script);
            assert_eq!(window.try_find("group-overwrite").is_some(), !script);
            if !script {
                let directory = window.find("group-directory").bounds();
                assert!(directory.size.width <= px(440.));
                assert!(directory.size.height >= px(30.));
            }
            let first = ("group-host", 0usize);
            let second = ("group-host", 1usize);
            assert_eq!(window.find(first).checked(), Some(true));
            assert_eq!(window.find(second).checked(), Some(true));
            window.click(second, cx);
            window.render_frame(cx);
            assert_eq!(window.find(first).checked(), Some(true));
            assert_eq!(window.find(second).checked(), Some(false));
            window.click("group-clear-selection", cx);
            window.render_frame(cx);
            assert_eq!(window.find(first).checked(), Some(false));
            assert_eq!(window.find(second).checked(), Some(false));
            window.click("group-select-all", cx);
            window.render_frame(cx);
            assert_eq!(window.find(first).checked(), Some(true));
            assert_eq!(window.find(second).checked(), Some(true));
            if script {
                let label = window.find("group-command-label").bounds();
                let editor = window.find("group-command").bounds();
                let options = window.find("group-execution-options").bounds();
                assert!(label.bottom() <= editor.origin.y);
                assert_eq!(label.origin.x, editor.origin.x);
                assert!(editor.size.width > label.size.width);
                assert!(editor.bottom() < options.origin.y);
                assert!(options.size.width < editor.size.width / 2.);
                window.click("group-execution-options", cx);
                window.render_frame(cx);
                assert!(window.find("group-marker").visible());
                assert!(window.find("group-directory").visible());
                let marker = window.find("group-marker");
                let directory = window.find("group-directory").bounds();
                let directory_label = window.find("group-directory-label").bounds();
                let marker_label = window.find("group-marker-label").bounds();
                assert!(directory_label.bottom() <= directory.origin.y);
                assert!(marker_label.bottom() <= marker.bounds().origin.y);
                assert_eq!(directory_label.origin.x, directory.origin.x);
                assert_eq!(marker_label.origin.x, marker.bounds().origin.x);
                assert_eq!(marker.bounds().size.width, directory.size.width);
                assert_eq!(marker.bounds().size.height, directory.size.height);
                assert_eq!(marker.value().as_deref(), Some(""));
            }
        })
        .unwrap();
        if script {
            cx.update_window(task, |_, window, cx| {
                window.click(("group-host", 1usize), cx);
                window.click("group-command", cx);
            })
            .unwrap();
            let command = format!("# {}\nuptime\nprintf '%s\\n' \"$HOME\"\n", "x".repeat(4096));
            cx.update_window(task, |_, window, cx| {
                let paste = if cfg!(target_os = "macos") {
                    "cmd-v"
                } else {
                    "ctrl-v"
                };
                cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string(command.clone()));
                window.press(paste, cx);
                window.render_frame(cx);
                assert_eq!(window.find("group-command").focused(), Some(true));
                let content = window.find("group-task-content").bounds();
                window.click_at(
                    "group-task-content",
                    point(px(10.), content.size.height - px(10.)),
                    cx,
                );
                window.render_frame(cx);
                assert_eq!(window.find("group-command").focused(), Some(false));
                let compact = window.find("group-command").bounds().size.height;
                assert_eq!(
                    window.find("group-command").value().as_deref(),
                    Some(command.as_str())
                );
                window.click("group-command-size", cx);
                window.render_frame(cx);
                assert!(window.find("group-command").bounds().size.height > compact);
                assert_eq!(
                    window.find("group-command").value().as_deref(),
                    Some(command.as_str())
                );
                window.click("group-command-size", cx);
                window.render_frame(cx);
                assert_eq!(window.find("group-command").bounds().size.height, compact);
                assert_eq!(
                    window.find("group-command").value().as_deref(),
                    Some(command.as_str())
                );
                window.click("group-start", cx);
                window.render_frame(cx);
                assert!(window.find(("group-report", 0usize)).visible());
                assert!(window.try_find(("group-report", 1usize)).is_none());
            })
            .unwrap();
        }
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("tab-0").is_none());
        })
        .unwrap();
    }
    cx.update_window(handle.into(), |_, window, cx| {
        release_context_menu(window, cx, &format!("group-{}", group.id));
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_tabs_wrap_to_three_rows_and_reveal_overflow_selection(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let handle = cx.open_window(size(px(720.), px(720.)), |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            for index in 0..12 {
                let host = Host::new(format!("Session {index}"), "127.0.0.1", "dev");
                let terminal = cx.new(|_| Terminal::new(80, 24));
                let view = cx.new(|cx| TerminalView::new(host.clone(), terminal, cx));
                workspace.insert_terminal_for_layout_test(host, view, cx);
            }
            workspace
        });
        Root::new(workspace, window, cx)
    });
    let mut first_hidden = None;
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find(("terminal-tab-row", 2usize)).visible());
        assert!(window.try_find(("terminal-tab-row", 3usize)).is_none());
        assert!(window.find("tab-11").visible());
        first_hidden = (0..11).find(|id| window.try_find(format!("tab-{id}")).is_none());
        assert!(first_hidden.is_some());
        window.click("more-terminal-tabs", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("search-tabs").focused(), Some(true));
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window
                .find(format!("tab-{}", first_hidden.unwrap()))
                .visible()
        );
        assert!(window.try_find("tab-11").is_none());
        window.click("more-terminal-tabs", cx);
        window.render_frame(cx);
        window.input("Session 11", cx);
        window.render_frame(cx);
        assert!(window.find(("pick-session", 11usize)).visible());
        assert!(window.try_find(("pick-session", 0usize)).is_none());
        window.click(("close-session", 11usize), cx);
        window.render_frame(cx);
        assert!(window.try_find(("pick-session", 11usize)).is_none());
        window.press("escape", cx);
        window.render_frame(cx);
        window.click("terminal-fullscreen-toggle", cx);
        assert!(window.find(("terminal-tab-row", 0usize)).visible());
        assert!(window.try_find(("terminal-tab-row", 1usize)).is_none());
        assert!(window.find("more-terminal-tabs").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_context_menu_confirms_closing_following_sessions(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let handle = cx.open_window(size(px(960.), px(720.)), |window, cx| {
        let workspace = cx.new(|cx| {
            let mut workspace = Workspace::new(
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                window,
                cx,
            );
            for index in 0..4 {
                let host = Host::new(format!("Session {index}"), "127.0.0.1", "dev");
                let terminal = cx.new(|_| Terminal::new(80, 24));
                let view = cx.new(|cx| TerminalView::new(host.clone(), terminal, cx));
                workspace.insert_terminal_for_layout_test(host, view, cx);
            }
            workspace
        });
        Root::new(workspace, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.right_click("tab-1", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        // Window actions precede the three close actions.
        for _ in 0..9 {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("tab-3").visible());
        assert!(window.find("cancel").visible());
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.find("tab-0").visible());
        assert!(window.find("tab-1").visible());
        assert!(window.try_find("tab-2").is_none());
        assert!(window.try_find("tab-3").is_none());
        release_context_menu(window, cx, "tab-1");
    })
    .unwrap();
}

#[gpui_kit::test]
fn connection_manager_returns_after_deselecting_a_host(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let host = Host::new("web", "example.com", "ops");
    store.save_host(&host).unwrap();
    store.record_recent_host(&host.id).unwrap();
    store.record_recent_host(&host.id).unwrap();
    assert_eq!(store.recent_host_ids().unwrap(), vec![host.id.clone()]);
    let row = format!("host-{}", host.id);
    let saved = store.clone();
    let handle = cx.open_window(size(px(1050.), px(750.)), |window, cx| {
        let workspace =
            cx.new(|cx| Workspace::new(store, Arc::new(MemorySecretStore::default()), window, cx));
        Root::new(workspace, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(window.find("home-brand").label(), Some("WqShell"));
        assert!(window.find(format!("recent-{}", host.id)).visible());
        window.right_click(format!("recent-{}", host.id), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("popup-menu").is_some());
        window.press("down", cx);
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(format!("recent-{}", host.id)).is_none());
        assert!(saved.recent_host_ids().unwrap().is_empty());
        assert!(saved.last_connections().unwrap().contains_key(&host.id));
        assert!(window.find(row.clone()).visible());
        assert!(window.try_find("home-import-FinalShell").is_none());
        assert!(window.try_find("home-import-toggle").is_none());
        for back in ["host-tree-blank", row.as_str()] {
            window.render_frame(cx);
            window.click(row.clone(), cx);
            window.render_frame(cx);
            assert!(window.try_find("host-details").is_none());
            assert!(window.find("connection-manager").visible());
            window.click(back.to_owned(), cx);
        }
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("home-new-host", cx);
        window.render_frame(cx);
        assert!(window.find("host-name").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn manager_filters_linked_hosts_and_returns_home(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let key = Credential {
        id: "deploy".into(),
        name: "Deploy".into(),
        kind: CredentialKind::Key {
            path: "/tmp/demo-key".into(),
        },
    };
    store.save_credential(&key).unwrap();
    let mut host = Host::new("web", "example.com", "ops");
    host.auth = AuthMethod::Credential { id: key.id };
    store.save_host(&host).unwrap();
    let other = Host::new("db", "db.test", "ops");
    store.save_host(&other).unwrap();
    let handle = cx.open_window(size(px(1240.), px(780.)), |window, cx| {
        let workspace =
            cx.new(|cx| Workspace::new(store, Arc::new(MemorySecretStore::default()), window, cx));
        Root::new(workspace, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        for id in [
            "home-manager",
            "manager-keys-tab",
            "manager-grid",
            "key-usage-deploy",
        ] {
            window.click(id, cx);
            window.render_frame(cx);
        }
        assert!(window.find(format!("manager-host-{}", host.id)).visible());
        assert!(
            window
                .try_find(format!("manager-host-{}", other.id))
                .is_none()
        );
        window.click("clear-usage", cx);
        window.render_frame(cx);
        assert!(window.find(format!("manager-host-{}", other.id)).visible());
        assert!(window.try_find("manager-columns").is_none());
        assert!(window.find(format!("manager-host-{}", host.id)).visible());
        window.click("manager-list", cx);
        window.render_frame(cx);
        assert!(window.find("manager-columns").visible());
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        window.render_frame(cx);
        assert!(window.find("home-manager").visible());
    })
    .unwrap();
}

#[gpui_kit::test]
fn terminal_find_escape_and_multiline_preview(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let terminal = cx.new(|_| Terminal::new(80, 24));
    terminal.update(cx, |term, _| term.feed(b"first error\r\nsecond ERROR"));
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view =
            cx.new(|cx| TerminalView::new(Host::new("test", "localhost", "user"), terminal, cx));
        let harness = cx.new(|_| TerminalLayoutHarness { view });
        Root::new(harness, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("terminal-view", cx);
        window.press("ctrl-shift-f", cx);
        window.render_frame(cx);
        window.find("terminal-find-bar");
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.input("error", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("terminal-find-count").value().as_deref(),
            Some("2/2")
        );
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert_eq!(
            window.find("terminal-find-count").value().as_deref(),
            Some("1/2")
        );
        window.press("escape", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("terminal-find-bar").is_none());
        cx.write_to_clipboard(gpui_kit::ClipboardItem::new_string("pwd\nls".into()));
        window.press("ctrl-shift-v", cx);
        window.render_frame(cx);
        window.find("paste-preview-editor");
    })
    .unwrap();
}

#[cfg(unix)]
#[gpui_kit::test]
fn host_key_manager_removes_only_confirmed_alias(cx: &mut TestAppContext) {
    // Isolate known_hosts and the home directory from concurrent settings tests.
    let Ok(home) = std::env::var("WQSHELL_HOST_KEY_TEST_HOME") else {
        let dir = tempfile::tempdir().unwrap();
        let result = std::process::Command::new(std::env::current_exe().unwrap())
            .args([
                "--exact",
                "host_key_manager_removes_only_confirmed_alias",
                "--nocapture",
            ])
            .env("HOME", dir.path())
            .env("WQSHELL_HOST_KEY_TEST_HOME", dir.path())
            .status()
            .unwrap();
        assert!(result.success());
        return;
    };
    let home = std::path::PathBuf::from(home);
    assert_eq!(std::env::home_dir().unwrap(), home);
    std::fs::create_dir(home.join(".ssh")).unwrap();
    let path = home.join(".ssh/known_hosts");
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIAEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEB";
    let initial = format!("alpha,[beta]:2202 {key}\n");
    std::fs::write(&path, &initial).unwrap();
    let _ui = init_ui_test(cx);
    cx.update(|_| Language::English.apply());
    let settings = Rc::new(RefCell::new(Settings {
        highlights: wqshell::settings::HighlightSettings {
            enabled: true,
            builtins_enabled: true,
            preset: Default::default(),
            rules: Vec::new(),
        },
        ..Settings::default()
    }));
    let language = Rc::new(Cell::new(Language::English));
    let appearance = Rc::new(Cell::new(Appearance::System));
    let terminal_scheme = Rc::new(Cell::new(TerminalScheme::WQSHELL));
    let handle = cx.open_window(size(px(1100.), px(800.)), |window, cx| {
        let harness = cx.new(|_| SettingsHarness {
            language: language.clone(),
            appearance: appearance.clone(),
            terminal_scheme: terminal_scheme.clone(),
            terminal_font: Rc::new(RefCell::new((
                Settings::default().terminal_font,
                Settings::default().terminal_font_size,
                Settings::default().terminal_line_height,
            ))),
            settings: settings.clone(),
        });
        Root::new(harness, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-settings", cx);
    })
    .unwrap();
    cx.run_until_parked();

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("settings-hosts", cx);
        window.render_frame(cx);
        window.click("manage-host-keys", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.find("host-key-manager").visible());
        window.click("host-key-search", cx);
        window.input("2202", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find(("remove-host-key", 0usize)).is_none());
        window.click(("remove-host-key", 1usize), cx);
        window.render_frame(cx);
        window.click("cancel", cx);
        window.render_frame(cx);
        assert_eq!(std::fs::read_to_string(&path).unwrap(), initial);
        window.click(("remove-host-key", 1usize), cx);
        window.render_frame(cx);
        window.click("ok", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        format!("alpha {key}\n")
    );
}

#[gpui_kit::test]
fn manager_offers_import_and_export_cards(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    store
        .save_host(&Host::new("web", "example.test", "ops"))
        .unwrap();
    let handle = cx.open_window(size(px(1120.), px(800.)), |window, cx| {
        let workspace =
            cx.new(|cx| Workspace::new(store, Arc::new(MemorySecretStore::default()), window, cx));
        Root::new(workspace, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("home-manager", cx);
        window.render_frame(cx);
        window.click("manager-import", cx);
        window.render_frame(cx);
        for source in [
            "FinalShell",
            "Xshell",
            "SecureCRT",
            "MobaXterm",
            "OpenSSH",
            "WqShell",
        ] {
            assert!(window.find(format!("import-{source}")).visible());
        }
        gpui_kit::component::WindowExt::close_dialog(window, cx);
        window.render_frame(cx);
        window.click("manager-export", cx);
        window.render_frame(cx);
        for source in ["FinalShell", "Xshell", "WqShell"] {
            assert!(window.find(format!("export-{source}")).visible());
        }
        window.click("export-Xshell", cx);
    })
    .unwrap();
    cx.run_until_parked();
    assert!(cx.did_prompt_for_paths());
    cx.simulate_path_prompt_response(|_| None);
}

#[gpui_kit::test]
fn locate_current_connection_scrolls_long_host_list(cx: &mut TestAppContext) {
    let _ui = init_ui_test(cx);
    let store = Store::open_in_memory().unwrap();
    let mut row = String::new();
    for n in 0..51 {
        let host = Host::new(&format!("server-{n:02}"), "10.0.0.5", "deploy");
        store.save_host(&host).unwrap();
        if n == 25 {
            row = format!("host-{}", host.id);
        }
    }
    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view =
            cx.new(|cx| Workspace::new(store, Arc::new(MemorySecretStore::default()), window, cx));
        Root::new(view, window, cx)
    });
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("host-search", cx);
        window.input("server-25", cx);
        window.render_frame(cx);
        window.double_click(row.clone(), cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("locate-current-host", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        for _ in 0..4 {
            window.render_frame(cx);
        }
        let center = window.find("host-tree").bounds().center().y;
        let y = window.find(row.clone()).bounds().center().y;
        assert!((y - center).abs() < px(3.), "{y:?} vs {center:?}");
    })
    .unwrap();

    cx.update_window(handle.into(), |_, window, cx| {
        window.click("connection-sidebar-toggle", cx);
        window.render_frame(cx);
        assert!(window.try_find("host-search").is_none());
        window.right_click("tab-0", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        for _ in 0..3 {
            window.press("down", cx);
        }
        window.press("enter", cx);
    })
    .unwrap();
    cx.run_until_parked();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("host-search").is_some());
        assert!(window.try_find(row.clone()).is_some());
    })
    .unwrap();
}
