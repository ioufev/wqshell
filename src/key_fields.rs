use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::component::{
    ActiveTheme as _, Sizable as _,
    button::Button,
    h_flex,
    input::{InputEvent, InputState},
};
use gpui_kit::{
    IntoElement, ParentElement, Styled, div,
    gpui::{App, AppContext, Entity, PathPromptOptions, Subscription, Window},
};
use wqshell_hosts::{SecretStore, key_passphrase_key};

use crate::i18n::t;

fn choose_key_path(key_path: &Entity<InputState>, window: &mut Window, cx: &mut App) {
    let key_path = key_path.clone();
    let receiver = cx.prompt_for_paths(PathPromptOptions {
        files: true,
        directories: false,
        multiple: false,
        prompt: Some(t!("Select a private key file").into()),
    });
    let window_handle = window.window_handle();
    cx.spawn(async move |cx| {
        let Ok(Ok(Some(paths))) = receiver.await else {
            return;
        };
        let Some(path) = paths.into_iter().next() else {
            return;
        };
        cx.update_window(window_handle, |_, window, cx| {
            key_path.update(cx, |input, cx| {
                input.set_value(path.to_string_lossy().into_owned(), window, cx);
            });
        })
        .ok();
    })
    .detach();
}

pub fn key_file_picker(
    key_path: &Entity<InputState>,
    choose_id: &'static str,
    cx: &App,
) -> impl IntoElement + use<> {
    let choose_path = key_path.clone();
    let configured = !key_path.read(cx).value().trim().is_empty();
    h_flex()
        .w_full()
        .gap_2()
        .items_center()
        .child(
            div()
                .flex_1()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(if configured {
                    t!("Private key configured")
                } else {
                    t!("No key file selected")
                }),
        )
        .child(
            Button::new(choose_id)
                .label(if configured {
                    t!("Replace key file")
                } else {
                    t!("Choose…")
                })
                .small()
                .on_click(move |_, window, cx| choose_key_path(&choose_path, window, cx)),
        )
}

pub fn watch_saved_passphrase(
    key_path: &Entity<InputState>,
    secrets: Arc<dyn SecretStore>,
    legacy_key: Option<String>,
    legacy_path: Option<String>,
    cx: &mut App,
) -> (Entity<bool>, Rc<Subscription>) {
    let initial = saved_for_path(
        &*secrets,
        &key_path.read(cx).value(),
        legacy_key.as_deref(),
        legacy_path.as_deref(),
    );
    let state = cx.new(|_| initial);
    let subscribed_state = state.clone();
    let subscription = cx.subscribe(key_path, move |key_path, event, cx| {
        if !matches!(event, InputEvent::Change) {
            return;
        }
        let saved = saved_for_path(
            &*secrets,
            &key_path.read(cx).value(),
            legacy_key.as_deref(),
            legacy_path.as_deref(),
        );
        subscribed_state.update(cx, |state, cx| {
            *state = saved;
            cx.notify();
        });
    });
    (state, Rc::new(subscription))
}

fn saved_for_path(
    secrets: &dyn SecretStore,
    path: &str,
    legacy_key: Option<&str>,
    legacy_path: Option<&str>,
) -> bool {
    if path.trim().is_empty() {
        return false;
    }
    let has_legacy = legacy_path.is_some_and(|legacy_path| legacy_path == path.trim());
    secrets
        .get(&key_passphrase_key(path))
        .ok()
        .flatten()
        .is_some()
        || (has_legacy
            && legacy_key
                .and_then(|key| secrets.get(key).ok().flatten())
                .is_some())
}
