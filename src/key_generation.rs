use std::{fs, path::PathBuf, rc::Rc};

use anyhow::Context as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    component::{
        ActiveTheme as _, Sizable as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputContentType, InputState, Textarea, TextareaState},
        v_flex,
    },
    *,
};
use rssh_ssh::generated_key::GeneratedKey;

use crate::{dialog_input::form_input, i18n::t};

type UseKey = Rc<dyn Fn(Rc<GeneratedKey>, SharedString, &mut Window, &mut App)>;

pub(crate) fn open(name: SharedString, use_key: UseKey, window: &mut Window, cx: &mut App) {
    let key = cx.new(|_| None::<Rc<GeneratedKey>>);
    let public = cx.new(|cx| TextareaState::new(window, cx).rows(3));
    let passphrase = cx.new(|cx| InputState::new(window, cx));
    window.open_dialog(cx, move |dialog, _, _| {
        let name = name.clone();
        let key = key.clone();
        let public = public.clone();
        let passphrase = passphrase.clone();
        let use_key = use_key.clone();
        dialog
            .title(t!("Generate SSH key pair"))
            .width(px(520.))
            .content(move |body, window, cx| {
                let generated = key.read(cx).clone();
                let content = v_flex()
                    .id("key-generator")
                    .test_support()
                    .gap_3()
                    .when(!name.is_empty(), |content| {
                        content.child(div().text_sm().child(name.clone()))
                    })
                    .child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child("Ed25519"),
                    )
                    .child(
                        div()
                            .text_sm()
                            .child(t!("Private key passphrase (optional)")),
                    )
                    .child(form_input(&passphrase, window, cx, |input| {
                        input
                            .id("generate-key-passphrase")
                            .content_type(InputContentType::Password)
                            .mask_toggle()
                    }));
                if let Some(generated) = generated {
                    let selected = generated.clone();
                    let use_key = use_key.clone();
                    let passphrase = passphrase.clone();
                    body.child(
                        content
                            .child(div().text_sm().child(generated.fingerprint()))
                            .child(
                                div().id("generated-public-key").test_support().child(
                                    Textarea::new(&public)
                                        .readonly(true)
                                        .h(px(78.))
                                        .font(font(cx.theme().mono_font_family.clone())),
                                ),
                            )
                            .child(
                                div().text_sm().child(t!(
                                    "Add the public key to your server to use this login."
                                )),
                            )
                            .child(
                                h_flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("copy-generated-key")
                                            .primary()
                                            .small()
                                            .label(t!("Copy public key"))
                                            .on_click(move |_, window, cx| {
                                                copy_public_key(generated.public_key(), window, cx)
                                            }),
                                    )
                                    .child(
                                        Button::new("use-generated-key")
                                            .outline()
                                            .small()
                                            .label(t!("Use this key"))
                                            .on_click(move |_, window, cx| {
                                                let secret = passphrase.read(cx).value();
                                                use_key(selected.clone(), secret, window, cx);
                                                window.close_dialog(cx);
                                            }),
                                    ),
                            ),
                    )
                } else {
                    let key = key.clone();
                    let public = public.clone();
                    body.child(
                        content.child(
                            h_flex().justify_end().child(
                                Button::new("generate-key")
                                    .primary()
                                    .small()
                                    .label(t!("Generate"))
                                    .on_click(move |_, window, cx| {
                                        match GeneratedKey::generate()
                                            .and_then(|key| Ok((key.public_key()?, key)))
                                        {
                                            Ok((text, generated)) => {
                                                public.update(cx, |state, cx| {
                                                    state.set_value(text, window, cx)
                                                });
                                                key.update(cx, |state, cx| {
                                                    *state = Some(Rc::new(generated));
                                                    cx.notify();
                                                });
                                                cx.refresh_windows();
                                            }
                                            Err(error) => {
                                                window.push_notification(error.to_string(), cx)
                                            }
                                        }
                                    }),
                            ),
                        ),
                    )
                }
            })
    });
}

pub(crate) fn copy_public_key(public: anyhow::Result<String>, window: &mut Window, cx: &mut App) {
    match public {
        Ok(text) => {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
            window.push_notification(t!("Public key copied"), cx);
        }
        Err(error) => window.push_notification(error.to_string(), cx),
    }
}

pub(crate) fn persist_private_key(key: &GeneratedKey, passphrase: &str) -> anyhow::Result<PathBuf> {
    let directory = dirs::data_dir()
        .context("cannot locate the rssh data directory")?
        .join("rssh")
        .join("keys");
    let mut builder = fs::DirBuilder::new();
    builder.recursive(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt as _;
        builder.mode(0o700);
    }
    builder
        .create(&directory)
        .context("cannot create the private key directory")?;
    let mut file = tempfile::NamedTempFile::new_in(&directory)?;
    key.write_private_key(file.as_file_mut(), passphrase)?;
    file.as_file().sync_all()?;
    let path = directory.join(format!("{}.key", uuid::Uuid::new_v4()));
    file.persist_noclobber(&path)?;
    Ok(path)
}
