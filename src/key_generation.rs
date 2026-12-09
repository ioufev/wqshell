use std::{fs, path::PathBuf, rc::Rc};

use anyhow::Context as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    component::{
        ActiveTheme as _, Root, Sizable as _, StyledExt as _, WindowExt as _,
        button::{Button, ButtonVariants as _},
        checkbox::Checkbox,
        h_flex,
        input::{InputContentType, InputState, Textarea, TextareaState},
        v_flex,
    },
    *,
};
use rssh_hosts::{Credential, CredentialKind, SecretStore, Store, credential_passphrase_key};
use rssh_ssh::generated_key::GeneratedKey;

use crate::{dialog_input::form_input, i18n::t};

pub(crate) type CompleteKey =
    Rc<dyn Fn(Rc<GeneratedKey>, SharedString, SharedString, &mut Window, &mut App) -> bool>;

pub(crate) fn open(
    initial_name: SharedString,
    standalone: bool,
    complete: CompleteKey,
    cx: &mut App,
) -> anyhow::Result<()> {
    cx.open_window(
        WindowOptions {
            kind: WindowKind::Normal,
            is_resizable: true,
            is_minimizable: true,
            titlebar: Some(TitlebarOptions {
                title: Some(t!("Generate SSH key pair").into_owned().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(600.), px(460.)),
                cx,
            ))),
            window_min_size: Some(size(px(460.), px(360.))),
            ..Default::default()
        },
        move |window, cx| {
            let generator = cx.new(|cx| Generator {
                standalone,
                complete,
                key: None,
                name: cx.new(|cx| InputState::new(window, cx).default_value(initial_name)),
                public: cx.new(|cx| TextareaState::new(window, cx).rows(3)),
                passphrase: cx.new(|cx| InputState::new(window, cx)),
                protect: false,
            });
            cx.new(|cx| Root::new(generator, window, cx))
        },
    )?;
    Ok(())
}

struct Generator {
    standalone: bool,
    complete: CompleteKey,
    key: Option<Rc<GeneratedKey>>,
    name: Entity<InputState>,
    public: Entity<TextareaState>,
    passphrase: Entity<InputState>,
    protect: bool,
}

impl Render for Generator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let generated = self.key.clone();
        let name = self.name.read(cx).value();
        let content = v_flex()
            .id("key-generator")
            .test_support()
            .size_full()
            .overflow_y_scroll()
            .gap_3()
            .p_4()
            .child(div().font_semibold().child("Ed25519"))
            .when(self.standalone, |content| {
                content
                    .child(div().text_sm().child(t!("Name")))
                    .child(form_input(&self.name, window, cx, |input| {
                        input.id("generate-key-name")
                    }))
            })
            .when(!self.standalone && !name.is_empty(), |content| {
                content.child(div().text_sm().child(name))
            })
            .child(
                Checkbox::new("protect-generated-key")
                    .small()
                    .label(t!("Protect private key with a passphrase").into_owned())
                    .checked(self.protect)
                    .on_click(cx.listener(|this, value: &bool, window, cx| {
                        this.protect = *value;
                        if !this.protect {
                            this.passphrase
                                .update(cx, |state, cx| state.set_value("", window, cx));
                        }
                        cx.notify();
                    })),
            )
            .when(self.protect, |content| {
                content.child(form_input(&self.passphrase, window, cx, |input| {
                    input
                        .id("generate-key-passphrase")
                        .content_type(InputContentType::Password)
                        .mask_toggle()
                }))
            });

        if let Some(generated) = generated {
            let selected = generated.clone();
            content
                .child(div().text_sm().child(generated.fingerprint()))
                .child(
                    div().id("generated-public-key").test_support().child(
                        Textarea::new(&self.public)
                            .readonly(true)
                            .h(px(78.))
                            .font(font(cx.theme().mono_font_family.clone())),
                    ),
                )
                .child(
                    div()
                        .text_sm()
                        .child(t!("Add the public key to your server to use this login.")),
                )
                .child(
                    h_flex()
                        .justify_end()
                        .gap_2()
                        .child(
                            Button::new("copy-generated-key")
                                .outline()
                                .small()
                                .label(t!("Copy public key"))
                                .on_click(move |_, window, cx| {
                                    copy_public_key(generated.public_key(), window, cx)
                                }),
                        )
                        .child(
                            Button::new("use-generated-key")
                                .primary()
                                .small()
                                .label(if self.standalone {
                                    t!("Save")
                                } else {
                                    t!("Use this key")
                                })
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let secret = this.passphrase.read(cx).value();
                                    if this.protect && secret.is_empty() {
                                        window.push_notification(
                                            t!("Enter a private key passphrase."),
                                            cx,
                                        );
                                        return;
                                    }
                                    let name = this.name.read(cx).value();
                                    if this.standalone && name.trim().is_empty() {
                                        window
                                            .push_notification(t!("Enter a credential name."), cx);
                                        return;
                                    }
                                    if (this.complete)(selected.clone(), name, secret, window, cx) {
                                        window.remove_window();
                                    }
                                })),
                        ),
                )
        } else {
            content.child(
                h_flex().justify_end().child(
                    Button::new("generate-key")
                        .primary()
                        .small()
                        .label(t!("Generate"))
                        .on_click(cx.listener(|this, _, window, cx| {
                            match GeneratedKey::generate()
                                .and_then(|key| Ok((key.public_key()?, key)))
                            {
                                Ok((text, key)) => {
                                    this.public
                                        .update(cx, |state, cx| state.set_value(text, window, cx));
                                    this.key = Some(Rc::new(key));
                                    cx.notify();
                                }
                                Err(error) => window.push_notification(error.to_string(), cx),
                            }
                        })),
                ),
            )
        }
    }
}

pub(crate) fn save_generated_credential(
    store: &Store,
    secrets: &dyn SecretStore,
    name: String,
    key: &GeneratedKey,
    passphrase: &str,
) -> anyhow::Result<Credential> {
    let path = persist_private_key(key, passphrase)?;
    let credential = Credential {
        id: rssh_hosts::new_id(),
        name,
        kind: CredentialKind::Key {
            path: path.to_string_lossy().into_owned(),
        },
    };
    let secret_id = credential_passphrase_key(&credential.id);
    let saved = (|| {
        if !passphrase.is_empty() {
            secrets.set(&secret_id, passphrase)?;
        }
        store.save_credential(&credential)
    })();
    if let Err(error) = saved {
        let _ = fs::remove_file(path);
        if !passphrase.is_empty() {
            let _ = secrets.delete(&secret_id);
        }
        return Err(error);
    }
    Ok(credential)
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

fn persist_private_key(key: &GeneratedKey, passphrase: &str) -> anyhow::Result<PathBuf> {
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
