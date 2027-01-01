use crate::visual::ToolbarButton as _;
use std::collections::{HashMap, HashSet};
use std::io::Write as _;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;

use base64::{Engine as _, engine::general_purpose::STANDARD};
use gpui_kit::TestSupportExt as _;
use gpui_kit::assets::IconName;
use gpui_kit::component::{
    ActiveTheme as _, Disableable as _, Icon, Sizable as _, WindowExt as _,
    button::{Button, ButtonVariants as _},
    dialog::DialogButtonProps,
    h_flex,
    input::{Editor, EditorState, Input, InputEvent, InputState},
    menu::{ContextMenuExt as _, DropdownMenu as _, PopupMenuItem},
    scroll::ScrollableElement as _,
    v_flex,
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use serde::Deserialize;

use crate::{
    dialog_input::field_input,
    docker::{self, Container, DockerAccess, Engine, SystemAccess, is_rootless},
    file_icons::{FileIconTheme, entry_icon},
    i18n::t,
    sftp::{
        FILE_WIDTHS, file_cell, file_list_header, file_scroll_pane, file_table_width,
        format_modified, format_owner_group, format_size, pack_portable_paths,
    },
    terminal::Terminal,
    visual,
    workspace::shell_quote,
};

const LIST_LIMIT: usize = 256 * 1024;
const FILE_LIMIT: usize = 1024 * 1024;
#[derive(Clone)]
struct Entry {
    name: String,
    kind: String,
    size: Option<u64>,
    modified: Option<u64>,
    permissions: String,
    owner: String,
    group: String,
}

impl crate::sftp::FileMetadata for Entry {
    fn fields(&self) -> (bool, &str, Option<u64>, &str, Option<u64>, &str, &str, &str) {
        (
            self.kind == "d",
            &self.name,
            self.size,
            &self.kind,
            self.modified,
            &self.permissions,
            &self.owner,
            &self.group,
        )
    }
}

fn parse_entries(output: &str) -> anyhow::Result<Vec<Entry>> {
    let mut fields = output.split_terminator('\0');
    let mut entries = Vec::new();
    while let Some(kind) = fields.next() {
        let mut next = || {
            fields
                .next()
                .ok_or_else(|| anyhow::anyhow!("incomplete directory listing"))
        };
        entries.push(Entry {
            kind: kind.into(),
            name: next()?.into(),
            size: next()?.parse().ok(),
            modified: next()?
                .split('.')
                .next()
                .and_then(|seconds| seconds.parse().ok()),
            permissions: next()?.into(),
            owner: next()?.into(),
            group: next()?.into(),
        });
    }
    entries.sort_by(|left, right| {
        (left.kind != "d", &left.name).cmp(&(right.kind != "d", &right.name))
    });
    Ok(entries)
}

fn reveal_ancestors(
    directories: &mut HashMap<String, Vec<String>>,
    expanded: &mut HashSet<String>,
    path: &str,
) {
    let mut parent = "/".to_owned();
    for part in path.split('/').filter(|s| !s.is_empty()) {
        let siblings = directories.entry(parent.clone()).or_default();
        if !siblings.iter().any(|name| name == part) {
            siblings.push(part.to_owned());
            siblings.sort();
        }
        expanded.insert(parent.clone());
        parent = child_path(&parent, part);
    }
}

fn child_path(parent: &str, name: &str) -> String {
    format!("{}/{}", parent.trim_end_matches('/'), name)
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
struct Mount {
    #[serde(rename = "Type")]
    kind: String,
    destination: String,
    #[serde(default)]
    source: String,
    #[serde(default)]
    name: String,
}

impl Mount {
    fn relative<'a>(&self, path: &'a str) -> Option<&'a str> {
        let tail = path.strip_prefix(self.destination.trim_end_matches('/'))?;
        (tail.is_empty() || tail.starts_with('/')).then_some(tail)
    }

    fn source_path(&self, path: &str) -> Option<String> {
        let relative = self.relative(path)?;
        (self.kind == "bind" && self.source.starts_with('/'))
            .then(|| format!("{}{relative}", self.source.trim_end_matches('/')))
    }
}

// Check the resolved path against the container's live mounts, including mounts
// such as /etc/hosts that Docker does not report in the inspect Mounts list.
const MOUNT_GUARD: &str = r#"
unmounted() {
    CHECK_PATH="$1" awk '
    BEGIN {
        path = ENVIRON["CHECK_PATH"]
        for (i = 1; i <= length(path); i++) {
            c = substr(path, i, 1)
            if (c == "\\") encoded = encoded "\\134"
            else if (c == " ") encoded = encoded "\\040"
            else if (c == "\t") encoded = encoded "\\011"
            else if (c == "\n") encoded = encoded "\\012"
            else encoded = encoded c
        }
    }
    NF >= 6 {
        seen = 1
        if ($5 != "/" && (encoded == $5 || index(encoded, $5 "/") == 1)) blocked = 1
    }
    END { if (!seen || blocked) exit 1 }
    ' /proc/self/mountinfo
}
"#;

fn docker_exec(engine: Engine, container: &Container, script: &str, args: &[&str]) -> String {
    let mut command = format!(
        "{} exec {} sh -c {} sh",
        engine.command(),
        shell_quote(&container.id),
        shell_quote(script),
    );
    for arg in args {
        command.push(' ');
        command.push_str(&shell_quote(arg));
    }
    command
}

const MOUNT_PATH_KIND: &str = r#"if [ -d "$1" ]; then printf dir; elif [ -e "$1" ] || [ -L "$1" ]; then printf file; else printf missing; fi"#;

// Probe before emitting records so a failed GNU option never leaves a partial
// listing mixed with the portable one. BusyBox stat does not expand \\0.
const LIST_DIRECTORY: &str = r#"
set -e
cd -P "$1" || exit 1
if find . -maxdepth 0 -printf '' >/dev/null 2>&1; then
    exec find . -mindepth 1 -maxdepth 1 -printf '%y\0%f\0%s\0%T@\0%M\0%u\0%g\0'
fi
[ -r . ] && [ -x . ] || { echo "Permission denied: $1" >&2; exit 1; }
command -v stat >/dev/null || { echo "Container requires find -printf or stat" >&2; exit 1; }
for file in ./* ./.[!.]* ./..?*; do
    [ -e "$file" ] || [ -L "$file" ] || continue
    meta=$(stat -c '%s %Y %A %U %G' "$file") || exit 1
    set -f
    set -- $meta
    set +f
    case "$3" in
        d*) kind=d ;;
        l*) kind=l ;;
        -*) kind=f ;;
        *) kind=${3%"${3#?}"} ;;
    esac
    printf '%s\0%s\0%s\0%s\0%s\0%s\0%s\0' "$kind" "${file#./}" "$1" "$2" "$3" "$4" "$5"
done
"#;

#[derive(Clone)]
struct ContainerDelete {
    engine: Engine,
    container: Container,
    directory: String,
    name: String,
    link: bool,
}

impl ContainerDelete {
    fn command(&self, expected: Option<&str>) -> String {
        let script = format!(
            r#"set -eu
{MOUNT_GUARD}
cd -P -- "$1"
path="./$2"
unmounted "${{PWD%/}}/$2"
case "$3" in
    link) test -L "$path" ;;
    file) test ! -L "$path" && test -f "$path" || exit 1 ;;
esac
identity=$(stat -c '%d:%i:%f:%s:%y:%z' -- "$path")
if [ "$#" -eq 4 ]; then
    if [ "$identity" != "$4" ]; then
        printf 'changed\n'
        exit 0
    fi
    rm -- "$path"
    printf 'deleted\n'
else
    printf '%s\n' "$identity"
fi
"#
        );
        let mut args = vec![
            self.directory.as_str(),
            self.name.as_str(),
            if self.link { "link" } else { "file" },
        ];
        args.extend(expected);
        docker_exec(self.engine, &self.container, &script, &args)
    }
}

pub(crate) struct ContainerFiles {
    terminal: Entity<Terminal>,
    access: Entity<DockerAccess>,
    _access_subscription: Subscription,
    elevated: bool,
    system_access: Option<SystemAccess>,
    request: u64,
    runtime: Arc<tokio::runtime::Runtime>,
    engines: Vec<(Engine, bool)>,
    engine: usize,
    containers: Vec<Container>,
    selected: Option<Container>,
    path: String,
    input: Entity<InputState>,
    entries: Vec<Entry>,
    scroll: ScrollHandle,
    tree_scroll: ScrollHandle,
    file_order: crate::sftp::FileOrder,
    file_widths: [f32; 6],
    tree_width: f32,
    directories: HashMap<String, Vec<String>>,
    expanded: HashSet<String>,
    selected_entry: Option<String>,
    icon_theme: FileIconTheme,
    busy: bool,
    uploading: bool,
    mounts: Vec<Mount>,
    physical_path: Option<String>,
    local_docker: bool,
    pending_container: Option<(Engine, String, String, Option<String>)>,
    open_host_directory: Rc<dyn Fn(String, &mut Window, &mut App)>,
    error: Option<String>,
    _input_events: Subscription,
}

#[derive(Clone)]
struct ContainerUpload {
    sources: Vec<PathBuf>,
    names: Vec<String>,
    engine: Engine,
    container: Container,
    directory: String,
}

impl ContainerUpload {
    fn checks(&self) -> String {
        let script = format!(
            r#"set -eu
{MOUNT_GUARD}
cd -P -- "$1"
shift
if ! unmounted "$PWD"; then
    printf 'mounted\n'
    exit 0
fi
for name do
    path="./$name"
    if ! unmounted "${{PWD%/}}/$name"; then
        printf 'mounted\n'
    elif [ -L "$path" ]; then
        printf 'blocked\n'
    elif [ -f "$path" ]; then
        printf 'file\n'
    elif [ -e "$path" ]; then
        printf 'blocked\n'
    else
        printf 'missing\n'
    fi
done"#
        );
        let mut args = vec![self.directory.as_str()];
        args.extend(self.names.iter().map(String::as_str));
        docker_exec(self.engine, &self.container, &script, &args)
    }

    fn command(&self, expected: &str, size: u64) -> String {
        // Stage the complete archive on the SSH host before allowing Docker to extract it.
        let destination = format!(
            "{}:{}/.",
            self.container.id,
            self.directory.trim_end_matches('/')
        );
        let script = format!(
            "set -eu\narchive=$(mktemp)\ntrap 'rm -f -- \"$archive\"' EXIT\ncat > \"$archive\"\n[ \"$(wc -c < \"$archive\")\" -eq {size} ]\nactual=$({checks})\nif [ \"$actual\" != {expected} ]; then printf '%s\\n' {changed} >&2; exit 1; fi\n{docker} cp - {destination} < \"$archive\"",
            checks = self.checks(),
            expected = shell_quote(expected),
            changed = shell_quote(&t!(
                "The upload destination changed. Drop the files again to retry."
            )),
            docker = self.engine.command(),
            destination = shell_quote(&destination),
        );
        format!("sh -c {}", shell_quote(&script))
    }
}

async fn validate_upload_sources(paths: &[PathBuf], statuses: &str) -> anyhow::Result<()> {
    for (source, status) in paths.iter().zip(statuses.lines()) {
        let meta = tokio::fs::symlink_metadata(source).await?;
        anyhow::ensure!(
            status != "file" || meta.is_file(),
            "{}",
            t!("Only a regular file can replace an existing container file.")
        );
    }

    let mut pending = paths.to_vec();
    while let Some(path) = pending.pop() {
        let meta = tokio::fs::symlink_metadata(&path).await?;
        if meta.is_dir() {
            let mut entries = tokio::fs::read_dir(&path).await?;
            while let Some(entry) = entries.next_entry().await? {
                pending.push(entry.path());
            }
        } else {
            anyhow::ensure!(
                meta.is_file(),
                "{}",
                t!("Container uploads support regular files and folders only.")
            );
        }
    }
    Ok(())
}

impl ContainerFiles {
    pub(crate) fn new(
        terminal: Entity<Terminal>,
        access: Entity<DockerAccess>,
        runtime: Arc<tokio::runtime::Runtime>,
        icon_theme: FileIconTheme,
        open_host_directory: Rc<dyn Fn(String, &mut Window, &mut App)>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| InputState::new(window, cx).default_value("/"));
        let events = cx.subscribe_in(&input, window, |this, input, event, window, cx| {
            cx.notify();
            if matches!(event, InputEvent::Blur)
                && input.read(cx).value().as_ref() != this.path.as_str()
            {
                input.update(cx, |i, cx| i.set_value(this.path.clone(), window, cx));
            }
            if matches!(event, InputEvent::PressEnter { .. }) {
                this.list(input.read(cx).value().to_string(), window, cx);
            }
        });
        let elevated = access.read(cx).elevated();
        let access_subscription = cx.observe_in(&access, window, |this, access, window, cx| {
            let elevated = access.read(cx).elevated();
            if this.elevated != elevated {
                this.elevated = elevated;
                this.request = this.request.wrapping_add(1);
                this.busy = false;
                this.engines.clear();
                this.engine = 0;
                this.containers.clear();
                this.selected = None;
                this.entries.clear();
                this.pending_container = None;
                this.reset_tree();
                this.discover(window, cx);
            }
            cx.notify();
        });
        let mut view = Self {
            terminal,
            access,
            _access_subscription: access_subscription,
            elevated,
            system_access: None,
            request: 0,
            runtime,
            engines: Vec::new(),
            engine: 0,
            containers: Vec::new(),
            selected: None,
            path: "/".into(),
            input,
            entries: Vec::new(),
            scroll: ScrollHandle::new(),
            tree_scroll: ScrollHandle::new(),
            file_order: Default::default(),
            file_widths: crate::columns::load("container-files", FILE_WIDTHS),
            tree_width: crate::sftp::saved_tree_width("container-tree"),
            directories: HashMap::new(),
            expanded: HashSet::new(),
            selected_entry: None,
            icon_theme,
            busy: false,
            uploading: false,
            mounts: Vec::new(),
            physical_path: None,
            local_docker: false,
            pending_container: None,
            open_host_directory,
            error: None,
            _input_events: events,
        };
        view.discover(window, cx);
        view
    }

    pub(crate) fn replace_terminal(&mut self, terminal: Entity<Terminal>) {
        self.terminal = terminal;
    }

    pub(crate) fn set_icon_theme(&mut self, theme: FileIconTheme) {
        self.icon_theme = theme;
    }

    pub(crate) fn open_container(
        &mut self,
        engine: Engine,
        instance_id: String,
        container_id: String,
        destination: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.elevated && engine != Engine::SystemSocket {
            window.push_notification(
                t!("The Docker instance changed. Refresh and try again."),
                cx,
            );
            return;
        }
        if self.uploading {
            window.push_notification(t!("Uploading to container"), cx);
            return;
        }
        if self.busy {
            self.pending_container = Some((engine, instance_id, container_id, destination));
            return;
        }
        self.pending_container = None;
        let command = format!(
            "set -e; id=$({} info --format '{{{{.ID}}}}'); test \"$id\" = {} || {{ echo {} >&2; exit 1; }}; {}",
            engine.command(),
            shell_quote(&instance_id),
            shell_quote(&t!("The Docker instance changed. Refresh and try again.")),
            engine.containers_command("{{json .}}"),
        );
        self.run(command, window, cx, move |this, output, window, cx| {
            let containers: Vec<Container> = output
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            let container = containers
                .iter()
                .find(|item| item.id == container_id && item.state == "running")
                .cloned()
                .ok_or_else(|| anyhow::anyhow!(t!("The container is no longer running.")))?;
            let engine_index = this
                .engines
                .iter()
                .position(|(kind, _)| *kind == engine)
                .ok_or_else(|| {
                    anyhow::anyhow!(t!(
                        "No Docker instance is accessible to the SSH login user."
                    ))
                })?;
            let same_container = this.engine == engine_index
                && this
                    .selected
                    .as_ref()
                    .is_some_and(|selected| selected.id == container_id);
            this.engine = engine_index;
            this.containers = containers;
            this.selected = Some(container);
            if !same_container {
                this.entries.clear();
                this.reset_tree();
                this.path = "/".into();
                this.input
                    .update(cx, |input, cx| input.set_value("/", window, cx));
            }
            if let Some(path) = destination {
                let check = docker_exec(
                    engine,
                    this.selected.as_ref().unwrap(),
                    MOUNT_PATH_KIND,
                    &[&path],
                );
                this.run(check, window, cx, move |this, kind, window, cx| {
                    match kind.trim() {
                        "dir" => this.list(path, window, cx),
                        "file" => {
                            let parent = path
                                .rsplit_once('/')
                                .map(|(d, _)| d)
                                .filter(|d| !d.is_empty())
                                .unwrap_or("/")
                                .to_owned();
                            this.load_directory_at(parent, true, Some(path), window, cx);
                        }
                        _ => anyhow::bail!("{}", t!("The mount path is missing or inaccessible.")),
                    }
                    Ok(())
                });
            } else {
                this.list(this.path.clone(), window, cx);
            }
            Ok(())
        });
    }

    fn reset_tree(&mut self) {
        self.directories.clear();
        self.mounts.clear();
        self.physical_path = None;
        self.local_docker = false;
        self.expanded.clear();
        self.selected_entry = None;
        self.scroll.set_offset(point(px(0.), px(0.)));
        self.tree_scroll.set_offset(point(px(0.), px(0.)));
    }

    fn run(
        &mut self,
        command: String,
        window: &mut Window,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut Self, String, &mut Window, &mut Context<Self>) -> anyhow::Result<()>
        + 'static,
    ) {
        if self.busy {
            return;
        }
        let Some(reply) = self.access.read(cx).exec(command, self.elevated, cx) else {
            self.error = Some(t!("Docker requires an active SSH session.").into_owned());
            cx.notify();
            return;
        };
        self.request = self.request.wrapping_add(1);
        let request = self.request;
        self.error = None;
        self.busy = true;
        cx.notify();
        cx.spawn_in(window, async move |view, cx| {
            let result = reply
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let _ = view.update_in(cx, |this, window, cx| {
                if this.request != request {
                    return;
                }
                this.busy = false;
                this.error = result
                    .and_then(|output| apply(this, output, window, cx))
                    .err()
                    .map(|error| error.to_string());
                if !this.busy
                    && let Some((engine, instance, container, destination)) =
                        this.pending_container.take()
                {
                    this.open_container(engine, instance, container, destination, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn discover(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut command = docker::discovery_engines(self.elevated).iter().map(|(key, engine)| {
            let docker = engine.command();
            format!(
                "if info=$({docker} info --format '{{{{.ID}}}} {{{{json .SecurityOptions}}}}' 2>/dev/null); then printf '%s %s\\n' '{key}' \"$info\"; fi"
            )
        }).collect::<Vec<_>>().join("\n");
        if !self.elevated {
            command.push_str(&docker::system_access_command());
        }
        self.run(command, window, cx, |this, output, window, cx| {
            let (output, access) = docker::split_system_access(&output);
            this.system_access = access;
            let mut engines = Vec::new();
            let mut ids = Vec::new();
            for line in output.lines() {
                let mut parts = line.splitn(3, ' ');
                let Some(label) = parts.next() else { continue };
                let Some(id) = parts.next().filter(|id| !id.is_empty()) else {
                    continue;
                };
                let rootless = parts
                    .next()
                    .and_then(|options| serde_json::from_str::<Vec<String>>(options).ok())
                    .is_some_and(|options| is_rootless(&options));
                let Some(engine) = Engine::from_probe(label, rootless) else {
                    continue;
                };
                if !ids.contains(&id) {
                    ids.push(id);
                    engines.push((engine, rootless));
                }
            }
            anyhow::ensure!(
                !engines.is_empty(),
                "{}",
                access.unwrap_or(SystemAccess::Accessible).error()
            );
            this.engines = engines;
            this.engine = 0;
            this.containers.clear();
            this.selected = None;
            this.entries.clear();
            this.reset_tree();
            this.load_containers(0, window, cx);
            Ok(())
        });
    }

    fn load_containers(&mut self, engine: usize, window: &mut Window, cx: &mut Context<Self>) {
        let command = self.engines[engine].0.containers_command("{{json .}}");
        self.run(command, window, cx, move |this, output, _, _| {
            this.containers = output
                .lines()
                .map(serde_json::from_str)
                .collect::<Result<_, _>>()?;
            this.engine = engine;
            this.selected = None;
            this.entries.clear();
            this.reset_tree();
            Ok(())
        });
    }

    fn list(&mut self, path: String, window: &mut Window, cx: &mut Context<Self>) {
        if !path.starts_with('/') || path.contains('\0') {
            self.error = Some(t!("Enter an absolute container path.").into_owned());
            cx.notify();
            return;
        }
        let path = path.trim_end_matches('/');
        self.load_directory(
            if path.is_empty() {
                "/".into()
            } else {
                path.to_owned()
            },
            true,
            window,
            cx,
        );
    }

    fn load_directory(
        &mut self,
        path: String,
        navigate: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.load_directory_at(path, navigate, None, window, cx);
    }

    fn load_directory_at(
        &mut self,
        path: String,
        navigate: bool,
        select: Option<String>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(container) = &self.selected else {
            return;
        };
        if self.busy || container.state != "running" {
            return;
        }
        let engine = self.engines[self.engine].0;
        let find = docker_exec(engine, container, LIST_DIRECTORY, &[&path]);
        let command = if navigate {
            let mounts = format!(
                "{} inspect --format '{{{{json .Mounts}}}}' {}",
                engine.command(),
                shell_quote(&container.id)
            );
            let physical = docker_exec(
                engine,
                container,
                "cd -P -- \"$1\" && printf '%s' \"$PWD\"",
                &[&path],
            );
            // A Docker context can point at a different host. Offer SFTP navigation
            // only when its endpoint is an SSH host-local Unix socket.
            let endpoint = engine.endpoint_command();
            format!(
                "set -e; {mounts}; printf '%s\\0' \"$({physical} 2>/dev/null || true)\"; printf '%s\\0' \"$({endpoint} 2>/dev/null || true)\"; {find}"
            )
        } else {
            find
        };
        let command = format!("{{ {command}; }} | head -c {}", LIST_LIMIT + 1);
        self.run(
            format!("bash -o pipefail -c {}", shell_quote(&command)),
            window,
            cx,
            move |this, output, window, cx| {
                anyhow::ensure!(
                    output.len() <= LIST_LIMIT,
                    "{}",
                    t!("This container directory has too many entries to display.")
                );
                let data = if navigate {
                    let (metadata, rest) = output
                        .split_once('\n')
                        .ok_or_else(|| anyhow::anyhow!("missing mount metadata"))?;
                    let mounts =
                        serde_json::from_str::<Option<Vec<Mount>>>(metadata)?.unwrap_or_default();
                    let mut fields = rest.splitn(3, '\0');
                    let physical_path = fields
                        .next()
                        .filter(|path| path.starts_with('/'))
                        .map(str::to_owned);
                    let local_docker = fields
                        .next()
                        .is_some_and(|endpoint| endpoint.starts_with("unix://"));
                    let data = fields
                        .next()
                        .ok_or_else(|| anyhow::anyhow!("missing container directory listing"))?;
                    this.mounts = mounts;
                    this.physical_path = physical_path;
                    this.local_docker = local_docker;
                    data
                } else {
                    output.as_str()
                };
                let mut entries = parse_entries(data)?;
                let directories = entries
                    .iter()
                    .filter(|entry| entry.kind == "d")
                    .map(|entry| entry.name.clone())
                    .collect();
                this.directories.insert(path.clone(), directories);
                this.expanded.insert(path.clone());
                if navigate {
                    crate::sftp::sort_files(&mut entries, this.file_order);
                    if this.path != path {
                        this.scroll.set_offset(point(px(0.), px(0.)));
                        this.selected_entry = None;
                    } else if select.is_none() {
                        crate::sftp::preserve_file_anchor(
                            &this.scroll,
                            this.entries.iter().map(|e| e.name.as_str()),
                            entries.iter().map(|e| e.name.as_str()),
                        );
                    }
                    this.selected_entry = this.selected_entry.take().filter(|selected| {
                        entries
                            .iter()
                            .any(|e| child_path(&path, &e.name) == *selected)
                    });
                    this.entries = entries;
                    reveal_ancestors(&mut this.directories, &mut this.expanded, &path);
                    if let Some(file) = select {
                        if let Some(index) = this
                            .entries
                            .iter()
                            .position(|e| child_path(&path, &e.name) == file)
                        {
                            this.selected_entry = Some(file);
                            this.scroll.set_offset(point(
                                px(0.),
                                px(-28. * index.saturating_sub(2) as f32),
                            ));
                        } else {
                            window.push_notification(
                                t!("The mount path is missing or inaccessible."),
                                cx,
                            );
                        }
                    }
                    this.path = path;
                    this.input.update(cx, |input, cx| {
                        input.set_value(this.path.clone(), window, cx)
                    });
                }
                Ok(())
            },
        );
    }

    fn mount_for(&self, path: &str) -> Option<&Mount> {
        self.mounts
            .iter()
            .filter(|mount| mount.relative(path).is_some())
            .max_by_key(|mount| mount.destination.len())
    }

    fn confirm_delete(
        &mut self,
        name: String,
        link: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.access.read(cx).elevated() {
            return;
        }
        if name.contains(['/', '\0', '\u{fffd}']) || name == "." || name == ".." {
            return;
        }
        let Some(container) = self.selected.clone() else {
            return;
        };
        let plan = ContainerDelete {
            engine: self.engines[self.engine].0,
            container,
            directory: self.path.clone(),
            name,
            link,
        };
        self.run(plan.command(None), window, cx, move |_, identity, window, cx| {
            let identity = identity.trim_end_matches('\n').to_owned();
            anyhow::ensure!(!identity.is_empty(), "missing file identity");
            let path = child_path(&plan.directory, &plan.name);
            let description = format!("{}:{path}", plan.container.names);
            let view = cx.entity().downgrade();
            window.open_alert_dialog(cx, move |alert, _, _| {
                let alert = crate::overlay::alert(alert);
                let view = view.clone();
                let plan = plan.clone();
                let identity = identity.clone();
                alert
                    .title(if plan.link { t!("Delete symbolic link?") } else { t!("Delete container file?") })
                    .description(v_flex().gap_1().child(description.clone()).when(plan.link, |body| {
                        body.child(t!("The linked file will be kept."))
                    }))
                    .button_props(DialogButtonProps::default().show_cancel(true)
                        .cancel_text(t!("Cancel"))
                        .ok_text(t!("Delete"))
                        .ok_variant(gpui_kit::component::button::ButtonVariant::Danger)
                        .on_ok(move |_, window, cx| {
                            let plan = plan.clone();
                            let identity = identity.clone();
                            let _ = view.update(cx, |this, cx| {
                                if this.access.read(cx).elevated() {
                                    return;
                                }
                                this.run(plan.command(Some(&identity)), window, cx, move |this, output, window, cx| {
                                    anyhow::ensure!(output.trim() == "deleted", "{}", t!("The container file changed. Check it again before deleting."));
                                    this.list(plan.directory, window, cx);
                                    Ok(())
                                });
                            });
                            true
                        }))
            });
            Ok(())
        });
    }

    fn drop_upload(&mut self, paths: &ExternalPaths, window: &mut Window, cx: &mut Context<Self>) {
        if self.access.read(cx).elevated() {
            return;
        }
        if self.busy || paths.paths().is_empty() {
            return;
        }
        let Some(container) = self
            .selected
            .clone()
            .filter(|container| container.state == "running")
        else {
            return;
        };
        let sources = paths.paths().to_vec();
        let names: Option<Vec<_>> = sources
            .iter()
            .map(|path| {
                path.file_name()
                    .and_then(|name| name.to_str())
                    .filter(|name| {
                        !name.is_empty()
                            && !name.contains(['/', '\\', ':'])
                            && *name != "."
                            && *name != ".."
                    })
                    .map(str::to_owned)
            })
            .collect();
        let Some(names) =
            names.filter(|names| names.iter().collect::<HashSet<_>>().len() == names.len())
        else {
            self.error =
                Some(t!("Upload items must have distinct, valid file names.").into_owned());
            cx.notify();
            return;
        };
        let plan = ContainerUpload {
            sources,
            names,
            engine: self.engines[self.engine].0,
            container,
            directory: self.path.clone(),
        };
        self.run(
            plan.checks(),
            window,
            cx,
            move |this, output, window, cx| {
                let statuses = output.trim_end_matches('\n');
                let states: Vec<_> = statuses.lines().collect();
                anyhow::ensure!(
                    !states.contains(&"mounted"),
                    "{}",
                    t!("Mounted paths are read-only in Container files.")
                );
                anyhow::ensure!(
                    states.len() == plan.names.len()
                        && states
                            .iter()
                            .all(|state| matches!(*state, "file" | "missing")),
                    "{}",
                    t!("An upload target is a folder, symbolic link, or special file.")
                );
                let conflicts = plan
                    .names
                    .iter()
                    .zip(states)
                    .filter_map(|(name, state)| (state == "file").then_some(name.as_str()))
                    .collect::<Vec<_>>();
                if conflicts.is_empty() {
                    this.start_upload(plan, statuses.to_owned(), window, cx);
                    return Ok(());
                }
                let detail = format!(
                    "{}:{}\n{}",
                    plan.container.names,
                    plan.directory,
                    conflicts.join("\n")
                );
                let expected = statuses.to_owned();
                let view = cx.entity().downgrade();
                window.open_alert_dialog(cx, move |alert, _, _| {
                    let alert = crate::overlay::alert(alert);
                    let view = view.clone();
                    let plan = plan.clone();
                    let expected = expected.clone();
                    alert
                        .title(t!("Replace existing container files?"))
                        .description(
                            v_flex()
                                .max_h(px(180.))
                                .id("container-upload-conflicts")
                                .overflow_y_scroll()
                                .children(detail.lines().map(|line| div().child(line.to_owned()))),
                        )
                        .button_props(
                            DialogButtonProps::default()
                                .show_cancel(true)
                                .cancel_text(t!("Cancel"))
                                .ok_text(t!("Replace"))
                                .on_ok(move |_, window, cx| {
                                    let plan = plan.clone();
                                    let expected = expected.clone();
                                    let _ = view.update(cx, |this, cx| {
                                        this.start_upload(plan, expected, window, cx)
                                    });
                                    true
                                }),
                        )
                });
                Ok(())
            },
        );
    }

    fn start_upload(
        &mut self,
        plan: ContainerUpload,
        expected: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.access.read(cx).elevated() {
            return;
        }
        if self.busy {
            return;
        }
        let request = self.request;
        self.busy = true;
        self.uploading = true;
        self.error = None;
        cx.notify();
        let terminal = self.terminal.clone();
        let sources = plan.sources.clone();
        let statuses = expected.clone();
        let prepare = self.runtime.spawn(async move {
            validate_upload_sources(&sources, &statuses).await?;
            let archive = tempfile::NamedTempFile::new()?;
            pack_portable_paths(&sources, archive.path()).await?;
            let size = tokio::fs::metadata(archive.path()).await?.len();
            Ok::<_, anyhow::Error>((archive, size))
        });
        cx.spawn_in(window, async move |view, cx| {
            let result = async {
                let (archive, size) = prepare.await??;
                let command = plan.command(&expected, size);
                let reply = cx
                    .update(|_, cx| {
                        terminal
                            .read(cx)
                            .exec_with_file(command, archive.path().to_owned())
                    })?
                    .ok_or_else(|| anyhow::anyhow!(t!("Docker requires an active SSH session.")))?;
                reply.await??;
                Ok::<_, anyhow::Error>(())
            }
            .await;
            let _ = view.update_in(cx, |this, window, cx| {
                this.uploading = false;
                if this.request != request {
                    cx.notify();
                    return;
                }
                this.busy = false;
                match result {
                    Ok(()) => {
                        window.push_notification(t!("Container upload complete"), cx);
                        this.list(plan.directory, window, cx);
                    }
                    Err(error) => this.error = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn read_file(
        &mut self,
        name: String,
        download: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(container) = &self.selected else {
            return;
        };
        let path = format!("{}/{}", self.path.trim_end_matches('/'), name);
        let command = format!(
            "{} exec {} head -c {} -- {} | base64",
            self.engines[self.engine].0.command(),
            shell_quote(&container.id),
            FILE_LIMIT + 1,
            shell_quote(&path)
        );
        self.run(
            format!("bash -o pipefail -c {}", shell_quote(&command)),
            window,
            cx,
            move |_, output, window, cx| {
                let encoded: String = output
                    .chars()
                    .filter(|ch| !ch.is_ascii_whitespace())
                    .collect();
                let bytes = STANDARD.decode(encoded)?;
                anyhow::ensure!(
                    bytes.len() <= FILE_LIMIT,
                    "{}",
                    t!("This file exceeds the 1 MiB container file limit.")
                );
                if download {
                    let directory = dirs::download_dir().unwrap_or_else(|| PathBuf::from("."));
                    let receiver = cx.prompt_for_new_path(&directory, Some(&name));
                    cx.spawn_in(window, async move |_, cx| {
                        let Ok(Ok(Some(destination))) = receiver.await else {
                            return;
                        };
                        let result = (|| -> anyhow::Result<()> {
                            let parent = destination
                                .parent()
                                .ok_or_else(|| anyhow::anyhow!("missing destination directory"))?;
                            let mut file = tempfile::NamedTempFile::new_in(parent)?;
                            file.write_all(&bytes)?;
                            file.persist_noclobber(destination)?;
                            Ok(())
                        })();
                        let _ = cx.update(|window, cx| {
                            window.push_notification(
                                result.map_or_else(
                                    |error| error.to_string(),
                                    |_| t!("Download complete").into_owned(),
                                ),
                                cx,
                            );
                        });
                    })
                    .detach();
                } else {
                    let text = String::from_utf8(bytes)
                        .map_err(|_| anyhow::anyhow!(t!("This file is not UTF-8 text.")))?;
                    anyhow::ensure!(
                        !text.contains('\0'),
                        "{}",
                        t!("This file is not UTF-8 text.")
                    );
                    crate::remote_editor::register_syntax();
                    let language = crate::remote_editor::language_for_name(&path);
                    let state = cx.new(|cx| {
                        EditorState::new(window, cx)
                            .language(language)
                            .line_number(true)
                            .default_value(text)
                    });
                    window.open_dialog(cx, move |dialog, _, _| {
                        let dialog = crate::overlay::panel(dialog);
                        let state = state.clone();
                        dialog
                            .title(path.clone())
                            .width(px(720.))
                            .content(move |body, _, cx| {
                                body.child(
                                    Editor::new(&state)
                                        .readonly(true)
                                        .h(px(360.))
                                        .font(font(cx.theme().mono_font_family.clone())),
                                )
                            })
                    });
                }
                Ok(())
            },
        );
    }
}

impl ContainerFiles {
    fn tree_rows(
        &self,
        path: &str,
        depth: usize,
        rows: &mut Vec<AnyElement>,
        cx: &mut Context<Self>,
    ) {
        let name = path
            .rsplit('/')
            .next()
            .filter(|name| !name.is_empty())
            .unwrap_or("/");
        let expanded = self.expanded.contains(path);
        let toggle = path.to_owned();
        let navigate = path.to_owned();
        let menu_path = path.to_owned();
        let view = cx.entity().downgrade();
        rows.push(
            h_flex()
                .id(SharedString::from(format!("container-tree-row-{path}")))
                .w_full()
                .min_w_0()
                .h(px(28.))
                .pl(px(4. + depth as f32 * 12.))
                .pr_1()
                .gap_1()
                .flex_none()
                .cursor_pointer()
                .when(path == self.path, |row| row.bg(visual::selected(cx)))
                .hover(|row| row.bg(visual::hover(cx)))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.standard_click() {
                        this.list(navigate.clone(), window, cx);
                    }
                }))
                .context_menu(move |menu, _, _| {
                    let open = view.clone();
                    let path = menu_path.clone();
                    menu.item(
                        PopupMenuItem::new(t!("Open")).on_click(move |_, window, cx| {
                            let _ = open.update(cx, |this, cx| this.list(path.clone(), window, cx));
                        }),
                    )
                    .item(copy_path_item(menu_path.clone()))
                })
                .child(
                    Button::new(SharedString::from(format!("container-tree-toggle-{path}")))
                        .small()
                        .ghost()
                        .icon(if expanded {
                            IconName::ChevronDown
                        } else {
                            IconName::ChevronRight
                        })
                        .disabled(self.busy)
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            if this.expanded.remove(&toggle) {
                                cx.notify();
                            } else {
                                this.load_directory(toggle.clone(), false, window, cx);
                            }
                        })),
                )
                .child(entry_icon(self.icon_theme, name, true, expanded, false, cx))
                .child(
                    crate::sftp::directory_label(("container-tree-name", rows.len()), name)
                        .text_sm(),
                )
                .into_any_element(),
        );
        if expanded && let Some(children) = self.directories.get(path) {
            for name in children {
                self.tree_rows(&child_path(path, name), depth + 1, rows, cx);
            }
        }
    }

    fn file_row(&self, index: usize, entry: &Entry, cx: &mut Context<Self>) -> AnyElement {
        let name = entry.name.clone();
        let path = child_path(&self.path, &name);
        let right = path.clone();
        let directory = entry.kind == "d";
        let file = entry.kind == "f";
        let link = entry.kind == "l";
        let busy = self.busy;
        let elevated = self.elevated;
        let view = cx.entity().downgrade();
        let clicked = path.clone();
        let opened = name.clone();
        let menu_name = name.clone();
        let resolved = child_path(self.physical_path.as_deref().unwrap_or(&self.path), &name);
        let mount = self.mount_for(&resolved);
        let mounted = mount.is_some();
        let host_path = mount
            .filter(|_| self.local_docker)
            .and_then(|mount| mount.source_path(&resolved))
            .map(|path| {
                if directory {
                    path
                } else {
                    path.rsplit_once('/').map_or("/".into(), |(parent, _)| {
                        if parent.is_empty() {
                            "/".into()
                        } else {
                            parent.into()
                        }
                    })
                }
            });
        let open_host = self.open_host_directory.clone();
        let cell = |column, value: String| {
            file_cell(div(), &self.file_widths, column)
                .truncate()
                .text_xs()
                .text_color(cx.theme().muted_foreground)
                .child(value)
        };
        h_flex()
            .id(("container-entry", index))
            .w_full()
            .h(px(28.))
            .flex_none()
            .gap(px(8.))
            .px(px(8.))
            .items_center()
            .cursor_pointer()
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .map(|row| visual::list_row(row, self.selected_entry.as_ref() == Some(&path), cx))
            .on_mouse_down(
                gpui_kit::MouseButton::Right,
                cx.listener(move |this, _, _, cx| {
                    this.selected_entry = Some(right.clone());
                    cx.notify();
                }),
            )
            .child(
                file_cell(h_flex(), &self.file_widths, 0)
                    .gap_2()
                    .items_center()
                    .overflow_hidden()
                    .child(entry_icon(
                        self.icon_theme,
                        &name,
                        directory,
                        false,
                        link,
                        cx,
                    ))
                    .child(crate::sftp::file_name_label(
                        ("container-file-name", index),
                        &name,
                        directory,
                    )),
            )
            .child(cell(
                1,
                if directory {
                    String::new()
                } else {
                    entry.size.map(format_size).unwrap_or_else(|| "—".into())
                },
            ))
            .child(cell(
                2,
                if link {
                    t!("Link")
                } else if directory {
                    t!("Folder")
                } else if file {
                    t!("File")
                } else {
                    t!("Other")
                }
                .into_owned(),
            ))
            .child(cell(
                3,
                entry
                    .modified
                    .map(format_modified)
                    .unwrap_or_else(|| "—".into()),
            ))
            .child(cell(4, entry.permissions.clone()))
            .child(cell(
                5,
                format_owner_group(Some(&entry.owner), Some(&entry.group)),
            ))
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                if !event.standard_click() {
                    return;
                }
                this.selected_entry = Some(clicked.clone());
                if visual::opens_row(event) {
                    if directory {
                        this.list(clicked.clone(), window, cx);
                    } else if file {
                        this.read_file(opened.clone(), false, window, cx);
                    }
                }
                cx.notify();
            }))
            .context_menu(move |menu, _, _| {
                let mut menu = menu;
                if directory || file {
                    let target = view.clone();
                    let open_path = path.clone();
                    let name = menu_name.clone();
                    menu = menu.item(
                        PopupMenuItem::new(if directory { t!("Open") } else { t!("Preview") })
                            .disabled(busy)
                            .on_click(move |_, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    if directory {
                                        this.list(open_path.clone(), window, cx);
                                    } else {
                                        this.read_file(name.clone(), false, window, cx);
                                    }
                                });
                            }),
                    );
                }
                menu = menu.item(copy_path_item(path.clone()));
                if let Some(path) = host_path.clone() {
                    let open_host = open_host.clone();
                    menu = menu.item(
                        PopupMenuItem::new(t!("Open host directory"))
                            .on_click(move |_, window, cx| open_host(path.clone(), window, cx)),
                    );
                }
                if (file || link) && !mounted && !elevated {
                    let target = view.clone();
                    let name = menu_name.clone();
                    menu = menu.separator().item(
                        PopupMenuItem::new(if link {
                            t!("Delete link")
                        } else {
                            t!("Delete")
                        })
                        .icon(Icon::new(IconName::Trash))
                        .disabled(busy)
                        .on_click(move |_, window, cx| {
                            let _ = target.update(cx, |this, cx| {
                                this.confirm_delete(name.clone(), link, window, cx)
                            });
                        }),
                    );
                }
                if file {
                    let target = view.clone();
                    let name = menu_name.clone();
                    menu = menu.item(PopupMenuItem::new(t!("Download")).disabled(busy).on_click(
                        move |_, window, cx| {
                            let _ = target.update(cx, |this, cx| {
                                this.read_file(name.clone(), true, window, cx)
                            });
                        },
                    ));
                }
                menu
            })
            .into_any_element()
    }
}

fn copy_path_item(path: String) -> PopupMenuItem {
    PopupMenuItem::new(t!("Copy path"))
        .icon(Icon::new(IconName::Copy))
        .on_click(move |_, _, cx| cx.write_to_clipboard(ClipboardItem::new_string(path.clone())))
}

impl Render for ContainerFiles {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().downgrade();
        let engines = self.engines.clone();
        let containers = self.containers.clone();
        let parent = self
            .path
            .trim_end_matches('/')
            .rsplit_once('/')
            .map_or(
                "/",
                |(parent, _)| if parent.is_empty() { "/" } else { parent },
            )
            .to_owned();
        let selected = self.selected.as_ref();
        let running = selected.is_some_and(|container| container.state == "running");
        let container_label = selected
            .map(|item| item.names.clone())
            .unwrap_or_else(|| t!("Choose a container").into_owned());
        let mut toolbar = h_flex()
            .h(px(36.))
            .pr_2()
            .pl(px(visual::TOOL_CONTENT_LEFT))
            .flex_none()
            .gap_2()
            .bg(visual::chrome(cx))
            .border_b_1()
            .border_color(visual::subtle_divider(cx))
            .child(
                Button::new("discover-docker")
                    .small()
                    .tool_action(IconName::RefreshCw, self.busy)
                    .label(t!("Refresh"))
                    .on_click(cx.listener(|this, _, window, cx| this.discover(window, cx))),
            );
        if self.elevated || self.system_access.is_some_and(SystemAccess::needs_sudo) {
            toolbar = toolbar.child(docker::sudo_button(&self.access, self.busy, cx));
        }
        if let Some((_, rootless)) = self.engines.get(self.engine) {
            let label = engine_label(*rootless);
            if engines.len() > 1 {
                let target = entity.clone();
                toolbar = toolbar.child(
                    Button::new("container-engine")
                        .small()
                        .outline()
                        .label(label)
                        .disabled(self.busy)
                        .dropdown_menu(move |menu, _, _| {
                            engines
                                .iter()
                                .enumerate()
                                .fold(menu, |menu, (index, (_, rootless))| {
                                    let target = target.clone();
                                    menu.item(PopupMenuItem::new(engine_label(*rootless)).on_click(
                                        move |_, window, cx| {
                                            let _ = target.update(cx, |this, cx| {
                                                this.load_containers(index, window, cx)
                                            });
                                        },
                                    ))
                                })
                        }),
                );
            } else {
                toolbar = toolbar.child(
                    div()
                        .text_xs()
                        .text_color(cx.theme().muted_foreground)
                        .child(label),
                );
            }
        }
        toolbar = toolbar.child(
            Button::new("container-picker")
                .small()
                .outline()
                .label(container_label)
                .disabled(self.busy || containers.is_empty())
                .dropdown_menu(move |menu, _, _| {
                    containers.iter().fold(menu, |menu, item| {
                        let target = entity.clone();
                        let item = item.clone();
                        menu.item(
                            PopupMenuItem::new(format!(
                                "{} · {} · {}",
                                item.names, item.image, item.status
                            ))
                            .on_click(move |_, window, cx| {
                                let _ = target.update(cx, |this, cx| {
                                    this.selected = Some(item.clone());
                                    this.entries.clear();
                                    this.reset_tree();
                                    this.error = None;
                                    this.path = "/".into();
                                    this.input
                                        .update(cx, |input, cx| input.set_value("/", window, cx));
                                    if item.state == "running" {
                                        this.list("/".into(), window, cx);
                                    }
                                    cx.notify();
                                });
                            }),
                        )
                    })
                }),
        );

        let mut view = v_flex()
            .id("container-files-view")
            .focusable()
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, w, cx| {
                if !this.selected.as_ref().is_some_and(|c| c.state == "running") {
                    return;
                }
                let key = &event.keystroke;
                let m = key.modifiers;
                if key.key == "escape" && this.input.read(cx).focus_handle(cx).is_focused(w) {
                    this.input
                        .update(cx, |i, cx| i.set_value(this.path.clone(), w, cx));
                    w.blur(cx);
                } else if key.key == "l"
                    && !m.alt
                    && if cfg!(target_os = "macos") {
                        m.platform && !m.control
                    } else {
                        m.control && !m.platform
                    }
                {
                    if m.shift {
                        cx.write_to_clipboard(ClipboardItem::new_string(this.path.clone()));
                    } else {
                        let n = this.input.read(cx).value().len();
                        crate::dialog_input::focus_name(&this.input, Some(0..n), w, cx);
                    }
                } else {
                    return;
                }
                cx.notify();
                cx.stop_propagation();
                w.prevent_default();
            }))
            .test_support()
            .size_full()
            .min_h_0()
            .child(toolbar);
        if self.elevated {
            view = view.child(
                div()
                    .pr_2()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .py_1()
                    .text_xs()
                    .child(t!("System Docker · sudo inspection")),
            );
        }
        if !self.elevated
            && let Some(hint) = self.system_access.and_then(SystemAccess::group_hint)
        {
            view = view.child(
                div()
                    .pr_2()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .py_1()
                    .text_xs()
                    .child(hint),
            );
        }
        if self.busy {
            view = view.child(div().text_sm().child(if self.uploading {
                t!("Uploading to container")
            } else {
                t!("Loading container files")
            }));
        }
        if let Some(error) = self.access.read(cx).error.as_ref().or(self.error.as_ref()) {
            view = view.child(div().text_sm().child(error.clone()));
        } else if selected.is_some() && !running {
            view = view.child(
                div()
                    .text_sm()
                    .child(t!("Directory browsing requires a running container.")),
            );
        } else if !self.busy && !self.engines.is_empty() && self.containers.is_empty() {
            view = view.child(div().text_sm().child(t!("No containers found.")));
        }
        if running {
            view =
                view.child(
                    h_flex()
                        .h(px(44.))
                        .flex_none()
                        .gap_1()
                        .pr_2()
                        .pl(px(visual::TOOL_CONTENT_LEFT))
                        .bg(visual::chrome(cx))
                        .border_b_1()
                        .border_color(visual::subtle_divider(cx))
                        .child(
                            field_input(
                                &self.input,
                                cx,
                                Input::new(&self.input)
                                    .id("container-path-input")
                                    .w_full()
                                    .h(px(32.))
                                    .text_sm(),
                            )
                            .flex_1()
                            .min_w_0()
                            .relative()
                            .when(
                                !self.input.read(cx).focus_handle(cx).is_focused(window),
                                |el| {
                                    el.child(crate::sftp::path_segments(
                                        &self.path,
                                        self.input.clone(),
                                        5.,
                                        cx.listener(|this, path: &String, w, cx| {
                                            if !this.busy {
                                                this.list(path.clone(), w, cx)
                                            }
                                        }),
                                        cx,
                                    ))
                                },
                            ),
                        )
                        .child(
                            Button::new("container-parent")
                                .small()
                                .file_toolbar_icon(cx)
                                .icon(IconName::ArrowUp)
                                .tooltip(t!("Parent directory"))
                                .disabled(self.busy || self.path == "/")
                                .on_click(cx.listener(move |this, _, window, cx| {
                                    this.list(parent.clone(), window, cx)
                                })),
                        )
                        .child(
                            Button::new("container-root")
                                .small()
                                .file_toolbar_icon(cx)
                                .icon(IconName::House)
                                .tooltip(t!("Container root directory"))
                                .disabled(self.busy || self.path == "/")
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.list("/".into(), window, cx)
                                })),
                        )
                        .child(
                            Button::new("container-refresh-directory")
                                .small()
                                .file_toolbar_icon(cx)
                                .icon(IconName::RefreshCw)
                                .tooltip(t!("Refresh"))
                                .disabled(self.busy)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.list(this.path.clone(), window, cx);
                                })),
                        ),
                );
            let current = self.physical_path.as_deref().unwrap_or(&self.path);
            let mount = self.mount_for(current);
            if let Some(mount) = mount {
                let detail = match mount.kind.as_str() {
                    "bind" => t!(
                        "Bind mount: {path}",
                        path = mount
                            .source_path(current)
                            .unwrap_or_else(|| mount.source.clone())
                    ),
                    "volume" => t!("Docker volume: {name}", name = mount.name.clone()),
                    _ => t!("Mounted path"),
                };
                let mut banner = h_flex()
                    .pr_2()
                    .pl(px(visual::TOOL_CONTENT_LEFT))
                    .gap_2()
                    .text_sm()
                    .child(detail)
                    .child(t!("Read-only in Container files"));
                if self.local_docker
                    && let Some(path) = mount.source_path(current)
                {
                    let open = self.open_host_directory.clone();
                    banner = banner.child(
                        Button::new("open-mounted-host-directory")
                            .small()
                            .outline()
                            .label(t!("Open host directory"))
                            .on_click(move |_, window, cx| open(path.clone(), window, cx)),
                    );
                }
                view = view.child(banner);
            }
            let mut tree = Vec::new();
            self.tree_rows("/", 0, &mut tree, cx);
            let rows = self
                .entries
                .iter()
                .enumerate()
                .map(|(index, entry)| self.file_row(index, entry, cx))
                .collect::<Vec<_>>();
            view = view.child(
                crate::sftp::file_tree_split(
                    "container-tree",
                    "container-tree-divider",
                    v_flex()
                        .id("container-tree-pane")
                        .test_support()
                        .w(px(self.tree_width))
                        .max_w(relative(0.5))
                        .min_w_0()
                        .h_full()
                        .min_h_0()
                        .flex_none()
                        .overflow_hidden()
                        .bg(visual::sidebar(cx))
                        .child(file_scroll_pane(
                            "container-tree",
                            &self.tree_scroll,
                            v_flex().w_full().children(tree),
                        )),
                    |view: &mut Self| &mut view.tree_width,
                    cx,
                )
                .child(
                    v_flex()
                        .id("container-files-table")
                        .when(!self.busy && !self.elevated && mount.is_none(), |target| {
                            target
                                .drag_over::<ExternalPaths>(|style, _, _, cx| {
                                    style.bg(visual::selected(cx))
                                })
                                .on_drop(cx.listener(|this, paths: &ExternalPaths, window, cx| {
                                    cx.stop_propagation();
                                    this.drop_upload(paths, window, cx);
                                }))
                        })
                        .test_support()
                        .flex_1()
                        .min_w_0()
                        .min_h_0()
                        .h_full()
                        .child(
                            div()
                                .id("container-file-columns")
                                .w_full()
                                .h_full()
                                .overflow_x_scrollbar()
                                .child(
                                    v_flex()
                                        .w_full()
                                        .min_w(px(file_table_width(&self.file_widths)))
                                        .flex_none()
                                        .h_full()
                                        .min_h_0()
                                        .child(file_list_header(
                                            "container-files-header",
                                            "container-files",
                                            &self.file_widths,
                                            self.file_order,
                                            |v, order, cx| {
                                                v.file_order = order;
                                                crate::sftp::sort_files(&mut v.entries, order);
                                                v.scroll.set_offset(point(px(0.), px(0.)));
                                                cx.notify();
                                            },
                                            |v| &mut v.file_widths,
                                            cx,
                                        ))
                                        .child(file_scroll_pane(
                                            "container-file-list",
                                            &self.scroll,
                                            v_flex()
                                                .w_full()
                                                .when(
                                                    rows.is_empty()
                                                        && !self.busy
                                                        && self.error.is_none(),
                                                    |el| {
                                                        el.child(
                                                            div()
                                                                .p_3()
                                                                .text_sm()
                                                                .text_color(
                                                                    cx.theme().muted_foreground,
                                                                )
                                                                .child(crate::monitor::detail::tr(
                                                                    "空目录",
                                                                    "Empty directory",
                                                                )),
                                                        )
                                                    },
                                                )
                                                .children(rows),
                                        )),
                                ),
                        ),
                ),
            );
        }
        view
    }
}

fn engine_label(rootless: bool) -> std::borrow::Cow<'static, str> {
    if rootless {
        t!("Rootless Docker")
    } else {
        t!("Docker context")
    }
}

#[cfg(test)]
mod tests {
    use gpui_kit::test::TestWindowExt as _;
    use gpui_kit::{AppContext as _, TestAppContext, px, size};

    use super::{Container, ContainerFiles, Entry, FileIconTheme, Terminal, parse_entries};

    #[test]
    fn mount_navigation_expands_ancestors_and_retains_siblings() {
        let mut dirs =
            std::collections::HashMap::from([("/".to_string(), vec!["etc".to_string()])]);
        let mut expanded = std::collections::HashSet::new();
        for _ in 0..2 {
            super::reveal_ancestors(&mut dirs, &mut expanded, "/var/lib/mysql");
        }
        assert_eq!(dirs["/"], ["etc", "var"]);
        assert_eq!(dirs["/var/lib"], ["mysql"]);
        assert!(expanded.contains("/") && expanded.contains("/var/lib"));
    }

    fn listing() -> Vec<Entry> {
        parse_entries(concat!(
            "f\x00nginx.conf\x00",
            "8192\x00",
            "1733000000.125\x00",
            "-rw-r--r--\x00deploy\x00staff\x00",
            "d\x00conf.d\x00",
            "4096\x00",
            "1733000001.000\x00",
            "drwxr-xr-x\x00root\x00root\x00",
        ))
        .unwrap()
    }

    #[test]
    #[ignore = "requires Docker with alpine:3.22 and debian:trixie-slim"]
    fn docker_directory_listing_supports_busybox_and_gnu() {
        use std::process::Command;
        for image in ["alpine:3.22", "debian:trixie-slim"] {
            let script = format!(
                r#"set -e
mkdir -p "/tmp/a 'folder/sub"
printf 'abc' > "/tmp/a 'folder/.hidden file"
ln -s missing "/tmp/a 'folder/broken"
{}"#,
                super::LIST_DIRECTORY
            );
            let run = |path: &str| {
                Command::new("docker")
                    .args([
                        "run",
                        "--rm",
                        "--pull=never",
                        image,
                        "sh",
                        "-c",
                        &script,
                        "sh",
                        path,
                    ])
                    .output()
                    .unwrap()
            };
            for (path, kind) in [
                ("/etc", "dir"),
                ("/etc/hosts", "file"),
                ("/no-such-directory", "missing"),
            ] {
                let probe = Command::new("docker")
                    .args([
                        "run",
                        "--rm",
                        "--pull=never",
                        image,
                        "sh",
                        "-c",
                        super::MOUNT_PATH_KIND,
                        "sh",
                        path,
                    ])
                    .output()
                    .unwrap();
                assert!(probe.status.success());
                assert_eq!(probe.stdout, kind.as_bytes());
            }
            let result = run("/tmp/a 'folder");
            assert!(
                result.status.success(),
                "{image}: {}",
                String::from_utf8_lossy(&result.stderr)
            );
            let rows = parse_entries(std::str::from_utf8(&result.stdout).unwrap()).unwrap();
            assert_eq!(rows.len(), 3);
            assert_eq!(rows[0].kind, "d");
            assert_eq!(rows[1].name, ".hidden file");
            assert_eq!(rows[1].size, Some(3));
            assert!(rows[1].modified.is_some());
            assert_eq!(rows[1].owner, "root");
            assert_eq!(rows[2].kind, "l");
            let root = run("/");
            assert!(root.status.success());
            assert!(
                parse_entries(std::str::from_utf8(&root.stdout).unwrap())
                    .unwrap()
                    .iter()
                    .any(|entry| entry.name == "tmp" && entry.kind == "d")
            );
            let missing = run("/no-such-directory");
            assert!(!missing.status.success());
            assert!(!missing.stderr.is_empty());
        }
    }

    #[test]
    fn parses_docker_find_metadata_and_sorts_folders_first() {
        let entries = listing();
        assert_eq!(entries[0].name, "conf.d");
        let file = &entries[1];
        assert_eq!(file.name, "nginx.conf");
        assert_eq!(file.size, Some(8192));
        assert_eq!(file.modified, Some(1733000000));
        assert_eq!(file.permissions, "-rw-r--r--");
        assert_eq!(file.owner, "deploy");
        assert_eq!(file.group, "staff");
        assert!(parse_entries("f\x00partial\x00").is_err());
    }

    #[test]
    #[ignore = "requires a local Docker daemon and the debian:trixie-slim image"]
    fn docker_upload_copies_files_and_rechecks_conflicts() {
        use std::process::{Command, Stdio};

        use super::{ContainerDelete, ContainerUpload, Engine, Mount, pack_portable_paths};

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
                "--tmpfs",
                "/protected space",
                "debian:trixie-slim",
                "sleep",
                "90",
            ])
            .output()
            .unwrap();
        assert!(
            started.status.success(),
            "{}",
            String::from_utf8_lossy(&started.stderr)
        );
        let fixture = Fixture(String::from_utf8(started.stdout).unwrap().trim().into());
        let local = tempfile::tempdir().unwrap();
        let file = local.path().join("config with 'quotes'.yml");
        let folder = local.path().join("nested");
        let payload = b"enabled: true\n";
        std::fs::write(&file, payload).unwrap();
        std::fs::create_dir(&folder).unwrap();
        std::fs::write(folder.join("text.txt"), b"inside").unwrap();
        let plan = ContainerUpload {
            sources: vec![file.clone(), folder],
            names: vec![
                file.file_name().unwrap().to_str().unwrap().into(),
                "nested".into(),
            ],
            engine: Engine::Current,
            container: Container {
                id: fixture.0.clone(),
                names: "fixture".into(),
                image: "debian".into(),
                status: "Up".into(),
                state: "running".into(),
            },
            directory: "/tmp".into(),
        };
        let archive = tempfile::NamedTempFile::new().unwrap();
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime
            .block_on(pack_portable_paths(&plan.sources, archive.path()))
            .unwrap();
        let size = std::fs::metadata(archive.path()).unwrap().len();
        let upload = |plan: &ContainerUpload, expected, size| {
            Command::new("sh")
                .args(["-c", &plan.command(expected, size)])
                .stdin(Stdio::from(std::fs::File::open(archive.path()).unwrap()))
                .output()
                .unwrap()
        };
        assert!(!upload(&plan, "missing\nmissing", size + 1).status.success());
        let result = upload(&plan, "missing\nmissing", size);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let installed = Command::new("docker")
            .args(["exec", &fixture.0, "cat", "/tmp/nested/text.txt"])
            .output()
            .unwrap();
        assert_eq!(installed.stdout, b"inside");
        assert!(!upload(&plan, "missing\nmissing", size).status.success());
        let mut replacement = plan.clone();
        replacement.sources.truncate(1);
        replacement.names.truncate(1);
        std::fs::write(&file, b"enabled: false\n").unwrap();
        runtime
            .block_on(pack_portable_paths(&replacement.sources, archive.path()))
            .unwrap();
        let size = std::fs::metadata(archive.path()).unwrap().len();
        let result = upload(&replacement, "file", size);
        assert!(
            result.status.success(),
            "{}",
            String::from_utf8_lossy(&result.stderr)
        );
        let target = format!("/tmp/{}", replacement.names[0]);
        let installed = Command::new("docker")
            .args(["exec", &fixture.0, "cat", &target])
            .output()
            .unwrap();
        assert_eq!(installed.stdout, b"enabled: false\n");
        assert_ne!(installed.stdout, payload);

        let remote = |args: &[&str]| {
            Command::new("docker")
                .arg("exec")
                .arg(&fixture.0)
                .args(args)
                .output()
                .unwrap()
        };
        let run = |command: &str| Command::new("sh").args(["-c", command]).output().unwrap();
        assert!(remote(&["touch", "/protected space/keep"]).status.success());
        assert!(
            remote(&["ln", "-s", "/protected space", "/tmp/alias"])
                .status
                .success()
        );
        let mut deleting = ContainerDelete {
            container: plan.container.clone(),
            engine: Engine::Current,
            directory: "/tmp/alias".into(),
            name: "keep".into(),
            link: false,
        };
        assert!(!run(&deleting.command(None)).status.success());
        let mut mounted_upload = replacement.clone();
        mounted_upload.directory = "/tmp/alias".into();
        assert_eq!(run(&mounted_upload.checks()).stdout, b"mounted\n");
        assert!(!upload(&mounted_upload, "missing", size).status.success());
        assert!(
            remote(&["test", "-f", "/protected space/keep"])
                .status
                .success()
        );

        deleting.directory = "/tmp".into();
        deleting.name = "alias".into();
        deleting.link = true;
        let identity = run(&deleting.command(None));
        assert!(identity.status.success());
        let identity = String::from_utf8(identity.stdout).unwrap();
        assert_eq!(
            run(&deleting.command(Some(identity.trim_end()))).stdout,
            b"deleted\n"
        );
        assert!(
            remote(&["test", "-f", "/protected space/keep"])
                .status
                .success()
        );

        deleting.name = replacement.names[0].clone();
        deleting.link = false;
        let identity = String::from_utf8(run(&deleting.command(None)).stdout).unwrap();
        let modified = remote(&["touch", "-t", "200001010000", &target]);
        assert!(
            modified.status.success(),
            "{}",
            String::from_utf8_lossy(&modified.stderr)
        );
        assert_eq!(
            run(&deleting.command(Some(identity.trim_end()))).stdout,
            b"changed\n"
        );
        let identity = String::from_utf8(run(&deleting.command(None)).stdout).unwrap();
        assert_eq!(
            run(&deleting.command(Some(identity.trim_end()))).stdout,
            b"deleted\n"
        );
        assert!(!remote(&["test", "-e", &target]).status.success());

        let mount: Mount =
            serde_json::from_str(r#"{"Type":"bind","Source":"/srv/app","Destination":"/app"}"#)
                .unwrap();
        assert_eq!(mount.source_path("/app/conf"), Some("/srv/app/conf".into()));
        assert_eq!(mount.source_path("/app2"), None);
    }

    #[gpui_kit::test]
    fn container_browser_shows_tree_path_and_shared_table(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let handle = cx.open_window(size(px(1100.), px(600.)), |window, cx| {
            let terminal = cx.new(|_| Terminal::new(80, 24));
            let access = cx.new(|cx| crate::docker::DockerAccess::new(terminal.clone(), false, cx));
            let browser = cx.new(|cx| {
                let mut browser = ContainerFiles::new(
                    terminal,
                    access,
                    std::sync::Arc::new(
                        tokio::runtime::Builder::new_current_thread()
                            .enable_all()
                            .build()
                            .unwrap(),
                    ),
                    FileIconTheme::Color,
                    std::rc::Rc::new(|_, _, _| {}),
                    window,
                    cx,
                );
                browser.error = None;
                browser.selected = Some(Container {
                    id: "example".into(),
                    names: "nginx".into(),
                    image: "nginx".into(),
                    status: "Up".into(),
                    state: "running".into(),
                });
                browser.entries = listing();
                browser.expanded.insert("/".into());
                browser.directories.insert(
                    "/".into(),
                    vec!["conf.d".into(), "临时 systemd-private-".repeat(10)],
                );
                browser
            });
            gpui_kit::component::Root::new(browser, window, cx)
        });
        cx.update_window(handle.into(), |_, window, cx| {
            window.render_frame(cx);
            let tree = window.find("container-tree-pane").bounds();
            let header = window.find("container-files-header").bounds();
            assert!(tree.right() <= header.left());
            assert_eq!(header.size.height, px(32.));
            assert!(window.try_find("container-path-input").is_some());
            window.click(("file-sort", 1usize), cx);
            window.render_frame(cx);
            window.press(
                if cfg!(target_os = "macos") {
                    "cmd-l"
                } else {
                    "ctrl-l"
                },
                cx,
            );
            window.render_frame(cx);
            assert_eq!(window.find("container-path-input").focused(), Some(true));
            window.press("escape", cx);
            window.render_frame(cx);
            assert_eq!(window.find("container-path-input").focused(), Some(false));
            for (target, expected) in [(360., 360.), (800., 520.), (50., 140.), (220., 220.)] {
                let start = window.find("container-tree-divider").bounds().center();
                window.drag(
                    start,
                    gpui_kit::point(tree.left() + px(target), start.y),
                    cx,
                );
                window.render_frame(cx);
                let pane = window.find("container-tree-pane").bounds();
                let label = window.find(("container-tree-name", 2usize));
                assert_eq!(
                    label.label(),
                    Some("临时 systemd-private-".repeat(10).as_str())
                );
                assert!(label.bounds().right() <= pane.right());
                assert!(label.bounds().size.height <= px(28.));
                assert!(label.bounds().size.width > px(0.));
                assert_eq!(pane.size.width, px(expected));
                assert_eq!(
                    window.find("container-files-table").bounds().left(),
                    pane.right() + px(1.)
                );
            }
            let divider = |index: usize| ("file-divider", index);
            for column in 0..6 {
                assert!(window.try_find(divider(column)).is_some());
            }
            let first = window.find(divider(0)).bounds().center();
            let second = window.find(divider(1)).bounds().center();
            window.drag(second, gpui_kit::point(second.x + px(64.), second.y), cx);
            window.render_frame(cx);
            assert_eq!(window.find(divider(0)).bounds().center(), first);
            assert_eq!(
                window.find(divider(1)).bounds().center().x,
                second.x + px(64.)
            );
            assert_eq!(
                crate::columns::load("container-files", super::FILE_WIDTHS)[1],
                136.
            );
        })
        .unwrap();
    }
}
