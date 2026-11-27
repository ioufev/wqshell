use std::path::PathBuf;

use crate::i18n::Language;
use crate::terminal::theme::TerminalScheme;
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
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Settings {
    pub language: Language,
    pub appearance: Appearance,
    pub terminal_scheme: TerminalScheme,
}

impl Settings {
    pub fn load() -> Self {
        let Some(path) = settings_path() else {
            return Self::default();
        };
        match std::fs::read_to_string(path) {
            Ok(contents) => Self::parse(&contents),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(err) => {
                eprintln!("rssh: cannot read settings: {err}");
                Self::default()
            }
        }
    }

    pub fn save(self) -> anyhow::Result<()> {
        let path = settings_path().context("cannot resolve the settings directory")?;
        std::fs::create_dir_all(path.parent().expect("settings path has a parent"))?;
        std::fs::write(path, self.serialize())?;
        Ok(())
    }

    pub fn parse(contents: &str) -> Self {
        let mut settings = Self::default();
        for line in contents.lines() {
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let value = value.trim().trim_matches(['"', '\'']);
            match key.trim() {
                "language" => settings.language = Language::parse(value),
                "appearance" => settings.appearance = Appearance::parse(value),
                "terminal_scheme" => {
                    settings.terminal_scheme = TerminalScheme::parse(value);
                }
                _ => {}
            }
        }
        settings
    }

    pub fn serialize(self) -> String {
        format!(
            "language = \"{}\"\nappearance = \"{}\"\nterminal_scheme = \"{}\"\n",
            self.language.as_str(),
            self.appearance.as_str(),
            self.terminal_scheme.as_str(),
        )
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
    fn combined_settings_round_trip_without_losing_choices() {
        for language in Language::ALL {
            for appearance in [Appearance::System, Appearance::Light, Appearance::Dark] {
                for scheme in TerminalScheme::ALL.iter().copied() {
                    let settings = Settings {
                        language,
                        appearance,
                        terminal_scheme: scheme,
                    };
                    let serialized = settings.serialize();
                    assert_eq!(Settings::parse(&serialized), settings);
                    assert!(!serialized.contains("password"));
                    assert!(!serialized.contains("secret"));
                }
            }
        }
    }

    #[test]
    fn legacy_settings_only_containing_appearance_remain_readable() {
        let settings = Settings::parse("appearance = \"dark\"\n");
        assert_eq!(settings.appearance, Appearance::Dark);
        assert_eq!(settings.language, Language::System);
        assert_eq!(settings.terminal_scheme, TerminalScheme::default());
    }

    #[test]
    fn unknown_language_falls_back_to_following_the_system() {
        assert_eq!(
            Settings::parse("language = \"unknown\"\n").language,
            Language::System
        );
    }

    #[test]
    fn unknown_scheme_falls_back_to_the_default() {
        assert_eq!(
            Settings::parse("terminal_scheme = \"unknown\"\n").terminal_scheme,
            TerminalScheme::default()
        );
    }
}
