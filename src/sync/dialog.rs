use std::{collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};

use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable,
        button::{Button, ButtonVariants as _},
        input::{InputContentType, InputState},
    },
    prelude::FluentBuilder as _,
    *,
};
use rssh_hosts::{
    SecretStore, Store,
    sync::{Conflict, Merge, Side},
};
use zeroize::Zeroizing;

use super::{Entry, Location, Outcome, Report, Resolution};
use crate::i18n::t;

type Reload = Rc<dyn Fn(&mut App)>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provider {
    Gist,
    Folder,
    WebDav,
    S3,
    GoogleDrive,
    OneDrive,
}

impl Provider {
    fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Gist => t!("GitHub Gist"),
            Self::Folder => t!("Folder"),
            Self::WebDav => "WebDAV".into(),
            Self::S3 => "S3".into(),
            Self::GoogleDrive => "Google Drive".into(),
            Self::OneDrive => "OneDrive".into(),
        }
    }

    fn browser_auth(self) -> Option<super::cloud_auth::CloudAuth> {
        match self {
            Self::GoogleDrive => Some(super::cloud_auth::CloudAuth::Google),
            Self::OneDrive => Some(super::cloud_auth::CloudAuth::Microsoft),
            _ => None,
        }
    }

    fn address_label(self) -> Option<std::borrow::Cow<'static, str>> {
        match self {
            Self::Gist => Some(t!("Gist ID or URL")),
            Self::Folder => Some(t!("Sync folder")),
            Self::WebDav => Some(t!("WebDAV folder URL")),
            Self::S3 => Some(t!("S3 endpoint, bucket and prefix URL")),
            Self::GoogleDrive | Self::OneDrive => None,
        }
    }

    fn token_label(self) -> Option<std::borrow::Cow<'static, str>> {
        match self {
            Self::Folder => None,
            Self::Gist => Some(t!("GitHub token with Gist permission")),
            Self::WebDav => Some(t!("WebDAV password")),
            Self::S3 => Some(t!("S3 secret access key")),
            Self::GoogleDrive | Self::OneDrive => None,
        }
    }
}

pub fn page(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    reload: Reload,
) -> impl Fn(&mut Window, &mut App) -> AnyElement {
    let form = std::cell::RefCell::new(None);
    move |window, cx| {
        if form.borrow().is_none() {
            *form.borrow_mut() =
                build_form(store.clone(), secrets.clone(), reload.clone(), window, cx);
        }
        form.borrow()
            .as_ref()
            .map(|form| form.clone().into_any_element())
            .unwrap_or_else(|| {
                div()
                    .child(t!("Cannot locate the local sync folder."))
                    .into_any_element()
            })
    }
}

fn build_form(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    reload: Reload,
    window: &mut Window,
    cx: &mut App,
) -> Option<Entity<SyncForm>> {
    let root = super::config::root()?;
    Some(cx.new(|cx| {
        let saved = super::config::load(&root).ok().flatten();
        let automatic = saved.as_ref().is_none_or(|saved| saved.automatic);
        let editing_connection = saved.is_none();
        let connected = saved.is_some();
        let location = saved.map(|saved| saved.location);
        let password_result = super::config::password(&*secrets, location.as_ref());
        let (saved_password, status) = match password_result {
            Ok(password) => (password, None),
            Err(error) => (None, Some((error.to_string(), true))),
        };
        let mut stored_token = location
            .as_ref()
            .and_then(|location| super::config::token(&*secrets, location).ok().flatten())
            .unwrap_or_default();
        let (provider, address, account, region) = match location {
            Some(Location::Gist(id)) => (Provider::Gist, id, String::new(), String::new()),
            Some(Location::Folder(path)) => (
                Provider::Folder,
                path.to_string_lossy().into_owned(),
                String::new(),
                String::new(),
            ),
            Some(Location::WebDav { address, username }) => {
                (Provider::WebDav, address, username, String::new())
            }
            Some(Location::S3 {
                address,
                region,
                access_key,
            }) => (Provider::S3, address, access_key, region),
            Some(Location::GoogleDrive) => (
                Provider::GoogleDrive,
                String::new(),
                String::new(),
                String::new(),
            ),
            Some(Location::OneDrive) => (
                Provider::OneDrive,
                String::new(),
                String::new(),
                String::new(),
            ),
            None => (Provider::Gist, String::new(), String::new(), String::new()),
        };
        let account = cx.new(|cx| InputState::new(window, cx).default_value(account));
        let region = cx.new(|cx| {
            InputState::new(window, cx)
                .default_value(region)
                .placeholder("us-east-1")
        });
        let destination = cx.new(|cx| InputState::new(window, cx).default_value(address));
        let token = cx.new(|cx| {
            InputState::new(window, cx).default_value(std::mem::take(&mut *stored_token))
        });
        let password = cx.new(|cx| InputState::new(window, cx));
        cx.observe(&password, |_, _, cx| cx.notify()).detach();
        cx.observe(&token, |_, _, cx| cx.notify()).detach();
        SyncForm {
            store,
            secrets,
            root,
            reload,
            provider,
            destination,
            account,
            region,
            token,
            password,
            saved_password,
            automatic,
            editing_connection,
            connected,
            cloud_cancel: None,
            github_advanced: false,
            github_code: None,
            github_attempt: 0,
            running: false,
            status,
            entries: Vec::new(),
            conflicts: Vec::new(),
            versions: Default::default(),
            choices: BTreeMap::new(),
            restore: None,
        }
    }))
}

struct SyncForm {
    store: Store,
    secrets: Arc<dyn SecretStore>,
    root: PathBuf,
    reload: Reload,
    provider: Provider,
    account: Entity<InputState>,
    region: Entity<InputState>,
    destination: Entity<InputState>,
    token: Entity<InputState>,
    password: Entity<InputState>,
    saved_password: Option<Zeroizing<String>>,
    automatic: bool,
    editing_connection: bool,
    connected: bool,
    cloud_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    github_advanced: bool,
    github_code: Option<String>,
    github_attempt: u64,
    running: bool,
    status: Option<(String, bool)>,
    entries: Vec<Entry>,
    conflicts: Vec<Conflict>,
    versions: std::collections::BTreeSet<git2::Oid>,
    choices: BTreeMap<Vec<String>, Side>,
    restore: Option<git2::Oid>,
}

impl Drop for SyncForm {
    fn drop(&mut self) {
        if let Some(cancel) = self.cloud_cancel.take() {
            cancel.store(true, std::sync::atomic::Ordering::Relaxed);
        }
    }
}

impl SyncForm {
    fn clear_conflicts(&mut self) {
        self.conflicts.clear();
        self.choices.clear();
        self.versions.clear();
    }

    fn authorize_github(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::github_auth::{self, Poll};
        use std::time::{Duration, Instant};

        if self.running {
            return;
        }
        if self.saved_password.is_none() {
            self.status = Some((t!("Set the sync password first.").into_owned(), true));
            cx.notify();
            return;
        }
        let Some(client_id) = github_auth::client_id() else {
            self.status = Some((
                t!("This build has no GitHub OAuth client ID.").into_owned(),
                true,
            ));
            cx.notify();
            return;
        };
        self.github_attempt = self.github_attempt.wrapping_add(1);
        let attempt = self.github_attempt;
        self.running = true;
        self.status = None;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let client = client_id.clone();
            let device = executor
                .spawn(async move { github_auth::begin(&client) })
                .await;
            let outcome = match device {
                Ok(device) => {
                    let active = view
                        .update_in(cx, |this, _, cx| {
                            if this.github_attempt != attempt {
                                return false;
                            }
                            this.github_code = Some(device.user_code.clone());
                            cx.open_url("https://github.com/login/device");
                            cx.notify();
                            true
                        })
                        .unwrap_or(false);
                    if !active {
                        return;
                    }
                    let end = Instant::now() + Duration::from_secs(device.expires_in);
                    let mut delay = device.interval;
                    let device = Arc::new(device);
                    loop {
                        executor.timer(Duration::from_secs(delay)).await;
                        if !view
                            .update(cx, |this, _| this.github_attempt == attempt)
                            .unwrap_or(false)
                        {
                            return;
                        }
                        if Instant::now() >= end {
                            break Err(anyhow::anyhow!("{}", t!("GitHub authorization expired.")));
                        }
                        let client = client_id.clone();
                        let device = device.clone();
                        match executor
                            .spawn(async move { github_auth::poll(&client, &device) })
                            .await
                        {
                            Ok(Poll::Pending) => {}
                            Ok(Poll::SlowDown) => delay += 5,
                            Ok(Poll::Authorized(token)) => break Ok(token),
                            Err(error) => break Err(error),
                        }
                    }
                }
                Err(error) => Err(error),
            };
            let _ = view.update_in(cx, |this, window, cx| {
                if this.github_attempt != attempt {
                    return;
                }
                this.github_code = None;
                this.running = false;
                match outcome {
                    Ok(mut token) => {
                        this.token.update(cx, |input, cx| {
                            input.set_value(std::mem::take(&mut *token), window, cx);
                        });
                        let create = this.destination.read(cx).value().trim().is_empty();
                        this.submit(create, window, cx);
                    }
                    Err(error) => this.status = Some((error.to_string(), true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn authorize_cloud(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(provider) = self.provider.browser_auth() else {
            return;
        };
        if self.running {
            return;
        }
        if self.saved_password.is_none() {
            self.status = Some((t!("Set the sync password first.").into_owned(), true));
            cx.notify();
            return;
        }
        let flow = match super::cloud_auth::BrowserFlow::begin(provider) {
            Ok(flow) => flow,
            Err(error) => {
                self.status = Some((error.to_string(), true));
                cx.notify();
                return;
            }
        };
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.cloud_cancel = Some(cancel.clone());
        self.running = true;
        self.status = None;
        cx.open_url(flow.url.as_str());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let signal = cancel.clone();
            let result = executor.spawn(async move { flow.finish(&signal) }).await;
            let _ = view.update_in(cx, |this, window, cx| {
                if !this
                    .cloud_cancel
                    .as_ref()
                    .is_some_and(|active| Arc::ptr_eq(active, &cancel))
                {
                    return;
                }
                this.cloud_cancel = None;
                this.running = false;
                match result {
                    Ok(mut token) => {
                        this.token.update(cx, |input, cx| {
                            input.set_value(std::mem::take(&mut *token), window, cx)
                        });
                        this.submit(false, window, cx);
                    }
                    Err(error) => this.status = Some((error.to_string(), true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn submit(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        let destination = self.destination.read(cx).value().trim().to_owned();
        let mut token = Zeroizing::new(self.token.read(cx).value().trim().to_owned());
        let Some(password) = self.saved_password.clone() else {
            self.status = Some((t!("Set the sync password first.").into_owned(), true));
            cx.notify();
            return;
        };
        let provider = self.provider;
        let account = self.account.read(cx).value().trim().to_owned();
        let region = self.region.read(cx).value().trim().to_owned();
        let automatic = self.automatic;
        if ((provider.token_label().is_some() || provider.browser_auth().is_some())
            && token.is_empty())
            || (!create && provider.address_label().is_some() && destination.is_empty())
            || (matches!(provider, Provider::WebDav | Provider::S3) && account.is_empty())
        {
            self.status = Some((
                t!(
                    "Enter the sync location, credentials and a password of at least 12 characters."
                )
                .into_owned(),
                true,
            ));
            cx.notify();
            return;
        }
        let resolution = (!self.choices.is_empty()).then(|| Resolution {
            versions: self.versions.clone(),
            choices: self.choices.clone(),
        });
        let root = self.root.clone();
        let store = self.store.clone();
        let secrets = self.secrets.clone();
        let reload = self.reload.clone();
        self.running = true;
        self.status = None;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let (destination, mut token, result) = executor
                .spawn(async move {
                    let created = if create {
                        super::create_gist(&token)
                    } else {
                        Ok(destination.clone())
                    };
                    let address = match created {
                        Ok(id) => id,
                        Err(error) => return (destination, token, Err(error)),
                    };
                    let result = (|| {
                        let location = match provider {
                            Provider::Gist => {
                                let id = address
                                    .trim_end_matches('/')
                                    .rsplit('/')
                                    .next()
                                    .unwrap_or(&address);
                                Location::Gist(id.trim_end_matches(".git").to_owned())
                            }
                            Provider::Folder => Location::Folder(PathBuf::from(&address)),
                            Provider::WebDav => Location::WebDav {
                                address: address.clone(),
                                username: account,
                            },
                            Provider::S3 => Location::S3 {
                                address: address.clone(),
                                access_key: account,
                                region: if region.is_empty() {
                                    "us-east-1".to_owned()
                                } else {
                                    region
                                },
                            },
                            Provider::GoogleDrive => Location::GoogleDrive,
                            Provider::OneDrive => Location::OneDrive,
                        };
                        let result = super::run_authorized(
                            &store,
                            &root,
                            &location,
                            &password,
                            &mut token,
                            Some(&*secrets),
                            resolution,
                        )?;
                        if matches!(result.outcome, Outcome::Updated { .. }) {
                            super::config::save(
                                &root,
                                &*secrets,
                                &super::config::Saved {
                                    location,
                                    automatic,
                                },
                                &password,
                                &token,
                            )?;
                        }
                        Ok(result)
                    })();
                    (address, token, result)
                })
                .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.running = false;
                this.destination
                    .update(cx, |input, cx| input.set_value(destination, window, cx));
                this.token.update(cx, |input, cx| {
                    input.set_value(std::mem::take(&mut *token), window, cx)
                });
                if matches!(
                    result,
                    Ok(Report {
                        outcome: Outcome::Updated { .. },
                        ..
                    })
                ) {
                    this.editing_connection = false;
                    this.connected = true;
                }
                this.handle_result(result);
                reload(cx);
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn handle_result(&mut self, result: anyhow::Result<Report>) {
        match result {
            Ok(Report {
                outcome: Outcome::Updated { entries, .. },
                ..
            }) => {
                self.clear_conflicts();
                self.entries = entries;
                self.status = Some((t!("Connections synchronized.").into_owned(), false));
            }
            Ok(Report {
                outcome: Outcome::Conflict(Merge::Conflicts(conflicts)),
                versions,
            }) => {
                if self.versions != versions {
                    self.choices.clear();
                }
                self.versions = versions;
                self.conflicts = conflicts;
                self.status = Some((
                    t!("Choose a value for each conflict, then sync again.").into_owned(),
                    true,
                ));
            }
            Ok(Report {
                outcome: Outcome::Conflict(Merge::InvalidReferences(error)),
                ..
            }) => {
                self.clear_conflicts();
                self.status = Some((
                    format!(
                        "{} {error}",
                        t!("The changes reference a deleted or moved connection or group.")
                    ),
                    true,
                ));
            }
            Ok(Report {
                outcome: Outcome::LocalChanged,
                ..
            }) => {
                self.clear_conflicts();
                self.status = Some((
                    t!("Connections changed during sync. Sync again to include your changes.")
                        .into_owned(),
                    true,
                ));
            }
            Ok(Report {
                outcome: Outcome::Conflict(Merge::Clean(_)),
                ..
            }) => unreachable!(),
            Err(error) => self.status = Some((error.to_string(), true)),
        }
    }

    fn show_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.running = true;
        let root = self.root.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = executor.spawn(async move { super::entries(&root) }).await;
            let _ = view.update(cx, |this, cx| {
                this.running = false;
                match result {
                    Ok(entries) => this.entries = entries,
                    Err(error) => this.status = Some((error.to_string(), true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn restore_revision(&mut self, id: git2::Oid, window: &mut Window, cx: &mut Context<Self>) {
        self.running = true;
        self.restore = None;
        let root = self.root.clone();
        let store = self.store.clone();
        let reload = self.reload.clone();
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = executor
                .spawn(async move { super::restore(&store, &root, id) })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.running = false;
                match result {
                    Ok(entries) => {
                        this.entries = entries;
                        this.clear_conflicts();
                        this.status = Some((
                            t!("Version restored locally. Sync to send it to other devices.")
                                .into_owned(),
                            false,
                        ));
                        reload(cx);
                    }
                    Err(error) => this.status = Some((error.to_string(), true)),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn pick_folder(&self, window: &mut Window, cx: &mut Context<Self>) {
        let prompt = cx.prompt_for_paths(PathPromptOptions {
            files: false,
            directories: true,
            multiple: false,
            prompt: Some(t!("Select a sync folder").into()),
        });
        cx.spawn_in(window, async move |view, cx| {
            if let Ok(Ok(Some(paths))) = prompt.await
                && let Some(folder) = paths.first()
            {
                let _ = view.update_in(cx, |this, window, cx| {
                    this.destination.update(cx, |input, cx| {
                        input.set_value(folder.to_string_lossy().into_owned(), window, cx)
                    });
                    this.clear_conflicts();
                    cx.notify();
                });
            }
        })
        .detach();
    }
}

impl Render for SyncForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        div().id("sync-form").test_support().child(
            gpui_kit::component::v_flex()
                .gap_3()
                .when(!self.editing_connection, |body| {
                    body.child(
                        gpui_kit::component::h_flex()
                            .gap_2()
                            .child(div().text_sm().child(self.provider.label()))
                            .child(
                                Button::new("edit-sync-connection")
                                    .small()
                                    .outline()
                                    .label(t!("Connection settings"))
                                    .disabled(self.running)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.editing_connection = true;
                                        cx.notify();
                                    })),
                            ),
                    )
                })
                .when(self.saved_password.is_some(), |body| {
                    body.child(
                        gpui_kit::component::h_flex()
                            .gap_2()
                            .child(div().text_sm().child(t!("Sync password set")))
                            .child(
                                Button::new("copy-saved-sync-password")
                                    .ghost()
                                    .small()
                                    .label(t!("Copy sync password"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        if let Some(password) = &this.saved_password {
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                password.to_string(),
                                            ));
                                        }
                                    })),
                            ),
                    )
                })
                .when(self.saved_password.is_some() && !self.connected, |body| {
                    body.child(
                        gpui_kit::component::h_flex().child(
                            Button::new("correct-sync-password")
                                .ghost()
                                .small()
                                .label(t!("Correct sync password"))
                                .disabled(self.running)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    match super::config::clear_unconnected_password(
                                        &this.root,
                                        &*this.secrets,
                                    ) {
                                        Ok(()) => {
                                            this.saved_password = None;
                                            this.status = None;
                                        }
                                        Err(error) => this.status = Some((error.to_string(), true)),
                                    }
                                    cx.notify();
                                })),
                        ),
                    )
                })
                .when(self.saved_password.is_none(), |body| {
                    body.child(div().text_sm().child(t!("Sync password")))
                        .child(
                            gpui_kit::component::h_flex()
                                .gap_2()
                                .child(div().flex_1().min_w_0().child(
                                    crate::dialog_input::form_input(
                                        &self.password,
                                        window,
                                        cx,
                                        |input| {
                                            input
                                                .disabled(self.running)
                                                .content_type(InputContentType::Password)
                                        },
                                    ),
                                ))
                                .when(self.password.read(cx).value().is_empty(), |row| {
                                    row.child(
                                        Button::new("generate-sync-password")
                                            .small()
                                            .outline()
                                            .label(t!("Generate password"))
                                            .disabled(self.running)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                use base64::{
                                                    Engine as _,
                                                    engine::general_purpose::URL_SAFE_NO_PAD,
                                                };
                                                let mut random = Zeroizing::new([0u8; 24]);
                                                if getrandom::getrandom(&mut *random).is_ok() {
                                                    this.password.update(cx, |input, cx| {
                                                        input.set_value(
                                                            URL_SAFE_NO_PAD.encode(&*random),
                                                            window,
                                                            cx,
                                                        );
                                                    });
                                                }
                                                cx.notify();
                                            })),
                                    )
                                }),
                        )
                        .when(!self.password.read(cx).value().is_empty(), |body| {
                            body.child(
                                gpui_kit::component::h_flex().child(
                                    Button::new("copy-sync-password")
                                        .small()
                                        .ghost()
                                        .label(t!("Copy sync password"))
                                        .on_click(cx.listener(|this, _, _, cx| {
                                            let password =
                                                this.password.read(cx).value().to_string();
                                            cx.write_to_clipboard(ClipboardItem::new_string(
                                                password,
                                            ));
                                        })),
                                ),
                            )
                        })
                        .child(
                            gpui_kit::component::h_flex().child(
                                Button::new("save-sync-password")
                                    .small()
                                    .primary()
                                    .label(t!("Save sync password"))
                                    .disabled(self.password.read(cx).value().chars().count() < 12)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        let password = Zeroizing::new(
                                            this.password.read(cx).value().to_string(),
                                        );
                                        match super::config::save_password(
                                            &*this.secrets,
                                            &password,
                                        ) {
                                            Ok(()) => {
                                                this.saved_password = Some(password);
                                                this.password.update(cx, |input, cx| {
                                                    input.set_value("", window, cx)
                                                });
                                                this.status = None;
                                            }
                                            Err(error) => {
                                                this.status = Some((error.to_string(), true))
                                            }
                                        }
                                        cx.notify();
                                    })),
                            ),
                        )
                })
                .when(
                    self.editing_connection && self.saved_password.is_some(),
                    |body| {
                        body.child(div().text_sm().child(t!("Connect storage")))
                            .child(
                                gpui_kit::component::h_flex().gap_2().flex_wrap().children(
                                    [
                                        Provider::Gist,
                                        Provider::GoogleDrive,
                                        Provider::OneDrive,
                                        Provider::WebDav,
                                        Provider::S3,
                                        Provider::Folder,
                                    ]
                                    .into_iter()
                                    .enumerate()
                                    .map(
                                        |(index, provider)| {
                                            Button::new(("sync-backend", index))
                                                .small()
                                                .map(|button| {
                                                    if provider == self.provider {
                                                        button.primary()
                                                    } else {
                                                        button.outline()
                                                    }
                                                })
                                                .label(provider.label())
                                                .disabled(self.running)
                                                .on_click(cx.listener(
                                                    move |this, _, window, cx| {
                                                        if this.provider != provider {
                                                            this.provider = provider;
                                                            for field in [
                                                                &this.destination,
                                                                &this.token,
                                                                &this.account,
                                                                &this.region,
                                                            ] {
                                                                field.update(cx, |input, cx| {
                                                                    input.set_value("", window, cx)
                                                                });
                                                            }
                                                            this.clear_conflicts();
                                                            cx.notify();
                                                        }
                                                    },
                                                ))
                                        },
                                    ),
                                ),
                            )
                            .when_some(
                                self.provider.address_label().filter(|_| {
                                    self.provider != Provider::Gist
                                        || self.github_advanced
                                        || !self.destination.read(cx).value().trim().is_empty()
                                }),
                                |body, label| {
                                    body.child(div().text_sm().child(label)).child(
                                        gpui_kit::component::h_flex()
                                            .gap_2()
                                            .child(div().flex_1().min_w_0().child(
                                                crate::dialog_input::form_input(
                                                    &self.destination,
                                                    window,
                                                    cx,
                                                    |input| input.disabled(self.running),
                                                ),
                                            ))
                                            .when(self.provider == Provider::Folder, |row| {
                                                row.child(
                                                    Button::new("sync-pick-folder")
                                                        .small()
                                                        .outline()
                                                        .label(t!("Select folder"))
                                                        .disabled(self.running)
                                                        .on_click(cx.listener(
                                                            |this, _, window, cx| {
                                                                this.pick_folder(window, cx)
                                                            },
                                                        )),
                                                )
                                            }),
                                    )
                                },
                            )
                            .when(
                                matches!(self.provider, Provider::WebDav | Provider::S3),
                                |body| {
                                    body.child(div().text_sm().child(
                                        if self.provider == Provider::S3 {
                                            t!("S3 access key ID")
                                        } else {
                                            t!("Username")
                                        },
                                    ))
                                    .child(
                                        crate::dialog_input::form_input(
                                            &self.account,
                                            window,
                                            cx,
                                            |input| input.disabled(self.running),
                                        ),
                                    )
                                },
                            )
                            .when(self.provider == Provider::S3, |body| {
                                body.child(div().text_sm().child(t!("S3 region"))).child(
                                    crate::dialog_input::form_input(
                                        &self.region,
                                        window,
                                        cx,
                                        |input| input.disabled(self.running),
                                    ),
                                )
                            })
                            .when_some(
                                self.provider.token_label().filter(|_| {
                                    self.provider != Provider::Gist || self.github_advanced
                                }),
                                |body, label| {
                                    body.child(div().text_sm().child(label)).child(
                                        crate::dialog_input::form_input(
                                            &self.token,
                                            window,
                                            cx,
                                            |input| {
                                                input
                                                    .disabled(self.running)
                                                    .content_type(InputContentType::Password)
                                            },
                                        ),
                                    )
                                },
                            )
                            .when(self.provider == Provider::Gist, |body| {
                                body.child(
                                    gpui_kit::component::h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("authorize-github-gist")
                                                .small()
                                                .primary()
                                                .label(t!("Authorize with GitHub"))
                                                .disabled(self.running)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.authorize_github(window, cx)
                                                })),
                                        )
                                        .child(
                                            Button::new("gist-advanced")
                                                .small()
                                                .ghost()
                                                .label(t!("Advanced"))
                                                .disabled(self.running)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.github_advanced = !this.github_advanced;
                                                    cx.notify();
                                                })),
                                        ),
                                )
                                .when_some(
                                    self.github_code.clone(),
                                    |body, code| {
                                        body.child(div().text_sm().child(t!(
                                            "Enter this code in GitHub to authorize rssh."
                                        )))
                                        .child(
                                            gpui_kit::component::h_flex()
                                                .gap_2()
                                                .child(div().child(code.clone()))
                                                .child(
                                                    Button::new("copy-github-code")
                                                        .small()
                                                        .outline()
                                                        .label(t!("Copy"))
                                                        .on_click(move |_, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    code.clone(),
                                                                ),
                                                            )
                                                        }),
                                                )
                                                .child(
                                                    Button::new("cancel-github-authorization")
                                                        .small()
                                                        .outline()
                                                        .label(t!("Cancel"))
                                                        .on_click(cx.listener(|this, _, _, cx| {
                                                            this.github_attempt =
                                                                this.github_attempt.wrapping_add(1);
                                                            this.github_code = None;
                                                            this.running = false;
                                                            cx.notify();
                                                        })),
                                                ),
                                        )
                                    },
                                )
                            })
                            .when(self.provider.browser_auth().is_some(), |body| {
                                body.child(
                                    gpui_kit::component::h_flex()
                                        .gap_2()
                                        .child(
                                            Button::new("authorize-cloud-storage")
                                                .small()
                                                .primary()
                                                .label(t!("Authorize in browser"))
                                                .disabled(self.running)
                                                .on_click(cx.listener(|this, _, window, cx| {
                                                    this.authorize_cloud(window, cx)
                                                })),
                                        )
                                        .when(self.cloud_cancel.is_some(), |row| {
                                            row.child(
                                                Button::new("cancel-cloud-authorization")
                                                    .small()
                                                    .outline()
                                                    .label(t!("Cancel"))
                                                    .on_click(cx.listener(|this, _, _, cx| {
                                                        if let Some(cancel) =
                                                            this.cloud_cancel.take()
                                                        {
                                                            cancel.store(
                                                            true,
                                                            std::sync::atomic::Ordering::Relaxed,
                                                        );
                                                        }
                                                        this.running = false;
                                                        cx.notify();
                                                    })),
                                            )
                                        }),
                                )
                            })
                    },
                )
                .child(
                    gpui_kit::component::h_flex()
                        .gap_2()
                        .when(
                            self.editing_connection
                                && self.provider == Provider::Gist
                                && self.github_advanced,
                            |row| {
                                row.child(
                                    Button::new("create-sync-gist")
                                        .small()
                                        .outline()
                                        .label(t!("Create Gist"))
                                        .disabled(self.running)
                                        .on_click(cx.listener(|this, _, window, cx| {
                                            this.submit(true, window, cx)
                                        })),
                                )
                            },
                        )
                        .child(
                            Button::new("sync-now")
                                .small()
                                .primary()
                                .label(t!("Sync now"))
                                .disabled(
                                    self.running
                                        || self.saved_password.is_none()
                                        || ((self.provider == Provider::Gist
                                            || self.provider.browser_auth().is_some())
                                            && self.token.read(cx).value().is_empty())
                                        || self.conflicts.iter().any(|conflict| {
                                            !self.choices.contains_key(&conflict.path)
                                        }),
                                )
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.submit(false, window, cx)
                                })),
                        )
                        .child(
                            Button::new("sync-history")
                                .small()
                                .outline()
                                .label(t!("History"))
                                .disabled(self.running)
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.show_history(window, cx)
                                    }),
                                ),
                        ),
                )
                .child(
                    gpui_kit::component::h_flex()
                        .gap_2()
                        .child(
                            Button::new("sync-automatic")
                                .small()
                                .outline()
                                .label(if self.automatic {
                                    t!("Automatic sync on")
                                } else {
                                    t!("Automatic sync off")
                                })
                                .disabled(self.running)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.automatic = !this.automatic;
                                    cx.notify();
                                })),
                        )
                        .child(
                            div()
                                .text_xs()
                                .text_color(cx.theme().muted_foreground)
                                .child(t!("Applies after the next successful sync.")),
                        ),
                )
                .when(self.running, |body| {
                    body.child(div().text_sm().child(t!("Synchronizing…")))
                })
                .when_some(self.status.clone(), |body, (message, error)| {
                    body.child(
                        div()
                            .text_sm()
                            .text_color(if error {
                                cx.theme().danger
                            } else {
                                cx.theme().muted_foreground
                            })
                            .child(message),
                    )
                })
                .children(self.conflicts.iter().enumerate().map(|(index, conflict)| {
                    gpui_kit::component::v_flex()
                        .gap_1()
                        .text_sm()
                        .child(conflict_title(conflict))
                        .children(
                            [
                                (Side::Local, t!("Local"), &conflict.local),
                                (Side::Remote, t!("Remote"), &conflict.remote),
                            ]
                            .into_iter()
                            .enumerate()
                            .map(|(side_id, (side, label, value))| {
                                let path = conflict.path.clone();
                                let selected = self.choices.get(&path) == Some(&side);
                                gpui_kit::component::h_flex()
                                    .gap_2()
                                    .items_start()
                                    .child(
                                        Button::new(("sync-choice", index * 2 + side_id))
                                            .small()
                                            .map(|button| {
                                                if selected {
                                                    button.primary()
                                                } else {
                                                    button.outline()
                                                }
                                            })
                                            .label(label)
                                            .disabled(self.running)
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.choices.insert(path.clone(), side);
                                                cx.notify();
                                            })),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .child(conflict_value(value.as_ref())),
                                    )
                            }),
                        )
                }))
                .children(self.entries.iter().enumerate().map(|(index, entry)| {
                    let id = entry.id;
                    let device: String = entry.revision.device.chars().take(8).collect();
                    let date = chrono::DateTime::from_timestamp(entry.time, 0)
                        .map(|time| {
                            time.with_timezone(&chrono::Local)
                                .format("%Y-%m-%d %H:%M")
                                .to_string()
                        })
                        .unwrap_or_default();
                    let action = match entry.revision.action.as_str() {
                        "restore" => t!("Restored configuration"),
                        "merge" => t!("Merged configurations"),
                        _ => t!("Saved configuration"),
                    };
                    gpui_kit::component::h_flex()
                        .gap_2()
                        .justify_between()
                        .text_sm()
                        .child(
                            gpui_kit::component::v_flex()
                                .min_w_0()
                                .child(div().text_ellipsis().child(format!(
                                    "{date} · {device} #{} · {action}",
                                    entry.revision.number
                                )))
                                .when(!entry.changed_objects.is_empty(), |row| {
                                    let mut names = entry
                                        .changed_objects
                                        .iter()
                                        .take(3)
                                        .cloned()
                                        .collect::<Vec<_>>()
                                        .join(", ");
                                    if entry.changed_objects.len() > 3 {
                                        names.push_str(&format!(
                                            " +{}",
                                            entry.changed_objects.len() - 3
                                        ));
                                    }
                                    row.child(
                                        div()
                                            .text_xs()
                                            .text_ellipsis()
                                            .text_color(cx.theme().muted_foreground)
                                            .child(names),
                                    )
                                }),
                        )
                        .child(
                            Button::new(("sync-restore", index))
                                .small()
                                .outline()
                                .label(t!("Restore"))
                                .disabled(self.running)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.restore = Some(id);
                                    cx.notify();
                                })),
                        )
                }))
                .when_some(self.restore, |body, id| {
                    body.child(
                        div()
                            .text_sm()
                            .child(t!("Restore this version of the connection list?")),
                    )
                    .child(
                        gpui_kit::component::h_flex()
                            .gap_2()
                            .child(
                                Button::new("cancel-sync-restore")
                                    .small()
                                    .outline()
                                    .label(t!("Cancel"))
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.restore = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("confirm-sync-restore")
                                    .small()
                                    .primary()
                                    .label(t!("Restore"))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.restore_revision(id, window, cx)
                                    })),
                            ),
                    )
                }),
        )
    }
}

fn conflict_title(conflict: &Conflict) -> String {
    let title = match conflict.path.get(3).map(String::as_str) {
        Some("connection") => t!("Connection parameters"),
        Some("name") => t!("Name"),
        Some("group_id" | "parent_id") => t!("Group"),
        Some("sort_order") => t!("Order"),
        Some("bookmarks") => t!("Directory bookmarks"),
        _ => match conflict.path.get(1).map(String::as_str) {
            Some("groups") => t!("Group"),
            Some("forwards") => t!("Port forwarding"),
            _ => t!("Host"),
        },
    };
    conflict
        .object_name
        .as_ref()
        .map_or_else(|| title.to_string(), |name| format!("{name} · {title}"))
}

fn conflict_value(value: Option<&serde_json::Value>) -> String {
    use serde_json::Value;
    match value {
        None => t!("Deleted").into_owned(),
        Some(Value::Null) => "—".to_owned(),
        Some(Value::String(value)) => value.clone(),
        Some(Value::Array(values)) => values
            .iter()
            .filter_map(Value::as_str)
            .collect::<Vec<_>>()
            .join("\n"),
        Some(value @ Value::Object(_)) => {
            if let Some(address) = value.get("address").and_then(Value::as_str) {
                let username = value
                    .get("username")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let address = if address.contains(':') {
                    format!("[{address}]")
                } else {
                    address.to_owned()
                };
                let port = value.get("port").and_then(Value::as_u64).unwrap_or(22);
                let mut label = if username.is_empty() {
                    format!("{address}:{port}")
                } else {
                    format!("{username}@{address}:{port}")
                };
                if let Some(jump) = value.get("jump_host_id").and_then(Value::as_str) {
                    label.push_str(&format!(" · {} {jump}", t!("Jump host")));
                }
                label
            } else if let Some(host) = value.get("host").and_then(Value::as_str) {
                let group = value
                    .get("group")
                    .and_then(Value::as_str)
                    .map_or_else(|| t!("No group").into_owned(), str::to_owned);
                format!("{host} → {group}")
            } else if let Some(name) = value.get("name").and_then(Value::as_str) {
                name.to_owned()
            } else if let Some(port) = value.get("listen_port").and_then(Value::as_u64) {
                let address = value
                    .get("target_host")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let target = value
                    .get("target_port")
                    .and_then(Value::as_u64)
                    .unwrap_or_default();
                if address.is_empty() {
                    format!(":{port}")
                } else {
                    format!(":{port} → {address}:{target}")
                }
            } else {
                value.to_string()
            }
        }
        Some(value) => value.to_string(),
    }
}
