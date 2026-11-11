use std::sync::Arc;

use gpui_kit::test::TestWindowExt;
use gpui_kit::{AppContext as _, TestAppContext, component::Root, px, size};
use rssh::workspace::Workspace;
use rssh_hosts::{
    ForwardDirection, Host, MemorySecretStore, SecretStore as _, Store, host_password_key,
};

#[gpui_kit::test]
fn creates_a_host_through_the_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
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
        window.click("new-host", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_some(),
            "the new-host dialog opens"
        );

        // Negative case: saving with empty required fields keeps the dialog open.
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("host-name").is_some(),
            "empty form is rejected"
        );

        window.click("host-name", cx);
        window.input("web-1", cx);
        window.click("host-address", cx);
        window.input("10.0.0.5", cx);
        window.click("host-username", cx);
        window.input("deploy", cx);
        window.click("host-password", cx);
        window.input("s3cret", cx);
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
    assert_eq!(hosts[0].port, 22);
    assert_eq!(
        secrets_check
            .get(&host_password_key(&hosts[0].id))
            .unwrap()
            .as_deref(),
        Some("s3cret"),
        "the password goes to the secret store, not the database"
    );

    // Double-clicking the saved host opens its detail view with a Connect button.
    let row_id = format!("host-{}", hosts[0].id);
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        assert!(
            window.try_find("connect").is_some(),
            "the host detail view appears"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn creates_a_group_through_the_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
    let store = Store::open_in_memory().unwrap();
    let secrets = Arc::new(MemorySecretStore::default());
    let store_check = store.clone();

    let handle = cx.open_window(size(px(960.), px(640.)), |window, cx| {
        let view = cx.new(|cx| Workspace::new(store.clone(), secrets.clone(), window, cx));
        Root::new(view, window, cx)
    });

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("new-group", cx);
        window.render_frame(cx);
        assert!(window.try_find("group-name").is_some());

        window.click("ok", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("group-name").is_some(),
            "an empty name is rejected"
        );

        window.click("group-name", cx);
        window.input("Production", cx);
        window.click("ok", cx);
        window.render_frame(cx);
        assert!(window.try_find("group-name").is_none());
    })
    .unwrap();

    let groups = store_check.groups().unwrap();
    assert_eq!(groups.len(), 1);
    assert_eq!(groups[0].name, "Production");
}

#[gpui_kit::test]
fn connect_without_a_secret_shows_an_error_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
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
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("connect", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("tab-bar").is_some(),
            "connecting opens a tab"
        );
        assert!(
            window.try_find("connection-error").is_some(),
            "a missing secret fails the tab immediately"
        );
        assert!(window.try_find("connecting").is_none());

        window.click("close-failed", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-bar").is_none(), "the tab closes");
        assert!(
            window.try_find("connect").is_some(),
            "the host detail returns"
        );
    })
    .unwrap();
}

#[gpui_kit::test]
fn connect_with_a_password_starts_a_session_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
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
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("connect", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("connecting").is_some(),
            "the tab shows the connecting state while SSH negotiates"
        );
        assert!(window.try_find("connection-error").is_none());

        window.click("close-tab-0", cx);
        window.render_frame(cx);
        assert!(window.try_find("tab-bar").is_none(), "the tab closes");
    })
    .unwrap();
}

#[gpui_kit::test]
fn forward_rules_are_managed_through_the_dialog(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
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

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("open-forwards", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("forward-rules").is_some(),
            "the rules dialog opens"
        );

        // Negative case: a non-numeric port is rejected without saving.
        window.click("rule-listen-port", cx);
        window.input("abc", cx);
        window.click("add-rule", cx);
        window.render_frame(cx);
        assert!(window.try_find("delete-rule-0").is_none());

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
            window.try_find("delete-rule-0").is_some(),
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

    cx.update_window(handle.into(), |_, window, cx| {
        window.render_frame(cx);
        window.click("delete-rule-0", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("delete-rule-0").is_none(),
            "the rule is removed from the list"
        );
        window.click("done", cx);
        window.render_frame(cx);
        assert!(
            window.try_find("forward-rules").is_none(),
            "the dialog closes"
        );
    })
    .unwrap();
    assert!(store_check.forward_rules(&host_id).unwrap().is_empty());
}

#[gpui_kit::test]
fn connect_through_a_jump_without_a_secret_fails_immediately(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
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
        window.click("connect", cx);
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
    cx.update(gpui_kit::init);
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
        window.click("connect", cx);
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
    cx.update(gpui_kit::init);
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
        window.double_click(row_id.clone(), cx);
    })
    .unwrap();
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
}

#[gpui_kit::test]
fn sftp_with_a_password_starts_a_connecting_tab(cx: &mut TestAppContext) {
    cx.update(gpui_kit::init);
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
    })
    .unwrap();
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
}
