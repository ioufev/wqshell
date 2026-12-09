use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

use anyhow::Context as _;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{
    component::{
        ActiveTheme as _, Disableable as _, IndexPath, Root, Sizable as _, StyledExt as _,
        WindowExt as _,
        button::{Button, ButtonVariants as _},
        h_flex,
        input::{InputContentType, InputEvent, InputState, Textarea, TextareaState},
        radio::Radio,
        select::{Select, SelectState},
        v_flex,
    },
    *,
};
use rssh_hosts::{Credential, CredentialKind, SecretStore, Store, credential_passphrase_key};
use rssh_ssh::generated_key::GeneratedKey;

use crate::{dialog_input::form_input, i18n::t, visual};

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
                title: Some(t!("SSH key tool").into_owned().into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(780.), px(650.)),
                cx,
            ))),
            window_min_size: Some(size(px(660.), px(480.))),
            ..Default::default()
        },
        move |window, cx| {
            let generator = cx.new(|cx| {
                let comment =
                    cx.new(|cx| InputState::new(window, cx).default_value(initial_name.clone()));
                let comment_subscription = cx.subscribe_in(
                    &comment,
                    window,
                    |this: &mut Generator, _, event, window, cx| {
                        if matches!(event, InputEvent::Change) {
                            this.refresh_public(window, cx);
                        }
                    },
                );
                Generator {
                    standalone,
                    complete,
                    key: None,
                    busy: false,
                    preparation: None,
                    preparation_task: None,
                    locked_path: None,
                    name: cx.new(|cx| InputState::new(window, cx).default_value(initial_name)),
                    public: cx.new(|cx| TextareaState::new(window, cx).rows(4)),
                    comment,
                    _comment_subscription: comment_subscription,
                    passphrase: cx.new(|cx| InputState::new(window, cx)),
                    confirmation: cx.new(|cx| InputState::new(window, cx)),
                    unlock: cx.new(|cx| InputState::new(window, cx)),
                    rsa: false,
                    rsa_bits: cx.new(|cx| {
                        SelectState::new(
                            RSA_SIZES.iter().map(usize::to_string).collect::<Vec<_>>(),
                            Some(IndexPath::new(1)),
                            window,
                            cx,
                        )
                    }),
                }
            });
            cx.new(|cx| Root::new(generator, window, cx))
        },
    )?;
    Ok(())
}

const RSA_SIZES: [usize; 3] = [2048, 3072, 4096];

const PREPARATION_TICK: Duration = Duration::from_millis(100);

#[derive(Default)]
struct MousePreparation {
    previous: Option<Point<Pixels>>,
    moved: bool,
    progress: u8,
}

impl MousePreparation {
    fn record(&mut self, position: Point<Pixels>) {
        if let Some(previous) = self.previous.replace(position) {
            self.moved |= (position.x - previous.x)
                .as_f32()
                .hypot((position.y - previous.y).as_f32())
                >= 1.;
        }
    }

    fn tick(&mut self) -> bool {
        if std::mem::take(&mut self.moved) {
            self.progress = (self.progress + 4).min(100);
        } else if self.progress < 85 {
            self.progress += 1;
        }
        self.progress == 100
    }
}

struct Generator {
    standalone: bool,
    complete: CompleteKey,
    key: Option<Rc<GeneratedKey>>,
    busy: bool,
    preparation: Option<MousePreparation>,
    preparation_task: Option<Task<()>>,
    locked_path: Option<PathBuf>,
    name: Entity<InputState>,
    public: Entity<TextareaState>,
    comment: Entity<InputState>,
    _comment_subscription: Subscription,
    passphrase: Entity<InputState>,
    confirmation: Entity<InputState>,
    unlock: Entity<InputState>,
    rsa: bool,
    rsa_bits: Entity<SelectState<Vec<String>>>,
}

impl Generator {
    fn current_key(&self, cx: &App) -> Option<GeneratedKey> {
        self.key
            .as_ref()
            .map(|key| key.with_comment(&self.comment.read(cx).value()))
    }

    fn refresh_public(&self, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(key) = self.current_key(cx) {
            match key.public_key() {
                Ok(text) => self
                    .public
                    .update(cx, |state, cx| state.set_value(text, window, cx)),
                Err(error) => window.push_notification(error.to_string(), cx),
            }
        }
        cx.notify();
    }

    fn install_key(
        &mut self,
        key: GeneratedKey,
        loaded: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let comment = key.comment();
        self.key = Some(Rc::new(key));
        self.locked_path = None;
        self.unlock
            .update(cx, |state, cx| state.set_value("", window, cx));
        if loaded {
            self.comment
                .update(cx, |state, cx| state.set_value(comment, window, cx));
        }
        self.refresh_public(window, cx);
    }

    fn prepare(&mut self, cx: &mut Context<Self>, window: &mut Window) {
        self.preparation = Some(MousePreparation::default());
        let executor = cx.background_executor().clone();
        self.preparation_task = Some(cx.spawn_in(window, async move |this, cx| {
            loop {
                executor.timer(PREPARATION_TICK).await;
                let keep_going = this.update_in(cx, |this, window, cx| {
                    let Some(state) = this.preparation.as_mut() else {
                        return false;
                    };
                    if state.tick() {
                        this.generate(window, cx);
                        false
                    } else {
                        cx.notify();
                        true
                    }
                });
                if !matches!(keep_going, Ok(true)) {
                    break;
                }
            }
        }));
        cx.notify();
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preparation = None;
        cx.notify();
        if !self.rsa {
            match GeneratedKey::generate() {
                Ok(key) => self.install_key(key, false, window, cx),
                Err(error) => window.push_notification(error.to_string(), cx),
            }
            return;
        }
        let bits = RSA_SIZES[self
            .rsa_bits
            .read(cx)
            .selected_index(cx)
            .map_or(1, |index| index.row)];
        self.busy = true;
        let generation = cx
            .background_executor()
            .spawn(async move { GeneratedKey::generate_rsa(bits) });
        cx.spawn_in(window, async move |this, cx| {
            let result = generation.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(key) => this.install_key(key, false, window, cx),
                    Err(error) => window.push_notification(error.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn load(
        &mut self,
        path: PathBuf,
        password: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = true;
        let source = path.clone();
        let entered_password = password.clone();
        let job = cx
            .background_executor()
            .spawn(async move { GeneratedKey::load(&source, password.as_deref()) });
        cx.spawn_in(window, async move |this, cx| {
            let result = job.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.busy = false;
                match result {
                    Ok(key) => {
                        if let Some(password) = entered_password.as_ref() {
                            this.passphrase.update(cx, |state, cx| {
                                state.set_value(password.clone(), window, cx)
                            });
                            this.confirmation.update(cx, |state, cx| {
                                state.set_value(password.clone(), window, cx)
                            });
                        }
                        this.install_key(key, true, window, cx);
                    }
                    Err(error)
                        if entered_password.is_none() && GeneratedKey::needs_passphrase(&error) =>
                    {
                        this.locked_path = Some(path);
                        this.unlock
                            .update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    Err(error) => window.push_notification(error.to_string(), cx),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_key(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: None,
        });
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && let Some(path) = paths.into_iter().next()
            {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.locked_path = None;
                    this.load(path, None, window, cx);
                });
            }
        })
        .detach();
    }

    fn checked_secret(&self, window: &mut Window, cx: &mut App) -> Option<String> {
        let secret = self.passphrase.read(cx).value();
        if secret != self.confirmation.read(cx).value() {
            window.push_notification(t!("The passphrases do not match."), cx);
            return None;
        }
        Some(secret.to_string())
    }

    fn export(&mut self, private: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(key) = self.current_key(cx) else {
            return;
        };
        let Some(secret) = (if private {
            self.checked_secret(window, cx)
        } else {
            Some(String::new())
        }) else {
            return;
        };
        let directory = dirs::home_dir().unwrap_or_default();
        let prompt = cx.prompt_for_new_path(
            &directory,
            Some(if private { "ssh-key" } else { "ssh-key.pub" }),
        );
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = prompt.await {
                let _ = this.update_in(cx, |_, window, cx| {
                    let result = write_key_file(&path, |file| {
                        if private {
                            key.write_private_key(file, &secret)
                        } else {
                            writeln!(file, "{}", key.public_key()?)?;
                            Ok(())
                        }
                    });
                    match result {
                        Ok(()) => window.push_notification(t!("Key file saved"), cx),
                        Err(error) => window.push_notification(error.to_string(), cx),
                    }
                });
            }
        })
        .detach();
    }
}

fn section(title: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .gap_2()
        .p_3()
        .rounded_md()
        .border_1()
        .border_color(visual::divider(cx))
        .child(div().text_sm().font_semibold().child(title.into()))
}

fn tool_field(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    h_flex()
        .gap_3()
        .items_center()
        .child(div().w(px(145.)).flex_none().text_sm().child(label.into()))
        .child(div().flex_1().min_w_0().child(control))
}

fn action_row(label: impl Into<SharedString>, control: impl IntoElement) -> Div {
    h_flex()
        .items_center()
        .justify_between()
        .gap_2()
        .child(div().text_sm().child(label.into()))
        .child(control)
}

impl Render for Generator {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let has_key = self.key.is_some();
        let show_rsa = self.rsa;
        let details = section(t!("Key"), cx)
            .child(div().text_sm().child(t!("Public key for authorized_keys")))
            .child(
                div().id("generated-public-key").test_support().child(
                    Textarea::new(&self.public)
                        .readonly(true)
                        .h(px(108.))
                        .font(font(cx.theme().mono_font_family.clone())),
                ),
            )
            .child(tool_field(
                t!("Key fingerprint"),
                div().text_sm().child(
                    self.key
                        .as_ref()
                        .map(|key| format!("{} · {}", key.algorithm(), key.fingerprint()))
                        .unwrap_or_default(),
                ),
            ))
            .child(tool_field(
                t!("Key comment"),
                form_input(&self.comment, window, cx, |input| {
                    input.id("key-comment").small()
                }),
            ))
            .child(tool_field(
                t!("Private key passphrase (optional)"),
                form_input(&self.passphrase, window, cx, |input| {
                    input
                        .id("generate-key-passphrase")
                        .small()
                        .content_type(InputContentType::Password)
                        .mask_toggle()
                }),
            ))
            .child(tool_field(
                t!("Confirm passphrase"),
                form_input(&self.confirmation, window, cx, |input| {
                    input
                        .id("confirm-key-passphrase")
                        .small()
                        .content_type(InputContentType::Password)
                        .mask_toggle()
                }),
            ));
        let preparing = self.preparation.is_some();
        let progress = self
            .preparation
            .as_ref()
            .map_or(0., |state| f32::from(state.progress) / 100.);
        let operations = section(t!("Actions"), cx)
            .child(action_row(
                t!("Generate a key pair"),
                Button::new("generate-key")
                    .small()
                    .outline()
                    .w(px(155.))
                    .label(if self.busy {
                        t!("Working…")
                    } else {
                        t!("Generate")
                    })
                    .disabled(self.busy || preparing)
                    .on_click(cx.listener(|this, _, window, cx| this.prepare(cx, window))),
            ))
            .child(action_row(
                t!("Load an existing private key"),
                Button::new("load-private-key")
                    .small()
                    .outline()
                    .w(px(155.))
                    .label(t!("Load"))
                    .disabled(self.busy || preparing)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_key(window, cx))),
            ))
            .when(preparing, |panel| {
                panel.child(
                    v_flex()
                        .id("key-mouse-preparation")
                        .test_support()
                        .gap_2()
                        .p_3()
                        .rounded_md()
                        .border_1()
                        .border_color(visual::divider(cx))
                        .bg(visual::canvas(cx))
                        .child(div().text_sm().child(t!(
                            "Move the mouse around this window to speed up preparation."
                        )))
                        .child(
                            div()
                                .w_full()
                                .h(px(6.))
                                .rounded_md()
                                .overflow_hidden()
                                .bg(visual::divider(cx))
                                .child(div().h_full().w(relative(progress)).bg(cx.theme().primary)),
                        )
                        .child(
                            h_flex().gap_2().justify_end().child(
                                Button::new("cancel-key-preparation")
                                    .small()
                                    .ghost()
                                    .label(t!("Cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.preparation = None;
                                        this.preparation_task = None;
                                        cx.notify();
                                    })),
                            ),
                        ),
                )
            })
            .when_some(self.locked_path.clone(), |panel, path| {
                panel.child(
                    h_flex()
                        .gap_2()
                        .child(div().flex_1().child(form_input(
                            &self.unlock,
                            window,
                            cx,
                            |input| {
                                input
                                    .id("unlock-private-key")
                                    .small()
                                    .content_type(InputContentType::Password)
                                    .mask_toggle()
                                    .aria_label(t!("Existing key passphrase"))
                            },
                        )))
                        .child(
                            Button::new("unlock-key")
                                .small()
                                .outline()
                                .label(t!("Unlock key"))
                                .disabled(self.busy || preparing)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    let password = this.unlock.read(cx).value().to_string();
                                    this.load(path.clone(), Some(password), window, cx);
                                })),
                        ),
                )
            })
            .child(action_row(
                t!("Save or copy the key"),
                h_flex()
                    .gap_2()
                    .flex_wrap()
                    .child(
                        Button::new("copy-generated-key")
                            .small()
                            .outline()
                            .label(t!("Copy public key"))
                            .disabled(!has_key || self.busy || preparing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if let Some(key) = this.current_key(cx) {
                                    copy_public_key(key.public_key(), window, cx);
                                }
                            })),
                    )
                    .child(
                        Button::new("export-public-key")
                            .small()
                            .outline()
                            .label(t!("Save public key"))
                            .disabled(!has_key || self.busy || preparing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("export-private-key")
                            .small()
                            .outline()
                            .label(t!("Export OpenSSH private key"))
                            .disabled(!has_key || self.busy || preparing)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export(true, window, cx)),
                            ),
                    ),
            ));
        let parameters = section(t!("Generation parameters"), cx)
            .child(tool_field(
                t!("Type of key to generate"),
                h_flex()
                    .gap_6()
                    .child(
                        Radio::new("key-algorithm-rsa")
                            .small()
                            .label("RSA")
                            .checked(show_rsa)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rsa = true;
                                cx.notify();
                            })),
                    )
                    .child(
                        Radio::new("key-algorithm-ed25519")
                            .small()
                            .label("Ed25519")
                            .checked(!show_rsa)
                            .disabled(self.busy)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.rsa = false;
                                cx.notify();
                            })),
                    ),
            ))
            .when(show_rsa, |panel| {
                panel.child(tool_field(
                    t!("RSA key size"),
                    Select::new(&self.rsa_bits).id("rsa-key-size").small(),
                ))
            });
        v_flex()
            .id("key-generator")
            .test_support()
            .size_full()
            .when(preparing, |body| {
                body.on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, _, _| {
                    if let Some(state) = &mut this.preparation {
                        state.record(event.position);
                    }
                }))
            })
            .child(
                v_flex()
                    .id("key-generator-content")
                    .test_support()
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .gap_2()
                    .p_3()
                    .child(details)
                    .child(operations)
                    .child(parameters),
            )
            .child(
                h_flex()
                    .flex_none()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .justify_end()
                    .border_t_1()
                    .border_color(visual::divider(cx))
                    .when(self.standalone, |footer| {
                        footer.child(div().flex_1().child(tool_field(
                            t!("Name"),
                            form_input(&self.name, window, cx, |input| {
                                input.id("generate-key-name").small()
                            }),
                        )))
                    })
                    .child(
                        Button::new("use-generated-key")
                            .small()
                            .primary()
                            .label(if self.standalone {
                                t!("Save as rssh credential")
                            } else {
                                t!("Use this key")
                            })
                            .disabled(!has_key || self.busy || preparing)
                            .on_click(cx.listener(|this, _, window, cx| {
                                let Some(key) = this.current_key(cx) else {
                                    return;
                                };
                                let Some(secret) = this.checked_secret(window, cx) else {
                                    return;
                                };
                                let name = this.name.read(cx).value();
                                if this.standalone && name.trim().is_empty() {
                                    window.push_notification(t!("Enter a credential name."), cx);
                                    return;
                                }
                                if (this.complete)(Rc::new(key), name, secret.into(), window, cx) {
                                    window.remove_window();
                                }
                            })),
                    ),
            )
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
    let path = directory.join(format!("{}.key", uuid::Uuid::new_v4()));
    write_key_file(&path, |file| key.write_private_key(file, passphrase))?;
    Ok(path)
}

fn write_key_file(
    path: &Path,
    write: impl FnOnce(&mut fs::File) -> anyhow::Result<()>,
) -> anyhow::Result<()> {
    let parent = path
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    write(file.as_file_mut())?;
    file.as_file().sync_all()?;
    file.persist_noclobber(path)?;
    Ok(())
}
