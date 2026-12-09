use std::path::Path;
use std::rc::Rc;
use std::sync::Arc;

use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme, FocusableExt as _, IndexPath, Sizable, WindowExt,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogButtonProps, DialogFooter},
    form::{field, v_form},
    h_flex,
    input::{InputContentType, InputState},
    select::{Select, SelectState},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use rssh_hosts::{
    Credential, CredentialKind, SecretStore, Store, credential_passphrase_key,
    credential_password_key, key_passphrase_key, saved_key_passphrase,
};

use crate::dialog_input::form_input;
use crate::key_generation;
use crate::{
    i18n::t,
    key_fields::{key_file_picker, watch_saved_passphrase},
};
use rssh_ssh::generated_key::{GeneratedKey, read_public_key};

fn kind_items() -> Vec<String> {
    vec![
        t!("Password").into_owned(),
        t!("Private key file").into_owned(),
        t!("SSH agent").into_owned(),
    ]
}

type ChangeCallback = Rc<dyn Fn(&mut App)>;

struct CredentialsModel {
    credentials: Vec<Credential>,
    editing: Option<String>,
    stored_password: bool,
    generated: Option<Rc<GeneratedKey>>,
}

enum CredentialMode {
    Manage,
    AddKey { generate: bool },
    Edit(Credential),
}

fn open_generator(
    model: Entity<CredentialsModel>,
    name: Entity<InputState>,
    secret: Entity<InputState>,
    key_path: Entity<InputState>,
    window: &mut Window,
    cx: &mut App,
) {
    key_generation::open(
        name.read(cx).value(),
        Rc::new(move |key, passphrase, window, cx| {
            key_path.update(cx, |state, cx| state.set_value("", window, cx));
            secret.update(cx, |state, cx| state.set_value(passphrase, window, cx));
            model.update(cx, |model, cx| {
                model.generated = Some(key);
                cx.notify();
            });
        }),
        window,
        cx,
    );
}

/// Manage shared credentials that hosts can reference as their login.
pub fn open(store: Store, secrets: Arc<dyn SecretStore>, window: &mut Window, cx: &mut App) {
    open_impl(store, secrets, window, cx, None, CredentialMode::Manage);
}

pub(crate) fn open_new_key(
    store: Store,
    generate: bool,
    secrets: Arc<dyn SecretStore>,
    window: &mut Window,
    cx: &mut App,
    on_change: Option<ChangeCallback>,
) {
    open_impl(
        store,
        secrets,
        window,
        cx,
        on_change,
        CredentialMode::AddKey { generate },
    );
}

pub fn open_editing(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    credential: Credential,
    window: &mut Window,
    cx: &mut App,
    on_change: Option<ChangeCallback>,
) {
    open_impl(
        store,
        secrets,
        window,
        cx,
        on_change,
        CredentialMode::Edit(credential),
    );
}

fn open_impl(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    window: &mut Window,
    cx: &mut App,
    on_change: Option<ChangeCallback>,
    mode: CredentialMode,
) {
    let new_key = matches!(mode, CredentialMode::AddKey { .. });
    let generate = matches!(mode, CredentialMode::AddKey { generate: true });
    let initial = match mode {
        CredentialMode::Edit(credential) => Some(credential),
        _ => None,
    };
    let credentials = store.credentials().unwrap_or_default();
    let editing = initial.as_ref().map(|credential| credential.id.clone());
    let stored_password = initial.as_ref().is_some_and(|credential| {
        credential.kind == CredentialKind::Password
            && secrets
                .get(&credential_password_key(&credential.id))
                .ok()
                .flatten()
                .is_some()
    });
    let initial_name = initial
        .as_ref()
        .map(|credential| credential.name.clone())
        .unwrap_or_default();
    let (initial_key_path, kind_index) = initial
        .as_ref()
        .map(|credential| match &credential.kind {
            CredentialKind::Password => (String::new(), 0),
            CredentialKind::Key { path } => (path.clone(), 1),
            CredentialKind::Agent => (String::new(), 2),
        })
        .unwrap_or_else(|| (String::new(), usize::from(new_key)));
    let model = cx.new(|_| CredentialsModel {
        credentials,
        editing,
        stored_password,
        generated: None,
    });

    let name = cx.new(|cx| {
        let mut state = InputState::new(window, cx).placeholder(t!("Credential name"));
        state.set_value(initial_name, window, cx);
        state
    });
    let key_path = cx.new(|cx| {
        let mut state = InputState::new(window, cx);
        state.set_value(initial_key_path, window, cx);
        state
    });
    let (stored_key_passphrase, passphrase_subscription) = watch_saved_passphrase(
        &key_path,
        secrets.clone(),
        initial
            .as_ref()
            .and_then(|credential| match &credential.kind {
                CredentialKind::Key { .. } => Some(credential.id.clone()),
                _ => None,
            }),
        None,
        cx,
    );
    let secret =
        cx.new(|cx| InputState::new(window, cx).placeholder(t!("Stored in the encrypted vault")));
    let kind =
        cx.new(|cx| SelectState::new(kind_items(), Some(IndexPath::new(kind_index)), window, cx));

    let generate_fields = generate.then(|| {
        (
            model.clone(),
            name.clone(),
            secret.clone(),
            key_path.clone(),
        )
    });
    window.open_dialog(cx, move |dialog, _, _| {
        let model = model.clone();
        let store = store.clone();
        let secrets = secrets.clone();
        let name = name.clone();
        let key_path = key_path.clone();
        let secret = secret.clone();
        let kind = kind.clone();

        let content_model = model.clone();
        let content_store = store.clone();
        let content_secrets = secrets.clone();
        let content_name = name.clone();
        let content_key_path = key_path.clone();
        let content_secret = secret.clone();
        let content_kind = kind.clone();
        let content_on_change = on_change.clone();
        let content_stored_key_passphrase = stored_key_passphrase.clone();
        let _passphrase_subscription = passphrase_subscription.clone();

        let save_model = model.clone();
        let save_store = store.clone();
        let save_secrets = secrets.clone();
        let save_name = name.clone();
        let save_key_path = key_path.clone();
        let save_secret = secret.clone();
        let save_kind = kind.clone();
        let save_on_change = content_on_change.clone();

        let cancel_model = model.clone();
        let cancel_name = name.clone();
        let cancel_key_path = key_path.clone();
        let cancel_secret = secret.clone();
        let cancel_kind = kind.clone();

        dialog
            .title(if new_key { t!("Add credential") } else { t!("Shared credentials") })
            .width(px(560.))
            .content(move |content, window, cx| {
                let credentials = content_model.read(cx).credentials.clone();
                let editing = content_model.read(cx).editing.is_some();
                let generated = content_model.read(cx).generated.clone().filter(|_| !editing);
                let kind_row = content_kind
                    .read(cx)
                    .selected_index(cx)
                    .map(|p| p.row)
                    .unwrap_or(0);
                let stored_secret = if kind_row == 1 {
                    *content_stored_key_passphrase.read(cx)
                } else {
                    content_model.read(cx).stored_password
                };

                let mut list = v_flex().id("credential-list").test_support().gap_1();
                if credentials.is_empty() {
                    list = list.child(
                        div()
                            .text_sm()
                            .text_color(cx.theme().muted_foreground)
                            .child(t!("No shared credentials yet.")),
                    );
                }
                for (index, credential) in credentials.iter().enumerate().filter(|_| !new_key && !editing) {
                    let edit_model = content_model.clone();
                    let edit_name = content_name.clone();
                    let edit_key_path = content_key_path.clone();
                    let edit_secret = content_secret.clone();
                    let edit_stored_key_passphrase = content_stored_key_passphrase.clone();
                    let edit_secrets = content_secrets.clone();
                    let edit_kind = content_kind.clone();
                    let edit_credential = credential.clone();

                    let delete_model = content_model.clone();
                    let delete_store = content_store.clone();
                    let delete_secrets = content_secrets.clone();
                    let delete_on_change = content_on_change.clone();
                    let delete_credential = credential.clone();

                    list = list.child(
                        h_flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_sm()
                                    .flex_1()
                                    .overflow_hidden()
                                    .child(credential.name.clone()),
                            )
                            .child(
                                div()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(kind_label(&credential.kind)),
                            )
                            .child(
                                Button::new(ElementId::Name(format!("edit-cred-{index}").into()))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Pencil)
                                    .tooltip(t!("Edit"))
                                    .on_click(move |_, window, cx| {
                                        let cred = edit_credential.clone();
                                        let (path, kind_index) = match &cred.kind {
                                            CredentialKind::Password => (String::new(), 0),
                                            CredentialKind::Key { path } => (path.clone(), 1),
                                            CredentialKind::Agent => (String::new(), 2),
                                        };
                                        edit_name.update(cx, |s, cx| {
                                            s.set_value(cred.name.clone(), window, cx)
                                        });
                                        edit_key_path
                                            .update(cx, |s, cx| s.set_value(path, window, cx));
                                        edit_secret
                                            .update(cx, |s, cx| s.set_value("", window, cx));
                                        edit_kind.update(cx, |s, cx| {
                                            s.set_selected_index(
                                                Some(IndexPath::new(kind_index)),
                                                window,
                                                cx,
                                            )
                                        });
                                        let stored_password = match &cred.kind {
                                            CredentialKind::Password => edit_secrets
                                                .get(&credential_password_key(&cred.id))
                                                .ok()
                                                .flatten()
                                                .is_some(),
                                            _ => false,
                                        };
                                        let stored_passphrase = match &cred.kind {
                                            CredentialKind::Key { path } => saved_key_passphrase(
                                                &*edit_secrets,
                                                path,
                                                Some(&credential_passphrase_key(&cred.id)),
                                            )
                                            .ok()
                                            .flatten()
                                            .is_some(),
                                            _ => false,
                                        };
                                        edit_stored_key_passphrase.update(cx, |stored, cx| {
                                            *stored = stored_passphrase;
                                            cx.notify();
                                        });
                                        edit_model.update(cx, |m, cx| {
                                            m.editing = Some(cred.id.clone());
                                            m.stored_password = stored_password;
                                            cx.notify();
                                        });
                                    }),
                            )
                            .child(
                                Button::new(ElementId::Name(format!("delete-cred-{index}").into()))
                                    .ghost()
                                    .xsmall()
                                    .icon(IconName::Trash)
                                    .tooltip(t!("Delete"))
                                    .on_click(move |_, window, cx| {
                                        let cred = delete_credential.clone();
                                        let used_by = delete_store
                                            .hosts_using_credential(&cred.id)
                                            .unwrap_or_default();
                                        let description = if used_by.is_empty() {
                                            t!("Credential-specific secrets are removed from the encrypted vault. A passphrase shared by key file is kept.")
                                                .into_owned()
                                        } else {
                                            let names: Vec<_> =
                                                used_by.iter().map(|h| h.name.clone()).collect();
                                            t!(
                                                "Used by {count} host(s): {names}. They will fail to connect until you assign another login.",
                                                count = used_by.len(),
                                                names = names.join(", ")
                                            )
                                            .into_owned()
                                        };
                                        let store = delete_store.clone();
                                        let secrets = Arc::clone(&delete_secrets);
                                        let model = delete_model.clone();
                                        let on_change = delete_on_change.clone();
                                        window.open_alert_dialog(cx, move |alert, _, _| {
                                            let store = store.clone();
                                            let secrets = Arc::clone(&secrets);
                                            let model = model.clone();
                                            let on_change = on_change.clone();
                                            let id = cred.id.clone();
                                            alert
                                                .title(t!("Delete credential {name}?", name = &cred.name))
                                                .description(description.clone())
                                                .button_props(
                                                    DialogButtonProps::default()
                                                        .ok_text(t!("Delete"))
                                                        .ok_variant(ButtonVariant::Danger)
                                                        .on_ok(move |_, _, cx| {
                                                            if let Err(err) =
                                                                store.delete_credential(&id)
                                                            {
                                                                log_error(err);
                                                                return false;
                                                            }
                                                            let _ = secrets.delete(
                                                                &credential_password_key(&id),
                                                            );
                                                            let _ = secrets.delete(
                                                                &credential_passphrase_key(&id),
                                                            );
                                                            let id = id.clone();
                                                            model.update(cx, |m, cx| {
                                                                m.credentials
                                                                    .retain(|c| c.id != id);
                                                                if m.editing.as_deref()
                                                                    == Some(id.as_str())
                                                                {
                                                                    m.editing = None;
                                                                    m.generated = None;
                                                                }
                                                                cx.notify();
                                                            });
                                                            if let Some(on_change) = on_change.as_ref() {
                                                                on_change(cx);
                                                            }
                                                            true
                                                        }),
                                                )
                                        });
                                    }),
                            ),
                    );
                }

                let mut form = v_form()
                    .child(
                        field()
                            .label(t!("Name").into_owned())
                            .child(form_input(&content_name, window, cx, |input| input.id("cred-name"))),
                    )
                    .child(
                        field()
                            .label(t!("Kind").into_owned())
                            .child(Select::new(&content_kind).focus_ring(false).id("cred-kind")),
                    );
                if kind_row == 1 {
                    let picked = content_key_path.read(cx).value();
                    let can_copy = editing && !picked.trim().is_empty();
                    let model = content_model.clone();
                    let name = content_name.clone();
                    let secret = content_secret.clone();
                    let key_path = content_key_path.clone();
                    let key_options = v_flex().gap_2()
                        .when(generated.is_none(), |options| {
                            options.child(key_file_picker(&content_key_path, "cred-choose-key", cx))
                        })
                        .when(can_copy, |options| options.child(h_flex().justify_end().child(
                            Button::new("cred-copy-public-key").small().ghost().label(t!("Copy public key"))
                                .on_click(move |_, window, cx| {
                                    key_generation::copy_public_key(read_public_key(Path::new(picked.as_str())), window, cx)
                                }),
                        )))
                        .when(!editing, |options| {
                            let clear_model = content_model.clone();
                            let clear_secret = content_secret.clone();
                            options
                                .when_some(generated.clone(), |options, key| options.child(
                                    h_flex().items_center().gap_2()
                                        .child(div().flex_1().min_w_0().truncate().text_sm().child(key.fingerprint()))
                                        .child(Button::new("cred-discard-generated-key").small().ghost()
                                            .label(t!("Remove"))
                                            .on_click(move |_, window, cx| {
                                                clear_model.update(cx, |model, cx| {
                                                    model.generated = None;
                                                    cx.notify();
                                                });
                                                clear_secret.update(cx, |state, cx| state.set_value("", window, cx));
                                            })),
                                ))
                                .child(h_flex().justify_end().child(
                                    Button::new("cred-generate-key").small().outline().label(t!("Generate SSH key pair"))
                                        .on_click(move |_, window, cx| {
                                            open_generator(model.clone(), name.clone(), secret.clone(), key_path.clone(), window, cx);
                                        }),
                                ))
                        });
                    form = form.child(field().label(t!("Key file").into_owned()).child(key_options));
                }
                if kind_row != 2 {
                    let label = if kind_row == 1 {
                        t!("Key passphrase").into_owned()
                    } else {
                        t!("Password").into_owned()
                    };
                    form = form.child(
                        field()
                            .label(label)
                            .description(
                                if stored_secret {
                                    t!("A secret is saved in the encrypted vault. Leave blank to keep it.")
                                } else {
                                    t!("The secret is saved in the encrypted vault.")
                                }
                                .into_owned(),
                            )
                            .child(
                                form_input(&content_secret, window, cx, |input| input.id("cred-secret")
                                    .content_type(InputContentType::Password)
                                    .mask_toggle()),
                            ),
                    );
                }

                let save_model = save_model.clone();
                let save_store = save_store.clone();
                let save_secrets = save_secrets.clone();
                let save_name = save_name.clone();
                let save_key_path = save_key_path.clone();
                let save_secret = save_secret.clone();
                let save_kind = save_kind.clone();
                let save_on_change = save_on_change.clone();

                let cancel_model = cancel_model.clone();
                let cancel_name = cancel_name.clone();
                let cancel_key_path = cancel_key_path.clone();
                let cancel_secret = cancel_secret.clone();
                let cancel_kind = cancel_kind.clone();

                let save_button =
                    Button::new("save-credential")
                        .primary()
                        .when(!editing, |button| button.icon(IconName::Plus))
                        .label(if editing {
                            t!("Save")
                        } else {
                            t!("Add credential")
                        })
                        .on_click(move |_, window, cx| {
                            let name_value = save_name.read(cx).value().trim().to_string();
                            if name_value.is_empty() {
                                window.push_notification(t!("Enter a credential name."), cx);
                                return;
                            }
                            let kind_row = save_kind
                                .read(cx)
                                .selected_index(cx)
                                .map(|p| p.row)
                                .unwrap_or(0);
                            let editing = save_model.read(cx).editing.clone();
                            let id = editing.clone().unwrap_or_else(rssh_hosts::new_id);
                            let secret_value = save_secret.read(cx).value();
                            let generated = save_model.read(cx).generated.clone().filter(|_| kind_row == 1 && editing.is_none());
                            let mut generated_path = None;
                            let kind = match kind_row {
                                0 => CredentialKind::Password,
                                1 => {
                                    let path = if let Some(key) = generated.as_ref() {
                                        match key_generation::persist_private_key(key, &secret_value) {
                                            Ok(path) => {
                                                let display = path.to_string_lossy().into_owned();
                                                generated_path = Some(path);
                                                display
                                            }
                                            Err(error) => {
                                                window.push_notification(error.to_string(), cx);
                                                return;
                                            }
                                        }
                                    } else {
                                        save_key_path.read(cx).value().trim().to_string()
                                    };
                                    if path.is_empty() {
                                        window.push_notification(t!("Select a private key file."), cx);
                                        return;
                                    }
                                    CredentialKind::Key { path }
                                }
                                _ => CredentialKind::Agent,
                            };
                            if generated_path.is_some() && !secret_value.is_empty() {
                                if let Err(error) = save_secrets.set(&credential_passphrase_key(&id), &secret_value) {
                                    if let Some(path) = &generated_path { let _ = std::fs::remove_file(path); }
                                    window.push_notification(error.to_string(), cx);
                                    return;
                                }
                            }
                            let previous_key_path = editing.as_ref().and_then(|id| {
                                save_model.read(cx).credentials.iter().find_map(|credential| {
                                    match &credential.kind {
                                        CredentialKind::Key { path } if credential.id == *id => {
                                            Some(path.clone())
                                        }
                                        _ => None,
                                    }
                                })
                            });
                            let credential = Credential {
                                id,
                                name: name_value,
                                kind,
                            };
                            if let Err(err) = save_store.save_credential(&credential) {
                                if let Some(path) = &generated_path {
                                    let _ = std::fs::remove_file(path);
                                    let _ = save_secrets.delete(&credential_passphrase_key(&credential.id));
                                }
                                window.push_notification(format!("{err:#}"), cx);
                                return;
                            }

                            let secret_result = (|| -> anyhow::Result<()> {
                                match &credential.kind {
                                    CredentialKind::Password => {
                                        if !secret_value.is_empty() {
                                            save_secrets.set(
                                                &credential_password_key(&credential.id),
                                                &secret_value,
                                            )?;
                                        }
                                        save_secrets.delete(&credential_passphrase_key(
                                            &credential.id,
                                        ))?;
                                    }
                                    CredentialKind::Key { path } if generated_path.is_none() => {
                                        if !secret_value.is_empty() {
                                            save_secrets.set(
                                                &key_passphrase_key(path),
                                                &secret_value,
                                            )?;
                                        }
                                        if previous_key_path.as_deref() != Some(path.as_str()) {
                                            save_secrets.delete(&credential_passphrase_key(
                                                &credential.id,
                                            ))?;
                                        }
                                        save_secrets.delete(&credential_password_key(
                                            &credential.id,
                                        ))?;
                                    }
                                    CredentialKind::Key { .. } => {}
                                    CredentialKind::Agent => {
                                        save_secrets.delete(&credential_password_key(
                                            &credential.id,
                                        ))?;
                                        save_secrets.delete(&credential_passphrase_key(
                                            &credential.id,
                                        ))?;
                                    }
                                }
                                Ok(())
                            })();
                            if let Err(err) = secret_result {
                                window.push_notification(
                                    t!("Credential saved, but the vault encryption failed: {err:#}", err = err),
                                    cx,
                                );
                            }

                            reset_form(
                                &save_name,
                                &save_key_path,
                                &save_secret,
                                &save_kind,
                                &save_model,
                                window,
                                cx,
                            );
                            save_model.update(cx, |m, cx| {
                                if let Some(ix) = m
                                    .credentials
                                    .iter()
                                    .position(|c| c.id == credential.id)
                                {
                                    m.credentials[ix] = credential.clone();
                                } else {
                                    m.credentials.push(credential.clone());
                                }
                                m.credentials.sort_by(|a, b| a.name.cmp(&b.name));
                                cx.notify();
                            });
                            if let Some(on_change) = save_on_change.as_ref() {
                                on_change(cx);
                            }
                            if new_key {
                                window.close_dialog(cx);
                            }
                        });
                let buttons = if editing || new_key {
                    let cancel_button = Button::new("cancel-edit")
                        .outline()
                        .label(t!("Cancel"))
                        .on_click(move |_, window, cx| {
                            if new_key {
                                window.close_dialog(cx);
                                return;
                            }
                            reset_form(
                                &cancel_name,
                                &cancel_key_path,
                                &cancel_secret,
                                &cancel_kind,
                                &cancel_model,
                                window,
                                cx,
                            );
                        });
                    DialogFooter::new()
                        .mt_3()
                        .child(div().flex_1().min_w_0().child(cancel_button.w_full()))
                        .child(div().flex_1().min_w_0().child(save_button.w_full()))
                        .into_any_element()
                } else {
                    h_flex().child(save_button).into_any_element()
                };

                content.child(
                    div()
                        .id("credential-form")
                        .flex_1()
                        .overflow_y_scroll()
                        .when(!editing && !new_key, |content| content.child(list))
                        .child(form)
                        .when(!new_key, |content| {
                            content.child(div().text_sm().text_color(cx.theme().muted_foreground)
                                .child(t!("Leave the secret blank to keep the stored value.")))
                        })
                        .child(buttons),
                )
            })

    });
    if let Some((model, name, secret, key_path)) = generate_fields {
        window.defer(cx, move |window, cx| {
            open_generator(model, name, secret, key_path, window, cx)
        });
    }
}

fn reset_form(
    name: &Entity<InputState>,
    key_path: &Entity<InputState>,
    secret: &Entity<InputState>,
    kind: &Entity<SelectState<Vec<String>>>,
    model: &Entity<CredentialsModel>,
    window: &mut Window,
    cx: &mut App,
) {
    name.update(cx, |s, cx| s.set_value("", window, cx));
    key_path.update(cx, |s, cx| s.set_value("", window, cx));
    secret.update(cx, |s, cx| s.set_value("", window, cx));
    kind.update(cx, |s, cx| {
        s.set_selected_index(Some(IndexPath::new(0)), window, cx)
    });
    model.update(cx, |m, cx| {
        m.editing = None;
        m.generated = None;
        m.stored_password = false;
        cx.notify();
    });
}

fn kind_label(kind: &CredentialKind) -> String {
    match kind {
        CredentialKind::Password => t!("Password").into_owned(),
        CredentialKind::Key { .. } => t!("Private key configured").into_owned(),
        CredentialKind::Agent => t!("SSH agent").into_owned(),
    }
}

fn log_error(err: anyhow::Error) {
    eprintln!("rssh: {err:#}");
}
