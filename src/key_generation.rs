use std::{
    fs,
    io::Write as _,
    path::{Path, PathBuf},
    rc::Rc,
};

use gpui_kit::assets::IconName;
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
use wqshell_ssh::generated_key::GeneratedKey;

use crate::{
    dialog_input::{blur_on_outside_click, form_border_color, form_input},
    i18n::t,
    visual,
};

pub(crate) fn open(initial_comment: SharedString, cx: &mut App) -> anyhow::Result<()> {
    cx.open_window_sync(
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
                    cx.new(|cx| InputState::new(window, cx).default_value(initial_comment));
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
                    key: None,
                    busy: false,
                    locked_path: None,
                    saved_private_path: None,
                    public: cx.new(|cx| TextareaState::new(window, cx).rows(4)),
                    comment,
                    _comment_subscription: comment_subscription,
                    passphrase: cx.new(|cx| InputState::new(window, cx)),
                    confirmation: cx.new(|cx| InputState::new(window, cx)),
                    unlock: cx.new(|cx| InputState::new(window, cx)),
                    rsa: false,
                    rsa_bits: crate::dialog_input::new_select(window, cx, |window, cx| {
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

struct Generator {
    key: Option<Rc<GeneratedKey>>,
    busy: bool,
    locked_path: Option<PathBuf>,
    saved_private_path: Option<PathBuf>,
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
        let comment = if loaded {
            Some(key.comment())
        } else if self.comment.read(cx).value().trim().is_empty() {
            Some(default_key_comment(&key))
        } else {
            None
        };
        self.key = Some(Rc::new(key));
        self.saved_private_path = None;
        self.locked_path = None;
        self.unlock
            .update(cx, |state, cx| state.set_value("", window, cx));
        if let Some(comment) = comment {
            self.comment
                .update(cx, |state, cx| state.set_value(comment, window, cx));
        }
        self.refresh_public(window, cx);
    }

    fn generate(&mut self, window: &mut Window, cx: &mut Context<Self>) {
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
        let mut filename = key_filename(&key.comment());
        if !private {
            filename.push_str(".pub");
        }
        let prompt = cx.prompt_for_new_path(&directory, Some(&filename));
        cx.spawn_in(window, async move |this, cx| {
            if let Ok(Ok(Some(path))) = prompt.await {
                let _ = this.update_in(cx, |this, window, cx| {
                    let result = write_key_file(&path, |file| {
                        if private {
                            key.write_private_key(file, &secret)
                        } else {
                            writeln!(file, "{}", key.public_key()?)?;
                            Ok(())
                        }
                    });
                    match result {
                        Ok(()) => {
                            if private {
                                this.saved_private_path = Some(path);
                                cx.notify();
                            }
                            window.push_notification(t!("Key file saved"), cx);
                        }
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
        let public_focus = self.public.read(cx).focus_handle(cx);
        let details = section(t!("Key"), cx)
            .child(div().text_sm().child(t!("Public key for authorized_keys")))
            .child(
                blur_on_outside_click(
                    div()
                        .id("generated-public-key")
                        .test_support()
                        .track_focus(&public_focus)
                        .border_1()
                        .rounded(cx.theme().radius)
                        .border_color(form_border_color(public_focus.is_focused(window), cx)),
                    public_focus,
                )
                .child(
                    Textarea::new(&self.public)
                        .bordered(false)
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
        let operations = section(t!("Actions"), cx)
            .child(action_row(
                t!("Generate a key pair"),
                Button::new("generate-key")
                    .primary()
                    .icon(IconName::KeyRound)
                    .w(px(155.))
                    .label(if self.busy {
                        t!("Working…")
                    } else {
                        t!("Generate")
                    })
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.generate(window, cx))),
            ))
            .child(action_row(
                t!("Load an existing private key"),
                Button::new("load-private-key")
                    .outline()
                    .icon(IconName::FolderOpen)
                    .w(px(155.))
                    .label(t!("Load private key"))
                    .disabled(self.busy)
                    .on_click(cx.listener(|this, _, window, cx| this.pick_key(window, cx))),
            ))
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
                                .disabled(self.busy)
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
                            .disabled(!has_key || self.busy)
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
                            .disabled(!has_key || self.busy)
                            .on_click(
                                cx.listener(|this, _, window, cx| this.export(false, window, cx)),
                            ),
                    )
                    .child(
                        Button::new("export-private-key")
                            .small()
                            .outline()
                            .label(t!("Export OpenSSH private key"))
                            .disabled(!has_key || self.busy)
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
                v_flex().flex_none().gap_1().px_3().py_2()
                    .border_t_1().border_color(visual::divider(cx))
                    .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                        t!("Save the private key to a location you control. Keep it private and select the saved file when setting up a credential."),
                    ))
                    .when_some(self.saved_private_path.as_ref(), |footer, path| {
                        footer.child(div().id("saved-private-key-path").test_support()
                            .text_sm().child(t!("Private key saved to {path}", path = path.display())))
                    }),
            )
    }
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

fn default_key_comment(key: &GeneratedKey) -> String {
    let algorithm = match key.algorithm().as_str() {
        "ssh-ed25519" => "ed25519",
        "ssh-rsa" => "rsa",
        _ => "ssh",
    };
    format!("{algorithm}-key-{}", chrono::Local::now().format("%Y%m%d"))
}

fn key_filename(comment: &str) -> String {
    let name: String = comment
        .trim()
        .chars()
        .take(60)
        .map(|character| {
            if character.is_control()
                || matches!(
                    character,
                    '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|'
                )
            {
                '-'
            } else {
                character
            }
        })
        .collect();
    let name = name.trim_matches([' ', '.']);
    let stem = name
        .split('.')
        .next()
        .unwrap_or_default()
        .trim_end()
        .to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || ["COM", "LPT"].into_iter().any(|prefix| {
            stem.strip_prefix(prefix).is_some_and(|suffix| {
                matches!(
                    suffix,
                    "1" | "2" | "3" | "4" | "5" | "6" | "7" | "8" | "9" | "¹" | "²" | "³"
                )
            })
        });
    if name.is_empty() {
        "ssh-key".to_owned()
    } else if reserved {
        format!("ssh-{name}")
    } else {
        name.to_owned()
    }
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
