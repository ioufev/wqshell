//! Docker CLI commands shared by the two container tabs.

use serde::Deserialize;

use crate::workspace::shell_quote;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Engine {
    Current,
    RootlessSocket,
    SystemSocket,
}

impl Engine {
    pub(crate) fn command(self) -> &'static str {
        match self {
            Self::Current => "docker",
            Self::SystemSocket => "env -u DOCKER_CONTEXT docker --host unix:///var/run/docker.sock",
            Self::RootlessSocket => {
                "env -u DOCKER_CONTEXT docker --host \"unix://${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/docker.sock\""
            }
        }
    }

    pub(crate) fn endpoint_command(self) -> &'static str {
        match self {
            Self::SystemSocket => "printf unix:///var/run/docker.sock",
            Self::Current => {
                r#"if [ -n "${DOCKER_HOST:-}" ] && [ -z "${DOCKER_CONTEXT:-}" ]; then printf '%s' "$DOCKER_HOST"; else docker context inspect --format '{{.Endpoints.docker.Host}}' "$(docker context show)"; fi"#
            }
            Self::RootlessSocket => {
                r#"printf 'unix://%s/docker.sock' "${XDG_RUNTIME_DIR:-/run/user/$(id -u)}""#
            }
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

pub(crate) const ENGINE_INFO_FIELDS: &[(&str, &str)] = &[
    ("id", ".ID"),
    ("server", ".ServerVersion"),
    ("driver", ".Driver"),
    ("root", ".DockerRootDir"),
    ("running", ".ContainersRunning"),
    ("stopped", ".ContainersStopped"),
    ("paused", ".ContainersPaused"),
    ("security", ".SecurityOptions"),
];

pub(crate) fn json_template(fields: &[(&str, &str)]) -> String {
    let fields = fields
        .iter()
        .map(|(key, expression)| format!("\"{key}\":{{{{json {expression}}}}}"))
        .collect::<Vec<_>>()
        .join(",");
    format!("{{{fields}}}")
}
