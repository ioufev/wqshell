//! Docker CLI commands shared by the two container tabs.

use serde::Deserialize;

use crate::workspace::shell_quote;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Engine {
    Current,
    RootlessContext,
    RootlessSocket,
    UserRuntimeSocket,
    SystemSocket,
}

// Rootless installations can place the CLI in ~/bin. SSH exec commands need
// not source the login user's profile, so extend PATH for Docker only.
const DOCKER: &str = r#"env PATH="$PATH:$HOME/bin:$HOME/.local/bin" docker"#;
const EXPLICIT_DOCKER: &str =
    r#"env -u DOCKER_HOST -u DOCKER_CONTEXT PATH="$PATH:$HOME/bin:$HOME/.local/bin" docker"#;

impl Engine {
    pub(crate) const CANDIDATES: [(&'static str, Self); 5] = [
        ("current", Self::Current),
        ("rootless-context", Self::RootlessContext),
        ("rootless", Self::RootlessSocket),
        ("user-runtime", Self::UserRuntimeSocket),
        ("system", Self::SystemSocket),
    ];

    pub(crate) fn from_probe(label: &str, rootless: bool) -> Option<Self> {
        let engine = Self::CANDIDATES
            .iter()
            .find_map(|(key, engine)| (*key == label).then_some(*engine))?;
        (rootless || matches!(engine, Self::Current | Self::SystemSocket)).then_some(engine)
    }

    pub(crate) fn command(self) -> String {
        let args = match self {
            Self::Current => return DOCKER.into(),
            Self::RootlessContext => "--context rootless",
            Self::RootlessSocket => {
                r#"--host "unix://${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/docker.sock""#
            }
            Self::UserRuntimeSocket => r#"--host "unix:///run/user/$(id -u)/docker.sock""#,
            Self::SystemSocket => "--host unix:///var/run/docker.sock",
        };
        format!("{EXPLICIT_DOCKER} {args}")
    }

    pub(crate) fn endpoint_command(self) -> String {
        let context_format = "'{{.Endpoints.docker.Host}}'";
        match self {
            Self::SystemSocket => "printf unix:///var/run/docker.sock".into(),
            Self::Current => format!(
                r#"if [ -n "${{DOCKER_HOST:-}}" ] && [ -z "${{DOCKER_CONTEXT:-}}" ]; then printf '%s' "$DOCKER_HOST"; else {DOCKER} context inspect --format {context_format} "$({DOCKER} context show)"; fi"#,
            ),
            Self::RootlessContext => {
                format!("{EXPLICIT_DOCKER} context inspect --format {context_format} rootless")
            }
            Self::RootlessSocket => {
                r#"printf 'unix://%s/docker.sock' "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}""#.into()
            }
            Self::UserRuntimeSocket => {
                r#"printf 'unix:///run/user/%s/docker.sock' "$(id -u)""#.into()
            }
        }
    }

    pub(crate) fn context_command(self) -> String {
        match self {
            Self::Current => format!("{DOCKER} context show"),
            Self::SystemSocket => "printf 'default'".into(),
            _ => "printf 'rootless'".into(),
        }
    }

    pub(crate) fn containers_command(self, format: &str) -> String {
        format!(
            "{} ps -a --no-trunc --format {}",
            self.command(),
            shell_quote(format)
        )
    }
}

#[derive(Clone, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Container {
    #[serde(rename = "ID")]
    pub id: String,
    pub names: String,
    pub image: String,
    pub status: String,
    pub state: String,
}

pub(crate) fn is_rootless(options: &[String]) -> bool {
    options.iter().any(|option| {
        option
            .split(',')
            .any(|part| matches!(part.trim(), "name=rootless" | "rootless"))
    })
}

pub(crate) const ENGINE_INFO_FIELDS: &[(&str, &str)] = &[
    ("id", ".ID"),
    ("server", ".ServerVersion"),
    ("driver", ".Driver"),
    ("root", ".DockerRootDir"),
    ("security", ".SecurityOptions"),
    ("registry", ".RegistryConfig"),
];

pub(crate) fn json_template(fields: &[(&str, &str)]) -> String {
    let fields = fields
        .iter()
        .map(|(key, expression)| format!("\"{key}\":{{{{json {expression}}}}}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{fields}}}")
}

use gpui_kit::component::{
    Disableable as _, Sizable, WindowExt,
    button::{Button, ButtonVariants as _},
    dialog::{DialogAction, DialogButtonProps, DialogClose, DialogFooter},
    input::{InputContentType, InputState},
};
use gpui_kit::{
    App, AppContext as _, Context, Entity, ParentElement as _, Subscription, Window, px,
};
use zeroize::Zeroizing;

use crate::{i18n::t, terminal::Terminal};

const SYSTEM_DIAGNOSTIC: &str = "\n__wqshell_docker_system_access__=";

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum SystemAccess {
    Accessible,
    PermissionDenied { docker_group: bool },
    MissingCli,
    Unavailable,
}

impl SystemAccess {
    pub(crate) fn needs_sudo(self) -> bool {
        matches!(self, Self::PermissionDenied { .. })
    }

    pub(crate) fn group_hint(self) -> Option<std::borrow::Cow<'static, str>> {
        matches!(self, Self::PermissionDenied { docker_group: true }).then(|| {
            t!("For permanent Docker access, ask an administrator about joining the docker group, then reconnect. The group grants root-level privileges.")
        })
    }

    pub(crate) fn error(self) -> String {
        match self {
            Self::Accessible => t!("No Docker instance is accessible to the SSH login user."),
            Self::PermissionDenied { .. } => {
                t!("The SSH login user cannot access the system Docker socket.")
            }
            Self::MissingCli => t!("Docker CLI was not found in the remote user's PATH."),
            Self::Unavailable => {
                t!("The system Docker daemon is unavailable. Check whether it is running.")
            }
        }
        .into_owned()
    }
}

// Emit a separate diagnostic record so an unreadable system daemon never
// masks a working rootless engine or corrupts the discovery payload.
pub(crate) fn system_access_command() -> String {
    let docker = Engine::SystemSocket.command();
    format!(
        r#"
if ! (export PATH="$PATH:$HOME/bin:$HOME/.local/bin"; command -v docker >/dev/null); then
    access=missing
elif error=$(LC_ALL=C {docker} info --format '{{{{.ID}}}}' 2>&1); then
    access=accessible
else
    case "$error" in
        *"permission denied"*docker.sock*|*docker.sock*"permission denied"*)
            access=denied
            case "$(stat -Lc '%G:%A' /var/run/docker.sock 2>/dev/null)" in
                docker:?????w*) access=denied-group ;;
            esac
            ;;
        *) access=unavailable ;;
    esac
fi
printf '\n__wqshell_docker_system_access__=%s\n' "$access"
"#
    )
}

pub(crate) fn split_system_access(output: &str) -> (&str, Option<SystemAccess>) {
    let Some((data, access)) = output.rsplit_once(SYSTEM_DIAGNOSTIC) else {
        return (output, None);
    };
    let access = match access.trim() {
        "accessible" => SystemAccess::Accessible,
        "denied" => SystemAccess::PermissionDenied {
            docker_group: false,
        },
        "denied-group" => SystemAccess::PermissionDenied { docker_group: true },
        "missing" => SystemAccess::MissingCli,
        _ => SystemAccess::Unavailable,
    };
    (data, Some(access))
}

pub(crate) fn discovery_engines(elevated: bool) -> &'static [(&'static str, Engine)] {
    if elevated {
        &[("system", Engine::SystemSocket)]
    } else {
        &Engine::CANDIDATES
    }
}

struct DockerGrant {
    generation: u64,
    password: Option<Zeroizing<String>>,
}

pub(crate) struct DockerAccess {
    pub(crate) port_epoch: u64,
    login_is_root: bool,
    terminal: Entity<Terminal>,
    grant: Option<DockerGrant>,
    request: u64,
    pub(crate) busy: bool,
    pub(crate) error: Option<String>,
    _terminal_observer: Subscription,
}

impl DockerAccess {
    pub(crate) fn new(
        terminal: Entity<Terminal>,
        login_is_root: bool,
        cx: &mut Context<Self>,
    ) -> Self {
        let observer = Self::observe_terminal(&terminal, cx);
        Self {
            terminal,
            port_epoch: 0,
            login_is_root,
            grant: None,
            request: 0,
            busy: false,
            error: None,
            _terminal_observer: observer,
        }
    }

    fn observe_terminal(terminal: &Entity<Terminal>, cx: &mut Context<Self>) -> Subscription {
        cx.observe(terminal, |this, terminal, cx| {
            let terminal = terminal.read(cx);
            if (this.grant.is_some() || this.busy)
                && (!terminal.is_connected()
                    || this
                        .grant
                        .as_ref()
                        .is_some_and(|grant| grant.generation != terminal.session_generation()))
            {
                this.clear(cx);
            }
        })
    }

    pub(crate) fn replace_terminal(&mut self, terminal: Entity<Terminal>, cx: &mut Context<Self>) {
        self._terminal_observer = Self::observe_terminal(&terminal, cx);
        self.terminal = terminal;
        self.clear(cx);
    }

    pub(crate) fn sample_key(&self, elevated: bool, cx: &App) -> Option<(u64, u64)> {
        let t = self.terminal.read(cx);
        (self.elevated() == elevated && t.is_connected())
            .then(|| (t.session_generation(), self.port_epoch))
    }
    pub(crate) fn elevated(&self) -> bool {
        self.grant.is_some()
    }

    pub(crate) fn clear(&mut self, cx: &mut Context<Self>) {
        self.request = self.request.wrapping_add(1);
        self.port_epoch += 1;
        self.grant = None;
        self.error = None;
        self.busy = false;
        cx.notify();
    }

    pub(crate) fn exec(
        &self,
        command: String,
        elevated: bool,
        cx: &App,
    ) -> Option<tokio::sync::oneshot::Receiver<anyhow::Result<String>>> {
        let terminal = self.terminal.read(cx);
        if self.elevated() != elevated {
            return None;
        }
        match &self.grant {
            Some(grant) => {
                if !terminal.is_connected() || terminal.session_generation() != grant.generation {
                    return None;
                }
                terminal
                    .session_writer()?
                    .exec_sudo(
                        docker_sudo_command(&command),
                        grant.password.as_ref().map(|p| p.to_string()),
                    )
                    .ok()
            }
            None => terminal
                .session_writer()?
                .exec_with_diagnostics(command, true)
                .ok(),
        }
    }

    pub(crate) fn authorize(
        &mut self,
        password: Option<Zeroizing<String>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.busy || self.elevated() {
            return;
        }
        let terminal = self.terminal.read(cx);
        let Some(writer) = terminal
            .session_writer()
            .filter(|_| terminal.is_connected())
        else {
            self.error = Some(t!("Docker requires an active SSH session.").into_owned());
            cx.notify();
            return;
        };
        let generation = terminal.session_generation();
        let command = format!(
            "{} info --format '{{{{.ID}}}}' || true",
            Engine::SystemSocket.command()
        );
        let reply = match writer.exec_sudo(
            docker_sudo_command(&command),
            password.as_ref().map(|p| p.to_string()),
        ) {
            Ok(reply) => reply,
            Err(error) => {
                self.error = Some(error.to_string());
                cx.notify();
                return;
            }
        };
        self.request = self.request.wrapping_add(1);
        let request = self.request;
        self.busy = true;
        self.error = None;
        cx.notify();
        let window = window.window_handle();
        cx.spawn(async move |access, cx| {
            let result = reply
                .await
                .map_err(anyhow::Error::from)
                .and_then(|result| result);
            let prompt = access
                .update(cx, move |this, cx| {
                    if this.request != request {
                        return false;
                    }
                    if !this.terminal.read(cx).is_connected()
                        || this.terminal.read(cx).session_generation() != generation
                    {
                        this.clear(cx);
                        return false;
                    }
                    this.busy = false;
                    let prompt = match result {
                        Ok(id) if !id.trim().is_empty() => {
                            this.grant = Some(DockerGrant {
                                generation,
                                password,
                            });
                            false
                        }
                        Err(error) if error.is::<wqshell_ssh::SudoPasswordRequired>() => true,
                        Err(error) => {
                            this.error = Some(error.to_string());
                            false
                        }
                        Ok(_) => {
                            this.error = Some(SystemAccess::Unavailable.error());
                            false
                        }
                    };
                    cx.notify();
                    prompt
                })
                .unwrap_or(false);
            if prompt {
                let _ = cx.update(|cx| {
                    let _ = window.update(cx, |_, window, cx| {
                        DockerAccess::prompt_password(access.clone(), request, window, cx);
                    });
                });
            }
        })
        .detach();
    }

    fn prompt_password(
        access: gpui_kit::WeakEntity<Self>,
        request: u64,
        window: &mut Window,
        cx: &mut App,
    ) {
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder(t!("Remote sudo password")));
        let focus = input.clone();
        window.open_dialog(cx, move |dialog, _, _| {
            let dialog = crate::overlay::form(dialog);
            let field = input.clone();
            let input = input.clone();
            let access = access.clone();
            dialog
                .title(t!("Use sudo for system Docker"))
                .width(px(400.))
                .content(move |body, window, cx| {
                    body.child(crate::dialog_input::form_input(
                        &field,
                        window,
                        cx,
                        |input| {
                            input
                                .id("docker-sudo-password")
                                .content_type(InputContentType::Password)
                        },
                    ))
                })
                .footer(
                    DialogFooter::new()
                        .child(
                            DialogClose::new()
                                .child(Button::new("cancel").outline().label(t!("Cancel"))),
                        )
                        .child(
                            DialogAction::new().child(
                                Button::new("docker-sudo-submit")
                                    .primary()
                                    .label(t!("Use sudo")),
                            ),
                        ),
                )
                .button_props(DialogButtonProps::default().on_ok(move |_, window, cx| {
                    let password = Zeroizing::new(input.read(cx).value().to_string());
                    if password.is_empty() {
                        return false;
                    }
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    let _ = access.update(cx, |this, cx| {
                        if this.request == request {
                            this.authorize(Some(password), window, cx);
                        }
                    });
                    true
                }))
        });
        crate::dialog_input::focus_name_on_open(&focus, None, window, cx);
    }
}

fn docker_sudo_command(command: &str) -> String {
    // Start with a system PATH. The Docker CLI and other tools must never come
    // from the SSH user's writable paths when executing the inspection as root.
    // Keep command stderr away from the sudo password prompt detector.
    let script = format!(
        "PATH=/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin; HOME=/root; export PATH HOME; unset DOCKER_HOST DOCKER_CONTEXT DOCKER_CONFIG; exec 2>/dev/null;\n{command}"
    );
    format!(
        "exec sudo -k -S -H -p {} -u root -- /bin/sh -c {}",
        shell_quote(wqshell_ssh::SUDO_PROMPT),
        shell_quote(&script),
    )
}

pub(crate) fn sudo_button(access: &Entity<DockerAccess>, pending: bool, cx: &App) -> Button {
    if access.read(cx).login_is_root {
        return crate::visual::root_identity(Button::new("docker-sudo-mode").small().ghost(), cx)
            .disabled(true);
    }
    let elevated = access.read(cx).elevated();
    let access = access.clone();
    Button::new("docker-sudo-mode")
        .small()
        .outline()
        .label(if elevated {
            t!("Exit sudo mode")
        } else {
            t!("View with sudo")
        })
        .disabled(pending || access.read(cx).busy)
        .on_click(move |_, window, cx| {
            access.update(cx, |access, cx| {
                if elevated {
                    access.clear(cx);
                } else {
                    access.authorize(None, window, cx);
                }
            });
        })
}

#[cfg(all(test, unix))]
mod access_tests {
    use super::*;
    use std::{fs, os::unix::fs::PermissionsExt as _, process::Command};

    #[test]
    fn diagnoses_missing_cli_unavailable_daemon_and_socket_permission() {
        let home = tempfile::tempdir().unwrap();
        let bin = home.path().join("bin");
        fs::create_dir(&bin).unwrap();
        let cli = bin.join("docker");
        let probe = || {
            let output = Command::new("/bin/sh")
                .args(["-c", &system_access_command()])
                .env("HOME", home.path())
                .env("PATH", "/usr/bin:/bin")
                .output()
                .unwrap();
            assert!(output.status.success());
            split_system_access(&String::from_utf8(output.stdout).unwrap())
                .1
                .unwrap()
        };
        if !Command::new("/bin/sh")
            .args(["-c", "command -v docker"])
            .env("PATH", "/usr/bin:/bin")
            .output()
            .unwrap()
            .status
            .success()
        {
            assert!(matches!(probe(), SystemAccess::MissingCli));
        }
        for (line, allowed) in [
            (
                "Cannot connect to the Docker daemon at unix:///var/run/docker.sock",
                false,
            ),
            (
                "dial unix /var/run/docker.sock: connect: permission denied",
                true,
            ),
        ] {
            fs::write(
                &cli,
                format!(
                    "#!/bin/sh\nprintf '%s\\n' {} >&2\nexit 1\n",
                    shell_quote(line)
                ),
            )
            .unwrap();
            fs::set_permissions(&cli, fs::Permissions::from_mode(0o755)).unwrap();
            assert_eq!(probe().needs_sudo(), allowed);
        }
        fs::write(&cli, "#!/bin/sh\nprintf 'system-engine\\n'\n").unwrap();
        assert!(matches!(probe(), SystemAccess::Accessible));
    }

    #[test]
    fn elevated_discovery_targets_only_the_system_socket() {
        assert_eq!(discovery_engines(true), &[("system", Engine::SystemSocket)]);
        assert!(discovery_engines(false).contains(&("rootless", Engine::RootlessSocket)));
        let command = docker_sudo_command("docker info");
        assert!(command.starts_with("exec sudo -k -S -H -p "));
        assert!(command.contains("exec 2>/dev/null"));
        assert!(command.contains(wqshell_ssh::SUDO_PROMPT));
    }
}
