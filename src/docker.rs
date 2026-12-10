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
