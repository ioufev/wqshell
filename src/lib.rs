// Track the translation catalog as a Cargo input for incremental builds.
const _: &str = include_str!("../locales/app.yml");
rust_i18n::i18n!("locales", fallback = "zh-CN");

pub mod cli;
pub mod command_store;
mod container_files;
pub mod credential_dialog;
mod dialog_input;
mod docker;
mod docker_compose;
mod docker_overview;
mod docker_session;
pub mod file_icons;
pub mod forward_dialog;
mod forward_target;
pub mod group_dialog;
mod group_task;
pub mod host_dialog;
pub mod host_panel;
pub mod i18n;
pub mod import_dialog;
pub mod key_fields;
mod key_generation;
pub mod logging;
#[cfg(target_os = "macos")]
pub mod macos_menu;
pub mod monitor;
mod overlay;
mod ping;
pub mod remote_editor;
mod route_trace;
pub mod settings;
pub mod settings_dialog;
pub mod settings_pages;
pub mod sftp;
pub mod shortcuts;
mod sync;
mod system_icons;
pub mod terminal;
mod visual;
pub mod workspace;

mod columns;

pub mod update;
#[cfg(windows)]
mod windows_tray;
