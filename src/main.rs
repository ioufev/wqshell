use std::sync::Arc;

use gpui_kit::component::Root;
use gpui_kit::*;
use rssh::settings::Settings;
use rssh::workspace::Workspace;
use rssh_hosts::{EncryptedSecretStore, Store};

fn open_main_window(store: Store, secrets: Arc<EncryptedSecretStore>, cx: &mut App) {
    let settings = Settings::load();
    rssh::i18n::init(settings.language);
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
                let view =
                    cx.new(|cx| Workspace::new_with_settings(store, secrets, settings, window, cx));
                cx.new(|cx| Root::new(view, window, cx))
            },
        )
        .expect("failed to open window");
    })
    .detach();
}

fn main() {
    let data_dir = dirs::data_dir()
        .expect("cannot resolve the user data directory")
        .join("rssh");
    let store = Store::open(&data_dir.join("hosts.db")).expect("cannot open the hosts database");
    let secrets = Arc::new(
        EncryptedSecretStore::open(&data_dir.join("vault.key"), &data_dir.join("secrets.vault"))
            .expect("cannot open the encrypted secret vault"),
    );

    let application = gpui_kit::application().with_assets(gpui_kit::assets::AllAssets);
    let reopen_store = store.clone();
    let reopen_secrets = secrets.clone();
    application.on_reopen(move |cx| {
        if cx.windows().is_empty() {
            open_main_window(reopen_store.clone(), reopen_secrets.clone(), cx);
        } else {
            cx.activate(true);
        }
    });
    application.run(move |cx| {
        gpui_kit::init(cx);
        open_main_window(store, secrets, cx);
    });
}

#[cfg(test)]
mod tests {
    use gpui_kit::AssetSource as _;

    #[test]
    fn toolbar_and_appearance_icons_are_embedded() {
        for path in [
            "icons/file-input.svg",
            "icons/key-round.svg",
            "icons/folder-plus.svg",
            "icons/settings.svg",
            "icons/plus.svg",
            "icons/sun-moon.svg",
            "icons/sun.svg",
            "icons/moon.svg",
        ] {
            assert!(
                gpui_kit::assets::AllAssets.load(path).unwrap().is_some(),
                "missing embedded icon: {path}"
            );
        }
    }
}
