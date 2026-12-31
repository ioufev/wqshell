#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::sync::Arc;

use gpui_kit::component::Root;
use gpui_kit::*;
use wqshell::settings::Settings;
use wqshell::workspace::Workspace;
use wqshell_hosts::{EncryptedSecretStore, Store};

fn open_main_window(store: Store, secrets: Arc<EncryptedSecretStore>, cx: &mut App) {
    let settings = Settings::load();
    wqshell::i18n::init(settings.language);
    cx.spawn(async move |cx| {
        let handle = cx
            .open_window(
                WindowOptions {
                    window_min_size: Some(gpui_kit::size(px(720.), px(480.))),
                    ..Workspace::window_options()
                },
                |window, cx| {
                    let view = cx.new(|cx| {
                        let mut workspace =
                            Workspace::new_with_settings(store, secrets, settings, window, cx);
                        workspace.enable_session_history(window, cx);
                        #[cfg(target_os = "macos")]
                        let workspace = {
                            let mut workspace = workspace;
                            workspace.enable_macos_top_bar(window, cx);
                            workspace
                        };
                        workspace
                    });
                    wqshell::update::init(view.downgrade(), cx);
                    cx.new(|cx| Root::new(view, window, cx))
                },
            )
            .await
            .expect("failed to open window");
        if let Some(success) = cx
            .background_executor()
            .spawn(async { wqshell::update::acknowledge() })
            .await
        {
            use gpui_kit::component::WindowExt;
            let _ = handle.update(cx, |_, window, cx| {
                let msg = if success {
                    format!(
                        "{} {}",
                        wqshell::update::status_text(true),
                        env!("WQSHELL_VERSION")
                    )
                } else {
                    wqshell::update::status_text(false)
                };
                window.push_notification(msg, cx);
            });
        }
    })
    .detach();
}

fn register_terminal_fonts(cx: &App) {
    let fonts = [
        include_bytes!("../assets/fonts/DejaVuSansMNerdFontMono-Bold.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMNerdFontMono-BoldOblique.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMNerdFontMono-Oblique.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMNerdFontMono-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMono-Bold.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMono-BoldOblique.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMono-Oblique.ttf").as_slice(),
        include_bytes!("../assets/fonts/DejaVuSansMono.ttf").as_slice(),
        include_bytes!("../assets/fonts/CascadiaMono-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/CascadiaMono-Bold.ttf").as_slice(),
        include_bytes!("../assets/fonts/CascadiaMono-Italic.ttf").as_slice(),
        include_bytes!("../assets/fonts/CascadiaMono-BoldItalic.ttf").as_slice(),
        include_bytes!("../assets/fonts/IBMPlexMono-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/IBMPlexMono-Bold.ttf").as_slice(),
        include_bytes!("../assets/fonts/IBMPlexMono-Italic.ttf").as_slice(),
        include_bytes!("../assets/fonts/IBMPlexMono-BoldItalic.ttf").as_slice(),
        include_bytes!("../assets/fonts/JetBrainsMonoNL-Regular.ttf").as_slice(),
        include_bytes!("../assets/fonts/JetBrainsMonoNL-Bold.ttf").as_slice(),
        include_bytes!("../assets/fonts/JetBrainsMonoNL-Italic.ttf").as_slice(),
        include_bytes!("../assets/fonts/JetBrainsMonoNL-BoldItalic.ttf").as_slice(),
    ];
    if let Err(error) = cx
        .text_system()
        .add_fonts(fonts.into_iter().map(std::borrow::Cow::Borrowed).collect())
    {
        wqshell::logging::warn("fonts", error);
    }
}

// Release builds use the GUI subsystem. Keep redirected stdio intact for MCP,
// and attach only command-line invocations that need their parent's console.
#[cfg(windows)]
fn attach_cli_console() {
    use std::ffi::c_void;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GetStdHandle(kind: u32) -> *mut c_void;
        fn AttachConsole(process: u32) -> i32;
    }

    unsafe {
        let stdout = GetStdHandle((-11i32) as u32);
        if stdout.is_null() || stdout.addr() == usize::MAX {
            AttachConsole(u32::MAX);
        }
    }
}

// Read from the packaged executable before signing a multi-platform release.
#[used]
static RELEASE_ID: &str = concat!("WQSHELL_VERSION[", env!("WQSHELL_VERSION"), "]");
fn main() {
    std::hint::black_box(RELEASE_ID);
    if wqshell::update::handle_helper() {
        return;
    }
    let mut args = std::env::args_os().skip(1).peekable();
    if args.peek().is_some() {
        #[cfg(windows)]
        attach_cli_console();
        let result = args
            .map(|arg| {
                arg.into_string()
                    .map_err(|_| anyhow::anyhow!("arguments must be valid Unicode"))
            })
            .collect::<anyhow::Result<Vec<_>>>()
            .and_then(|args| wqshell::cli::run(&args));
        if let Err(error) = result {
            eprintln!("{error}");
            std::process::exit(1);
        }
        return;
    }

    let data_dir = dirs::data_dir()
        .expect("cannot resolve the user data directory")
        .join("wqshell");
    wqshell::logging::init(&data_dir.join("logs"));
    let store = Store::open(&data_dir.join("hosts.db")).expect("cannot open the hosts database");
    let secrets = Arc::new(
        EncryptedSecretStore::open(&data_dir.join("vault.key"), &data_dir.join("secrets.vault"))
            .expect("cannot open the encrypted secret vault"),
    );

    let application = gpui_kit::application()
        .with_assets(gpui_kit::assets::AllAssets)
        .with_quit_mode(gpui_kit::QuitMode::LastWindowClosed);
    application.run(move |cx| {
        register_terminal_fonts(cx);
        gpui_kit::init(cx);
        #[cfg(target_os = "macos")]
        wqshell::macos_menu::init(cx);
        wqshell::shortcuts::init(cx);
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
            "icons/clock.svg",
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
