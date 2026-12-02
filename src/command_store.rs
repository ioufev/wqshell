use std::io::Write as _;
use std::path::PathBuf;

use anyhow::Context as _;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Default, Eq, PartialEq, Deserialize, Serialize)]
pub struct QuickCommand {
    pub id: String,
    pub name: String,
    pub command: String,
}

#[derive(Clone, Debug, Eq, PartialEq, Deserialize, Serialize)]
pub struct HistoryEntry {
    pub host_id: String,
    pub command: String,
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct CommandLibrary {
    #[serde(default)]
    pub history: Vec<HistoryEntry>,
    #[serde(default)]
    pub quick_commands: Vec<QuickCommand>,
}

impl CommandLibrary {
    pub fn load() -> Self {
        let Some(path) = library_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(path) {
            Ok(contents) => toml::from_str(&contents).unwrap_or_else(|err| {
                crate::logging::error("commands", format!("cannot parse command library: {err}"));
                Self::default()
            }),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                crate::logging::error("commands", format!("cannot read command library: {err}"));
                Self::default()
            }
        }
    }

    pub fn save(&self) -> anyhow::Result<()> {
        let path = library_path().context("cannot resolve the command library directory")?;
        self.save_to(&path)
    }

    fn save_to(&self, path: &std::path::Path) -> anyhow::Result<()> {
        std::fs::create_dir_all(path.parent().expect("command library path has a parent"))?;
        let mut temporary = tempfile::NamedTempFile::new_in(
            path.parent().expect("command library path has a parent"),
        )?;
        temporary.write_all(toml::to_string(self)?.as_bytes())?;
        temporary.flush()?;
        temporary.persist(path)?;
        Ok(())
    }

    pub fn record(&mut self, host_id: &str, command: &str) {
        let command = command.trim();
        if command.is_empty() {
            return;
        }
        self.history
            .retain(|entry| entry.host_id != host_id || entry.command != command);
        self.history.insert(
            0,
            HistoryEntry {
                host_id: host_id.into(),
                command: command.into(),
            },
        );
        self.history.truncate(100);
    }

    pub fn history_for(&self, host_id: &str) -> Vec<String> {
        self.history
            .iter()
            .filter(|entry| entry.host_id == host_id)
            .map(|entry| entry.command.clone())
            .collect()
    }

    pub fn search_history(&self, host_id: &str, query: &str) -> Vec<String> {
        let query = query.trim().to_lowercase();
        self.history_for(host_id)
            .into_iter()
            .filter(|command| query.is_empty() || command.to_lowercase().contains(&query))
            .collect()
    }

    pub fn upsert_quick_command(&mut self, quick: QuickCommand) {
        if let Some(existing) = self
            .quick_commands
            .iter_mut()
            .find(|item| item.id == quick.id)
        {
            *existing = quick;
        } else {
            self.quick_commands.push(quick);
        }
    }

    pub fn delete_quick_command(&mut self, id: &str) {
        self.quick_commands.retain(|quick| quick.id != id);
    }
}

fn library_path() -> Option<PathBuf> {
    dirs::data_dir().map(|path| path.join("rssh").join("commands.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_is_recent_unique_and_host_specific() {
        let mut library = CommandLibrary::default();
        library.record("a", "uptime");
        library.record("a", "df -h");
        library.record("a", "uptime");
        library.record("b", "whoami");
        assert_eq!(library.history_for("a"), ["uptime", "df -h"]);
        assert_eq!(library.history_for("b"), ["whoami"]);
    }

    #[test]
    fn history_search_is_case_insensitive_and_host_specific() {
        let mut library = CommandLibrary::default();
        library.record("a", "docker logs -f Api");
        library.record("a", "df -h");
        library.record("b", "docker ps -a");
        assert_eq!(
            library.search_history("a", "  DOCKER  "),
            ["docker logs -f Api"]
        );
        assert_eq!(library.search_history("a", "logs"), ["docker logs -f Api"]);
        assert_eq!(library.search_history("a", "missing"), Vec::<String>::new());
        assert_eq!(library.search_history("a", "  ").len(), 2);
        assert_eq!(library.search_history("b", "docker"), ["docker ps -a"]);
    }

    #[test]
    fn save_replaces_an_existing_library_without_temporary_files() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("commands.toml");
        let mut library = CommandLibrary::default();
        library.record("host", "first");
        library.save_to(&path).unwrap();
        library.record("host", "second");
        library.save_to(&path).unwrap();
        let loaded: CommandLibrary =
            toml::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        assert_eq!(loaded.history_for("host"), ["second", "first"]);
        assert_eq!(std::fs::read_dir(directory.path()).unwrap().count(), 1);
    }

    #[test]
    fn library_round_trips_multiline_commands_and_quotes() {
        let mut library = CommandLibrary::default();
        library.record("host", "printf 'hello\\nworld'");
        library.upsert_quick_command(QuickCommand {
            id: "one".into(),
            name: "Quoted \"name\"".into(),
            command: "echo 'a=b'\nprintf \"done\\n\"".into(),
        });
        let encoded = toml::to_string(&library).unwrap();
        assert!(encoded.contains("[[quick_commands]]"));
        let decoded: CommandLibrary = toml::from_str(&encoded).unwrap();
        assert_eq!(decoded.history, library.history);
        assert_eq!(decoded.quick_commands, library.quick_commands);
    }
}
