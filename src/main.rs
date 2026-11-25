use std::sync::Arc;

use gpui_kit::component::Root;
use gpui_kit::*;
use rssh::workspace::Workspace;
use rssh_hosts::{KeyringStore, Store};

fn main() {
    rssh::i18n::init();
    let data_dir = dirs::data_dir()
        .expect("cannot resolve the user data directory")
        .join("rssh");
    let store = Store::open(&data_dir.join("hosts.db")).expect("cannot open the hosts database");
    let secrets = Arc::new(KeyringStore::new("rssh"));

    gpui_kit::application()
        .with_assets(gpui_kit::assets::Assets)
        .run(move |cx| {
            gpui_kit::init(cx);
            let store = store.clone();
            let secrets = secrets.clone();
            cx.spawn(async move |cx| {
                cx.open_window(
                    WindowOptions {
                        titlebar: Some(TitlebarOptions {
                            title: Some("rssh".into()),
                            ..Default::default()
                        }),
                        window_min_size: Some(gpui_kit::size(px(720.), px(480.))),
                        ..Default::default()
                    },
                    |window, cx| {
                        let view = cx.new(|cx| Workspace::new(store, secrets, window, cx));
                        cx.new(|cx| Root::new(view, window, cx))
                    },
                )
                .expect("failed to open window");
            })
            .detach();
        });
}
