//! Read-only Docker instance and container inspection for a terminal session.

mod resources;
use crate::visual::ToolbarButton as _;
use std::{collections::HashSet, rc::Rc};

use anyhow::{Context as _, ensure};
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariant, ButtonVariants as _},
    dialog::{DialogButtonProps, DialogFooter},
    h_flex,
    input::{Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenu, PopupMenuItem},
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{TestSupportExt as _, *};
use serde::Deserialize;
use serde_json::Value;

use crate::{
    dialog_input::selectable_detail,
    docker::{
        self, Container, DockerAccess, ENGINE_INFO_FIELDS, Engine, SystemAccess, is_rootless,
        json_template,
    },
    docker_compose::{Project, ProjectFiles},
    docker_session::{self, Target},
    i18n::t,
    sftp::file_scroll_pane,
    terminal::Terminal,
    visual,
    workspace::shell_quote,
};

const RESULT_LIMIT: usize = 512 * 1024;
const ACTION_WIDTH: f32 = 450.;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Lifecycle {
    Start,
    Stop,
    Restart,
    Pause,
    Resume,
    Delete,
}

impl Lifecycle {
    fn available(state: &str) -> &'static [Self] {
        use Lifecycle::*;
        match state {
            "created" | "exited" => &[Start, Delete],
            "running" => &[Stop, Restart, Pause],
            "paused" => &[Resume],
            "dead" => &[Delete],
            _ => &[],
        }
    }

    fn verb(self) -> &'static str {
        match self {
            Self::Start => "start",
            Self::Stop => "stop",
            Self::Restart => "restart",
            Self::Pause => "pause",
            Self::Resume => "unpause",
            Self::Delete => "rm",
        }
    }

    fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Start => t!("Start container"),
            Self::Stop => t!("Stop container"),
            Self::Restart => t!("Restart container"),
            Self::Pause => t!("Pause container"),
            Self::Resume => t!("Resume container"),
            Self::Delete => t!("Delete container"),
        }
    }

    fn confirmation(self) -> Option<std::borrow::Cow<'static, str>> {
        match self {
            Self::Stop | Self::Restart => Some(t!("The container service will be interrupted.")),
            Self::Delete => Some(t!("The container and its writable layer will be removed.")),
            _ => None,
        }
    }

    fn command(self, target: &Target) -> String {
        let docker = target.engine.command();
        let id = shell_quote(&target.container.id);
        let state = shell_quote(&target.container.state);
        let changed = shell_quote(&t!("The container state changed. Refresh and try again."));
        let action = target.command(self.verb(), &["--", &target.container.id]);
        format!(
            "state=$({docker} container inspect --format '{{{{.State.Status}}}}' {id}) || exit; if [ \"$state\" != {state} ]; then printf '%s\\n' {changed} >&2; exit 1; fi; {action}"
        )
    }
}

#[derive(Clone, Deserialize)]
struct Instance {
    id: String,
    server: String,
    driver: String,
    root: String,
    security: Option<Vec<String>>,
    registry: Option<RegistryConfig>,
    #[serde(skip)]
    context: String,
    #[serde(skip)]
    endpoint: String,
    #[serde(skip)]
    client: String,
    #[serde(skip)]
    service_active: String,
    #[serde(skip)]
    service_enabled: String,
    #[serde(skip)]
    linger: String,
}

#[derive(Clone, Debug, Deserialize)]
struct RegistryConfig {
    #[serde(rename = "Mirrors")]
    mirrors: Option<Vec<String>>,
}

impl Instance {
    fn rootless(&self) -> bool {
        self.security.as_deref().is_some_and(is_rootless)
    }

    fn label(&self) -> String {
        let mode = if self.rootless() {
            t!("Rootless Docker")
        } else {
            t!("Docker")
        };
        format!("{mode} · {}", self.server)
    }
}

fn discover_command(elevated: bool) -> String {
    let mut commands = Vec::new();
    for &(key, engine) in docker::discovery_engines(elevated) {
        let docker = engine.command();
        let template = shell_quote(&json_template(ENGINE_INFO_FIELDS));
        let endpoint = engine.endpoint_command();
        let context = engine.context_command();
        // A service query on the SSH host would be unrelated to a remote Docker
        // context. Custom sockets also cannot reliably be matched to a unit.
        commands.push(format!(
            r#"
if info=$({docker} info --format {template} 2>/dev/null); then
    endpoint=$({endpoint} 2>/dev/null || true)
    context=$({context} 2>/dev/null || true)
    client=$({docker} version --format '{{{{.Client.Version}}}}' 2>/dev/null || true)
    active= enabled= linger=
    case "$endpoint" in
        "unix://${{XDG_RUNTIME_DIR:-/run/user/$(id -u)}}/docker.sock"|"unix:///run/user/$(id -u)/docker.sock")
            active=$(systemctl --user is-active docker.service 2>/dev/null || true)
            enabled=$(systemctl --user is-enabled docker.service 2>/dev/null || true)
            linger=$(loginctl show-user "$(id -u)" -p Linger --value 2>/dev/null || true)
            ;;
        unix:///var/run/docker.sock|unix:///run/docker.sock)
            active=$(systemctl is-active docker.service 2>/dev/null || true)
            enabled=$(systemctl is-enabled docker.service 2>/dev/null || true)
            ;;
    esac
    printf '%s\0' '{key}' "$info" "$context" "$endpoint" "$client" "$active" "$enabled" "$linger"
fi
"#
        ));
    }
    if !elevated {
        commands.push(docker::system_access_command());
    }
    commands.join("\n")
}

fn parse_instances(output: &str) -> anyhow::Result<Vec<(Engine, Instance)>> {
    let mut instances = Vec::new();
    let mut seen = HashSet::new();
    let (output, access) = docker::split_system_access(output);
    let mut fields = output.split_terminator('\0');
    while let Some(key) = fields.next() {
        let mut next = || {
            fields
                .next()
                .context("incomplete Docker instance information")
        };
        let mut instance: Instance = serde_json::from_str(next()?)?;
        instance.context = next()?.into();
        instance.endpoint = next()?.into();
        instance.client = next()?.into();
        instance.service_active = next()?.into();
        instance.service_enabled = next()?.into();
        instance.linger = next()?.into();
        let Some(engine) = Engine::from_probe(key, instance.rootless()) else {
            continue;
        };
        if !instance.id.is_empty() && seen.insert(instance.id.clone()) {
            instances.push((engine, instance));
        }
    }
    ensure!(
        !instances.is_empty(),
        "{}",
        access.unwrap_or(SystemAccess::Accessible).error()
    );
    Ok(instances)
}

#[derive(Deserialize)]
struct Summary {
    #[serde(flatten)]
    container: Container,
    #[serde(rename = "Ports", default)]
    ports: String,
    #[serde(skip)]
    project: String,
    #[serde(skip)]
    service: String,
    #[serde(skip)]
    files: ProjectFiles,
}

#[derive(Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ImageRow {
    repository: String,
    tag: String,
    #[serde(rename = "ID")]
    id: String,
    digest: String,
    size: String,
}

impl ImageRow {
    fn identity(&self) -> (String, String, String) {
        (self.id.clone(), self.repository.clone(), self.tag.clone())
    }
    fn matches_filter(&self, filter: &str) -> bool {
        [&self.repository, &self.tag, &self.id, &self.digest]
            .iter()
            .any(|v| v.to_lowercase().contains(filter))
    }
}

fn image_list_command(engine: Engine, instance: &str) -> String {
    let docker = engine.command();
    format!(
        "set -e; test \"$({docker} info --format '{{{{.ID}}}}')\" = {}; {docker} image ls --no-trunc --digests --format '{{{{json .}}}}'",
        shell_quote(instance)
    )
}

fn state_counts(rows: &[Summary]) -> [usize; 3] {
    let mut counts = [0; 3];
    for row in rows {
        match row.container.state.as_str() {
            "running" => counts[0] += 1,
            "exited" | "created" | "dead" => counts[1] += 1,
            "paused" => counts[2] += 1,
            _ => {}
        }
    }
    counts
}

#[derive(Clone)]
struct DockerColumnDrag(usize);
const CONTAINERS_WIDTHS: [f32; 6] = [175., 140., 84., 108., 150., 170.];
const IMAGES_WIDTHS: [f32; 5] = [190., 110., 125., 220., 95.];

const SUMMARY_TEMPLATE: &str = r#"{{json .}}{{printf "	"}}{{json (.Label "com.docker.compose.project")}}{{printf "	"}}{{json (.Label "com.docker.compose.service")}}{{printf "	"}}{{json (.Label "com.docker.compose.project.working_dir")}}{{printf "	"}}{{json (.Label "com.docker.compose.project.config_files")}}"#;

fn parse_summaries(output: &str) -> anyhow::Result<Vec<Summary>> {
    let mut summaries = Vec::new();
    for line in output.lines() {
        let mut columns = line.split('\t');
        let mut summary: Summary =
            serde_json::from_str(columns.next().context("missing container row")?)?;
        summary.project = serde_json::from_str(columns.next().context("missing Compose project")?)?;
        summary.service = serde_json::from_str(columns.next().context("missing Compose service")?)?;
        summary.files = ProjectFiles {
            directory: serde_json::from_str(columns.next().unwrap_or(r#""""#))?,
            config: serde_json::from_str(columns.next().unwrap_or(r#""""#))?,
        };
        summaries.push(summary);
    }
    summaries
        .sort_by(|a, b| (&a.project, &a.container.names).cmp(&(&b.project, &b.container.names)));
    Ok(summaries)
}

const DETAIL_FIELDS: &[(&str, &str)] = &[
    ("id", ".Id"),
    ("name", ".Name"),
    ("image_ref", ".Config.Image"),
    ("image_id", ".Image"),
    ("state", ".State.Status"),
    ("exit_code", ".State.ExitCode"),
    ("oom", ".State.OOMKilled"),
    ("health", "(.State.Health).Status"),
    ("created", ".Created"),
    ("started", ".State.StartedAt"),
    ("finished", ".State.FinishedAt"),
    ("restart_count", ".RestartCount"),
    ("restart", ".HostConfig.RestartPolicy"),
    ("entrypoint", ".Config.Entrypoint"),
    ("command", ".Config.Cmd"),
    ("user", ".Config.User"),
    ("workdir", ".Config.WorkingDir"),
    ("memory", ".HostConfig.Memory"),
    ("cpuset", ".HostConfig.CpusetCpus"),
    ("nano_cpu", ".HostConfig.NanoCpus"),
    ("cpu_quota", ".HostConfig.CpuQuota"),
    ("cpu_period", ".HostConfig.CpuPeriod"),
    ("ports", ".NetworkSettings.Ports"),
    ("networks", ".NetworkSettings.Networks"),
    ("mounts", ".Mounts"),
];

fn details_command(engine: Engine, instance: &str, id: &str) -> String {
    let docker = engine.command();
    let instance = shell_quote(instance);
    let id = shell_quote(id);
    let container_template = json_template(DETAIL_FIELDS)
        // Older engines omit State.Health entirely.
        .replace(
            "{{json (.State.Health).Status}}",
            r#"{{with index .State "Health"}}{{json .Status}}{{else}}null{{end}}"#,
        );
    let container_template = shell_quote(&container_template);
    let image_template = shell_quote(&json_template(&[
        ("digests", ".RepoDigests"),
        ("tags", ".RepoTags"),
        ("os", ".Os"),
        ("arch", ".Architecture"),
        ("size", ".Size"),
    ]));
    format!(
        "set -e; test \"$({docker} info --format '{{{{.ID}}}}')\" = {instance}; \
         {docker} container inspect --format {container_template} {id}; \
         image=$({docker} container inspect --format '{{{{.Image}}}}' {id}); \
         {docker} image inspect --format {image_template} \"$image\" 2>/dev/null || printf 'null\\n'"
    )
}

struct ExportDirectory {
    store: wqshell_hosts::Store,
    host_id: String,
    terminal: Entity<Terminal>,
    input: Entity<InputState>,
    folders: Vec<String>,
    error: Option<String>,
    loading: bool,
    expanded: bool,
    scroll: ScrollHandle,
}

fn folder_listing(path: &str) -> String {
    format!(
        r#"cd {} || exit 1
ls -a . >/dev/null || exit 1
for dir in ./* ./.[!.]* ./..?*; do
    if [ -d "$dir" ]; then printf '%s\000' "${{dir#./}}"; fi
done"#,
        shell_quote(path)
    )
}

impl ExportDirectory {
    fn choose_bookmark(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        self.expanded = false;
        self.error = None;
        self.folders.clear();
        self.input
            .update(cx, |input, cx| input.set_value(path, window, cx));
        cx.notify();
    }

    fn browse(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.loading {
            return;
        }
        if !path.starts_with('/') || path.chars().any(char::is_control) {
            window.push_notification(t!("Enter an absolute remote directory."), cx);
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            window.push_notification(t!("Docker requires an active SSH session."), cx);
            return;
        };
        self.input
            .update(cx, |input, cx| input.set_value(path.clone(), window, cx));
        self.expanded = true;
        self.loading = true;
        self.error = None;
        self.folders.clear();
        self.scroll.set_offset(point(px(0.), px(0.)));
        cx.notify();
        cx.spawn(async move |view, cx| {
            let result = async {
                let mut stream = writer.stream_stdout(folder_listing(&path))?;
                let mut bytes = Vec::new();
                while let Some(data) = stream.recv().await {
                    bytes.extend(data?);
                }
                Ok::<_, anyhow::Error>(
                    bytes
                        .split(|b| *b == 0)
                        .filter_map(|entry| std::str::from_utf8(entry).ok())
                        .filter(|name| !name.is_empty() && !name.chars().any(char::is_control))
                        .map(str::to_owned)
                        .collect(),
                )
            }
            .await;
            let _ = view.update(cx, |this, cx| {
                this.loading = false;
                match result {
                    Ok(folders) => this.folders = folders,
                    Err(e) => this.error = Some(e.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }
}

impl Render for ExportDirectory {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let picker = cx.entity().downgrade();
        let bookmarks = Button::new("export-directory-bookmarks")
            .frequent_toolbar_icon(cx)
            .small()
            .icon(IconName::Bookmark)
            .tooltip(t!("Directory bookmarks"))
            .accessibility_label(t!("Directory bookmarks"))
            .disabled(self.loading)
            .dropdown_menu_with_anchor(Anchor::TopRight, move |menu, _, cx| {
                let Some(entity) = picker.upgrade() else {
                    return menu;
                };
                let state = entity.read(cx);
                let paths = match state.store.directory_bookmarks(&state.host_id) {
                    Ok(paths) => paths,
                    Err(e) => return menu.item(PopupMenuItem::new(e.to_string()).disabled(true)),
                };
                if paths.is_empty() {
                    return menu
                        .item(PopupMenuItem::new(t!("No directory bookmarks.")).disabled(true));
                }
                paths.into_iter().fold(menu, |menu, path| {
                    let target = picker.clone();
                    menu.item(
                        PopupMenuItem::new(path.clone())
                            .icon(Icon::new(IconName::Folder))
                            .on_click(move |_, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    this.choose_bookmark(path.clone(), window, cx)
                                });
                            }),
                    )
                })
            });
        let path = self.input.read(cx).value().to_string();
        let root = path.trim_end_matches('/');
        let parent = root
            .rsplit_once('/')
            .map(|(p, _)| p)
            .filter(|p| !p.is_empty())
            .unwrap_or("/")
            .to_owned();
        v_flex()
            .gap_1()
            .w_full()
            .child(
                h_flex()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .child(crate::dialog_input::field_input(
                                &self.input,
                                cx,
                                Input::new(&self.input).small().disabled(self.expanded),
                            )),
                    )
                    .child(bookmarks)
                    .child(
                        Button::new("export-browse")
                            .small()
                            .icon(IconName::FolderOpen)
                            .label(if self.expanded {
                                t!("Select folder")
                            } else {
                                t!("Choose folder")
                            })
                            .disabled(self.loading)
                            .on_click(cx.listener(|this, _, window, cx| {
                                if this.expanded {
                                    this.expanded = false;
                                    cx.notify();
                                } else {
                                    let value = this.input.read(cx).value();
                                    let path = value.trim();
                                    this.browse(
                                        if path.is_empty() {
                                            "/".into()
                                        } else {
                                            path.into()
                                        },
                                        window,
                                        cx,
                                    );
                                }
                            })),
                    ),
            )
            .when(self.expanded, |panel| {
                panel
                    .child(
                        Button::new("export-up")
                            .small()
                            .label(t!("Parent directory"))
                            .disabled(root.is_empty() || self.loading)
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.browse(parent.clone(), window, cx)
                            })),
                    )
                    .child(
                        v_flex()
                            .id("export-folders")
                            .h(px(160.))
                            .overflow_y_scroll()
                            .track_scroll(&self.scroll)
                            .when(self.loading, |list| {
                                list.child(Icon::new(IconName::LoaderCircle))
                            })
                            .when_some(self.error.clone(), |list, err| list.child(err))
                            .when(
                                !self.loading && self.error.is_none() && self.folders.is_empty(),
                                |list| list.child(t!("(empty)")),
                            )
                            .children(self.folders.iter().enumerate().map(|(i, name)| {
                                let next = format!("{root}/{name}");
                                h_flex()
                                    .id(("export-dir", i))
                                    .w_full()
                                    .min_w_0()
                                    .h(px(28.))
                                    .flex_none()
                                    .gap_2()
                                    .px_2()
                                    .cursor_pointer()
                                    .hover(|row| row.bg(cx.theme().accent))
                                    .child(
                                        div()
                                            .flex_none()
                                            .child(Icon::new(IconName::Folder).small()),
                                    )
                                    .child(crate::sftp::directory_label(
                                        ("export-dir-name", i),
                                        name,
                                    ))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.browse(next.clone(), window, cx)
                                    }))
                            })),
                    )
            })
    }
}

type RevealArchive = Rc<dyn Fn(String, &mut Window, &mut App)>;
#[derive(Clone)]
pub(crate) enum Destination {
    Host(String),
    Container(Option<String>),
    Network(crate::workspace::network_docker::Binding),
}
pub(crate) type OpenFiles = Rc<dyn Fn(Engine, String, String, Destination, &mut Window, &mut App)>;

pub(crate) struct DockerOverview {
    terminal: Entity<Terminal>,
    access: Entity<DockerAccess>,
    _access_subscription: Subscription,
    elevated: bool,
    system_access: Option<SystemAccess>,
    host: wqshell_hosts::Host,
    store: wqshell_hosts::Store,
    instances: Vec<(Engine, Instance)>,
    active: usize,
    table_focus: FocusHandle,
    selected: Option<String>,
    selected_image: Option<(String, String, String)>,
    rows: Vec<Summary>,
    rows_loaded: bool,
    detail: Option<Rc<(Value, Value)>>,
    search: Entity<InputState>,
    _search_subscription: Subscription,
    running_only: bool,
    show_images: bool,
    images: Option<Vec<ImageRow>>,
    container_widths: [f32; 6],
    samples: Entity<resources::Samples>,
    sort_resource: Option<(usize, bool)>,
    image_widths: [f32; 5],
    busy: bool,
    changing: bool,
    export: Option<(String, String)>,
    error: Option<String>,
    request: u64,
    list_scroll: ScrollHandle,
    pub(crate) forward: Option<crate::forward_target::Open>,
    open_files: OpenFiles,
    reveal_archive: RevealArchive,
}

impl DockerOverview {
    pub(crate) fn new(
        terminal: Entity<Terminal>,
        access: Entity<DockerAccess>,
        host: wqshell_hosts::Host,
        store: wqshell_hosts::Store,
        open_files: OpenFiles,
        reveal_archive: RevealArchive,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder(t!("Search containers")));
        let subscription = cx.subscribe(&search, |_, _, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                cx.notify();
            }
        });
        let elevated = access.read(cx).elevated();
        let access_subscription = cx.observe_in(&access, window, |this, access, window, cx| {
            let elevated = access.read(cx).elevated();
            if this.elevated != elevated {
                this.instances.clear();
                this.active = 0;
                this.selected = None;
                this.selected_image = None;
                this.rows.clear();
                this.rows_loaded = false;
                this.images = None;
                this.detail = None;
                this.elevated = elevated;
                this.refresh(window, cx);
            }
            cx.notify();
        });
        let mut view = Self {
            terminal,
            access,
            _access_subscription: access_subscription,
            elevated,
            system_access: None,
            host,
            store,
            instances: Vec::new(),
            active: 0,
            table_focus: cx.focus_handle(),
            selected: None,
            selected_image: None,
            rows: Vec::new(),
            rows_loaded: false,
            detail: None,
            search,
            _search_subscription: subscription,
            running_only: false,
            show_images: false,
            images: None,
            samples: cx.new(|_| Default::default()),
            sort_resource: None,
            container_widths: crate::columns::load("containers", CONTAINERS_WIDTHS),
            image_widths: crate::columns::load("images", IMAGES_WIDTHS),
            busy: false,
            changing: false,
            export: None,
            error: None,
            request: 0,
            list_scroll: ScrollHandle::new(),
            forward: None,
            open_files,
            reveal_archive,
        };
        view.refresh(window, cx);
        view
    }

    pub(crate) fn replace_terminal(&mut self, terminal: Entity<Terminal>) {
        self.terminal = terminal;
    }

    fn run(
        &mut self,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) -> anyhow::Result<()>
        + 'static,
    ) {
        self.request += 1;
        let request = self.request;
        let command = format!("{{ {command}\n}} | head -c {}", RESULT_LIMIT + 1);
        let command = format!("bash -o pipefail -c {}", shell_quote(&command));
        let Some(reply) = self.access.read(cx).exec(command, self.elevated, cx) else {
            self.busy = false;
            self.error = Some(t!("Docker requires an active SSH session.").into_owned());
            cx.notify();
            return;
        };
        self.error = None;
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let output = reply
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |this, window, cx| {
                if this.request != request {
                    return;
                }
                this.busy = false;
                let result = match output {
                    Ok(output) if output.len() <= RESULT_LIMIT => apply(this, output, window, cx),
                    Ok(_) => Err(anyhow::anyhow!(t!("Could not read Docker information."))),
                    Err(error) => Err(error),
                };
                if let Err(error) = result {
                    this.error = Some(error.to_string());
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let previous = self
            .instances
            .get(self.active)
            .map(|(_, info)| info.id.clone());
        self.run(
            discover_command(self.elevated),
            window,
            cx,
            move |this, output, window, cx| {
                this.system_access = docker::split_system_access(&output).1;
                let instances = parse_instances(&output)?;
                let retained = previous
                    .as_ref()
                    .and_then(|id| instances.iter().position(|(_, info)| &info.id == id));
                this.instances = instances;
                this.load_list(retained.unwrap_or(0), retained.is_some(), window, cx);
                Ok(())
            },
        );
    }

    fn load_list(
        &mut self,
        index: usize,
        keep_selection: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some((engine, info)) = self.instances.get(index) else {
            return;
        };
        let command = format!(
            "set -e; test \"$({} info --format '{{{{.ID}}}}')\" = {}; {}",
            engine.command(),
            shell_quote(&info.id),
            engine.containers_command(SUMMARY_TEMPLATE),
        );
        self.active = index;
        self.rows.clear();
        self.rows_loaded = false;
        self.images = None;
        self.detail = None;
        if !keep_selection {
            self.selected_image = None;
            self.selected = None;
            self.list_scroll.set_offset(point(px(0.), px(0.)));
        }
        self.run(command, window, cx, |this, output, window, cx| {
            this.rows = parse_summaries(&output)?;
            this.rows_loaded = true;
            if this
                .selected
                .as_ref()
                .is_some_and(|id| !this.rows.iter().any(|row| &row.container.id == id))
            {
                this.selected = None;
            }
            if this.show_images {
                this.load_images(window, cx);
            }
            Ok(())
        });
    }

    fn load_images(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((engine, info)) = self.instances.get(self.active) else {
            return;
        };
        let command = image_list_command(*engine, &info.id);
        self.run(command, window, cx, |this, output, _, _| {
            this.images = Some(
                output
                    .lines()
                    .map(serde_json::from_str)
                    .collect::<Result<_, _>>()?,
            );
            Ok(())
        });
    }

    fn switch_list(&mut self, images: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.show_images == images {
            return;
        }
        self.show_images = images;
        self.search.update(cx, |search, cx| {
            search.set_placeholder(
                if images {
                    t!("Search images")
                } else {
                    t!("Search containers")
                },
                window,
                cx,
            );
        });
        self.list_scroll.set_offset(point(px(0.), px(0.)));
        if images && self.images.is_none() {
            self.load_images(window, cx);
        }
        cx.notify();
    }

    fn open_container_details(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy {
            return;
        }
        self.load_detail(id, window, cx);
        let view = cx.entity().clone();
        inspection_dialog_live(window, cx, Some(self.access.clone()), move |cx| {
            let this = view.read(cx);
            let Some(data) = &this.detail else {
                return if this.busy { None } else { Some(None) };
            };
            let actions = this
                .instances
                .get(this.active)
                .zip(this.selected.as_ref())
                .map(|((engine, info), id)| InspectionActions {
                    engine: *engine,
                    instance: info.id.clone(),
                    id: id.clone(),
                    open: this.open_files.clone(),
                    local: info.endpoint.starts_with("unix:///"),
                    elevated: this.elevated,
                    forward: this.forward.clone(),
                    target: this
                        .rows
                        .iter()
                        .find(|row| &row.container.id == id)
                        .and_then(|row| this.target(&row.container)),
                });
            Some(Some((data.clone(), actions)))
        });
    }

    fn open_engine_details(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, info)) = self.instances.get(self.active).cloned() else {
            return;
        };
        window.open_dialog(cx, move |dialog, window, cx| {
            let dialog = crate::overlay::panel(dialog);
            let height = (window.viewport_size().height.as_f32() - 150.).clamp(180., 500.);
            let width = (window.viewport_size().width - px(56.)).clamp(px(0.), px(700.));
            let info = info.clone();
            let mut lines = vec![info.label()];
            for (key, val) in [
                (t!("CLI version"), &info.client),
                (t!("Docker context"), &info.context),
                (t!("Docker endpoint"), &info.endpoint),
                (t!("Storage driver"), &info.driver),
                (t!("Docker data directory"), &info.root),
            ] {
                lines.push(format!("{key}: {val}"));
            }
            if let Some(mirrors) = info.registry.as_ref().and_then(|r| r.mirrors.as_ref()) {
                for url in mirrors {
                    lines.push(format!("{}: {url}", t!("Docker Hub mirrors")));
                }
            }
            lines.push(format!(
                "{}: {}",
                t!("Docker service"),
                service_value(&info.service_active)
            ));
            lines.push(format!(
                "{}: {}",
                t!("Docker startup configuration"),
                service_value(&info.service_enabled)
            ));
            if info.rootless() {
                lines.push(format!(
                    "{}: {}",
                    t!("User lingering"),
                    service_value(&info.linger)
                ));
            }
            dialog
                .title(t!("Engine details"))
                .bg(visual::detail_canvas(cx))
                .footer(
                    DialogFooter::new().child(
                        Button::new("copy-engine-info")
                            .icon(IconName::Copy)
                            .label(t!("Copy all"))
                            .outline()
                            .on_click(move |_, _, cx| {
                                cx.write_to_clipboard(ClipboardItem::new_string(lines.join("\n")))
                            }),
                    ),
                )
                .width(width)
                .content(move |body, _, cx| {
                    body.child(
                        div()
                            .id("docker-engine-dialog")
                            .test_support()
                            .max_h(px(height))
                            .overflow_y_scroll()
                            .child(Self::instance_details(&info, cx)),
                    )
                })
        });
    }

    fn load_detail(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some((engine, info)) = self.instances.get(self.active) else {
            return;
        };
        let command = details_command(*engine, &info.id, &id);
        self.selected = Some(id);
        self.detail = None;
        self.run(command, window, cx, |this, output, _, _| {
            let mut lines = output.lines();
            let container =
                serde_json::from_str(lines.next().context("missing container inspection")?)?;
            let image = serde_json::from_str(lines.next().unwrap_or("null"))?;
            this.detail = Some(Rc::new((container, image)));
            Ok(())
        });
    }
}

fn detail_status(
    id: &'static str,
    label: impl Into<SharedString>,
    color: Hsla,
    cx: &App,
) -> impl IntoElement {
    h_flex()
        .id(id)
        .test_support()
        .gap_1()
        .px_2()
        .py_1()
        .rounded(cx.theme().radius)
        .bg(color.opacity(0.14))
        .text_color(cx.theme().foreground)
        .text_xs()
        .child(div().size(px(6.)).rounded_full().bg(color))
        .child(label.into())
}

pub(crate) fn open_mapped_container(
    access: Entity<DockerAccess>,
    binding: &crate::workspace::network_docker::Binding,
    target: Option<Target>,
    open: OpenFiles,
    forward: crate::forward_target::Open,
    window: &mut Window,
    cx: &mut App,
) {
    let script = details_command(binding.engine, &binding.instance, &binding.id);
    let command = format!(
        "sh -c {} | head -c {}",
        shell_quote(&script),
        RESULT_LIMIT + 1
    );
    let rx = access.read(cx).exec(command, binding.elevated, cx);
    let result = cx.new(|_| rx.is_none().then_some(None::<Rc<(Value, Value)>>));
    if let Some(rx) = rx {
        let pending = result.downgrade();
        let timer = cx
            .background_executor()
            .timer(std::time::Duration::from_secs(12));
        let handle = window.window_handle();
        cx.spawn(async move|cx|{
        let data=tokio::select!{
            result=rx=>result.ok().and_then(Result::ok).filter(|s|s.len()<=RESULT_LIMIT).and_then(|text|{
                let mut lines=text.lines();
                Some(Rc::new((serde_json::from_str(lines.next()?).ok()?,serde_json::from_str(lines.next().unwrap_or("null")).ok()?)))
            }),
            _=timer=>None
        };
        if pending.update(cx,|v,cx|{*v=Some(data);cx.notify();}).is_ok(){
            let _=handle.update(cx,|_,w,_|w.refresh());
        }
    }).detach();
    }
    let actions = InspectionActions {
        local: true,
        elevated: binding.elevated,
        forward: Some(forward),
        engine: binding.engine,
        instance: binding.instance.clone(),
        id: binding.id.clone(),
        target,
        open,
    };
    inspection_dialog_live(window, cx, Some(access), move |cx| {
        result
            .read(cx)
            .clone()
            .map(|data| data.map(|pair| (pair, Some(actions.clone()))))
    });
}

#[derive(Clone)]
struct InspectionActions {
    local: bool,
    elevated: bool,
    forward: Option<crate::forward_target::Open>,
    engine: Engine,
    instance: String,
    id: String,
    target: Option<Target>,
    open: OpenFiles,
}

fn navigation_link(
    id: (&'static str, usize),
    value: &str,
    actions: Option<&InspectionActions>,
    destination: Option<Destination>,
    hint: String,
    cx: &App,
) -> Stateful<Div> {
    let color = cx.theme().primary;
    let navigation = actions.cloned().zip(destination);
    div()
        .id(SharedString::from(format!("{}-link-{}", id.0, id.1)))
        .min_w_0()
        .child(
            selectable_detail(
                SharedString::from(format!("{}-text-{}", id.0, id.1)),
                value,
                cx,
            )
            .id(id)
            .test_support(),
        )
        .when(!hint.is_empty(), |d| {
            d.tooltip(move |_, cx| {
                cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(hint.clone()))
                    .into()
            })
        })
        .when_some(navigation, |d, (action, dest)| {
            d.cursor_pointer()
                .hover(move |style| style.text_color(color).underline())
                .on_click(move |ev, w, cx| {
                    if let ClickEvent::Mouse(mouse) = ev {
                        let delta = mouse.up.position - mouse.down.position;
                        if delta.x.abs() > px(2.) || delta.y.abs() > px(2.) {
                            return;
                        }
                    }
                    cx.stop_propagation();
                    w.close_dialog(cx);
                    (action.open)(
                        action.engine,
                        action.instance.clone(),
                        action.id.clone(),
                        dest.clone(),
                        w,
                        cx,
                    );
                })
        })
}

fn mount_path(value: &Value) -> Option<String> {
    value
        .as_str()
        .filter(|path| path.starts_with('/') && !path.contains('\0'))
        .map(|p| {
            let clean = p.trim_end_matches('/');
            if clean.is_empty() {
                "/".to_owned()
            } else {
                clean.to_owned()
            }
        })
}

impl InspectionActions {
    fn binding(
        &self,
        container: &Value,
        host: &str,
        inner: &str,
        protocol: &str,
    ) -> Option<crate::workspace::network_docker::Binding> {
        if !self.local
            || !matches!(protocol, "TCP" | "UDP")
            || !matches!(
                container["state"].as_str(),
                Some("running" | "paused" | "restarting")
            )
        {
            return None;
        }
        let (address, port) = host.rsplit_once(':')?;
        address
            .trim_matches(['[', ']'])
            .parse::<std::net::IpAddr>()
            .ok()?;
        port.parse::<u16>().ok().filter(|p| *p > 0)?;
        let mut ips = container["networks"]
            .as_object()
            .into_iter()
            .flat_map(|n| n.values())
            .filter_map(|net| net["IPAddress"].as_str().filter(|ip| !ip.is_empty()));
        let ip = ips
            .next()
            .filter(|_| ips.next().is_none())
            .map(str::to_owned);
        Some(crate::workspace::network_docker::Binding {
            engine: self.engine,
            instance: self.instance.clone(),
            id: self.id.clone(),
            name: text_value(&container["name"])
                .trim_start_matches('/')
                .to_owned(),
            image: text_value(&container["image_ref"]),
            state: text_value(&container["state"]),
            host: host.into(),
            inner: inner.parse().ok()?,
            protocol: protocol.to_ascii_lowercase(),
            ip,
            elevated: self.elevated,
        })
    }

    fn buttons(self, running: bool) -> Div {
        let Self {
            engine,
            instance,
            id,
            target,
            open,
            ..
        } = self;
        h_flex()
            .gap_2()
            .flex_wrap()
            .child(DockerOverview::log_button(target.clone()))
            .child(
                Button::new("docker-detail-shell")
                    .small()
                    .outline()
                    .icon(IconName::Terminal)
                    .label(t!("Enter container"))
                    .disabled(!running || target.is_none())
                    .on_click(move |_, w, cx| {
                        if let Some(t) = target.clone() {
                            w.close_dialog(cx);
                            docker_session::enter(t, false, w, cx)
                        }
                    }),
            )
            .child(
                Button::new("docker-browse-files")
                    .outline()
                    .small()
                    .icon(IconName::FolderOpen)
                    .label(t!("Browse container files"))
                    .disabled(!running)
                    .on_click(move |_, w, cx| {
                        w.close_dialog(cx);
                        open(
                            engine,
                            instance.clone(),
                            id.clone(),
                            Destination::Container(None),
                            w,
                            cx,
                        );
                    }),
            )
    }
}

#[derive(Clone, Default)]
struct InspectionLayout {
    launch: bool,
    image: bool,
    narrow: bool,
}

#[derive(Clone)]
struct InspectionResize;

type InspectionSnapshot = Option<Option<(Rc<(Value, Value)>, Option<InspectionActions>)>>;

#[cfg(test)]
fn inspection_dialog(
    window: &mut Window,
    cx: &mut App,
    read: impl Fn(&App) -> InspectionSnapshot + 'static,
) {
    inspection_dialog_live(window, cx, None, read)
}
fn inspection_dialog_live(
    window: &mut Window,
    cx: &mut App,
    access: Option<Entity<DockerAccess>>,
    read: impl Fn(&App) -> InspectionSnapshot + 'static,
) {
    let read = Rc::new(read);
    let scroll = ScrollHandle::new();
    let samples = cx.new(|_| resources::Samples::default());
    let layout = cx.new(|_| InspectionLayout::default());
    let dimensions = Rc::new(std::cell::Cell::new((780., 610.)));
    window.open_dialog(cx, move |dialog, w, cx| {
        let dialog = crate::overlay::panel(dialog);
        let (width, height) = dimensions.get();
        let width = px(width).min(w.viewport_size().width - px(40.)).max(px(1.));
        let height = px(height)
            .min(w.viewport_size().height - px(152.))
            .max(px(1.));
        let resize = dimensions.clone();
        let read = read.clone();
        let scroll = scroll.clone();
        let layout = layout.clone();
        let samples = samples.clone();
        let access = access.clone();
        dialog
            .title(t!("Container details"))
            .width(width)
            .bg(visual::detail_canvas(cx))
            .content(move |body, w, cx| {
                let mut footer = h_flex()
                    .flex_none()
                    .gap_2()
                    .pt_2()
                    .pr(px(visual::RESIZE_INSET));
                let content = match read(cx) {
                    Some(Some((pair, actions))) => {
                        let (container, image) = pair.as_ref();
                        if let Some(actions) = actions.clone() {
                            footer = footer.child(actions.buttons(container["state"] == "running"));
                        }
                        let mut current = layout.read(cx).clone();
                        current.narrow = width < px(680.);
                        let resources = if container["state"] == "running"
                            && let (Some(a), Some(access)) = (&actions, &access)
                        {
                            resources::Samples::poll(
                                &samples,
                                access,
                                resources::Source {
                                    engine: a.engine,
                                    instance: a.instance.clone(),
                                    id: Some(a.id.clone()),
                                    local: a.local,
                                    elevated: a.elevated,
                                },
                                w,
                                cx,
                            );
                            Some(resources::panel(&samples, container, &a.id, cx))
                        } else {
                            None
                        };
                        DockerOverview::inspection_body(
                            resources,
                            container,
                            image,
                            current,
                            actions,
                            layout.clone(),
                            cx,
                        )
                    }
                    Some(None) => div().child(t!("Could not read Docker information.")),
                    None => div().child(t!("Loading Docker information")),
                };
                let resize = resize.clone();
                body.child(
                    v_flex()
                        .id("docker-inspection")
                        .test_support()
                        .relative()
                        .h(height)
                        .min_h_0()
                        .child(file_scroll_pane(
                            "docker-container-details",
                            &scroll,
                            content,
                        ))
                        .child(
                            footer.child(div().flex_1()).child(
                                Button::new("docker-inspection-close")
                                    .small()
                                    .outline()
                                    .label(t!("Close"))
                                    .on_click(|_, w, cx| w.close_dialog(cx)),
                            ),
                        )
                        .child(
                            visual::resize_corner(cx)
                                .id("docker-inspection-resize")
                                .test_support()
                                .absolute()
                                .bottom_0()
                                .right_0()
                                .on_drag(InspectionResize, |_, _, _, cx| cx.new(|_| Empty)),
                        )
                        .on_drag_move(move |event: &DragMoveEvent<InspectionResize>, w, _| {
                            let pos = event.event.position;
                            resize.set((
                                (2. * pos.x.as_f32() - w.viewport_size().width.as_f32() + 48.)
                                    .max(560.),
                                (height + pos.y - event.bounds.bottom()).as_f32().max(240.),
                            ));
                            w.refresh();
                        }),
                )
            })
    });
}

pub(crate) fn state_label(state: &str) -> std::borrow::Cow<'static, str> {
    match state {
        "running" => t!("Running"),
        "exited" => t!("Exited"),
        "created" => t!("Container created"),
        "restarting" => t!("Restarting"),
        "paused" => t!("Paused"),
        "dead" => t!("Dead"),
        _ => t!("Unknown"),
    }
}

fn timestamp(value: &Value) -> String {
    value
        .as_str()
        .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
        .filter(|time| time.timestamp() > 0)
        .map(|time| {
            time.with_timezone(&chrono::Local)
                .format("%Y-%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_else(|| "—".into())
}

fn text_value(value: &Value) -> String {
    match value {
        Value::String(value) if !value.is_empty() => value.clone(),
        Value::Number(_) => value.to_string(),
        _ => "—".into(),
    }
}

fn array_text(value: &Value) -> String {
    value
        .as_array()
        .filter(|values| !values.is_empty())
        .map(|values| values.iter().map(text_value).collect::<Vec<_>>().join("\n"))
        .unwrap_or_else(|| "—".into())
}

fn field(label: impl Into<SharedString>, value: impl Into<SharedString>, cx: &App) -> Div {
    let value = value.into();
    v_flex()
        .gap_0p5()
        .min_w_0()
        .child(
            div()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(div().text_sm().child(value))
}

fn container_section(icon: IconName, title: impl Into<SharedString>, cx: &App) -> Div {
    visual::detail_section(cx)
        .gap_2()
        .child(visual::detail_heading(icon, title, cx))
}

fn runtime_cell(label: impl Into<SharedString>, value: impl IntoElement, cx: &App) -> Div {
    h_flex()
        .items_start()
        .min_w_0()
        .gap_2()
        .text_sm()
        .child(
            div()
                .w(px(102.))
                .flex_none()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(div().min_w_0().flex_1().child(value))
}

fn uptime(start: &Value) -> Option<String> {
    let start = chrono::DateTime::parse_from_rfc3339(start.as_str()?)
        .ok()?
        .timestamp();
    if start <= 0 {
        return None;
    }
    let seconds = (chrono::Utc::now().timestamp() - start).try_into().ok()?;
    Some(format_duration(seconds))
}

fn format_duration(seconds: u64) -> String {
    let clock = format!(
        "{:02}:{:02}:{:02}",
        seconds / 3600 % 24,
        seconds / 60 % 60,
        seconds % 60
    );
    if seconds >= 86400 {
        t!("{days}d {clock}", days = seconds / 86400, clock = clock).into_owned()
    } else {
        clock
    }
}

fn engine_detail_row(label: impl Into<SharedString>, value: Div, cx: &App) -> Div {
    h_flex()
        .items_start()
        .gap_3()
        .text_sm()
        .child(
            div()
                .w(px(168.))
                .flex_none()
                .whitespace_normal()
                .text_color(cx.theme().muted_foreground)
                .child(label.into()),
        )
        .child(value.flex_1().min_w_0())
}

fn group(title: impl Into<SharedString>, cx: &App) -> Div {
    v_flex()
        .gap_2()
        .p_2()
        .rounded(cx.theme().radius)
        .border_1()
        .border_color(visual::divider(cx))
        .child(
            div()
                .text_sm()
                .font_weight(FontWeight::SEMIBOLD)
                .child(title.into()),
        )
}

fn service_value(value: &str) -> std::borrow::Cow<'static, str> {
    match value {
        "enabled" | "yes" => t!("Enabled"),
        "disabled" | "no" => t!("Disabled"),
        "active" => t!("Running"),
        "inactive" => t!("Stopped"),
        "failed" => t!("Failed"),
        "masked" | "static" | "enabled-runtime" | "generated" => value.to_owned().into(),
        _ => t!("Unknown"),
    }
}

fn port_bindings(ports: &Value) -> Vec<(Option<String>, String, String)> {
    let Some(ports) = ports.as_object() else {
        return Vec::new();
    };
    let mut bindings = Vec::new();
    for (container, addresses) in ports {
        let (inner, protocol) = container.split_once('/').unwrap_or((container, "—"));
        let binding = |host| (host, inner.to_owned(), protocol.to_ascii_uppercase());
        if let Some(addresses) = addresses.as_array().filter(|list| !list.is_empty()) {
            for entry in addresses {
                let ip = entry["HostIp"].as_str().unwrap_or("");
                let host = entry["HostPort"].as_str().unwrap_or("—");
                let endpoint = if ip.contains(':') {
                    format!("[{ip}]:{host}")
                } else if ip.is_empty() {
                    host.to_owned()
                } else {
                    format!("{ip}:{host}")
                };
                bindings.push(binding(Some(endpoint)));
            }
        } else {
            bindings.push(binding(None));
        }
    }
    bindings
}

fn restart_policy(policy: &Value) -> (String, Option<std::borrow::Cow<'static, str>>) {
    let name = policy["Name"].as_str().unwrap_or("");
    let detail = match name {
        "always" => t!("Restarts after exit or when Docker starts."),
        "unless-stopped" => t!("Restarts except when explicitly stopped."),
        "on-failure" => t!("Retries after a non-zero exit."),
        "no" | "" => t!("Automatic restart is disabled."),
        _ => return (name.into(), None),
    };
    let retries = policy["MaximumRetryCount"].as_u64().unwrap_or(0);
    let label = if name == "on-failure" && retries > 0 {
        format!("on-failure:{retries}")
    } else if name.is_empty() {
        "no".into()
    } else {
        name.into()
    };
    (label, Some(detail))
}

impl DockerOverview {
    fn instance_details(info: &Instance, cx: &App) -> impl IntoElement {
        let section = |icon, title: std::borrow::Cow<'static, str>| {
            visual::detail_section(cx)
                .gap_2()
                .child(visual::detail_heading(icon, title, cx))
        };
        let value = |text: SharedString| div().whitespace_normal().child(text);
        let technical =
            |text: SharedString| value(text).font(font(cx.theme().mono_font_family.clone()));
        let empty = |message: std::borrow::Cow<'static, str>| {
            value(message.into()).text_color(cx.theme().muted_foreground)
        };
        let mirrors =
            match &info.registry {
                Some(registry) => match registry.mirrors.as_deref().unwrap_or_default() {
                    [] => empty(t!("No mirrors configured")),
                    mirrors => v_flex().gap_1().children(mirrors.iter().enumerate().map(
                        |(index, mirror)| {
                            let address = mirror.clone();
                            h_flex()
                                .id(("docker-registry-mirror", index))
                                .test_support()
                                .items_start()
                                .gap_2()
                                .child(technical(mirror.clone().into()).flex_1().min_w_0())
                                .child(
                                    gpui_kit::component::clipboard::Clipboard::new((
                                        "copy-docker-registry-mirror",
                                        index,
                                    ))
                                    .small()
                                    .tooltip(t!("Copy"))
                                    .value(address),
                                )
                        },
                    )),
                },
                None => empty(t!("Mirror information unavailable")),
            };

        v_flex()
            .gap(px(10.))
            .pr_1()
            .child(visual::detail_hero(
                div().child(
                    Icon::default()
                        .data(include_bytes!("../assets/detail/docker.svg").as_slice())
                        .size(px(56.))
                        .text_color(rgb(if cx.theme().is_dark() {
                            0x3cbaff
                        } else {
                            0x0875da
                        })),
                ),
                v_flex()
                    .gap_1()
                    .child(
                        crate::dialog_input::selectable_text("engine-title", &info.label())
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(
                        crate::dialog_input::selectable_text(
                            "engine-context",
                            &format!("{} {}  ·  {}", t!("CLI version"), info.client, info.context),
                        )
                        .text_sm(),
                    ),
                true,
                cx,
            ))
            .child(
                section(IconName::HardDrive, t!("Storage and connection"))
                    .child(engine_detail_row(
                        t!("Docker endpoint"),
                        technical(info.endpoint.clone().into()),
                        cx,
                    ))
                    .child(engine_detail_row(
                        t!("Storage driver"),
                        value(info.driver.clone().into()),
                        cx,
                    ))
                    .child(engine_detail_row(
                        t!("Docker data directory"),
                        technical(info.root.clone().into()),
                        cx,
                    ))
                    .child(engine_detail_row(t!("Docker Hub mirrors"), mirrors, cx)),
            )
            .child(
                section(IconName::Activity, t!("Service"))
                    .child(engine_detail_row(
                        t!("Docker service"),
                        h_flex()
                            .items_center()
                            .gap_2()
                            .when(info.service_active == "active", |line| {
                                line.child(div().size(px(9.)).rounded_full().bg(cx.theme().success))
                            })
                            .child(service_value(&info.service_active)),
                        cx,
                    ))
                    .child(engine_detail_row(
                        t!("Docker startup configuration"),
                        value(service_value(&info.service_enabled).into()),
                        cx,
                    ))
                    .when(info.rootless(), |section| {
                        section.child(engine_detail_row(
                            t!("User lingering"),
                            value(service_value(&info.linger).into()),
                            cx,
                        ))
                    }),
            )
    }

    fn inspection_body(
        live: Option<Div>,
        container: &Value,
        image: &Value,
        layout: InspectionLayout,
        actions: Option<InspectionActions>,
        toggles: Entity<InspectionLayout>,
        cx: &mut App,
    ) -> Div {
        let expanded = layout.launch;
        let launch = toggles.clone();
        let toggle = move |_: &ClickEvent, w: &mut Window, cx: &mut App| {
            launch.update(cx, |s, _| s.launch = !s.launch);
            w.refresh();
        };
        let mut content = v_flex().gap(px(10.)).pr_1();
        let state = container["state"].as_str().unwrap_or("");
        let raw_name = container["name"].as_str().unwrap_or("");
        let name = raw_name.trim_start_matches('/').to_owned();
        let state_color = match state {
            "running" => cx.theme().success,
            "restarting" | "paused" => cx.theme().warning,
            "dead" => cx.theme().danger,
            _ => cx.theme().muted_foreground,
        };
        let health = match container["health"].as_str() {
            Some("healthy") => Some((t!("Healthy"), cx.theme().success)),
            Some("unhealthy") => Some((t!("Unhealthy"), cx.theme().danger)),
            Some("starting") => Some((t!("Health check starting"), cx.theme().warning)),
            _ => None,
        };
        let reference = text_value(&container["image_ref"]);
        let image_reference = h_flex()
            .gap_1()
            .min_w_0()
            .child(selectable_detail(
                "docker-detail-image-reference",
                &reference,
                cx,
            ))
            .when(reference != "—", |row| {
                row.child(
                    gpui_kit::component::clipboard::Clipboard::new("copy-docker-image-reference")
                        .small()
                        .tooltip(t!("Copy"))
                        .value(reference),
                )
            });
        let summary = v_flex()
            .gap_1()
            .child(
                h_flex()
                    .flex_wrap()
                    .gap_2()
                    .child(
                        crate::dialog_input::selectable_text("docker-detail-name", &name)
                            .text_xl()
                            .font_weight(FontWeight::SEMIBOLD),
                    )
                    .child(detail_status(
                        "docker-runtime-status",
                        state_label(state),
                        state_color,
                        cx,
                    ))
                    .when_some(health, |line, (label, color)| {
                        line.child(detail_status("docker-health-status", label, color, cx))
                    })
                    .when(container["oom"] == true, |line| {
                        line.child(detail_status(
                            "docker-oom-status",
                            "OOMKilled",
                            cx.theme().danger,
                            cx,
                        ))
                    })
                    .when(state == "exited" || state == "dead", |line| {
                        let code = container["exit_code"].as_i64().unwrap_or(0);
                        let color = if code == 0 {
                            cx.theme().muted_foreground
                        } else {
                            cx.theme().danger
                        };
                        line.child(detail_status(
                            "docker-exit-status",
                            t!(
                                "Exit code: {code}",
                                code = text_value(&container["exit_code"])
                            ),
                            color,
                            cx,
                        ))
                    }),
            )
            .child(image_reference)
            .child(
                h_flex()
                    .gap_3()
                    .flex_wrap()
                    .text_sm()
                    .when_some(container["id"].as_str(), |d, id| {
                        d.child(selectable_detail(
                            "docker-detail-id",
                            &id.chars().take(12).collect::<String>(),
                            cx,
                        ))
                    })
                    .when_some(
                        if state == "running" {
                            uptime(&container["started"])
                        } else {
                            None
                        },
                        |d, value| d.child(t!("Uptime: {value}", value = value)),
                    )
                    .when(matches!(state, "dead" | "exited"), |d| {
                        d.child(format!(
                            "{}  {}",
                            t!("Last stopped"),
                            timestamp(&container["finished"])
                        ))
                    }),
            );
        content = content
            .child(visual::container_banner(summary, cx))
            .children(live);
        let (policy, explanation) = restart_policy(&container["restart"]);
        let runtime_row = |label, value: String| engine_detail_row(label, div().child(value), cx);
        content = content.child(
            container_section(IconName::Activity, t!("Runtime"), cx)
                .child(
                    div()
                        .grid()
                        .grid_cols(if layout.narrow { 1 } else { 2 })
                        .gap_2()
                        .child(runtime_cell(
                            t!("Created"),
                            timestamp(&container["created"]),
                            cx,
                        ))
                        .child(runtime_cell(
                            t!("Restart count"),
                            text_value(&container["restart_count"]),
                            cx,
                        ))
                        .child(runtime_cell(
                            t!("Last started"),
                            timestamp(&container["started"]),
                            cx,
                        ))
                        .child(runtime_cell(
                            t!("Restart policy"),
                            div().child(policy).when_some(explanation, |d, ex| {
                                d.child(
                                    div()
                                        .text_xs()
                                        .text_color(cx.theme().muted_foreground)
                                        .child(ex),
                                )
                            }),
                            cx,
                        ))
                        .child(runtime_cell(
                            t!("Last stopped"),
                            timestamp(&container["finished"]),
                            cx,
                        ))
                        .when(matches!(state, "dead" | "exited"), |grid| {
                            grid.child(runtime_cell(
                                t!("Exit code"),
                                text_value(&container["exit_code"]),
                                cx,
                            ))
                        }),
                )
                .child(
                    h_flex()
                        .border_t_1()
                        .border_color(visual::subtle_divider(cx))
                        .pt_1()
                        .child(
                            Button::new("docker-launch-details")
                                .small()
                                .ghost()
                                .label(t!("Launch configuration"))
                                .icon(if expanded {
                                    IconName::ChevronDown
                                } else {
                                    IconName::ChevronRight
                                })
                                .on_click(toggle),
                        ),
                )
                .when(expanded, |section| {
                    let memory = container["memory"].as_u64().filter(|size| *size > 0);
                    let cpus = resources::cpu_limit(container);
                    section.child(
                        v_flex()
                            .id("docker-launch-fields")
                            .test_support()
                            .gap_2()
                            .child(engine_detail_row(
                                t!("Entrypoint"),
                                selectable_detail(
                                    "docker-detail-entrypoint",
                                    &array_text(&container["entrypoint"]),
                                    cx,
                                ),
                                cx,
                            ))
                            .child(engine_detail_row(
                                t!("Command"),
                                selectable_detail(
                                    "docker-detail-command",
                                    &array_text(&container["command"]),
                                    cx,
                                ),
                                cx,
                            ))
                            .child(runtime_row(t!("User"), text_value(&container["user"])))
                            .child(engine_detail_row(
                                t!("Working directory"),
                                selectable_detail(
                                    "docker-detail-workdir",
                                    &text_value(&container["workdir"]),
                                    cx,
                                ),
                                cx,
                            ))
                            .child(runtime_row(
                                t!("Memory limit"),
                                memory
                                    .map(crate::sftp::format_size)
                                    .unwrap_or_else(|| t!("No limit").into_owned()),
                            ))
                            .child(runtime_row(
                                t!("CPU limit"),
                                cpus.map(|value| format!("{value:.2}"))
                                    .unwrap_or_else(|| t!("No limit").into_owned()),
                            )),
                    )
                }),
        );
        let ports = port_bindings(&container["ports"]);
        let mut network = container_section(IconName::Network, t!("Network"), cx);
        if !ports.is_empty() {
            let header = |label: std::borrow::Cow<'static, str>| {
                div()
                    .text_xs()
                    .text_color(cx.theme().muted_foreground)
                    .child(label)
            };
            network = network.child(
                h_flex()
                    .gap_2()
                    .child(header(t!("Host address")).flex_1())
                    .child(div().w(px(24.)))
                    .child(header(t!("Container port")).w(px(120.)))
                    .child(header(t!("Protocol")).w(px(80.))),
            );
            for (index, (host, inner, protocol)) in ports.into_iter().enumerate() {
                let published = host.is_some();
                let address = host
                    .clone()
                    .unwrap_or_else(|| t!("Internal only").into_owned());
                let binding = host.as_deref().and_then(|addr| {
                    actions
                        .as_ref()?
                        .binding(container, addr, &inner, &protocol)
                });
                let shortcut = binding
                    .as_ref()
                    .filter(|b| b.protocol == "tcp")
                    .and_then(|b| {
                        let (addr, port) = b.host.rsplit_once(':')?;
                        let target = crate::forward_target::Target::new(
                            &b.name,
                            addr.trim_matches(['[', ']']),
                            port,
                        )?;
                        Some((target, actions.as_ref()?.forward.clone()?))
                    });
                let hint = if binding.is_some() {
                    t!("View network details").into_owned()
                } else {
                    String::new()
                };
                let link = navigation_link(
                    ("docker-detail-ports", index),
                    &address,
                    actions.as_ref(),
                    binding.map(Destination::Network),
                    hint,
                    cx,
                )
                .flex_1();
                let link = if let Some((target, forward)) = shortcut {
                    link.context_menu(move |menu, _, _| {
                        crate::forward_target::menu(menu, std::slice::from_ref(&target), &forward)
                    })
                    .into_any_element()
                } else {
                    link.into_any_element()
                };
                network = network.child(
                    h_flex()
                        .gap_2()
                        .items_start()
                        .child(link)
                        .child(
                            div()
                                .w(px(24.))
                                .text_color(cx.theme().primary)
                                .child(if published { "→" } else { "" }),
                        )
                        .child(
                            selectable_detail(("docker-detail-inner", index), &inner, cx)
                                .w(px(120.)),
                        )
                        .child(div().text_sm().w(px(80.)).child(protocol)),
                );
            }
        } else {
            network = network.child(engine_detail_row(t!("Ports"), div().child("—"), cx));
        }
        if let Some(networks) = container["networks"].as_object() {
            for (index, (name, endpoint)) in networks.iter().enumerate() {
                let addresses = ["IPAddress", "GlobalIPv6Address"]
                    .into_iter()
                    .filter_map(|key| endpoint[key].as_str().filter(|address| !address.is_empty()))
                    .collect::<Vec<_>>();
                let value = if addresses.is_empty() {
                    "—".into()
                } else {
                    addresses.join("\n")
                };
                network = network.child(engine_detail_row(
                    name.clone(),
                    selectable_detail(("docker-detail-network", index), &value, cx),
                    cx,
                ));
            }
        }
        content = content.child(network);
        if let Some(mounts) = container["mounts"]
            .as_array()
            .filter(|mounts| !mounts.is_empty())
        {
            let mut section = container_section(IconName::FolderOpen, t!("Mounts"), cx);
            for (index, mount) in mounts.iter().enumerate() {
                let is_volume = mount["Type"] == "volume";
                let source = text_value(if is_volume {
                    &mount["Name"]
                } else {
                    &mount["Source"]
                });
                let destination = text_value(&mount["Destination"]);
                let path =
                    mount_path(&mount["Source"]).filter(|_| is_volume || mount["Type"] == "bind");
                let local = actions.as_ref().is_some_and(|a| a.local);
                let running = state == "running";
                let host_value = if is_volume {
                    path.as_deref().unwrap_or("")
                } else {
                    &source
                };
                let host_link = navigation_link(
                    ("docker-detail-mount-source", index),
                    host_value,
                    actions.as_ref(),
                    path.clone().filter(|_| local).map(Destination::Host),
                    if path.is_none() {
                        String::new()
                    } else if local {
                        t!("Open in host files").into_owned()
                    } else {
                        t!("This Docker endpoint is not local to the SSH host.").into_owned()
                    },
                    cx,
                );
                let container_link = navigation_link(
                    ("docker-detail-mount-destination", index),
                    &destination,
                    actions.as_ref(),
                    mount_path(&mount["Destination"])
                        .filter(|_| running)
                        .map(|path| Destination::Container(Some(path))),
                    if running {
                        t!("Open in container files")
                    } else {
                        t!("The container is not running. Container files are unavailable.")
                    }
                    .into_owned(),
                    cx,
                );
                let mode = if mount["RW"] == true {
                    t!("Read/write")
                } else {
                    t!("Read-only")
                };
                let kind = match mount["Type"].as_str() {
                    Some("volume") => t!("Docker volume").into_owned(),
                    Some("bind") => t!("Bind mount").into_owned(),
                    _ => text_value(&mount["Type"]),
                };
                let color = if mount["RW"] == true {
                    cx.theme().success
                } else {
                    cx.theme().warning
                };
                section = section.child(
                    h_flex()
                        .id(("docker-detail-mount-row", index))
                        .test_support()
                        .gap_3()
                        .items_start()
                        .when(index > 0, |d| {
                            d.border_t_1()
                                .border_color(visual::subtle_divider(cx))
                                .pt_2()
                        })
                        .child(
                            v_flex()
                                .gap_1()
                                .flex_1()
                                .min_w_0()
                                .when(is_volume, |d| {
                                    d.child(selectable_detail(
                                        ("docker-volume-name", index),
                                        &source,
                                        cx,
                                    ))
                                })
                                .when(!is_volume || path.is_some(), |d| d.child(host_link))
                                .child(
                                    h_flex()
                                        .items_start()
                                        .gap_2()
                                        .text_color(cx.theme().muted_foreground)
                                        .child("↳")
                                        .child(container_link.flex_1()),
                                ),
                        )
                        .child(
                            v_flex()
                                .gap_1()
                                .items_end()
                                .text_xs()
                                .flex_none()
                                .child(div().text_color(cx.theme().muted_foreground).child(kind))
                                .child(
                                    div()
                                        .px_2()
                                        .rounded_md()
                                        .bg(color.opacity(0.13))
                                        .child(mode),
                                ),
                        ),
                );
            }
            content = content.child(section);
        }
        let image_card = visual::detail_section(cx).gap_2().child(
            Button::new("docker-image-details")
                .small()
                .ghost()
                .icon(if layout.image {
                    IconName::ChevronDown
                } else {
                    IconName::ChevronRight
                })
                .label(t!("Image information"))
                .on_click(move |_, w, cx| {
                    toggles.update(cx, |s, _| s.image = !s.image);
                    w.refresh();
                }),
        );
        if !layout.image {
            return content.child(image_card);
        }
        content.child(
            image_card
                .id("docker-image-fields")
                .test_support()
                .child(engine_detail_row(
                    t!("Image ID"),
                    selectable_detail(
                        "docker-detail-image-id",
                        &text_value(&container["image_id"]),
                        cx,
                    ),
                    cx,
                ))
                .child(engine_detail_row(
                    t!("Registry digests"),
                    selectable_detail(
                        "docker-detail-image-digests",
                        &array_text(&image["digests"]),
                        cx,
                    ),
                    cx,
                ))
                .child(engine_detail_row(
                    t!("Local tags"),
                    selectable_detail("docker-detail-image-tags", &array_text(&image["tags"]), cx),
                    cx,
                ))
                .child(engine_detail_row(
                    t!("Platform"),
                    div().child(format!(
                        "{}/{}",
                        text_value(&image["os"]),
                        text_value(&image["arch"])
                    )),
                    cx,
                )),
        )
    }

    fn open_compose_project(&self, name: &str, window: &mut Window, cx: &mut Context<Self>) {
        let mut rows = self.rows.iter().filter(|row| row.project == name);
        let Some(first) = rows.next() else { return };
        let Some(target) = self.target(&first.container) else {
            return;
        };
        let mut project = Project {
            target,
            name: name.into(),
            engine_label: self.instances[self.active].1.label(),
            files: first.files.clone(),
            services: Default::default(),
        };
        let mut consistent = true;
        for row in std::iter::once(first).chain(rows) {
            consistent &= row.files == project.files && !row.service.is_empty();
            project
                .services
                .entry(row.service.clone())
                .or_default()
                .containers
                .push(row.container.clone());
        }
        let actionable = consistent && project.files.usable();
        let parent = cx.entity().downgrade();
        window.open_dialog(cx, move |dialog, window, _| {
            let dialog = crate::overlay::panel(dialog);
            let height = (window.viewport_size().height.as_f32() - 160.).clamp(180., 560.);
            let project = project.clone();
            let parent = parent.clone();
            dialog
                .title(format!("Compose · {}", project.name))
                .width(px(720.))
                .content(move |body, _, cx| {
                    let start = project.services.values().any(|service| service.can_start());
                    let stop = project.services.values().any(|service| service.can_stop());
                    let mut content = v_flex()
                        .id("docker-compose-project")
                        .test_support()
                        .max_h(px(height))
                        .overflow_y_scroll()
                        .gap_2()
                        .p_2()
                        .child(field(
                            t!("Working directory"),
                            project.files.directory.clone(),
                            cx,
                        ))
                        .child(field(
                            t!("Compose files"),
                            project.files.config.replace(',', "\n"),
                            cx,
                        ))
                        .child(
                            h_flex()
                                .gap_2()
                                .child(compose_action(
                                    &project,
                                    &parent,
                                    None,
                                    true,
                                    actionable && start,
                                ))
                                .child(compose_action(
                                    &project,
                                    &parent,
                                    None,
                                    false,
                                    actionable && stop,
                                )),
                        )
                        .when(!actionable, |content| {
                            content.child(div().text_sm().child(t!(
                                "Compose configuration paths are missing or inconsistent."
                            )))
                        });
                    for (index, (name, service)) in project.services.iter().enumerate() {
                        let source = project.clone();
                        let service_name = name.clone();
                        content =
                            content.child(
                                group(name.clone(), cx)
                                    .child(div().text_sm().child(t!(
                                        "Running replicas: {running}/{total}",
                                        running = service.running(),
                                        total = service.containers.len()
                                    )))
                                    .children(service.containers.iter().map(|item| {
                                        div().text_xs().child(format!(
                                            "{} · {}",
                                            item.names,
                                            state_label(&item.state)
                                        ))
                                    }))
                                    .child(
                                        h_flex()
                                            .gap_2()
                                            .child(
                                                Button::new(("compose-service-logs", index))
                                                    .small()
                                                    .outline()
                                                    .label(t!("Logs"))
                                                    .disabled(!actionable)
                                                    .on_click(move |_, window, cx| {
                                                        if let Err(error) =
                                                            docker_session::compose_logs(
                                                                source.clone(),
                                                                service_name.clone(),
                                                                cx,
                                                            )
                                                        {
                                                            window.push_notification(
                                                                error.to_string(),
                                                                cx,
                                                            );
                                                        }
                                                    }),
                                            )
                                            .child(compose_action(
                                                &project,
                                                &parent,
                                                Some(name),
                                                true,
                                                actionable && service.can_start(),
                                            ))
                                            .child(compose_action(
                                                &project,
                                                &parent,
                                                Some(name),
                                                false,
                                                actionable && service.can_stop(),
                                            )),
                                    ),
                            );
                    }
                    body.child(content)
                })
        });
    }

    fn target(&self, container: &Container) -> Option<Target> {
        if self.elevated {
            return None;
        }
        let (engine, instance) = self.instances.get(self.active)?;
        Some(Target {
            host: self.host.clone(),
            terminal: self.terminal.clone(),
            engine: *engine,
            instance: instance.id.clone(),
            container: container.clone(),
        })
    }

    fn log_button(target: Option<Target>) -> Button {
        Button::new("docker-open-logs")
            .small()
            .tool_action(IconName::File, target.is_none())
            .label(t!("Logs"))
            .on_click(move |_, window, cx| {
                cx.stop_propagation();
                if let Some(target) = target.clone()
                    && let Err(error) = docker_session::logs(target, cx)
                {
                    window.push_notification(error.to_string(), cx);
                }
            })
    }

    fn request_lifecycle(
        &mut self,
        action: Lifecycle,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(detail) = action.confirmation() {
            let view = cx.entity().downgrade();
            let instance = self
                .instances
                .get(self.active)
                .map(|(_, info)| info.label())
                .unwrap_or_default();
            let description = format!(
                "{} · {} · {}",
                target.host.name, instance, target.container.names
            );
            window.open_alert_dialog(cx, move |alert, _, _| {
                let alert = crate::overlay::alert(alert);
                let view = view.clone();
                let target = target.clone();
                alert
                    .title(action.label())
                    .description(
                        v_flex()
                            .gap_1()
                            .child(description.clone())
                            .child(detail.clone()),
                    )
                    .button_props(
                        DialogButtonProps::default()
                            .show_cancel(true)
                            .cancel_text(t!("Cancel"))
                            .ok_text(action.label())
                            .ok_variant(ButtonVariant::Danger)
                            .on_ok(move |_, window, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.run_lifecycle(action, target.clone(), window, cx)
                                });
                                true
                            }),
                    )
            });
        } else {
            self.run_lifecycle(action, target, window, cx);
        }
    }

    fn run_lifecycle(
        &mut self,
        action: Lifecycle,
        target: Target,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.run_change(action.command(&target), window, cx);
    }

    fn run_change(&mut self, command: String, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.access.read(cx).elevated() {
            return;
        }
        let stream = self
            .terminal
            .read(cx)
            .session_writer()
            .and_then(|writer| writer.stream(command).ok());
        let Some(mut stream) = stream else {
            window.push_notification(t!("Docker requires an active SSH session."), cx);
            return;
        };
        self.busy = true;
        self.changing = true;
        self.request += 1;
        let request = self.request;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let mut output = Vec::new();
            let mut failure = None;
            while let Some(event) = stream.recv().await {
                match event {
                    Ok(bytes) => {
                        let remaining = (8 * 1024usize).saturating_sub(output.len());
                        output.extend_from_slice(&bytes[..bytes.len().min(remaining)]);
                    }
                    Err(error) => failure = Some(error.to_string()),
                }
            }
            let _ = view.update_in(cx, |this, window, cx| {
                if this.request != request {
                    return;
                }
                this.busy = false;
                this.changing = false;
                this.access.update(cx, |access, _| access.port_epoch += 1);
                if let Some(error) = failure {
                    let detail = String::from_utf8_lossy(&output);
                    window.push_notification(
                        if detail.trim().is_empty() {
                            error
                        } else {
                            detail.trim().to_owned()
                        },
                        cx,
                    );
                }
                this.refresh(window, cx);
            });
        })
        .detach();
    }

    fn summary_row(&self, row: &Summary, cx: &mut Context<Self>) -> AnyElement {
        let container = &row.container;
        let id = container.id.clone();
        let endpoints: Vec<_> = row
            .ports
            .split(", ")
            .filter(|port| port.contains("->"))
            .collect();
        let ports = match endpoints.as_slice() {
            [first, others @ ..] if !others.is_empty() => format!("{first} +{}", others.len()),
            [first] => first.to_string(),
            _ => "—".into(),
        };
        let target = self.target(container);
        let direct = target.clone();
        let menu_target = target.clone();
        let view = cx.entity().downgrade();
        let actions = Lifecycle::available(&container.state);
        let running = container.state == "running";
        let forward = self.forward.clone();
        let published = if running
            && self
                .instances
                .get(self.active)
                .is_some_and(|(_, instance)| {
                    instance.endpoint.is_empty() || instance.endpoint.starts_with("unix://")
                }) {
            crate::forward_target::published(&container.names, &row.ports)
        } else {
            Vec::new()
        };
        let details_id = id.clone();
        let files_target = self
            .instances
            .get(self.active)
            .map(|(engine, instance)| (*engine, instance.id.clone(), container.id.clone()));
        let open_files = self.open_files.clone();
        let [
            name_width,
            status_width,
            cpu_width,
            memory_width,
            image_width,
            port_width,
        ] = self.container_widths;
        let busy = self.busy;
        let has_menu = !busy
            && ((!actions.is_empty() && !self.elevated)
                || (!published.is_empty() && forward.is_some()));
        let context_id = id.clone();
        let right_id = id.clone();
        let owner = view.clone();
        let action_menu = move |menu: PopupMenu, _: &mut Window, _: &mut Context<PopupMenu>| {
            let menu = if let Some(open) = &forward {
                crate::forward_target::menu(menu, &published, open)
            } else {
                menu
            };
            if menu_target.is_none() {
                return menu;
            }
            actions.iter().copied().fold(menu, |menu, action| {
                let target = menu_target.clone();
                let view = view.clone();
                menu.item(
                    PopupMenuItem::new(action.label()).on_click(move |_, window, cx| {
                        if let Some(target) = target.clone() {
                            let view = view.clone();
                            window.defer(cx, move |window, cx| {
                                let _ = view.update(cx, |this, cx| {
                                    this.request_lifecycle(action, target, window, cx)
                                });
                            });
                        }
                    }),
                )
            })
        };
        h_flex()
            .id(SharedString::from(format!("docker-container-{id}")))
            .test_support()
            .h(px(36.))
            .flex_none()
            .items_center()
            .cursor_pointer()
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .map(|row| visual::list_row(row, self.selected.as_ref() == Some(&id), cx))
            .on_mouse_down(
                MouseButton::Right,
                cx.listener(move |this, _, window, cx| {
                    this.table_focus.focus(window, cx);
                    this.selected = Some(right_id.clone());
                    cx.notify();
                }),
            )
            .on_click(cx.listener(move |this, ev: &ClickEvent, window, cx| {
                this.table_focus.focus(window, cx);
                if !ev.standard_click() {
                    return;
                }
                this.selected = Some(id.clone());
                if visual::opens_row(ev) {
                    this.open_container_details(id.clone(), window, cx);
                }
                cx.notify();
            }))
            .child(
                v_flex()
                    .w(px(name_width))
                    .flex_none()
                    .pr_2()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .min_w_0()
                    .text_sm()
                    .child(div().truncate().child(container.names.clone()))
                    .when(
                        !row.service.is_empty() && row.service != container.names,
                        |cell| {
                            cell.child(
                                div()
                                    .truncate()
                                    .text_xs()
                                    .text_color(cx.theme().muted_foreground)
                                    .child(row.service.clone()),
                            )
                        },
                    ),
            )
            .child(
                h_flex()
                    .id(SharedString::from(format!(
                        "docker-status-{}",
                        container.id
                    )))
                    .w(px(status_width))
                    .flex_none()
                    .min_w_0()
                    .overflow_hidden()
                    .px_2()
                    .gap_1()
                    .text_sm()
                    .whitespace_nowrap()
                    .tooltip({
                        let status = container.status.clone();
                        move |_, cx| {
                            cx.new(|_| gpui_kit::component::tooltip::Tooltip::new(status.clone()))
                                .into()
                        }
                    })
                    .child(
                        div()
                            .flex_none()
                            .size(px(6.))
                            .rounded_full()
                            .bg(if running {
                                cx.theme().success
                            } else {
                                cx.theme().muted_foreground
                            }),
                    )
                    .child(div().flex_none().child(state_label(&container.state)))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .child(container.status.clone()),
                    ),
            )
            .child(self.samples.read(cx).cell(row, 2, cpu_width))
            .child(self.samples.read(cx).cell(row, 3, memory_width))
            .child(Self::table_cell(image_width, container.image.clone()))
            .child(Self::table_cell(port_width, ports))
            .child(
                h_flex()
                    .w(px(ACTION_WIDTH))
                    .flex_none()
                    .gap_1()
                    .px_2()
                    .child(
                        Button::new("docker-row-details")
                            .small()
                            .tool()
                            .label(t!("Details"))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.open_container_details(details_id.clone(), window, cx);
                            })),
                    )
                    .child(
                        Button::new(SharedString::from(format!(
                            "docker-row-files-{}",
                            container.id
                        )))
                        .small()
                        .tool_action(IconName::FolderOpen, !running || files_target.is_none())
                        .label(t!("Container files"))
                        .on_click(move |_, window, cx| {
                            cx.stop_propagation();
                            if let Some((engine, instance, container)) = &files_target {
                                open_files(
                                    *engine,
                                    instance.clone(),
                                    container.clone(),
                                    Destination::Container(None),
                                    window,
                                    cx,
                                );
                            }
                        }),
                    )
                    .child(Self::log_button(direct.clone()))
                    .child(
                        Button::new("docker-row-shell")
                            .small()
                            .tool()
                            .label(t!("Enter container"))
                            .disabled(!running || self.elevated)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(target) = direct.clone() {
                                    docker_session::enter(target, false, window, cx);
                                }
                            }),
                    )
                    .child(
                        Button::new("docker-row-shell-options")
                            .small()
                            .tool()
                            .icon(IconName::ChevronDown)
                            .tooltip(t!("Shell options"))
                            .disabled(!running || self.elevated)
                            .on_click(move |_, window, cx| {
                                cx.stop_propagation();
                                if let Some(target) = target.clone() {
                                    docker_session::enter(target, true, window, cx);
                                }
                            }),
                    )
                    .child(
                        Button::new("docker-row-more")
                            .small()
                            .tool()
                            .label("⋯")
                            .tooltip(t!("More"))
                            .disabled(!has_menu)
                            .dropdown_menu(action_menu.clone()),
                    ),
            )
            .context_menu(move |menu, window, cx| {
                if busy {
                    return menu;
                }
                let owner = owner.clone();
                let id = context_id.clone();
                let menu =
                    menu.item(PopupMenuItem::new(t!("Details")).on_click(move |_, w, cx| {
                        let id = id.clone();
                        let owner = owner.clone();
                        w.defer(cx, move |w, cx| {
                            let _ =
                                owner.update(cx, |this, cx| this.open_container_details(id, w, cx));
                        });
                    }));
                if has_menu {
                    action_menu(menu, window, cx)
                } else {
                    menu
                }
            })
            .into_any_element()
    }

    fn table_cell(width: f32, value: impl Into<SharedString>) -> Div {
        div()
            .w(px(width))
            .px_2()
            .flex_none()
            .truncate()
            .text_sm()
            .child(value.into())
    }

    fn header(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let labels = if self.show_images {
            vec![
                t!("Repository"),
                t!("Tag"),
                t!("Image ID"),
                t!("Digest"),
                t!("Size"),
            ]
        } else {
            vec![
                t!("Name"),
                t!("Status"),
                t!("CPU"),
                t!("Memory"),
                t!("Image"),
                t!("Ports"),
            ]
        };
        let widths = if self.show_images {
            self.image_widths.as_slice()
        } else {
            self.container_widths.as_slice()
        };
        h_flex()
            .id("docker-table-header")
            .test_support()
            .h(px(30.))
            .flex_none()
            .bg(visual::chrome(cx))
            .border_b_1()
            .border_color(visual::divider(cx))
            .on_drag_move(
                cx.listener(|this, drag: &DragMoveEvent<DockerColumnDrag>, _, cx| {
                    let index = drag.drag(cx).0;
                    let widths = if this.show_images {
                        this.image_widths.as_mut_slice()
                    } else {
                        this.container_widths.as_mut_slice()
                    };
                    if index < widths.len() {
                        let left: f32 = widths[..index].iter().sum();
                        widths[index] = ((drag.event.position.x - drag.bounds.left()).as_f32()
                            - left)
                            .clamp(72., 720.);
                        crate::columns::save(
                            if this.show_images {
                                "images"
                            } else {
                                "containers"
                            },
                            widths.to_vec(),
                        );
                        cx.notify();
                    }
                }),
            )
            .children(
                labels
                    .into_iter()
                    .zip(widths)
                    .enumerate()
                    .map(|(index, (label, &width))| {
                        h_flex()
                            .relative()
                            .h_full()
                            .w(px(width))
                            .flex_none()
                            .items_center()
                            .child(
                                div()
                                    .flex_1()
                                    .min_w_0()
                                    .px_2()
                                    .when(index == 0, |cell| cell.pl(px(visual::TOOL_CONTENT_LEFT)))
                                    .truncate()
                                    .text_xs()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(label)
                                    .id(("stats-sort", index))
                                    .when(!self.show_images && matches!(index, 2 | 3), |cell| {
                                        cell.cursor_pointer()
                                            .when_some(
                                                self.sort_resource.filter(|v| v.0 == index),
                                                |c, (_, desc)| {
                                                    c.child(if desc { " ↓" } else { " ↑" })
                                                },
                                            )
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.sort_resource = match this.sort_resource {
                                                    Some((i, true)) if i == index => {
                                                        Some((index, false))
                                                    }
                                                    Some((i, false)) if i == index => None,
                                                    _ => Some((index, true)),
                                                };
                                                cx.notify()
                                            }))
                                    }),
                            )
                            .child(
                                div()
                                    .id(("docker-column-divider", index))
                                    .test_support()
                                    .w(px(8.))
                                    .h_full()
                                    .flex_none()
                                    .cursor(CursorStyle::ResizeLeftRight)
                                    .on_click(cx.listener(
                                        move |this, ev: &gpui_kit::ClickEvent, _, cx| {
                                            if ev.click_count() != 2 {
                                                return;
                                            }
                                            if this.show_images {
                                                this.image_widths[index] = IMAGES_WIDTHS[index];
                                                crate::columns::save(
                                                    "images",
                                                    this.image_widths.to_vec(),
                                                );
                                            } else {
                                                this.container_widths[index] =
                                                    CONTAINERS_WIDTHS[index];
                                                crate::columns::save(
                                                    "containers",
                                                    this.container_widths.to_vec(),
                                                );
                                            }
                                            cx.notify();
                                        },
                                    ))
                                    .on_drag(DockerColumnDrag(index), |_, _, _, cx| {
                                        cx.new(|_| Empty)
                                    })
                                    .child(
                                        div()
                                            .ml(px(3.))
                                            .w(px(1.))
                                            .h_full()
                                            .bg(visual::subtle_divider(cx)),
                                    ),
                            )
                    }),
            )
            .child(Self::table_cell(
                if self.show_images { 100. } else { ACTION_WIDTH },
                t!("Actions"),
            ))
    }

    fn image_command(&self, verb: &str, argument: &str) -> Option<String> {
        let (engine, instance) = self.instances.get(self.active)?;
        let docker = engine.command();
        Some(format!(
            "set -e; test \"$({docker} info --format '{{{{.ID}}}}')\" = {}; {docker} image {verb} -- {}",
            shell_quote(&instance.id),
            shell_quote(argument)
        ))
    }

    fn import_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.busy || self.access.read(cx).elevated() {
            return;
        }
        let Some((engine, instance)) = self.instances.get(self.active) else {
            return;
        };
        let writer = self.terminal.read(cx).session_writer();
        let Some(writer) = writer else {
            window.push_notification(t!("Docker requires an active SSH session."), cx);
            return;
        };
        let docker = engine.command();
        let instance = shell_quote(&instance.id);
        let chooser = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: false,
            prompt: Some(t!("Select a Docker image archive").into()),
        });
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let Some(path) = chooser.await??.and_then(|paths| paths.into_iter().next()) else {
                    return Ok(false);
                };
                let metadata = std::fs::metadata(&path)?;
                ensure!(metadata.is_file() && metadata.len() > 0, "{}", t!("Choose a non-empty image archive."));
                let size = metadata.len();
                let command = format!(
                    "set -eu; test \"$({docker} info --format '{{{{.ID}}}}')\" = {instance}; archive=$(mktemp); trap 'rm -f -- \"$archive\"' EXIT; cat > \"$archive\"; test \"$(wc -c < \"$archive\")\" -eq {size}; {docker} image load --input \"$archive\""
                );
                let _ = view.update_in(cx, |this, _, cx| { this.changing = true; cx.notify(); });
                writer.exec_with_file(command, path)?.await??;
                Ok::<_, anyhow::Error>(true)
            }.await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.finish_image_transfer(result, t!("Image imported"), window, cx);
            });
        }).detach();
    }

    fn export_image(
        &mut self,
        reference: String,
        expected_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.access.read(cx).elevated() {
            return;
        }
        let Some(inspect) = self.image_command("inspect --format '{{.Id}}'", &reference) else {
            return;
        };
        let docker = self.instances[self.active].0.command();
        let changed = shell_quote(&t!("The image reference changed. Refresh and try again."));
        let check = format!(
            "identity=$({inspect}) || exit; if [ \"$identity\" != {} ]; then printf '%s\\n' {changed} >&2; exit 1; fi",
            shell_quote(&expected_id),
        );
        let name = format!("{}.tar", reference.replace(['/', ':', '@', '\\'], "_"));
        let input = cx.new(|cx| InputState::new(window, cx).default_value("/tmp"));
        let picker = cx.new(|_| ExportDirectory {
            store: self.store.clone(),
            host_id: self.host.id.clone(),
            terminal: self.terminal.clone(),
            input: input.clone(),
            folders: Vec::new(),
            error: None,
            loading: false,
            expanded: false,
            scroll: ScrollHandle::new(),
        });
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let field = input.clone();
            let view = view.clone();
            let save = format!("{docker} image save -- {}", shell_quote(&reference));
            let check = check.clone();
            let name = name.clone();
            alert
                .title(t!("Save image on server"))
                .description(
                    v_flex()
                        .gap_2()
                        .child(t!("Remote directory"))
                        .child(picker.clone())
                        .child(name.clone())
                        .child(t!("Download the archive from Files.")),
                )
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .cancel_text(t!("Cancel"))
                        .ok_text(t!("Export image"))
                        .on_ok(move |_, window, cx| {
                            let value = field.read(cx).value();
                            let dir = value.trim();
                            if !dir.starts_with('/') || dir.chars().any(char::is_control) {
                                window.push_notification(
                                    t!("Enter an absolute remote directory."),
                                    cx,
                                );
                                return false;
                            }
                            let dir = dir.trim_end_matches('/');
                            let dest = format!("{dir}/{name}");
                            let work = format!("{dir}/.wqshell-{}", uuid::Uuid::new_v4());
                            let cmd = format!(
                                "{check}; sh -c {} export {} {} {} {save}",
                                shell_quote(include_str!("docker_export.sh")),
                                shell_quote(&dest),
                                shell_quote(&work),
                                shell_quote(&t!("Archive already exists"))
                            );
                            let _ = view.update(cx, |this, cx| {
                                this.start_export(cmd, dest, work, window, cx);
                            });
                            true
                        }),
                )
        });
    }

    fn start_export(
        &mut self,
        command: String,
        dest: String,
        work: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.access.read(cx).elevated() {
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            window.push_notification(t!("Docker requires an active SSH session."), cx);
            return;
        };
        self.busy = true;
        self.export = Some((dest.clone(), String::new()));
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let mut stream = writer.stream_stdout(command)?;
                let mut output = Vec::new();
                let mut ready = false;
                while let Some(chunk) = stream.recv().await {
                    output.extend(chunk?);
                    if !ready && output.ends_with(b"ready\n") {
                        ready = true;
                        view.update_in(cx, |this, _, cx| {
                            this.export = Some((dest.clone(), work.clone()));
                            cx.notify();
                        })?;
                    }
                }
                ensure!(
                    output.ends_with(b"saved\n") || output.ends_with(b"stopped\n"),
                    "{}",
                    t!("Docker returned an empty image archive.")
                );
                Ok::<_, anyhow::Error>(output.ends_with(b"saved\n"))
            }
            .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.busy = false;
                this.export = None;
                let message = match result {
                    Ok(true) => {
                        let reveal = this.reveal_archive.clone();
                        let path = dest.clone();
                        window.defer(cx, move |window, cx| reveal(path, window, cx));
                        format!("{} · {dest}", t!("Image exported"))
                    }
                    Ok(false) => t!("Export stopped").to_string(),
                    Err(e) => format!("{} · {dest} · {e}", t!("Export image")),
                };
                window.push_notification(message, cx);
                cx.notify();
            });
        })
        .detach();
    }

    fn stop_export(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some((_, work)) = &self.export else {
            return;
        };
        if work.is_empty() {
            return;
        }
        let Some(writer) = self.terminal.read(cx).session_writer() else {
            window.push_notification(t!("Docker requires an active SSH session."), cx);
            return;
        };
        let reply = writer.exec(format!("rmdir {}", shell_quote(&format!("{work}/running"))));
        let work = work.clone();
        cx.spawn_in(window, async move |view, cx| {
            let result = async { reply?.await? }.await;
            if let Err(error) = result {
                let _ = view.update_in(cx, |this, window, cx| {
                    if this
                        .export
                        .as_ref()
                        .is_some_and(|(_, active)| active == &work)
                    {
                        window.push_notification(error.to_string(), cx);
                    }
                });
            }
        })
        .detach();
    }

    fn finish_image_transfer(
        &mut self,
        result: anyhow::Result<bool>,
        success: std::borrow::Cow<'static, str>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.busy = false;
        self.changing = false;
        match result {
            Ok(true) => {
                window.push_notification(success, cx);
                self.refresh(window, cx);
            }
            Ok(false) => cx.notify(),
            Err(error) => {
                window.push_notification(error.to_string(), cx);
                cx.notify();
            }
        }
    }

    fn pull_image(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("nginx:alpine"));
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, cx| {
            let alert = crate::overlay::alert(alert);
            let field = input.clone();
            let view = view.clone();
            alert
                .title(t!("Pull image"))
                .description(crate::dialog_input::field_input(
                    &input,
                    cx,
                    Input::new(&input).small(),
                ))
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .cancel_text(t!("Cancel"))
                        .ok_text(t!("Pull image"))
                        .on_ok(move |_, window, cx| {
                            let reference = field.read(cx).value().trim().to_owned();
                            if reference.is_empty()
                                || reference
                                    .chars()
                                    .any(|ch| ch.is_whitespace() || ch.is_control())
                            {
                                window.push_notification(t!("Enter a valid image reference."), cx);
                                return false;
                            }
                            let _ = view.update(cx, |this, cx| {
                                if let Some(command) = this.image_command("pull", &reference) {
                                    this.run_change(command, window, cx);
                                }
                            });
                            true
                        }),
                )
        });
    }

    fn delete_image(
        &mut self,
        reference: String,
        expected_id: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(command) = self.image_command("rm", &reference) else {
            return;
        };
        let Some(inspect) = self.image_command("inspect --format '{{.Id}}'", &reference) else {
            return;
        };
        let changed = shell_quote(&t!("The image reference changed. Refresh and try again."));
        let command = format!(
            "identity=$({inspect}) || exit; if [ \"$identity\" != {} ]; then printf '%s\\n' {changed} >&2; exit 1; fi; {command}",
            shell_quote(&expected_id),
        );
        let view = cx.entity().downgrade();
        window.open_alert_dialog(cx, move |alert, _, _| {
            let alert = crate::overlay::alert(alert);
            let view = view.clone();
            let command = command.clone();
            alert
                .title(t!("Delete image"))
                .description(reference.clone())
                .button_props(
                    DialogButtonProps::default()
                        .show_cancel(true)
                        .cancel_text(t!("Cancel"))
                        .ok_text(t!("Delete"))
                        .ok_variant(ButtonVariant::Danger)
                        .on_ok(move |_, window, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.run_change(command.clone(), window, cx)
                            });
                            true
                        }),
                )
        });
    }

    fn image_history(&mut self, id: String, window: &mut Window, cx: &mut Context<Self>) {
        let Some(command) = self.image_command("history --no-trunc --format '{{json .}}'", &id)
        else {
            return;
        };
        self.run(command, window, cx, move |_, output, window, cx| {
            let layers = output
                .lines()
                .map(serde_json::from_str::<Value>)
                .collect::<Result<Vec<_>, _>>()?;
            window.open_dialog(cx, move |dialog, window, _| {
                let dialog = crate::overlay::panel(dialog);
                let height = (window.viewport_size().height.as_f32() - 150.).clamp(180., 560.);
                let layers = layers.clone();
                dialog
                    .title(t!("Image layer history"))
                    .width(px(680.))
                    .content(move |body, _, cx| {
                        body.child(
                            v_flex()
                                .id("docker-layer-history")
                                .max_h(px(height))
                                .overflow_y_scroll()
                                .children(layers.iter().map(|layer| {
                                    v_flex()
                                        .gap_1()
                                        .p_2()
                                        .border_b_1()
                                        .border_color(visual::subtle_divider(cx))
                                        .child(
                                            div()
                                                .text_xs()
                                                .text_color(cx.theme().muted_foreground)
                                                .child(format!(
                                                    "{} · {}",
                                                    text_value(&layer["CreatedSince"]),
                                                    text_value(&layer["Size"])
                                                )),
                                        )
                                        .child(
                                            div().text_sm().child(text_value(&layer["CreatedBy"])),
                                        )
                                })),
                        )
                    })
            });
            Ok(())
        });
    }

    fn image_rows(&self, filter: &str, cx: &mut Context<Self>) -> Vec<AnyElement> {
        self.images
            .iter()
            .flatten()
            .filter(|row| row.matches_filter(filter))
            .enumerate()
            .map(|(index, row)| {
                let [repository, tag, id, digest, size] = self.image_widths;
                let short_id = row
                    .id
                    .strip_prefix("sha256:")
                    .and_then(|id| id.get(..12))
                    .unwrap_or(&row.id);
                let image_id = row.id.clone();
                let reference = if row.repository == "<none>" || row.tag == "<none>" {
                    row.id.clone()
                } else {
                    format!("{}:{}", row.repository, row.tag)
                };
                let view = cx.entity().downgrade();
                let elevated = self.elevated;
                let key = row.identity();
                let right = key.clone();
                let selected = self.selected_image.as_ref() == Some(&key);
                h_flex()
                    .id(("docker-image-row", index))
                    .test_support()
                    .map(|row| visual::list_row(row, selected, cx))
                    .on_mouse_down(
                        MouseButton::Right,
                        cx.listener(move |this, _, w, cx| {
                            this.table_focus.focus(w, cx);
                            this.selected_image = Some(right.clone());
                            cx.notify();
                        }),
                    )
                    .on_click(cx.listener(move |this, ev: &ClickEvent, w, cx| {
                        if !ev.standard_click() {
                            return;
                        }
                        this.table_focus.focus(w, cx);
                        this.selected_image = Some(key.clone());
                        if visual::opens_row(ev) && !this.busy {
                            this.image_history(key.0.clone(), w, cx);
                        }
                        cx.notify();
                    }))
                    .h(px(30.))
                    .flex_none()
                    .items_center()
                    .border_b_1()
                    .border_color(visual::subtle_divider(cx))
                    .child(
                        Self::table_cell(repository, row.repository.clone())
                            .pl(px(visual::TOOL_CONTENT_LEFT)),
                    )
                    .child(Self::table_cell(tag, row.tag.clone()))
                    .child(Self::table_cell(id, short_id.to_owned()))
                    .child(Self::table_cell(digest, row.digest.clone()))
                    .child(Self::table_cell(size, row.size.clone()))
                    .child(
                        h_flex().w(px(100.)).flex_none().child(
                            Button::new(("docker-image-more", index))
                                .small()
                                .tool()
                                .label("⋯")
                                .tooltip(t!("More"))
                                .disabled(self.busy)
                                .dropdown_menu(move |menu, _, _| {
                                    let history_view = view.clone();
                                    let delete_view = view.clone();
                                    let export_view = view.clone();
                                    let export_reference = reference.clone();
                                    let export_id = image_id.clone();
                                    let id = image_id.clone();
                                    let reference = reference.clone();
                                    let delete_id = image_id.clone();
                                    let menu = menu.item(
                                        PopupMenuItem::new(t!("Image layer history")).on_click(
                                            move |_, window, cx| {
                                                let view = history_view.clone();
                                                let id = id.clone();
                                                window.defer(cx, move |window, cx| {
                                                    let _ = view.update(cx, |this, cx| {
                                                        this.image_history(id, window, cx)
                                                    });
                                                });
                                            },
                                        ),
                                    );
                                    if elevated {
                                        return menu;
                                    }
                                    menu.item(PopupMenuItem::new(t!("Export image")).on_click(
                                        move |_, window, cx| {
                                            let view = export_view.clone();
                                            let reference = export_reference.clone();
                                            let id = export_id.clone();
                                            window.defer(cx, move |window, cx| {
                                                let _ = view.update(cx, |this, cx| {
                                                    this.export_image(reference, id, window, cx)
                                                });
                                            });
                                        },
                                    ))
                                    .item(
                                        PopupMenuItem::new(t!("Delete image")).on_click(
                                            move |_, window, cx| {
                                                let view = delete_view.clone();
                                                let id = delete_id.clone();
                                                let reference = reference.clone();
                                                window.defer(cx, move |window, cx| {
                                                    let _ = view.update(cx, |this, cx| {
                                                        this.delete_image(reference, id, window, cx)
                                                    });
                                                });
                                            },
                                        ),
                                    )
                                }),
                        ),
                    )
                    .into_any_element()
            })
            .collect()
    }
}

fn compose_action(
    project: &Project,
    parent: &WeakEntity<DockerOverview>,
    service: Option<&str>,
    start: bool,
    enabled: bool,
) -> Button {
    let label = match (start, service.is_some()) {
        (true, true) => t!("Start service"),
        (false, true) => t!("Stop service"),
        (true, false) => t!("Start project"),
        (false, false) => t!("Stop project"),
    };
    let project = project.clone();
    let parent = parent.clone();
    let service = service.map(str::to_owned);
    let id = format!(
        "compose-{}-{}",
        if start { "start" } else { "stop" },
        service.as_deref().unwrap_or("project")
    );
    Button::new(SharedString::from(id))
        .small()
        .outline()
        .label(label.clone())
        .disabled(!enabled)
        .on_click(move |_, window, cx| {
            let project = project.clone();
            let parent = parent.clone();
            let label = label.clone();
            let service = service.clone();
            let services = service.clone().unwrap_or_else(|| {
                project
                    .services
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>()
                    .join(", ")
            });
            let description = format!(
                "{} · {}\n{} · {}",
                project.target.host.name, project.engine_label, project.name, services
            );
            window.open_alert_dialog(cx, move |alert, _, _| {
                let alert = crate::overlay::alert(alert);
                let parent = parent.clone();
                let command = project.command(
                    if start { "start" } else { "stop" },
                    service.as_deref(),
                    &[],
                );
                alert
                    .title(label.clone())
                    .description(description.clone())
                    .button_props(
                        DialogButtonProps::default()
                            .show_cancel(true)
                            .cancel_text(t!("Cancel"))
                            .ok_text(label.clone())
                            .on_ok(move |_, window, cx| {
                                let parent = parent.clone();
                                let command = command.clone();
                                // Dismiss the project snapshot after the confirmation closes.
                                window.defer(cx, move |window, cx| {
                                    window.close_dialog(cx);
                                    let _ = parent.update(cx, |this, cx| {
                                        this.run_change(command, window, cx)
                                    });
                                });
                                true
                            }),
                    )
            });
        })
}

impl Render for DockerOverview {
    fn render(&mut self, w: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        if !self.show_images
            && self.rows.iter().any(|r| r.container.state == "running")
            && let Some((engine, info)) = self.instances.get(self.active)
        {
            resources::Samples::poll(
                &self.samples,
                &self.access,
                resources::Source {
                    engine: *engine,
                    instance: info.id.clone(),
                    local: false,
                    id: None,
                    elevated: self.elevated,
                },
                w,
                cx,
            );
        }
        let target = cx.entity().downgrade();
        let instances = self.instances.clone();
        let instance = self
            .instances
            .get(self.active)
            .map(|(_, instance)| instance);
        let label = instance
            .map(Instance::label)
            .unwrap_or_else(|| t!("Docker").into_owned());
        let filter = self.search.read(cx).value().to_lowercase();
        let visible_image = self
            .selected_image
            .as_ref()
            .and_then(|key| {
                self.images
                    .iter()
                    .flatten()
                    .find(|r| r.identity() == *key && r.matches_filter(&filter))
            })
            .map(|r| r.id.clone());
        let mut visible_selection = None;
        let mut rows = if self.show_images {
            self.image_rows(&filter, cx)
        } else {
            Vec::new()
        };
        if !self.show_images {
            let mut previous_project = None;
            let mut ordered = self.rows.iter().collect::<Vec<_>>();
            if let Some((column, desc)) = self.sort_resource {
                let samples = self.samples.read(cx);
                ordered.sort_by(|a, b| {
                    match (samples.value(a, column), samples.value(b, column)) {
                        (Some(a), Some(b)) => {
                            if desc {
                                b.total_cmp(&a)
                            } else {
                                a.total_cmp(&b)
                            }
                        }
                        (Some(_), None) => std::cmp::Ordering::Less,
                        (None, Some(_)) => std::cmp::Ordering::Greater,
                        _ => std::cmp::Ordering::Equal,
                    }
                });
            }
            for row in ordered {
                if self.running_only && row.container.state != "running" {
                    continue;
                }
                if ![
                    &row.container.names,
                    &row.container.image,
                    &row.project,
                    &row.service,
                    &row.ports,
                ]
                .iter()
                .any(|value| value.to_lowercase().contains(&filter))
                {
                    continue;
                }
                if self.sort_resource.is_none()
                    && !row.project.is_empty()
                    && previous_project != Some(row.project.as_str())
                {
                    let project = row.project.clone();
                    rows.push(
                        h_flex()
                            .id(SharedString::from(format!("compose-project-{project}")))
                            .test_support()
                            .p_2()
                            .gap_2()
                            .cursor_pointer()
                            .text_xs()
                            .font_weight(FontWeight::SEMIBOLD)
                            .bg(visual::sidebar(cx))
                            .hover(|row| row.bg(visual::hover(cx)))
                            .child(project.clone())
                            .child(Icon::new(IconName::ChevronRight).xsmall())
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_compose_project(&project, window, cx)
                            }))
                            .into_any_element(),
                    );
                }
                previous_project = Some(&row.project);
                if self.selected.as_ref() == Some(&row.container.id) {
                    visible_selection = self.selected.clone();
                }
                rows.push(self.summary_row(row, cx));
            }
        }
        if rows.is_empty() && (self.busy || (instance.is_some() && self.error.is_none())) {
            let message = if self.busy {
                t!("Loading Docker information")
            } else if self.show_images {
                t!("No images found.")
            } else {
                t!("No containers found.")
            };
            rows.push(
                div()
                    .p_3()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .text_sm()
                    .text_color(cx.theme().muted_foreground)
                    .child(message)
                    .into_any_element(),
            );
        }
        let counts = state_counts(&self.rows);
        let total_width: f32 = if self.show_images {
            self.image_widths.iter().sum::<f32>() + 100.
        } else {
            self.container_widths.iter().sum::<f32>() + ACTION_WIDTH
        };
        v_flex()
            .id("docker-overview")
            .test_support()
            .size_full()
            .min_h_0()
            .overflow_hidden()
            .child(
                h_flex()
                    .pr_2()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .gap_2()
                    .h(px(40.))
                    .flex_none()
                    .bg(visual::chrome(cx))
                    .border_b_1()
                    .border_color(visual::divider(cx))
                    .child(if self.instances.len() > 1 {
                        Button::new("docker-instance-picker")
                            .small()
                            .outline()
                            .label(label)
                            .disabled(self.busy)
                            .dropdown_menu(move |menu, _, _| {
                                instances.iter().enumerate().fold(
                                    menu,
                                    |menu, (index, (_, info))| {
                                        let target = target.clone();
                                        menu.item(
                                            PopupMenuItem::new(format!(
                                                "{} · {}",
                                                info.label(),
                                                info.context
                                            ))
                                            .on_click(move |_, window, cx| {
                                                let _ = target.update(cx, |this, cx| {
                                                    this.load_list(
                                                        index,
                                                        index == this.active,
                                                        window,
                                                        cx,
                                                    )
                                                });
                                            }),
                                        )
                                    },
                                )
                            })
                            .into_any_element()
                    } else {
                        div()
                            .text_sm()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child(label)
                            .into_any_element()
                    })
                    .child(
                        h_flex()
                            .id("docker-state-counts")
                            .test_support()
                            .flex_1()
                            .min_w_0()
                            .gap_2()
                            .text_xs()
                            .text_color(cx.theme().muted_foreground)
                            .when(self.rows_loaded, |counts_row| {
                                counts_row.children(
                                    [t!("Running"), t!("Stopped"), t!("Paused")]
                                        .into_iter()
                                        .zip(counts)
                                        .map(|(label, count)| {
                                            div().child(format!("{label} {count}"))
                                        }),
                                )
                            }),
                    )
                    .when(
                        self.elevated || self.system_access.is_some_and(SystemAccess::needs_sudo),
                        |row| row.child(docker::sudo_button(&self.access, self.busy, cx)),
                    )
                    .child(
                        Button::new("docker-instance-details")
                            .small()
                            .tool_action(IconName::Info, instance.is_none())
                            .label(t!("Engine details"))
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.open_engine_details(window, cx)
                            })),
                    )
                    .child(
                        Button::new("docker-overview-refresh")
                            .small()
                            .tool_action(IconName::RefreshCw, self.busy)
                            .label(t!("Refresh"))
                            .on_click(cx.listener(|this, _, window, cx| this.refresh(window, cx))),
                    ),
            )
            .when_some(self.export.clone(), |view, (dest, work)| {
                view.child(
                    h_flex()
                        .pr_2()
                        .pl(px(visual::TOOL_CONTENT_LEFT))
                        .py_1()
                        .gap_2()
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .truncate()
                                .child(format!("{} · {dest}", t!("Export image"))),
                        )
                        .child(
                            Button::new("docker-stop-export")
                                .small()
                                .label(t!("Stop export"))
                                .disabled(work.is_empty())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.stop_export(window, cx)),
                                ),
                        ),
                )
            })
            .when(self.changing, |view| {
                view.child(
                    div()
                        .pr_2()
                        .pl(px(visual::TOOL_CONTENT_LEFT))
                        .py_1()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(t!("Docker operation in progress")),
                )
            })
            .when(self.elevated, |view| {
                view.child(
                    div()
                        .pr_2()
                        .pl(px(visual::TOOL_CONTENT_LEFT))
                        .py_1()
                        .text_xs()
                        .child(t!("System Docker · sudo inspection")),
                )
            })
            .when_some(
                self.system_access
                    .and_then(SystemAccess::group_hint)
                    .filter(|_| !self.elevated),
                |view, hint| {
                    view.child(
                        div()
                            .pr_2()
                            .pl(px(visual::TOOL_CONTENT_LEFT))
                            .py_1()
                            .text_xs()
                            .child(hint),
                    )
                },
            )
            .when_some(
                self.access
                    .read(cx)
                    .error
                    .clone()
                    .or_else(|| self.error.clone()),
                |view, error| {
                    view.child(
                        div()
                            .pr_2()
                            .pl(px(visual::TOOL_CONTENT_LEFT))
                            .py_1()
                            .text_sm()
                            .text_color(cx.theme().danger)
                            .child(error),
                    )
                },
            )
            .child(
                h_flex()
                    .p_2()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .gap_1()
                    .flex_none()
                    .child(
                        Button::new("docker-list-containers")
                            .small()
                            .h(px(32.))
                            .outline()
                            .label(t!("Containers"))
                            .disabled(self.busy)
                            .when(!self.show_images, |button| button.primary())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_list(false, window, cx)
                            })),
                    )
                    .child(
                        Button::new("docker-list-images")
                            .small()
                            .h(px(32.))
                            .outline()
                            .label(t!("Images"))
                            .disabled(self.busy || instance.is_none())
                            .when(self.show_images, |button| button.primary())
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.switch_list(true, window, cx)
                            })),
                    )
                    .child(
                        crate::dialog_input::tool_search(
                            &self.search,
                            "docker-container-search",
                            cx,
                        )
                        .w(px(280.))
                        .min_w_0(),
                    )
                    .when(self.show_images && !self.elevated, |row| {
                        row.child(
                            Button::new("docker-pull-image")
                                .small()
                                .h(px(32.))
                                .outline()
                                .label(t!("Pull image"))
                                .disabled(self.busy || instance.is_none())
                                .on_click(
                                    cx.listener(|this, _, window, cx| this.pull_image(window, cx)),
                                ),
                        )
                        .child(
                            Button::new("docker-import-image")
                                .small()
                                .h(px(32.))
                                .outline()
                                .label(t!("Import image"))
                                .disabled(self.busy || instance.is_none())
                                .on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.import_image(window, cx)
                                    }),
                                ),
                        )
                    })
                    .when(!self.show_images, |row| {
                        row.child(
                            Button::new("docker-show-all")
                                .small()
                                .h(px(32.))
                                .outline()
                                .label(t!("All"))
                                .when(!self.running_only, |button| button.primary())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.running_only = false;
                                    cx.notify();
                                })),
                        )
                        .child(
                            Button::new("docker-show-running")
                                .small()
                                .h(px(32.))
                                .outline()
                                .label(t!("Running"))
                                .when(self.running_only, |button| button.primary())
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.running_only = true;
                                    cx.notify();
                                })),
                        )
                    }),
            )
            .child(
                v_flex()
                    .id("docker-table")
                    .track_focus(&self.table_focus)
                    .on_key_down(cx.listener(move |this, ev: &KeyDownEvent, window, cx| {
                        if ev.keystroke.modifiers != Modifiers::default()
                            || !this.table_focus.is_focused(window)
                            || ev.is_held
                        {
                            return;
                        }
                        match ev.keystroke.key.as_str() {
                            "escape" => {
                                if this.show_images {
                                    this.selected_image = None;
                                } else {
                                    this.selected = None;
                                }
                                cx.notify();
                            }
                            "enter" if this.show_images && !this.busy => {
                                if let Some(id) = visible_image.clone() {
                                    this.image_history(id, window, cx);
                                }
                            }
                            "enter" if !this.show_images => {
                                if let Some(id) = visible_selection.clone() {
                                    this.open_container_details(id, window, cx);
                                }
                            }
                            _ => return,
                        }
                        cx.stop_propagation();
                    }))
                    .test_support()
                    .w_full()
                    .flex_1()
                    .min_h_0()
                    .overflow_x_scroll()
                    .restrict_scroll_to_axis()
                    .child(
                        v_flex()
                            .w_full()
                            .min_w(px(total_width))
                            .h_full()
                            .min_h_0()
                            .child(self.header(cx))
                            .child(file_scroll_pane(
                                "docker-container-list",
                                &self.list_scroll,
                                v_flex().children(rows),
                            )),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, process::Command, rc::Rc};

    use gpui_kit::component::Root;
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{
        AppContext as _, Context, Entity, IntoElement, ParentElement as _, Render, Styled as _,
        TestAppContext, Window, div, px, size,
    };

    struct DialogHarness(Entity<DockerOverview>);

    impl Render for DialogHarness {
        fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
            div().size_full().child(self.0.clone())
        }
    }
    use serde_json::{Value, json};

    use super::{
        DockerOverview, Engine, ImageRow, SUMMARY_TEMPLATE, Terminal, details_command,
        discover_command, image_list_command, parse_instances, parse_summaries, port_bindings,
        restart_policy, state_counts,
    };

    fn instance() -> String {
        [
            "current",
            r#"{"id":"test","server":"28.0","driver":"overlay2","root":"/home/user/.local/share/docker","running":1,"stopped":0,"paused":0,"security":["name=rootless"],"registry":{"Mirrors":["https://mirror.example/","https://backup.example/"]}}"#,
            "rootless", "unix:///run/user/1000/docker.sock", "28.0", "active", "enabled", "yes", "",
        ].join("\0")
    }

    fn rows() -> String {
        [
            r#"{"ID":"container-id","Names":"web","Image":"nginx:alpine","Status":"Up 2 hours","State":"running","Ports":"127.0.0.1:8080->80/tcp"}"#,
            r#""deploy""#,
            r#""web""#,
            r#""/srv/deploy""#,
            r#""/srv/deploy/compose.yaml""#,
        ].join("\t")
    }

    #[cfg(unix)]
    #[test]
    fn discovers_user_docker_without_login_profile() {
        use std::os::unix::fs::PermissionsExt as _;

        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        std::fs::create_dir(&bin).unwrap();
        let executable = bin.join("docker");
        std::fs::write(&executable, r#"#!/bin/sh
case "$1" in
  --context)
    [ "$2" = rootless ] && [ -z "${DOCKER_HOST:-}" ] && [ -z "${DOCKER_CONTEXT:-}" ] || exit 1
    shift 2
    ;;
  context)
    printf 'unix:///custom/runtime/docker.sock\n'
    exit
    ;;
  *) exit 1 ;;
esac
case "$1" in
  info) printf '%s\n' '{"id":"user-daemon","server":"29.1","driver":"overlay2","root":"/home/user/.local/share/docker","security":["name=rootless"]}' ;;
  version) printf '29.1\n' ;;
  *) exit 1 ;;
esac
"#).unwrap();
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
        let result = Command::new("/bin/sh")
            .args(["-c", &discover_command(false)])
            .env("HOME", home.path())
            .env("PATH", "/usr/bin:/bin")
            .env("DOCKER_HOST", "unix:///unavailable/docker.sock")
            .env("DOCKER_CONTEXT", "unavailable")
            .output()
            .unwrap();
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let instances = parse_instances(&String::from_utf8(result.stdout).unwrap()).unwrap();
        assert_eq!(instances.len(), 1);
        assert_eq!(instances[0].0, Engine::RootlessContext);
        assert!(instances[0].1.rootless());
        assert_eq!(
            instances[0].1.endpoint,
            "unix:///custom/runtime/docker.sock"
        );
    }

    #[cfg(unix)]
    #[test]
    fn export_directory_lists_only_folders_and_quotes_paths() {
        let dir = tempfile::tempdir().unwrap();
        let base = dir.path().join("user's folder");
        std::fs::create_dir(&base).unwrap();
        std::fs::create_dir(base.join("镜像 1")).unwrap();
        std::fs::create_dir(base.join(".hidden")).unwrap();
        std::fs::write(base.join("file.tar"), b"file").unwrap();
        let output = Command::new("sh")
            .arg("-c")
            .arg(super::folder_listing(base.to_str().unwrap()))
            .output()
            .unwrap();
        assert!(output.status.success());
        assert_eq!(output.stdout, "镜像 1\0.hidden\0".as_bytes());
    }

    #[cfg(unix)]
    #[test]
    fn archive_export_publishes_only_complete_transfers() {
        let dir = tempfile::tempdir().unwrap();
        let dest = dir.path().join("my image.tar");
        let work = dir.path().join(".staging");
        let run = |script: &str| {
            Command::new("sh")
                .args(["-c", include_str!("docker_export.sh"), "export"])
                .arg(&dest)
                .arg(&work)
                .args(["exists", "sh", "-c", script])
                .output()
                .unwrap()
        };
        assert!(!run("printf partial; exit 2").status.success());
        assert!(!dest.exists() && !work.exists());
        let stop = run(&format!("rmdir '{}/running'; exec sleep 5", work.display()));
        assert!(String::from_utf8_lossy(&stop.stdout).contains("stopped"));
        assert!(!dest.exists() && !work.exists());
        assert!(run("printf original").status.success());
        assert!(!run("printf replacement").status.success());
        assert_eq!(std::fs::read(dest).unwrap(), b"original");
        assert!(!work.exists());
    }

    #[test]
    fn lifecycle_actions_follow_container_state() {
        use super::Lifecycle;
        use super::Lifecycle::*;
        assert_eq!(Lifecycle::available("running"), &[Stop, Restart, Pause]);
        assert_eq!(Lifecycle::available("paused"), &[Resume]);
        assert_eq!(Lifecycle::available("exited"), &[Start, Delete]);
        assert!(Lifecycle::available("restarting").is_empty());
        assert!(Stop.confirmation().is_some());
        assert!(Restart.confirmation().is_some());
        assert!(Delete.confirmation().is_some());
        assert!(Start.confirmation().is_none());
    }

    #[test]
    fn docker_status_parses_into_grouped_rows_and_port_bindings() {
        let instances = parse_instances(&instance()).unwrap();
        assert!(instances[0].1.rootless());
        assert_eq!(instances[0].1.linger, "yes");
        let sample = rows();
        let states = [
            sample.clone(),
            sample.replace("running", "paused"),
            sample.replace("running", "exited"),
        ]
        .join("\n");
        assert_eq!(state_counts(&parse_summaries(&states).unwrap()), [1, 1, 1]);
        let rows = parse_summaries(&sample).unwrap();
        assert_eq!(rows[0].project, "deploy");
        assert_eq!(rows[0].service, "web");
        assert_eq!(super::format_duration(3661), "01:01:01");
        assert!(super::uptime(&json!("0001-01-01T00:00:00Z")).is_none());
        let ports = port_bindings(&json!({
            "80/tcp": [{"HostIp": "::1", "HostPort": "8080"}],
            "53/udp": null
        }));
        assert!(ports.contains(&(Some("[::1]:8080".into()), "80".into(), "TCP".into())));
        assert!(ports.contains(&(None, "53".into(), "UDP".into())));
        assert!(
            restart_policy(&json!({"Name":"on-failure","MaximumRetryCount":3})).0 == "on-failure:3"
        );
    }

    #[test]
    #[ignore = "requires a local Docker daemon and the debian:trixie-slim image"]
    fn docker_cli_returns_instance_summary_and_selected_details() {
        struct Fixture(String);
        impl Drop for Fixture {
            fn drop(&mut self) {
                let _ = Command::new("docker").args(["stop", &self.0]).output();
            }
        }
        let started = Command::new("docker")
            .args([
                "run",
                "--rm",
                "-d",
                "--pull=never",
                "--stop-timeout",
                "1",
                "--label",
                "com.docker.compose.project=wqshell-fixture",
                "--label",
                "com.docker.compose.service=web",
                "--label",
                "com.docker.compose.project.working_dir=/srv/wqshell-fixture",
                "--label",
                "com.docker.compose.project.config_files=/srv/wqshell-fixture/compose.yaml",
                "--env",
                "WQSHELL_FIXTURE_SECRET=never-export-this-value",
                "--restart",
                "no",
                "-p",
                "127.0.0.1::80",
                "debian:trixie-slim",
                "sleep",
                "60",
            ])
            .output()
            .unwrap();
        assert!(
            started.status.success(),
            "{}",
            String::from_utf8_lossy(&started.stderr)
        );
        let fixture = Fixture(String::from_utf8(started.stdout).unwrap().trim().into());
        let shell = |command: &str| {
            let result = Command::new("bash").args(["-c", command]).output().unwrap();
            assert!(
                result.status.success(),
                "{}",
                String::from_utf8_lossy(&result.stderr)
            );
            String::from_utf8(result.stdout).unwrap()
        };
        let instances = parse_instances(&shell(&discover_command(false))).unwrap();
        let instance = &instances[0].1;
        let summaries = parse_summaries(&shell(
            &Engine::Current.containers_command(SUMMARY_TEMPLATE),
        ))
        .unwrap();
        let row = summaries
            .iter()
            .find(|row| row.container.id == fixture.0)
            .unwrap();
        for id in [None, Some(fixture.0.clone())] {
            let src = super::resources::Source {
                engine: Engine::Current,
                instance: instance.id.clone(),
                local: true,
                elevated: false,
                id,
            };
            assert!(
                shell(&src.command())
                    .lines()
                    .filter_map(super::resources::parse)
                    .any(|(id, _)| id == fixture.0)
            );
        }
        assert_eq!(row.project, "wqshell-fixture");
        assert_eq!(row.files.directory, "/srv/wqshell-fixture");
        assert_eq!(row.files.config, "/srv/wqshell-fixture/compose.yaml");
        assert!(!row.ports.is_empty());
        let out = shell(&details_command(Engine::Current, &instance.id, &fixture.0));
        assert!(!out.contains("never-export-this-value"));
        let details: Vec<Value> = out
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert_eq!(details[0]["state"], "running");
        assert!(port_bindings(&details[0]["ports"]).iter().any(|port| {
            port.0
                .as_deref()
                .is_some_and(|s| s.starts_with("127.0.0.1:"))
        }));
        assert!(details[1]["arch"].is_string());
        let images = shell(&image_list_command(Engine::Current, &instance.id));
        let images: Vec<ImageRow> = images
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        assert!(
            images
                .iter()
                .any(|row| row.repository == "debian" && row.tag == "trixie-slim")
        );
    }

    #[gpui_kit::test]
    fn inspection_links_open_exact_mounts_and_ports(cx: &mut TestAppContext) {
        use super::{Destination, InspectionActions};
        use gpui_kit::component::Root;
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(1024.), px(900.)), |w, cx| {
            Root::new(cx.new(|_| Blank), w, cx)
        });
        struct Blank;
        impl Render for Blank {
            fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
                div()
            }
        }
        let opened = Rc::new(std::cell::RefCell::new(Vec::new()));
        let received = opened.clone();
        let mut actions = InspectionActions {
            engine: Engine::Current,
            instance: "test".into(),
            id: "fixture".into(),
            local: true,
            elevated: false,
            target: None,
            forward: Some(Rc::new(|_, _, _, _| {})),
            open: Rc::new(move |_, _, _, dest, _, _| received.borrow_mut().push(dest)),
        };
        let data = json!({"name":"/example","state":"running",
            "ports":{"80/tcp":[{"HostIp":"127.0.0.1","HostPort":"8080"}]},
            "mounts":[{"Type":"bind","Source":"/srv/example.conf","Destination":"/etc/example.conf"},
                      {"Type":"volume","Name":"db","Source":"/srv/volumes/db/_data","Destination":"/data"}]});
        assert!(actions.binding(&data, "[::]:1234", "53", "UDP").is_some());
        actions.local = false;
        assert!(
            actions
                .binding(&data, "127.0.0.1:8080", "80", "TCP")
                .is_none()
        );
        actions.local = true;
        for (key, i) in [
            ("docker-detail-mount-source", 0usize),
            ("docker-detail-mount-destination", 0),
            ("docker-detail-mount-source", 1),
            ("docker-detail-ports", 0),
        ] {
            let actions = actions.clone();
            let data = Rc::new((data.clone(), Value::Null));
            cx.update_window(handle.into(), |_, w, cx| {
                super::inspection_dialog(w, cx, move |_| {
                    Some(Some((data.clone(), Some(actions.clone()))))
                });
                w.render_frame(cx);
                if key != "docker-detail-ports" {
                    w.scroll(
                        "docker-container-details",
                        gpui_kit::ScrollDelta::Lines(gpui_kit::point(0., -50.)),
                        cx,
                    );
                    w.render_frame(cx);
                }
                assert!(w.find((key, i)).visible());
                if key == "docker-detail-mount-source" && i == 0 {
                    let center = w.find((key, i)).bounds().center();
                    w.drag(center, gpui_kit::point(center.x + px(36.), center.y), cx);
                    w.render_frame(cx);
                    assert!(w.find("docker-inspection").visible());
                    assert!(opened.borrow().is_empty());
                }
                w.click((key, i), cx);
                w.render_frame(cx);
                assert!(w.try_find("docker-inspection").is_none(), "{key}");
            })
            .unwrap();
        }
        let draft = Rc::new(std::cell::RefCell::new(None));
        let result = draft.clone();
        actions.forward = Some(Rc::new(move |target, http, _, _| {
            result.replace(Some((target, http)));
        }));
        let data = Rc::new((data, Value::Null));
        cx.update_window(handle.into(), |_, w, cx| {
            super::inspection_dialog(w, cx, move |_| {
                Some(Some((data.clone(), Some(actions.clone()))))
            });
            w.render_frame(cx);
            w.right_click(("docker-detail-ports", 0usize), cx);
        })
        .unwrap();
        cx.run_until_parked();
        cx.update_window(handle.into(), |_, w, cx| {
            w.render_frame(cx);
            w.press("down", cx);
            w.press("enter", cx);
        })
        .unwrap();
        cx.run_until_parked();
        let (target, http) = draft.take().expect("TCP forwarding action");
        assert!(!http);
        assert_eq!(
            (target.name.as_str(), target.host.as_str(), target.port),
            ("example", "127.0.0.1", 8080)
        );
        let got = opened.borrow();
        assert!(matches!(&got[0],Destination::Host(p) if p=="/srv/example.conf"));
        assert!(matches!(&got[1],Destination::Container(Some(p)) if p=="/etc/example.conf"));
        assert!(matches!(&got[2],Destination::Host(p) if p=="/srv/volumes/db/_data"));
        assert!(
            matches!(&got[3],Destination::Network(b) if b.name=="example" && b.inner==80 && b.host=="127.0.0.1:8080")
        );
    }

    #[gpui_kit::test]
    fn export_picker_uses_current_hosts_latest_bookmarks(cx: &mut TestAppContext) {
        use wqshell_hosts::{Host, Store};
        cx.update(gpui_kit::init);
        let store = Store::open_in_memory().unwrap();
        let host = Host::new("current", "current.test", "user");
        let other = Host::new("other", "other.test", "user");
        store.save_host(&host).unwrap();
        store.save_host(&other).unwrap();
        store.add_directory_bookmark(&other.id, "/other").unwrap();
        let mut picker = None;
        let handle = cx.open_window(size(px(600.), px(400.)), |window, cx| {
            let input = cx.new(|cx| super::InputState::new(window, cx).default_value("/tmp"));
            let terminal = cx.new(|_| Terminal::new(80, 24));
            let view = cx.new(|_| super::ExportDirectory {
                store: store.clone(),
                host_id: host.id.clone(),
                terminal,
                input,
                folders: vec!["old".into()],
                error: None,
                loading: false,
                expanded: true,
                scroll: super::ScrollHandle::new(),
            });
            picker = Some(view.clone());
            Root::new(view, window, cx)
        });
        store
            .add_directory_bookmark(&host.id, "/srv/镜像 备份")
            .unwrap();
        let picker = picker.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            window.click("export-directory-bookmarks", cx);
            window.render_frame(cx);
            window.press("down", cx);
            window.press("enter", cx);
            window.render_frame(cx);
            let state = picker.read(cx);
            assert_eq!(state.input.read(cx).value().as_ref(), "/srv/镜像 备份");
            assert!(!state.expanded && state.folders.is_empty());
        })
        .unwrap();
    }

    #[gpui_kit::test]
    fn docker_lists_resize_and_open_details_in_dialogs(cx: &mut TestAppContext) {
        use gpui_kit::component::WindowExt as _;
        use gpui_kit::point;

        cx.update(gpui_kit::init);
        let opened = Rc::new(Cell::new(false));
        let callback = opened.clone();
        let mut state = None;
        let handle = cx.open_window(size(px(1000.), px(600.)), |window, cx| {
            let terminal = cx.new(|_| Terminal::new(80, 24));
            let view = cx.new(|cx| {
                let access = cx.new(|cx| crate::docker::DockerAccess::new(terminal.clone(), false, cx));
                let mut view = DockerOverview::new(terminal, access, wqshell_hosts::Host::new("test", "127.0.0.1", "user"), wqshell_hosts::Store::open_in_memory().unwrap(), Rc::new(move |_, instance, container,_, _, _| {
                    assert_eq!(instance, "test");
                    assert_eq!(container, "container-id");
                    callback.set(true);
                }), Rc::new(|_, _, _| {}), window, cx);
                view.instances = parse_instances(&instance()).unwrap();
                view.rows = parse_summaries(&rows()).unwrap();
                view.images = Some(vec![serde_json::from_value(json!({
                    "Repository":"nginx","Tag":"alpine","ID":"sha256:123456789abc","Digest":"<none>","Size":"10MB"
                })).unwrap()]);
                view.error = None;
                view
            });
            state = Some(view.clone());
            let harness = cx.new(|_| DialogHarness(view));
            Root::new(harness, window, cx)
        });
        let state = state.unwrap();
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            assert!(window.try_find("docker-container-container-id").is_some());
            assert!(window.try_find("docker-inspection").is_none());
            window.click("docker-row-files-container-id", cx);
            assert!(opened.replace(false));
            window.render_frame(cx);
            assert!(window.try_find("docker-inspection").is_none());
            window.click("compose-project-deploy", cx);
            window.render_frame(cx);
            assert!(window.try_find("docker-compose-project").is_some());
            assert!(window.try_find("compose-stop-web").is_some());
            window.close_dialog(cx);
            window.render_frame(cx);
            let search = window.find("docker-container-search").bounds();
            let filter = window.find("docker-show-all").bounds();
            assert_eq!(search.size.width, px(280.));
            assert!(filter.left() - search.right() <= px(8.));
            let divider = window
                .find(("docker-column-divider", 0usize))
                .bounds()
                .center();
            window.drag(divider, point(divider.x + px(40.), divider.y), cx);
            assert!(state.read(cx).container_widths[0] > 200.);
            window.render_frame(cx);
            let original = state.read(cx).container_widths;
            state.update(cx, |view, cx| {
                view.container_widths[0] = 720.;
                cx.notify();
            });
            window.render_frame(cx);
            let divider_id = ("docker-column-divider", 0usize);
            let before = window.find(divider_id).bounds().left();
            use gpui_kit::{InputEvent as _, ScrollDelta, ScrollEvent};
            let wheel = ScrollEvent {
                position: window.find("docker-table").bounds().center(),
                delta: ScrollDelta::Pixels(point(px(0.), px(-60.))),
                ..Default::default()
            };
            window.dispatch_event(wheel.to_platform_input(), cx);
            window.render_frame(cx);
            assert_eq!(window.find(divider_id).bounds().left(), before);
            state.update(cx, |view, cx| {
                view.container_widths = original;
                cx.notify();
            });
            window.render_frame(cx);
            window.click("docker-instance-details", cx);
            window.render_frame(cx);
            crate::settings::Appearance::Dark.apply(window,cx);
            window.render_frame(cx);
            assert!(window.find("copy-engine-info").visible());
            assert!(window.find("docker-engine-dialog").bounds().size.width > px(600.));
            assert!(window.try_find(("docker-registry-mirror", 0usize)).is_some());
            assert!(window.try_find(("docker-registry-mirror", 1usize)).is_some());
            window.close_dialog(cx);
            window.render_frame(cx);
            window.click("docker-list-images", cx);
            window.render_frame(cx);
            assert!(state.read(cx).show_images);
            assert!(window.try_find(("docker-column-divider", 4usize)).is_some());
            window.click("docker-list-containers", cx);
            window.render_frame(cx);
            window.click("docker-container-container-id", cx);
            window.render_frame(cx);
            assert_eq!(state.read(cx).selected.as_deref(), Some("container-id"));
            assert!(window.try_find("docker-inspection").is_none());
            window.press("enter", cx);
            window.render_frame(cx);
            assert!(window.find("docker-inspection").visible());
            window.close_dialog(cx);
            window.render_frame(cx);
            window.double_click("docker-container-container-id", cx);
            state.update(cx, |view, cx| {
                view.detail = Some(Rc::new((
                    json!({
                        "name": "/web", "state": "running", "image_ref": "nginx:alpine",
                        "ports": {"80/tcp": [{"HostIp": "127.0.0.1", "HostPort": "8080"}]},
                        "mounts": [{"Type": "bind", "Source": "/srv/web/static/public/production/wqshell/test/long-path/public_html/app/config/configuration", "Destination": "/app"}],
                    }),
                    Value::Null,
                )));
                cx.notify();
            });
            window.render_frame(cx);
            assert!(window.try_find("docker-inspection").is_some());
            assert!(window.try_find("docker-runtime-status").is_some());
            assert!(window.try_find("docker-launch-fields").is_none());
            window.click("docker-launch-details", cx);
            window.render_frame(cx);
            assert!(window.try_find("docker-launch-fields").is_some());
            window.click("docker-launch-details", cx);
            window.render_frame(cx);
            assert!(window.try_find("docker-launch-fields").is_none());
            assert!(window.try_find("copy-docker-image-reference").is_some());
            assert!(window.try_find("copy-docker-ports").is_none());
            assert!(window.try_find(("copy-docker-mount-source", 0usize)).is_none());
            assert!(window.try_find(("copy-docker-mount-destination", 0usize)).is_none());
            assert!(window.try_find(("docker-detail-mount-row", 0usize)).is_some());
            let footer = window.find("docker-inspection-close").bounds();
            let grip = window.find("docker-inspection-resize").bounds();
            assert!(footer.right() + px(14.) <= grip.left());
            window.scroll("docker-container-details", ScrollDelta::Lines(point(0., -50.)), cx);
            window.render_frame(cx);
            assert_eq!(window.find("docker-inspection-close").bounds(),footer);
            assert!(window.try_find("docker-image-fields").is_none());
            window.click("docker-image-details",cx);
            window.render_frame(cx);
            assert!(window.try_find("docker-image-fields").is_some());
            let start = window.find("docker-inspection-resize").bounds().center();
            let before = window.find("docker-inspection").bounds().size.width;
            window.drag(start, point(start.x-px(90.),start.y-px(25.)),cx);
            window.render_frame(cx);
            assert!(window.find("docker-inspection").bounds().size.width < before);
            assert!(window.find("docker-browse-files").visible());
            assert!(!opened.get());
            window.click("docker-browse-files", cx);
            assert!(opened.get());
        })
        .unwrap();
    }
}
