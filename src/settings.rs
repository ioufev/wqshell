use std::path::PathBuf;

use crate::i18n::Language;
use crate::terminal::theme::TerminalScheme;
use anyhow::Context as _;
use gpui_kit::component::ActiveTheme;
use gpui_kit::{App, Window, component::theme::Theme};

pub const DEFAULT_TERMINAL_FONT_SIZE: u32 = 13;
pub const MIN_TERMINAL_FONT_SIZE: u32 = 9;
pub const MAX_TERMINAL_FONT_SIZE: u32 = 32;
pub const DEFAULT_TERMINAL_LINE_HEIGHT: u32 = 140;
pub const MIN_TERMINAL_LINE_HEIGHT: u32 = 100;
pub const MAX_TERMINAL_LINE_HEIGHT: u32 = 250;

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

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Settings {
    pub language: Language,
    pub appearance: Appearance,
    pub terminal_scheme: TerminalScheme,
    pub terminal_font: String,
    pub terminal_font_size: u32,
    pub terminal_line_height: u32,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            language: Language::default(),
            appearance: Appearance::default(),
            terminal_scheme: TerminalScheme::default(),
            terminal_font: default_terminal_font().to_string(),
            terminal_font_size: DEFAULT_TERMINAL_FONT_SIZE,
            terminal_line_height: DEFAULT_TERMINAL_LINE_HEIGHT,
        }
    }
}

impl Settings {
    pub fn terminal_line_height(&self) -> f32 {
        self.terminal_line_height as f32 / 100.
    }

    pub fn normalize_terminal_font(&mut self, cx: &App) {
        self.terminal_font = resolve_terminal_font(&self.terminal_font, cx);
        self.terminal_font_size = self
            .terminal_font_size
            .clamp(MIN_TERMINAL_FONT_SIZE, MAX_TERMINAL_FONT_SIZE);
        self.terminal_line_height = self
            .terminal_line_height
            .clamp(MIN_TERMINAL_LINE_HEIGHT, MAX_TERMINAL_LINE_HEIGHT);
    }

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
                "terminal_font" if !value.is_empty() => {
                    settings.terminal_font = value.to_string();
                }
                "terminal_font_size" => {
                    if let Ok(size) = value.parse::<u32>() {
                        settings.terminal_font_size = size;
                    }
                }
                "terminal_line_height" => {
                    if let Ok(height) = value.parse::<f32>() {
                        settings.terminal_line_height = (height * 100.).round() as u32;
                    }
                }
                _ => {}
            }
        }
        settings
    }

    pub fn serialize(self) -> String {
        format!(
            "language = \"{}\"\nappearance = \"{}\"\nterminal_scheme = \"{}\"\nterminal_font = \"{}\"\nterminal_font_size = {}\nterminal_line_height = {:.2}\n",
            self.language.as_str(),
            self.appearance.as_str(),
            self.terminal_scheme.as_str(),
            self.terminal_font,
            self.terminal_font_size,
            self.terminal_line_height(),
        )
    }
}

pub fn installed_monospace_fonts(cx: &App) -> Vec<String> {
    let mut fonts = cx.text_system().all_font_names();
    fonts.retain(|font| is_monospace_font(font));
    let theme_font = cx.theme().mono_font_family.to_string();
    if !fonts.iter().any(|font| font == &theme_font) {
        fonts.push(theme_font);
    }
    fonts.sort_by_key(|font| font.to_lowercase());
    fonts.dedup();
    fonts
}

pub fn resolve_terminal_font(saved: &str, cx: &App) -> String {
    let fonts = installed_monospace_fonts(cx);
    fonts
        .iter()
        .find(|font| font.eq_ignore_ascii_case(saved))
        .cloned()
        .unwrap_or_else(|| cx.theme().mono_font_family.to_string())
}

fn is_monospace_font(font: &str) -> bool {
    let normalized = font.trim().to_ascii_lowercase();
    normalized.contains("mono")
        || matches!(
            normalized.as_str(),
            "menlo"
                | "monaco"
                | "courier"
                | "courier new"
                | "consolas"
                | "lucida console"
                | "simsun"
                | "nsimsun"
                | "simsong"
        )
}

fn default_terminal_font() -> &'static str {
    if cfg!(target_os = "macos") {
        "Menlo"
    } else if cfg!(target_os = "windows") {
        "Cascadia Mono"
    } else {
        "Noto Sans Mono"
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
                        ..Settings::default()
                    };
                    let serialized = settings.clone().serialize();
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

    #[test]
    fn terminal_font_settings_round_trip() {
        let settings = Settings {
            terminal_font: "JetBrains Mono".to_string(),
            terminal_font_size: 17,
            terminal_line_height: 155,
            ..Settings::default()
        };
        let serialized = settings.clone().serialize();
        assert_eq!(Settings::parse(&serialized), settings);
        assert!(serialized.contains("terminal_line_height = 1.55"));
    }

    #[test]
    fn legacy_settings_keep_terminal_font_defaults() {
        let settings = Settings::parse("appearance = \"dark\"\n");
        assert_eq!(settings.terminal_font, default_terminal_font());
        assert_eq!(settings.terminal_font_size, DEFAULT_TERMINAL_FONT_SIZE);
        assert_eq!(settings.terminal_line_height, DEFAULT_TERMINAL_LINE_HEIGHT);
    }

    #[test]
    fn monospace_filter_keeps_fixed_pitch_families_only() {
        for font in [
            "Menlo",
            "Monaco",
            "Courier New",
            "Cascadia Mono",
            "JetBrains Mono",
            "SimSong",
        ] {
            assert!(is_monospace_font(font), "{font}");
        }
        for font in ["Helvetica", "Arial", "PingFang SC", "SimHei"] {
            assert!(!is_monospace_font(font), "{font}");
        }
    }
}
