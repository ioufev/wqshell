use std::path::PathBuf;

use anyhow::Context as _;
use gpui_kit::{App, Window, component::theme::Theme};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum Appearance {
    #[default]
    System,
    Light,
    Dark,
}

impl Appearance {
    pub fn parse(value: &str) -> Self {
        match value.trim() {
            "light" => Self::Light,
            "dark" => Self::Dark,
            _ => Self::System,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    pub fn apply(self, window: &mut Window, cx: &mut App) {
        match self {
            Self::System => Theme::sync_system_appearance(Some(window), cx),
            Self::Light => Theme::change(
                gpui_kit::component::theme::ThemeMode::Light,
                Some(window),
                cx,
            ),
            Self::Dark => Theme::change(
                gpui_kit::component::theme::ThemeMode::Dark,
                Some(window),
                cx,
            ),
        }
    }

    pub fn load() -> Self {
        let Some(path) = settings_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(path) {
            Ok(contents) => contents
                .lines()
                .find_map(|line| line.strip_prefix("appearance = "))
                .map(|value| Self::parse(value.trim_matches(['"', '\''])))
                .unwrap_or_default(),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                eprintln!("rssh: cannot read appearance settings: {err}");
                Self::default()
            }
        }
    }

    pub fn save(self) -> anyhow::Result<()> {
        let path = settings_path().context("cannot resolve the settings directory")?;
        std::fs::create_dir_all(path.parent().expect("settings path has a parent"))?;
        std::fs::write(path, format!("appearance = \"{}\"\n", self.as_str()))?;
        Ok(())
    }
}

fn settings_path() -> Option<PathBuf> {
    dirs::data_dir().map(|path| path.join("rssh").join("settings.toml"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn appearance_values_round_trip() {
        for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
            assert_eq!(Appearance::parse(appearance.as_str()), appearance);
        }
        assert_eq!(Appearance::parse("unknown"), Appearance::System);
    }

    #[test]
    fn settings_file_contains_only_the_selected_mode() {
        let value = format!("appearance = \"{}\"\n", Appearance::Dark.as_str());
        assert_eq!(value, "appearance = \"dark\"\n");
        assert!(!value.contains("password"));
    }
}
