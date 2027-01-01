use anyhow::Context as _;
use std::{collections::BTreeMap, path::PathBuf, rc::Rc, sync::Arc};

use gpui_kit::{
    component::{
        ActiveTheme, Disableable, Sizable, WindowExt,
        button::{Button, ButtonVariants as _},
        input::{InputContentType, InputEvent, InputState},
    },
    prelude::FluentBuilder as _,
    *,
};
use wqshell_hosts::{
    SecretStore, Store,
    sync::{Conflict, Merge, Side},
};
use zeroize::Zeroizing;

use super::{
    Location, Outcome, Report, Resolution,
    proxy::{Mode, Settings as ProxySettings},
};
use crate::i18n::t;
use gpui_kit::{
    assets::IconName,
    component::{Icon, button::ButtonCustomVariant, h_flex, v_flex},
};

mod network;
type Reload = Rc<dyn Fn(&mut App)>;

const JIANGUOYUN_DAV: &str = "https://dav.jianguoyun.com/dav/wqshell/";

fn is_jianguoyun(address: &str) -> bool {
    super::cloud::root(address).is_ok_and(|url| {
        url.host_str() == Some("dav.jianguoyun.com")
            && url.port().is_none()
            && url.path().starts_with("/dav/")
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Setup {
    Create,
    Join,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Provider {
    Gist,
    WebDav,
    Jianguoyun,
    S3,
    GoogleDrive,
}

impl Provider {
    fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Gist => t!("GitHub Gist"),
            Self::WebDav => "WebDAV".into(),
            Self::Jianguoyun => t!("Nutstore"),
            Self::S3 => "S3".into(),
            Self::GoogleDrive => "Google Drive".into(),
        }
    }

    fn is_webdav(self) -> bool {
        matches!(self, Self::WebDav | Self::Jianguoyun)
    }

    fn browser_auth(self) -> Option<super::cloud_auth::CloudAuth> {
        match self {
            Self::GoogleDrive => Some(super::cloud_auth::CloudAuth),
            _ => None,
        }
    }

    fn address_label(self) -> Option<std::borrow::Cow<'static, str>> {
        match self {
            Self::Gist => None,
            Self::WebDav | Self::Jianguoyun => Some(t!("WebDAV folder URL")),
            Self::S3 => Some(t!("S3 endpoint, bucket and prefix URL")),
            Self::GoogleDrive => None,
        }
    }

    fn account_label(self) -> Option<std::borrow::Cow<'static, str>> {
        match self {
            Self::WebDav => Some(t!("Username")),
            Self::Jianguoyun => Some(t!("Nutstore account email")),
            Self::S3 => Some(t!("S3 access key ID")),
            _ => None,
        }
    }

    fn requires_credentials(self) -> bool {
        self == Self::Gist || self.token_label().is_some() || self.browser_auth().is_some()
    }

    fn token_label(self) -> Option<std::borrow::Cow<'static, str>> {
        match self {
            Self::Gist => None,
            Self::WebDav => Some(t!("WebDAV password")),
            Self::Jianguoyun => Some(t!("Nutstore app password")),
            Self::S3 => Some(t!("S3 secret access key")),
            Self::GoogleDrive => None,
        }
    }
}

pub fn page(
    store: Store,
    secrets: Arc<dyn SecretStore>,
    reload: Reload,
) -> impl Fn(bool, &mut Window, &mut App) -> AnyElement {
    let form = std::cell::RefCell::new(None);
    move |network, window, cx| {
        if form.borrow().is_none() {
            *form.borrow_mut() = super::config::root().map(|root| {
                build_form(
                    root,
                    store.clone(),
                    secrets.clone(),
                    reload.clone(),
                    window,
                    cx,
                )
            });
        }
        form.borrow()
            .as_ref()
            .map(|form| {
                form.update(cx, |this, cx| {
                    if this.network_page != network {
                        this.network_page = network;
                        if network {
                            this.detect_proxy(cx);
                        }
                        cx.notify();
                    }
                });
                form.clone().into_any_element()
            })
            .unwrap_or_else(|| {
                div()
                    .child(t!("Cannot locate the local sync folder."))
                    .into_any_element()
            })
    }
}

fn location_fields(location: Option<Location>) -> (Provider, String, String, String) {
    match location {
        Some(Location::Gist(id)) => (Provider::Gist, id, String::new(), String::new()),
        Some(Location::WebDav { address, username }) => {
            let provider = if is_jianguoyun(&address) {
                Provider::Jianguoyun
            } else {
                Provider::WebDav
            };
            (provider, address, username, String::new())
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
        #[cfg(test)]
        Some(Location::Folder(_)) => (Provider::Gist, String::new(), String::new(), String::new()),
        None => (Provider::Gist, String::new(), String::new(), String::new()),
    }
}

fn build_form(
    root: PathBuf,
    store: Store,
    secrets: Arc<dyn SecretStore>,
    reload: Reload,
    window: &mut Window,
    cx: &mut App,
) -> Entity<SyncForm> {
    cx.new(|cx| {
        let saved = super::config::load(&root);
        let load_error = saved.as_ref().err().map(|e| (e.to_string(), true));
        let saved = saved.ok().flatten();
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
        let (provider, address, account, region) = location_fields(location.clone());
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
        let confirmation = cx.new(|cx| InputState::new(window, cx));
        cx.observe(&confirmation, |_, _, cx| cx.notify()).detach();
        cx.observe(&destination, |_, _, cx| cx.notify()).detach();
        cx.observe(&account, |_, _, cx| cx.notify()).detach();
        cx.observe(&password, |_, _, cx| cx.notify()).detach();
        cx.observe(&token, |_, _, cx| cx.notify()).detach();
        let (proxy, proxy_status) = match ProxySettings::load(&root) {
            Ok(proxy) => (proxy, None),
            Err(error) => (ProxySettings::default(), Some((error.to_string(), true))),
        };
        let editors = [
            network::Editor::new(&proxy.address, window, cx),
            network::Editor::new(&proxy.terminal, window, cx),
        ];
        SyncForm {
            has_favorites: store.favorites().is_ok_and(|f| !f.is_empty()),
            quick_visible: false,
            issue_open: false,
            pending_issue: false,
            preferences: None,
            network_page: false,
            editors,
            saved_proxy: proxy.clone(),
            system_proxy: None,
            source: proxy.source,
            compact: false,
            success_timer: None,
            profiles: super::config::profiles(&root).unwrap_or_default(),
            active_location: location,
            forgetting: None,
            restored_location: None,
            proxy_mode: proxy.mode,
            proxy_status,
            testing_proxy: false,
            store,
            secrets,
            root: root.clone(),
            reload,
            provider,
            destination,
            account,
            region,
            token,
            password,
            confirmation,
            saved_password,
            setup: None,
            join_password_step: false,
            join_preview: None,
            last_success: super::config::last_success(&root),
            editing_connection: false,
            configuring_storage: false,
            connected,
            cloud_cancel: None,
            github_code: None,
            github_attempt: 0,
            reauthorizing: false,
            running: false,
            status: load_error.or(status),
            conflicts: Vec::new(),
            versions: Default::default(),
            choices: BTreeMap::new(),
        }
    })
}

mod issues;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SyncIssue {
    Conflict,
    Failure,
}
impl SyncIssue {
    pub fn label(self) -> &'static str {
        use crate::monitor::detail::tr;
        match self {
            Self::Conflict => tr("有冲突", "Conflict"),
            Self::Failure => tr("同步失败", "Sync failed"),
        }
    }
    pub fn color(self, cx: &App) -> Hsla {
        match self {
            Self::Conflict => cx.theme().warning,
            Self::Failure => cx.theme().danger,
        }
    }
}
pub(crate) type OpenPreferences = Rc<dyn Fn(bool, &mut Window, &mut App)>;

pub(crate) struct SyncForm {
    has_favorites: bool,
    quick_visible: bool,
    issue_open: bool,
    pending_issue: bool,
    preferences: Option<OpenPreferences>,
    network_page: bool,
    editors: [network::Editor; 2],
    saved_proxy: ProxySettings,
    system_proxy: Option<ureq::Proxy>,
    source: super::proxy::Source,
    compact: bool,
    success_timer: Option<Task<()>>,
    profiles: Vec<Location>,
    active_location: Option<Location>,
    forgetting: Option<Location>,
    restored_location: Option<(Location, [u8; 32])>,
    proxy_mode: Mode,
    proxy_status: Option<(String, bool)>,
    testing_proxy: bool,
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
    confirmation: Entity<InputState>,
    setup: Option<Setup>,
    join_password_step: bool,
    join_preview: Option<(usize, usize, std::collections::BTreeSet<[u8; 32]>)>,
    last_success: Option<chrono::DateTime<chrono::Local>>,
    saved_password: Option<Zeroizing<String>>,
    editing_connection: bool,
    configuring_storage: bool,
    connected: bool,
    cloud_cancel: Option<Arc<std::sync::atomic::AtomicBool>>,
    github_code: Option<String>,
    github_attempt: u64,
    reauthorizing: bool,
    running: bool,
    status: Option<(String, bool)>,
    conflicts: Vec<Conflict>,
    versions: std::collections::BTreeSet<[u8; 32]>,
    choices: BTreeMap<Vec<String>, Side>,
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
        self.pending_issue = false;
        self.conflicts.clear();
        self.choices.clear();
        self.versions.clear();
        self.join_preview = None;
    }

    fn authorize_github(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use super::github_auth::{self, Poll};
        use std::time::{Duration, Instant};

        if self.running {
            return;
        }
        if self.saved_password.is_none() && self.setup != Some(Setup::Join) {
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
        let proxy = match ProxySettings::load(&self.root) {
            Ok(proxy) => proxy,
            Err(error) => {
                self.status = Some((error.to_string(), true));
                cx.notify();
                return;
            }
        };
        self.github_attempt = self.github_attempt.wrapping_add(1);
        let attempt = self.github_attempt;
        self.running = true;
        self.status = None;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let client = client_id.clone();
            let begin_proxy = proxy.clone();
            let device = executor
                .spawn(async move { github_auth::begin(&client, &begin_proxy) })
                .await;
            let outcome = match device {
                Ok(device) => {
                    let active = view
                        .update_in(cx, |this, _, cx| {
                            if this.github_attempt != attempt {
                                return false;
                            }
                            this.github_code = Some(device.user_code.clone());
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
                        let proxy = proxy.clone();
                        match executor
                            .spawn(async move { github_auth::poll(&client, &device, &proxy) })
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
                        if this.reauthorizing {
                            this.reauthorizing = false;
                            this.resume_sync(window, cx);
                        }
                    }
                    Err(error) => {
                        this.reauthorizing = false;
                        this.status = Some((error.to_string(), true));
                    }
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
        if self.saved_password.is_none() && self.setup != Some(Setup::Join) {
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
        let proxy_root = self.root.clone();
        let cancel = Arc::new(std::sync::atomic::AtomicBool::new(false));
        self.cloud_cancel = Some(cancel.clone());
        self.running = true;
        self.status = None;
        cx.open_url(flow.url.as_str());
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let signal = cancel.clone();
            let result = executor
                .spawn(async move { flow.finish(&signal, &ProxySettings::load(&proxy_root)?) })
                .await;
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
                        if this.reauthorizing {
                            this.reauthorizing = false;
                            this.resume_sync(window, cx);
                        }
                    }
                    Err(error) => {
                        this.reauthorizing = false;
                        this.status = Some((error.to_string(), true));
                    }
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn resume_sync(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let create = self.provider == Provider::Gist
            && self.setup != Some(Setup::Join)
            && self.destination.read(cx).value().trim().is_empty();
        self.submit(create, window, cx);
    }
    fn submit(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        self.pending_issue = false;
        self.start_sync(create, window, cx);
        if !self.running && matches!(self.status, Some((_, true))) {
            self.present_issue(window, cx);
        }
    }

    fn start_sync(&mut self, create: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.running {
            return;
        }
        if !self.editing_connection {
            match super::config::load(&self.root) {
                Ok(saved)
                    if saved.as_ref().map(|s| &s.location) != self.active_location.as_ref() =>
                {
                    self.cancel_setup(window, cx);
                    self.status = Some((
                        t!("The sync source changed. Check it before syncing.").into_owned(),
                        true,
                    ));
                    cx.notify();
                    return;
                }
                Err(err) => {
                    self.status = Some((err.to_string(), true));
                    cx.notify();
                    return;
                }
                _ => {}
            }
        }
        let destination = self.destination.read(cx).value().trim().to_owned();
        let mut token = Zeroizing::new(self.token.read(cx).value().trim().to_owned());
        let Some(password) = self.saved_password.clone() else {
            self.status = Some((t!("Set the sync password first.").into_owned(), true));
            cx.notify();
            return;
        };
        let joining = self.setup == Some(Setup::Join);
        let creating = self.setup == Some(Setup::Create);
        let confirmed = self.join_preview.take().map(|(_, _, versions)| versions);
        let join_versions = joining.then(|| confirmed.unwrap_or_default());
        let provider = self.provider;
        let account = self.account.read(cx).value().trim().to_owned();
        let region = self.region.read(cx).value().trim().to_owned();
        if ((provider.requires_credentials()) && token.is_empty())
            || (!create
                && provider != Provider::Gist
                && provider.address_label().is_some()
                && destination.is_empty())
            || (provider.account_label().is_some() && account.is_empty())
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
        if provider == Provider::Jianguoyun && !is_jianguoyun(&destination) {
            self.status = Some((
                t!("Use a folder URL under the Nutstore WebDAV server.").into_owned(),
                true,
            ));
            cx.notify();
            return;
        }
        // Never send a restored credential to a newly entered server or account.
        use sha2::Digest as _;
        if let Some((saved, fingerprint)) = &self.restored_location
            && matches!(saved, Location::WebDav { .. } | Location::S3 { .. })
        {
            let (_, old_address, old_account, _) = location_fields(Some(saved.clone()));
            if (account != old_account
                || super::cloud::root(&destination).ok().map(|u| u.origin())
                    != super::cloud::root(&old_address).ok().map(|u| u.origin()))
                && sha2::Sha256::digest(token.as_bytes())[..] == fingerprint[..]
            {
                self.restored_location = None;
                self.token
                    .update(cx, |input, cx| input.set_value("", window, cx));
                self.status = Some((
                    t!("Server or account changed. Enter the new credentials.").into_owned(),
                    true,
                ));
                cx.notify();
                return;
            }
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
        let guard = super::SyncGuard::begin();
        cx.spawn_in(window, async move |view, cx| {
            let (destination, mut token, result) = executor
                .spawn(async move {
                    let _guard = guard;
                    let proxy = if provider == Provider::Gist {
                        match ProxySettings::load(&root) {
                            Ok(proxy) => proxy,
                            Err(error) => return (destination, token, Err(error)),
                        }
                    } else {
                        ProxySettings::default()
                    };
                    let created = if joining && provider == Provider::Gist && destination.is_empty()
                    {
                        super::backend::Gist::find(&token, &proxy).and_then(|id| {
                            id.context(
                                t!("No existing sync data was found at this location.")
                                    .into_owned(),
                            )
                        })
                    } else if create && creating {
                        super::backend::Gist::create(&token, &proxy)
                    } else if create {
                        super::backend::Gist::find_or_create(&token, &proxy)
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
                            Provider::WebDav | Provider::Jianguoyun => Location::WebDav {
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
                        };
                        super::run_for_setup(
                            &store,
                            &root,
                            &location,
                            &password,
                            &mut token,
                            Some(&*secrets),
                            resolution,
                            join_versions.as_ref(),
                        )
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
                if this.issue_open
                    && matches!(
                        &result,
                        Ok(Report {
                            outcome: Outcome::Updated { .. } | Outcome::JoinPreview { .. },
                            ..
                        })
                    )
                {
                    this.issue_open = false;
                    window.close_dialog(cx);
                }
                if matches!(
                    result,
                    Ok(Report {
                        outcome: Outcome::Updated { .. },
                        ..
                    })
                ) {
                    if this.editing_connection {
                        window.close_dialog(cx);
                    }
                    this.cancel_setup(window, cx);
                }
                this.handle_result(result);
                if matches!(this.status, Some((_, true))) {
                    this.present_issue(window, cx);
                }
                if this.compact && matches!(this.status, Some((_, false))) {
                    this.success_timer = Some(cx.spawn(async move |form, cx| {
                        cx.background_executor()
                            .timer(std::time::Duration::from_secs(2))
                            .await;
                        let _ = form.update(cx, |form, cx| {
                            if matches!(form.status, Some((_, false))) {
                                form.status = None;
                                cx.notify();
                            }
                        });
                    }));
                }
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
                outcome: Outcome::Updated { .. },
                ..
            }) => {
                self.clear_conflicts();
                self.status = Some((t!("Connections synchronized.").into_owned(), false));
            }
            Ok(Report {
                outcome: Outcome::JoinPreview { hosts, groups },
                versions,
            }) => {
                self.join_preview = Some((hosts, groups, versions));
                self.status = None;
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
            Err(error) => {
                self.clear_conflicts();
                self.status = Some((issues::error_detail(&error), true));
            }
        }
    }

    fn cancel_setup(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = (|| {
            let saved = super::config::load(&self.root)?;
            let location = saved.map(|saved| saved.location);
            let token = location
                .as_ref()
                .map(|location| super::config::token(&*self.secrets, location))
                .transpose()?
                .flatten()
                .unwrap_or_default();
            let password = super::config::password(&*self.secrets, location.as_ref())?;
            Ok::<_, anyhow::Error>((location, token, password))
        })();
        let (location, mut token, password) = match result {
            Ok(values) => values,
            Err(error) => {
                self.status = Some((error.to_string(), true));
                cx.notify();
                return;
            }
        };
        let (provider, address, account, region) = location_fields(location.clone());
        self.provider = provider;
        for (field, value) in [
            (&self.destination, address),
            (&self.account, account),
            (&self.region, region),
            (&self.token, std::mem::take(&mut *token)),
            (&self.password, String::new()),
            (&self.confirmation, String::new()),
        ] {
            field.update(cx, |field, cx| field.set_value(value, window, cx));
        }
        self.connected = location.is_some();
        self.active_location = location;
        self.profiles = super::config::profiles(&self.root).unwrap_or_default();
        self.last_success = super::config::last_success(&self.root);
        self.forgetting = None;
        self.restored_location = None;
        self.configuring_storage = false;
        self.saved_password = password;
        self.pending_issue = false;
        self.editing_connection = false;
        self.setup = None;
        self.join_password_step = false;
        self.status = None;
        self.clear_conflicts();
        cx.notify();
    }
}

struct SyncSetupDialog(Entity<SyncForm>);

impl Render for SyncSetupDialog {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let max_height = (window.viewport_size().height - px(130.)).max(px(140.));
        div()
            .id("sync-setup-dialog")
            .test_support()
            .max_h(max_height)
            .overflow_y_scroll()
            .child(
                self.0
                    .update(cx, |form, cx| form.render_content(true, window, cx)),
            )
    }
}

impl SyncForm {
    pub(crate) fn quick(
        store: Store,
        secrets: Arc<dyn SecretStore>,
        preferences: OpenPreferences,
        window: &mut Window,
        cx: &mut App,
    ) -> Option<Entity<Self>> {
        let form = build_form(
            super::config::root()?,
            store,
            secrets,
            Rc::new(|cx| cx.set_global(super::ConnectionsChanged)),
            window,
            cx,
        );
        form.update(cx, |form, _| {
            form.compact = true;
            form.quick_visible = true;
            form.preferences = Some(preferences);
        });
        Some(form)
    }

    pub(crate) fn busy(&self) -> bool {
        self.running
    }

    pub(crate) fn settings_action(
        &self,
        cx: &App,
    ) -> Option<(std::borrow::Cow<'static, str>, IconName)> {
        if !self.connected {
            Some((t!("Configure sync"), IconName::Cloud))
        } else if self.saved_password.is_none()
            || (self.provider.requires_credentials()
                && self.token.read(cx).value().trim().is_empty())
        {
            Some((t!("Sync settings"), IconName::Settings))
        } else {
            None
        }
    }

    fn compact_view(&self, cx: &mut Context<Self>) -> AnyElement {
        let theme = cx.theme();
        let icon = if !self.connected {
            IconName::Cloud
        } else {
            match self.provider {
                Provider::Gist => IconName::Github,
                Provider::WebDav => IconName::Server,
                Provider::GoogleDrive => IconName::HardDrive,
                Provider::Jianguoyun => IconName::Cloud,
                Provider::S3 => IconName::Package,
            }
        };
        let (name, detail) = if self.connected {
            (
                self.provider.label(),
                self.last_success.map_or_else(
                    || t!("No recent sync result").into_owned(),
                    |date| {
                        t!(
                            "Last successful sync: {date}",
                            date = date.format("%Y-%m-%d %H:%M").to_string()
                        )
                        .into_owned()
                    },
                ),
            )
        } else {
            (t!("Sync is not configured"), t!("Sync connections and groups between devices. Your data is encrypted before upload.").into_owned())
        };
        let mut body = v_flex().gap(px(10.)).text_sm().child(
            h_flex()
                .id("quick-sync-service")
                .test_support()
                .items_center()
                .gap_2()
                .p_3()
                .min_h(px(64.))
                .rounded(px(10.))
                .bg(theme.foreground.opacity(0.055))
                .child(
                    h_flex()
                        .flex_none()
                        .size(px(34.))
                        .rounded_full()
                        .bg(theme.background)
                        .items_center()
                        .justify_center()
                        .child(Icon::new(icon).size(px(18.))),
                )
                .child(
                    v_flex()
                        .flex_1()
                        .min_w_0()
                        .gap_1()
                        .child(div().font_weight(FontWeight::MEDIUM).child(name))
                        .child(
                            div()
                                .text_xs()
                                .text_color(theme.muted_foreground)
                                .child(detail),
                        ),
                ),
        );
        if self.pending_issue {
            body = body.child(
                quick_action("quick-sync-review", cx)
                    .icon(IconName::TriangleAlert)
                    .label(if self.conflicts.is_empty() {
                        t!("Sync failed")
                    } else {
                        t!("View sync conflicts")
                    })
                    .on_click(cx.listener(|this, _, window, cx| this.open_issue(window, cx))),
            );
        } else if self.settings_action(cx).is_some() {
            if self.connected {
                body = body.child(
                    div()
                        .text_xs()
                        .text_color(theme.danger)
                        .child(t!("Check credentials in Sync settings.")),
                );
            }
        } else {
            let (label, icon) = match (&self.status, self.running) {
                (_, true) => (t!("Sync in progress"), IconName::RefreshCw),
                (Some((_, true)), _) => (t!("Retry sync"), IconName::RefreshCw),
                (Some((_, false)), _) => (t!("Sync complete"), IconName::Check),
                _ => (t!("Sync now"), IconName::RefreshCw),
            };
            let action = quick_action("sync-now", cx)
                .icon(icon)
                .label(label)
                .when(icon == IconName::Check, |button| {
                    button.text_color(theme.success)
                })
                .loading(self.running)
                .disabled(self.running)
                .on_click(cx.listener(|this, _, window, cx| {
                    this.success_timer = None;
                    this.submit(false, window, cx);
                }));
            if self.has_favorites && !self.running && self.status.is_none() {
                body = body.child(favorite_notice(cx));
            }
            body = body.child(action);
        }
        body.into_any_element()
    }
}

fn favorite_notice(cx: &App) -> Div {
    div()
        .text_xs()
        .text_color(cx.theme().muted_foreground)
        .child(t!(
            "Sync includes favorite commands. Update all devices to WqShell 0.1.4 or later first."
        ))
}

pub(crate) fn quick_action(id: &'static str, cx: &App) -> Button {
    let theme = cx.theme();
    Button::new(id)
        .custom(
            ButtonCustomVariant::new(cx)
                .color(theme.foreground.opacity(0.065))
                .foreground(theme.foreground)
                .hover(theme.primary.opacity(0.12))
                .hover_foreground(theme.primary)
                .active(theme.primary.opacity(0.18)),
        )
        .w_full()
        .h(px(38.))
        .rounded(px(10.))
}

impl Render for SyncForm {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if self.network_page {
            return self.render_proxy(window, cx);
        }
        if self.compact {
            return self.compact_view(cx);
        }
        self.render_content(false, window, cx)
    }
}

impl SyncForm {
    fn open_setup(&mut self, setup: Option<Setup>, window: &mut Window, cx: &mut Context<Self>) {
        self.clear_conflicts();
        self.forgetting = None;
        self.setup = setup;
        self.editing_connection = true;
        self.configuring_storage = false;
        self.status = None;
        self.show_setup_dialog(window, cx);
    }

    fn show_setup_dialog(&self, window: &mut Window, cx: &mut Context<Self>) {
        let title = if self.configuring_storage {
            let provider = if self.provider.is_webdav() {
                Provider::WebDav
            } else {
                self.provider
            };
            t!("Configure {provider}", provider = provider.label())
        } else {
            match self.setup {
                Some(Setup::Create) => t!("Create sync"),
                Some(Setup::Join) => t!("Join existing sync"),
                None => t!("Manage connection"),
            }
        };
        let form = cx.entity();
        let content = cx.new(|cx: &mut Context<SyncSetupDialog>| {
            cx.observe(&form, |_, _, cx| cx.notify()).detach();
            SyncSetupDialog(form.clone())
        });
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::panel(dialog);
            dialog
                .title(title.clone())
                .width(px(540.))
                .close_button(false)
                .keyboard(false)
                .overlay_closable(false)
                .child(content.clone())
        });
        cx.notify();
    }

    fn configure_storage(
        &mut self,
        provider: Provider,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let opening = !self.configuring_storage;
        if !opening && provider == self.provider {
            return;
        }
        let result = (|| {
            let saved = self
                .profiles
                .iter()
                .find(|location| {
                    let kind = location_fields(Some((*location).clone())).0;
                    kind == provider
                        || (opening && provider == Provider::WebDav && kind.is_webdav())
                })
                .cloned();
            let token = saved
                .as_ref()
                .map(|loc| super::config::token(&*self.secrets, loc))
                .transpose()?
                .flatten()
                .unwrap_or_default();
            Ok::<_, anyhow::Error>((saved, token))
        })();
        let (saved, mut token) = match result {
            Ok(values) => values,
            Err(error) => {
                self.status = Some((error.to_string(), true));
                cx.notify();
                return;
            }
        };
        use sha2::Digest as _;
        self.restored_location = saved
            .clone()
            .map(|loc| (loc, sha2::Sha256::digest(token.trim().as_bytes()).into()));
        let (provider, address, account, region) = match saved {
            Some(loc) => location_fields(Some(loc)),
            None => {
                let preset = if opening && provider == Provider::WebDav {
                    Provider::Jianguoyun
                } else {
                    provider
                };
                (preset, String::new(), String::new(), String::new())
            }
        };
        self.provider = provider;
        let address = if provider == Provider::Jianguoyun && address.is_empty() {
            JIANGUOYUN_DAV.to_owned()
        } else {
            address
        };
        for (field, value) in [
            (&self.destination, address),
            (&self.account, account),
            (&self.region, region),
            (&self.token, std::mem::take(&mut *token)),
        ] {
            field.update(cx, |input, cx| input.set_value(value, window, cx));
        }
        self.configuring_storage = true;
        self.status = None;
        self.clear_conflicts();
        if opening {
            window.close_dialog(cx);
            self.show_setup_dialog(window, cx);
        } else {
            cx.notify();
        }
    }

    fn test_proxy(&mut self, terminal: bool, window: &mut Window, cx: &mut Context<Self>) {
        let settings = self.proxy_settings(cx);
        let root = self.root.clone();
        let secrets = self.secrets.clone();
        self.testing_proxy = true;
        self.proxy_status = None;
        let executor = cx.background_executor().clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = executor
                .spawn(async move {
                    if terminal {
                        return settings.check_terminal_endpoint().map(|_| ());
                    }
                    let location = super::config::load(&root)?.map(|saved| saved.location);
                    let token = if let Some(location @ Location::Gist(_)) = &location {
                        super::config::token(&*secrets, location)?.unwrap_or_default()
                    } else {
                        Zeroizing::default()
                    };
                    settings.test(location.as_ref(), &token)
                })
                .await;
            let _ = view.update(cx, |this, cx| {
                this.testing_proxy = false;
                this.proxy_status = Some(match result {
                    Ok(()) if terminal => {
                        (t!("Local proxy port is reachable.").into_owned(), false)
                    }
                    Ok(()) => (t!("Sync endpoint is reachable.").into_owned(), false),
                    Err(error) => (
                        t!("Connection test failed: {error}", error = error.to_string())
                            .into_owned(),
                        true,
                    ),
                });
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn sync_button(&self, label: std::borrow::Cow<'static, str>, cx: &mut Context<Self>) -> Button {
        Button::new("sync-now")
            .small()
            .primary()
            .label(label)
            .disabled(
                self.running
                    || self.saved_password.is_none()
                    || ((self.provider.requires_credentials())
                        && self.token.read(cx).value().trim().is_empty())
                    || self
                        .conflicts
                        .iter()
                        .any(|conflict| !self.choices.contains_key(&conflict.path)),
            )
            .on_click(cx.listener(|this, _, window, cx| {
                let create = this.provider == Provider::Gist
                    && this.setup != Some(Setup::Join)
                    && this.destination.read(cx).value().trim().is_empty();
                this.submit(create, window, cx);
            }))
    }

    fn saved_sources(&self, cx: &mut Context<Self>) -> AnyElement {
        use gpui_kit::component::{h_flex, v_flex};
        let mut list = v_flex().gap_1();
        for (index, location) in self.profiles.iter().enumerate() {
            let (provider, address, account, _) = location_fields(Some(location.clone()));
            let title = if provider == Provider::WebDav && !account.is_empty() {
                format!("WebDAV · {account}")
            } else if provider == Provider::Jianguoyun {
                format!("{} · {account}", t!("Nutstore"))
            } else {
                provider.label().into_owned()
            };
            let active = self.active_location.as_ref() == Some(location);
            let confirming = self.forgetting.as_ref() == Some(location);
            let blocked = self.running || self.editing_connection;
            let select = location.clone();
            let forget = location.clone();
            list = list.child(
                h_flex()
                    .items_center()
                    .gap_2()
                    .py_1()
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(div().text_sm().child(title))
                            .when(!address.is_empty(), |col| {
                                col.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .truncate()
                                        .child(address),
                                )
                            }),
                    )
                    .when(!confirming, |row| {
                        row.when(active, |r| {
                            r.child(
                                div()
                                    .text_sm()
                                    .text_color(cx.theme().primary)
                                    .child(t!("In use")),
                            )
                        })
                        .when(!active, |r| {
                            r.child(
                                Button::new(("use-sync-profile", index))
                                    .small()
                                    .outline()
                                    .label(t!("Use"))
                                    .disabled(blocked)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        match super::config::activate(&this.root, Some(&select)) {
                                            Ok(()) => this.cancel_setup(window, cx),
                                            Err(err) => this.status = Some((err.to_string(), true)),
                                        }
                                        cx.notify();
                                    })),
                            )
                        })
                        .child(
                            Button::new(("forget-sync-profile", index))
                                .small()
                                .ghost()
                                .label(t!("Forget"))
                                .disabled(blocked)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    this.forgetting = Some(forget.clone());
                                    cx.notify();
                                })),
                        )
                    })
                    .when(confirming, |row| {
                        let target = location.clone();
                        row.child(
                            Button::new(("cancel-forget-profile", index))
                                .small()
                                .outline()
                                .label(t!("Cancel"))
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.forgetting = None;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new(("confirm-forget-profile", index))
                                .small()
                                .danger()
                                .label(t!("Forget configuration"))
                                .disabled(blocked)
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    match super::config::forget(&this.root, &*this.secrets, &target)
                                    {
                                        Ok(()) => this.cancel_setup(window, cx),
                                        Err(err) => this.status = Some((err.to_string(), true)),
                                    }
                                    cx.notify();
                                })),
                        )
                    }),
            );
            if confirming {
                list = list.child(div().text_xs().text_color(cx.theme().danger)
                    .child(t!("Remove this configuration and credentials from this device? Cloud data will be kept.")));
            }
        }
        list.into_any_element()
    }

    fn render_content(
        &mut self,
        in_dialog: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let joining = self.setup == Some(Setup::Join);
        let dashboard = self.connected && !in_dialog;
        let password_step = self.saved_password.is_none()
            && (self.setup == Some(Setup::Create) || self.join_password_step || self.connected)
            && in_dialog;
        let storage_step = in_dialog
            && self.editing_connection
            && !self.join_password_step
            && (joining || self.saved_password.is_some());
        let choose_storage = storage_step && !self.configuring_storage;
        let configure_storage = storage_step && self.configuring_storage;
        let ready = self.saved_password.is_some()
            && in_dialog
            && self.configuring_storage
            && (!joining || self.join_password_step);
        let display_provider = if dashboard && self.editing_connection {
            self.active_location
                .clone()
                .map(|loc| location_fields(Some(loc)).0)
                .unwrap_or(self.provider)
        } else {
            self.provider
        };

        div().id(if in_dialog { "sync-wizard" } else { "sync-form" }).test_support().child(
            gpui_kit::component::v_flex()
                .gap_3()
                .when(!self.connected && !in_dialog, |body| {
                    body.child(div().text_sm().text_color(cx.theme().muted_foreground)
                        .child(t!("Sync connections and groups between devices. Your data is encrypted before upload.")))
                        .child(gpui_kit::component::h_flex().gap_2()
                            .child(Button::new("create-sync").small().primary().label(t!("Create sync")).disabled(self.editing_connection)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_setup(Some(Setup::Create), window, cx);
                                })))
                            .child(Button::new("join-sync").small().outline().label(t!("Join existing sync")).disabled(self.editing_connection)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.open_setup(Some(Setup::Join), window, cx);
                                }))))
                })
                .when(dashboard, |body| {
                    body.child(gpui_kit::component::v_flex()
                        .border_1().border_color(cx.theme().border).rounded_md()
                        .child(gpui_kit::component::h_flex().px_3().py_3().gap_3().items_center().flex_wrap()
                            .child(gpui_kit::component::v_flex().flex_1().min_w_0().gap_1()
                                .child(div().font_weight(FontWeight::SEMIBOLD).child(if display_provider == Provider::Jianguoyun { t!("WebDAV · Nutstore") } else { display_provider.label() }))
                                .child(div().text_sm().text_color(cx.theme().muted_foreground).child(
                                    self.last_success.map_or_else(
                                        || t!("No recent sync result").into_owned(),
                                        |date| t!("Last successful sync: {date}", date = date.format("%Y-%m-%d %H:%M").to_string()).into_owned(),
                                    ))))
                            .child(gpui_kit::component::h_flex().gap_2().flex_wrap()
                                .child(Button::new("edit-sync-connection").small().outline().label(t!("Manage connection"))
                                    .disabled(self.running || self.editing_connection).on_click(cx.listener(|this, _, window, cx| {
                                        this.open_setup(None, window, cx);
                                    })))
                            )))
                })
                .when(!in_dialog && !self.profiles.is_empty(), |body| {
                    body.child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(t!("Saved storage")))
                        .child(self.saved_sources(cx))
                })
                .when(choose_storage && self.profiles.is_empty() && self.saved_password.is_some() && !self.connected && self.setup.is_some(), |body| {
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
                .when(password_step, |body| {
                    body.child(div().text_sm().child(t!("Sync password")))
                        .child(div().text_xs().text_color(cx.theme().muted_foreground).child(if joining {
                            t!("Enter the sync password from your other device.")
                        } else {
                            t!("Use at least 12 characters. You will need this password on other devices.")
                        }))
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
                                .when(!joining && self.password.read(cx).value().is_empty(), |row| {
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
                        .when(self.setup == Some(Setup::Create), |body| {
                            body.child(div().text_sm().child(t!("Confirm sync password")))
                                .child(crate::dialog_input::form_input(&self.confirmation, window, cx, |input| {
                                    input.content_type(InputContentType::Password)
                                }))
                        })
                        .child(
                            Button::new("save-sync-password")
                                .small().primary().label(t!("Continue"))
                                .disabled(self.password.read(cx).value().chars().count() < 12
                                    || (self.setup == Some(Setup::Create)
                                        && self.password.read(cx).value() != self.confirmation.read(cx).value()))
                                .on_click(cx.listener(|this, _, window, cx| {
                                    let password = Zeroizing::new(this.password.read(cx).value().to_string());
                                    this.saved_password = Some(password);
                                    for field in [&this.password, &this.confirmation] {
                                        field.update(cx, |input, cx| input.set_value("", window, cx));
                                    }
                                    this.status = None;
                                    cx.notify();
                                })),
                        )
                })
                .when(choose_storage, |body| {
                    body.child(gpui_kit::component::v_flex()
                        .border_1().border_color(cx.theme().border).rounded_md()
                        .children([
                            (Provider::Gist, t!("Authorize with GitHub")),
                            (Provider::GoogleDrive, t!("Authorize with Google Drive")),
                            (Provider::WebDav, t!("Nutstore and other WebDAV servers")),
                            (Provider::S3, t!("Bucket URL and access key")),
                        ].into_iter().enumerate().map(|(index, (provider, detail))| {
                            gpui_kit::component::h_flex()
                                .px_3().py_2().gap_3().items_center()
                                .when(index > 0, |row| row.border_t_1().border_color(cx.theme().border))
                                .child(gpui_kit::component::v_flex().flex_1().min_w_0().gap_0p5()
                                    .child(div().text_sm().font_weight(FontWeight::SEMIBOLD).child(provider.label()))
                                    .child(div().text_xs().text_color(cx.theme().muted_foreground).child(detail)))
                                .child(Button::new(("sync-backend", index))
                                    .small().outline().label(t!("Configure"))
                                    .disabled(self.running)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.configure_storage(provider, window, cx);
                                    })))
                        })))
                })
                .when(configure_storage, |body| {
                        body.child(Button::new("sync-storage-back")
                            .small().ghost().label(t!("Back"))
                            .disabled(self.running)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.configuring_storage = false;
                                this.status = None;
                                this.clear_conflicts();
                                window.close_dialog(cx);
                                this.show_setup_dialog(window, cx);
                            })))
                            .when(self.provider.is_webdav(), |body| {
                                body.child(gpui_kit::component::h_flex().gap_2().flex_wrap().children([
                                    ("webdav-nutstore-preset", Provider::Jianguoyun, t!("Nutstore (recommended)")),
                                    ("webdav-custom-preset", Provider::WebDav, t!("Other WebDAV server")),
                                ].into_iter().map(|(id, provider, label)| {
                                    Button::new(id).small().label(label).disabled(self.running)
                                        .map(|button| if self.provider == provider {
                                            button.secondary()
                                        } else {
                                            button.outline()
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.configure_storage(provider, window, cx);
                                        }))
                                })))
                            })
                            .when_some(
                                self.provider.address_label(),
                                |body, label| {
                                    body.child(div().text_sm().child(label)).child(
                                        crate::dialog_input::form_input(
                                            &self.destination, window, cx, |input| input.disabled(self.running),
                                        ),
                                    )
                                },
                            )
                            .when(self.provider == Provider::Jianguoyun, |body| {
                                body.child(Button::new("nutstore-app-password-help").small().ghost()
                                    .label(t!("How to generate an app password"))
                                    .on_click(|_, _, cx| cx.open_url("https://help.jianguoyun.com/?p=2064")))
                            })
                            .when_some(self.provider.account_label(), |body, label| {
                                    body.child(div().text_sm().child(label))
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
                                self.provider.token_label(),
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
                                    gpui_kit::component::h_flex().child(
                                        Button::new("authorize-github-gist")
                                            .small()
                                            .primary()
                                            .label(t!("Authorize with GitHub"))
                                            .disabled(self.running)
                                            .on_click(cx.listener(|this, _, window, cx| {
                                                this.authorize_github(window, cx)
                                            })),
                                    ),
                                )
                                .when_some(
                                    self.github_code.clone(),
                                    |body, code| {
                                        body.child(div().text_sm().child(t!(
                                            "Enter this code in GitHub to authorize wqshell."
                                        )))
                                        .child(
                                            gpui_kit::component::h_flex()
                                                .gap_2()
                                                .flex_wrap()
                                                .child(div().font_weight(FontWeight::SEMIBOLD).child(code.clone()))
                                                .child(
                                                    Button::new("copy-and-open-github")
                                                        .small()
                                                        .primary()
                                                        .label(t!("Copy and open GitHub"))
                                                        .on_click(move |_, _, cx| {
                                                            cx.write_to_clipboard(
                                                                ClipboardItem::new_string(
                                                                    code.clone(),
                                                                ),
                                                            );
                                                            cx.open_url("https://github.com/login/device");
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
                .when(configure_storage && !self.token.read(cx).value().is_empty()
                    && (self.provider == Provider::Gist || self.provider.browser_auth().is_some()), |body| {
                    body.child(div().text_sm().text_color(cx.theme().muted_foreground)
                        .child(t!("Storage authorized")))
                })
                .when(choose_storage && self.connected, |body| {
                    body.child(gpui_kit::component::h_flex().justify_start().pt_2().border_t_1().border_color(cx.theme().border)
                        .child(Button::new("disconnect-sync").small().ghost()
                        .label(t!("Disconnect this device"))
                        .disabled(self.running)
                        .on_click(cx.listener(|this, _, window, cx| {
                            match super::config::activate(&this.root, None) {
                                Ok(()) => {
                                    this.connected = false;
                                    this.cancel_setup(window, cx);
                                    window.close_dialog(cx);
                                }
                                Err(error) => {
                                    this.status = Some((error.to_string(), true));
                                    cx.notify();
                                }
                            }
                        }))))
                })
                .when(configure_storage && joining, |body| {
                    body.child(Button::new("sync-join-continue").small().primary().label(t!("Continue"))
                        .disabled(self.running
                            || (self.provider.account_label().is_some() && self.account.read(cx).value().trim().is_empty())
                            || (self.provider != Provider::Gist && self.provider.address_label().is_some() && self.destination.read(cx).value().trim().is_empty())
                            || ((self.provider.requires_credentials())
                                && self.token.read(cx).value().trim().is_empty()))
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.join_password_step = true;
                            this.status = None;
                            cx.notify();
                        })))
                })
                .when(in_dialog && joining && self.join_password_step, |body| {
                    body.child(Button::new("sync-join-back").small().ghost().label(t!("Back"))
                        .disabled(self.running).on_click(cx.listener(|this, _, _, cx| {
                            this.join_password_step = false;
                            this.status = None;
                            this.clear_conflicts();
                            cx.notify();
                        })))
                })
                .when_some(self.join_preview.as_ref().filter(|_| in_dialog), |body, (hosts, groups, _)| {
                    body.child(div().text_sm().child(t!(
                        "After merging: {hosts} connections and {groups} groups.",
                        hosts = hosts, groups = groups,
                    )))
                })
                .when(self.running && in_dialog, |body| {
                    body.child(div().text_sm().child(t!("Synchronizing…")))
                })
                .when(in_dialog && ready && self.has_favorites && !self.running, |body| body.child(favorite_notice(cx)))
                .when_some(self.status.clone().filter(|_| !self.pending_issue && (in_dialog || !self.editing_connection)), |body, (message, error)| {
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
                .when(in_dialog, |body| {
                    body.child(gpui_kit::component::h_flex().gap_2().justify_end()
                        .border_t_1().border_color(cx.theme().border).pt_3()
                        .child(Button::new("cancel-sync-setup").small().outline().label(t!("Cancel"))
                            .disabled(self.running).on_click(cx.listener(|this, _, window, cx| {
                                this.cancel_setup(window, cx);
                                if !this.editing_connection {
                                    window.close_dialog(cx);
                                }
                            })))
                        .when(self.pending_issue && !self.conflicts.is_empty() && self.join_preview.is_none(), |footer| footer.child(
                            Button::new("sync-reopen-conflict").primary().small().label(t!("View sync conflicts"))
                                .on_click(cx.listener(|this, _, window, cx| this.open_issue(window, cx)))))
                        .when(ready && (self.conflicts.is_empty() || self.join_preview.is_some()), |footer| footer.child(self.sync_button(if self.join_preview.is_some() {
                            t!("Confirm and sync")
                        } else if joining {
                            t!("Preview merge")
                        } else {
                            t!("Connect and sync")
                        }, cx))))
                })

        ).into_any_element()
    }
}

fn conflict_title(conflict: &Conflict) -> String {
    let title = match conflict.path.get(3).map(String::as_str) {
        Some("connection") => t!("Connection parameters"),
        Some("name") => t!("Name"),
        Some("group_id" | "parent_id") => t!("Group"),
        Some("sort_order") => t!("Order"),
        Some("bookmarks") => t!("Directory bookmarks"),
        Some("http_alias") => t!("HTTP host alias"),
        Some("notes") => t!("Notes"),
        Some("icon_override") => t!("Host icon"),
        _ => match conflict.path.get(1).map(String::as_str) {
            Some("groups") => t!("Group"),
            Some("favorites") => t!("Favorite commands"),
            Some("shared_keys") => t!("Shared key"),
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
            if let Some(command) = value.get("command").and_then(Value::as_str) {
                format!(
                    "{} · {}\n{}",
                    value
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or_default(),
                    value
                        .get("host_id")
                        .and_then(Value::as_str)
                        .unwrap_or(&t!("All hosts")),
                    command
                )
            } else if let Some(address) = value.get("address").and_then(Value::as_str) {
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

#[cfg(test)]
mod tests {
    use super::{SyncForm, build_form};
    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement, Render, TestAppContext,
        Window, div, px, size,
    };
    use std::{rc::Rc, sync::Arc};
    use wqshell_hosts::{MemorySecretStore, Store};

    struct TestSettings(Entity<SyncForm>);

    impl Render for TestSettings {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().child(self.0.clone())
        }
    }

    #[gpui_kit::test]
    fn network_proxy_modes_save_independently(cx: &mut TestAppContext) {
        use super::super::proxy::{Mode, Settings, Source};
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let initial = Settings {
            mode: Mode::Manual,
            address: "http://127.0.0.1:7890".into(),
            terminal: "socks5://127.0.0.1:1080".into(),
            source: Source::Manual,
        };
        initial.save(data.path()).unwrap();
        let handle = cx.open_window(size(px(760.), px(660.)), |window, cx| {
            let form = build_form(
                data.path().to_owned(),
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                Rc::new(|_| panic!("must not sync")),
                window,
                cx,
            );
            form.update(cx, |this, _| this.network_page = true);
            let settings = cx.new(|_| TestSettings(form));
            Root::new(settings, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            for id in [
                "sync-proxy-direct",
                "terminal-system",
                "sync-proxy-manual",
                "terminal-manual",
            ] {
                window.render_frame(cx);
                window.click(id, cx);
                let saved = Settings::load(data.path()).unwrap();
                assert_eq!(saved.address, initial.address);
                assert_eq!(saved.terminal, initial.terminal);
                assert!(
                    (saved.mode == Mode::Direct)
                        == matches!(id, "sync-proxy-direct" | "terminal-system")
                );
                assert!(
                    (saved.source == Source::System)
                        == matches!(id, "terminal-system" | "sync-proxy-manual")
                );
            }
        })
        .unwrap();
    }

    #[test]
    fn nutstore_only_accepts_its_https_webdav_origin() {
        assert!(super::is_jianguoyun(super::JIANGUOYUN_DAV));
        assert!(super::is_jianguoyun("https://dav.jianguoyun.com/dav/同步"));
        assert!(!super::is_jianguoyun(
            "https://dav.jianguoyun.com.example.org/dav/"
        ));
        assert!(!super::is_jianguoyun(
            "https://dav.jianguoyun.com:8443/dav/"
        ));
        assert!(!super::is_jianguoyun(
            "https://dav.jianguoyun.com/dav/../elsewhere"
        ));
    }

    #[gpui_kit::test]
    fn using_a_saved_source_restores_its_fields_without_sync(cx: &mut TestAppContext) {
        use super::super::{Location, config};
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let vault = Arc::new(MemorySecretStore::default());
        let dav = Location::WebDav {
            address: super::JIANGUOYUN_DAV.to_owned(),
            username: "alice".into(),
        };
        let gist = Location::Gist("test-id".into());
        for (location, secret) in [(dav.clone(), "dav-pass"), (gist.clone(), "gist-token")] {
            config::save(
                data.path(),
                &*vault,
                &config::Saved { location },
                "test sync password",
                secret,
            )
            .unwrap();
        }
        let handle = cx.open_window(size(px(760.), px(660.)), |window, cx| {
            let form = build_form(
                data.path().to_owned(),
                Store::open_in_memory().unwrap(),
                vault.clone(),
                Rc::new(|_| panic!("switching must not sync")),
                window,
                cx,
            );
            let settings = cx.new(|_| TestSettings(form));
            Root::new(settings, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            assert!(window.try_find("sync-now").is_none());
            for expected in [&dav, &gist] {
                window.render_frame(cx);
                window.click(("use-sync-profile", 1usize), cx);
                window.render_frame(cx);
                assert_eq!(
                    &config::load(data.path()).unwrap().unwrap().location,
                    expected
                );
                assert!(window.try_find("sync-setup-dialog").is_none());
            }
            window.click(("forget-sync-profile", 1usize), cx);
            window.render_frame(cx);
            window.click(("cancel-forget-profile", 1usize), cx);
            assert_eq!(config::profiles(data.path()).unwrap().len(), 2);
            assert!(!data.path().join("device").exists());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn pending_sync_issues_reopen_without_settings(cx: &mut TestAppContext) {
        use super::{Conflict, Merge, Outcome, Report, Side};
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let mut entity = None;
        let handle = cx.open_window(size(px(760.), px(660.)), |window, cx| {
            let form = build_form(
                data.path().to_owned(),
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                Rc::new(|_| panic!("unexpected sync")),
                window,
                cx,
            );
            entity = Some(form.clone());
            let view = cx.new(|_| TestSettings(form));
            Root::new(view, window, cx)
        });
        let form = entity.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            form.update(cx, |f, cx| {
                f.compact = true;
                f.handle_result(Err(anyhow::anyhow!("connection timed out")));
                f.present_issue(window, cx);
                assert!(f.retain_quick());
                assert!(f.issue().is_some());
            });
            window.render_frame(cx);
            assert!(window.try_find("sync-issue").is_none());
            window.click("quick-sync-review", cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-copy-error").is_some());
            form.update(cx, |f, cx| {
                f.provider = super::Provider::Gist;
                f.reauthorizing = true;
                f.running = true;
                f.github_code = Some("TEST-CODE".into());
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("reauth-open").is_some());
            window.click("sync-issue-cancel", cx);
            window.render_frame(cx);
            form.update(cx, |f, cx| {
                assert!(!f.running && !f.reauthorizing && f.github_code.is_none());
                assert_eq!(f.github_attempt, 1);
                let items = ["host-a", "host-b"].map(|name| Conflict {
                    path: vec!["remote".into(), "hosts".into(), name.into(), "name".into()],
                    object_name: Some(name.into()),
                    base: None,
                    local: Some("new".into()),
                    remote: None,
                });
                f.handle_result(Ok(Report {
                    outcome: Outcome::Conflict(Merge::Conflicts(items.into())),
                    versions: Default::default(),
                }));
                f.present_issue(window, cx);
            });
            window.render_frame(cx);
            window.click("quick-sync-review", cx);
            window.render_frame(cx);
            window.click("sync-all-local", cx);
            window.render_frame(cx);
            window.click(("sync-choice", 1usize), cx);
            window.render_frame(cx);
            let choices = &form.read(cx).choices;
            assert_eq!(choices.len(), 2);
            assert_eq!(
                choices.values().copied().collect::<Vec<_>>(),
                vec![Side::Remote, Side::Local]
            );
            window.click("sync-issue-cancel", cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-issue").is_none());
            assert_eq!(form.read(cx).choices.len(), 2);
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn setup_and_join_open_modal_steps(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let data = tempfile::tempdir().unwrap();
        let handle = cx.open_window(size(px(760.), px(560.)), |window, cx| {
            let form = build_form(
                data.path().to_owned(),
                Store::open_in_memory().unwrap(),
                Arc::new(MemorySecretStore::default()),
                Rc::new(|_| {}),
                window,
                cx,
            );
            let settings = cx.new(|_| TestSettings(form));
            Root::new(settings, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("sync-setup-dialog").is_none());
            window.click("create-sync", cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-setup-dialog").is_some());
            assert!(window.try_find("save-sync-password").is_some());
            assert!(window.try_find(("sync-backend", 0usize)).is_none());

            window.click("cancel-sync-setup", cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-setup-dialog").is_none());
            window.click("join-sync", cx);
            window.render_frame(cx);
            assert!(window.try_find("sync-setup-dialog").is_some());
            assert!(window.try_find("sync-join-continue").is_none());
            assert!(window.try_find("save-sync-password").is_none());

            assert!(window.try_find(("sync-backend", 4usize)).is_none());
            window.click(("sync-backend", 3usize), cx);
            window.render_frame(cx);
            assert!(window.try_find(("sync-backend", 0usize)).is_none());
            assert!(window.try_find("sync-join-continue").is_some());

            window.click("sync-storage-back", cx);
            window.render_frame(cx);
            assert!(window.try_find(("sync-backend", 0usize)).is_some());

            window.click(("sync-backend", 0usize), cx);
            window.render_frame(cx);
            assert!(window.try_find("authorize-github-gist").is_some());
            assert!(window.try_find("gist-advanced").is_none());
            assert!(window.try_find(("sync-backend", 0usize)).is_none());

            window.click("sync-storage-back", cx);
            window.render_frame(cx);
            window.click(("sync-backend", 2usize), cx);
            window.render_frame(cx);
            assert!(window.try_find("nutstore-app-password-help").is_some());
            assert!(window.try_find("authorize-github-gist").is_none());
            window.click("webdav-custom-preset", cx);
            window.render_frame(cx);
            assert!(window.try_find("nutstore-app-password-help").is_none());
            window.click("webdav-nutstore-preset", cx);
            window.render_frame(cx);
            assert!(window.try_find("nutstore-app-password-help").is_some());
        })
        .unwrap();
    }
}
