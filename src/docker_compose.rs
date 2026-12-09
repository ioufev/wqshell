use std::collections::BTreeMap;

use crate::{docker::Container, docker_session::Target, i18n::t, workspace::shell_quote};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct ProjectFiles {
    pub directory: String,
    pub config: String,
}

impl ProjectFiles {
    pub fn usable(&self) -> bool {
        self.directory.starts_with('/')
            && !self.config.is_empty()
            && self.config.split(',').all(|path| path.starts_with('/'))
    }
}

#[derive(Clone, Default)]
pub(crate) struct Service {
    pub containers: Vec<Container>,
}

impl Service {
    pub fn running(&self) -> usize {
        self.containers
            .iter()
            .filter(|item| item.state == "running")
            .count()
    }

    pub fn can_start(&self) -> bool {
        self.containers
            .iter()
            .any(|item| matches!(item.state.as_str(), "exited" | "created"))
    }

    pub fn can_stop(&self) -> bool {
        self.containers.iter().any(|item| item.state == "running")
    }
}

#[derive(Clone)]
pub(crate) struct Project {
    pub target: Target,
    pub name: String,
    pub engine_label: String,
    pub files: ProjectFiles,
    pub services: BTreeMap<String, Service>,
}

impl Project {
    /// Recheck project membership before invoking Compose against the saved files.
    pub fn command(&self, verb: &str, service: Option<&str>, options: &[&str]) -> String {
        let environment = self.target.engine.command();
        let project_filter =
            shell_quote(&format!("label=com.docker.compose.project={}", self.name));
        let mut ids = self
            .services
            .values()
            .flat_map(|service| {
                service
                    .containers
                    .iter()
                    .map(|container| container.id.as_str())
            })
            .collect::<Vec<_>>();
        ids.sort_unstable();
        let expected = shell_quote(&ids.join("\n"));
        let membership = if verb == "logs" {
            String::new()
        } else {
            format!(
                "actual=$({environment} ps -aq --no-trunc --filter {project_filter}) || exit; actual=$(printf '%s\\n' \"$actual\" | LC_ALL=C sort); test \"$actual\" = {expected} || {{ printf '%s\\n' {} >&2; exit 1; }}; ",
                shell_quote(&t!(
                    "Compose project membership changed. Refresh and try again."
                )),
            )
        };
        let mut args = vec![
            "--project-name",
            &self.name,
            "--project-directory",
            &self.files.directory,
        ];
        for path in self.files.config.split(',') {
            args.extend(["--file", path]);
        }
        args.push(verb);
        args.extend(options);
        if let Some(service) = service {
            args.extend(["--", service]);
        }
        let project = shell_quote(&self.name);
        let directory = shell_quote(&self.files.directory);
        let config = shell_quote(&self.files.config);
        let id = shell_quote(&self.target.container.id);
        let changed = shell_quote(&t!(
            "Compose project configuration changed. Refresh and try again."
        ));
        let unchanged = format!(
            "test \"$({environment} inspect --format '{{{{index .Config.Labels \"com.docker.compose.project\"}}}}' {id})\" = {project} && \
             test \"$({environment} inspect --format '{{{{index .Config.Labels \"com.docker.compose.project.working_dir\"}}}}' {id})\" = {directory} && \
             test \"$({environment} inspect --format '{{{{index .Config.Labels \"com.docker.compose.project.config_files\"}}}}' {id})\" = {config}",
        );
        let instance = shell_quote(&self.target.instance);
        let instance_changed =
            shell_quote(&t!("The Docker instance changed. Refresh and try again."));
        format!(
            "test \"$({environment} info --format '{{{{.ID}}}}')\" = {instance} || {{ printf '%s\\n' {instance_changed} >&2; exit 1; }}; \
             {membership}{unchanged} || {{ printf '%s\\n' {changed} >&2; exit 1; }}; {}",
            self.target.command("compose", &args),
        )
    }
}
