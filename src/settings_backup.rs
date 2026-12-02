use std::collections::BTreeMap;
use std::io::Read as _;
use std::path::Path;

use anyhow::{Context as _, ensure};
use base64::{Engine as _, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};

use crate::file_icons::FileIconTheme;
use crate::i18n::Language;
use crate::settings::{
    AccentColor, Appearance, BackgroundFit, CursorStyle, HighlightSettings, MAX_TERMINAL_FONT_SIZE,
    MAX_TERMINAL_LINE_HEIGHT, MIN_TERMINAL_FONT_SIZE, MIN_TERMINAL_LINE_HEIGHT, Settings,
    write_settings_file,
};
use crate::terminal::{background, theme::TerminalScheme};

const VERSION: u32 = 1;
const MAX_FILE_BYTES: usize = 48 * 1024 * 1024;
const MAX_IMAGE_BYTES: usize = 32 * 1024 * 1024;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct BackupFile {
    version: u32,
    language: Option<Language>,
    appearance: Option<Appearance>,
    accent_color: Option<AccentColor>,
    terminal_scheme: Option<String>,
    terminal_font: Option<String>,
    terminal_cjk_font: Option<String>,
    terminal_font_size: Option<u32>,
    terminal_line_height: Option<u32>,
    background_fit: Option<BackgroundFit>,
    background_opacity: Option<u8>,
    terminal_brightness: Option<u8>,
    background_image: Option<String>,
    ask_download_destination: Option<bool>,
    file_icon_theme: Option<FileIconTheme>,
    cursor_style: Option<CursorStyle>,
    cursor_blinking: Option<bool>,
    highlights: Option<HighlightSettings>,
    shortcuts: Option<Shortcuts>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Shortcuts {
    overrides: BTreeMap<String, String>,
    disabled_keys: BTreeMap<String, String>,
}

impl Shortcuts {
    fn overrides(&self) -> BTreeMap<String, Option<String>> {
        self.overrides
            .iter()
            .map(|(id, keys)| (id.clone(), (!keys.is_empty()).then(|| keys.clone())))
            .collect()
    }

    fn validate(&self) -> anyhow::Result<()> {
        let overrides = self.overrides();
        for (id, keys) in self
            .overrides
            .iter()
            .filter(|(_, keys)| !keys.is_empty())
            .chain(&self.disabled_keys)
        {
            ensure!(
                !keys.is_empty()
                    && !keys.chars().any(char::is_whitespace)
                    && gpui_kit::Keystroke::parse(keys).is_ok(),
                "invalid shortcut for {id}"
            );
        }
        for (index, spec) in crate::shortcuts::SHORTCUTS.iter().enumerate() {
            if let Some(Some(keys)) = overrides.get(spec.id) {
                crate::shortcuts::validate(index, keys, &overrides)
                    .map_err(|error| anyhow::anyhow!("{error}"))?;
            }
        }
        Ok(())
    }
}

enum Background {
    Keep,
    Clear,
    Replace(image::DynamicImage),
}

pub(crate) struct Backup {
    file: BackupFile,
    background: Background,
}

impl Backup {
    pub(crate) fn export(settings: Settings, path: &Path) -> anyhow::Result<()> {
        let image = settings
            .terminal_visuals
            .image
            .as_deref()
            .map(background::backup_bytes)
            .transpose()?;
        let file = Self::encode(settings, image.as_deref())?;
        write_settings_file(path, file.as_bytes())
    }

    fn encode(settings: Settings, image: Option<&[u8]>) -> anyhow::Result<String> {
        let file = BackupFile {
            version: VERSION,
            language: Some(settings.language),
            appearance: Some(settings.appearance),
            accent_color: Some(settings.accent_color),
            terminal_scheme: Some(settings.terminal_scheme.as_str().into()),
            terminal_font: Some(settings.terminal_font),
            terminal_cjk_font: Some(settings.terminal_cjk_font.unwrap_or_default()),
            terminal_font_size: Some(settings.terminal_font_size),
            terminal_line_height: Some(settings.terminal_line_height),
            background_fit: Some(settings.terminal_visuals.fit),
            background_opacity: Some(settings.terminal_visuals.opacity),
            terminal_brightness: Some(settings.terminal_visuals.brightness),
            background_image: Some(image.map_or_else(String::new, |bytes| STANDARD.encode(bytes))),
            ask_download_destination: Some(settings.ask_download_destination),
            file_icon_theme: Some(settings.file_icon_theme),
            cursor_style: Some(settings.cursor_style),
            cursor_blinking: Some(settings.cursor_blinking),
            highlights: Some(settings.highlights),
            shortcuts: Some(Shortcuts {
                overrides: settings
                    .shortcut_overrides
                    .into_iter()
                    .map(|(id, keys)| (id, keys.unwrap_or_default()))
                    .collect(),
                disabled_keys: settings.disabled_shortcut_keys,
            }),
        };
        let contents = toml::to_string_pretty(&file)?;
        ensure!(
            contents.len() <= MAX_FILE_BYTES,
            "settings backup is too large"
        );
        Ok(contents)
    }

    pub(crate) fn read(path: &Path) -> anyhow::Result<Self> {
        let mut contents = String::new();
        std::fs::File::open(path)?
            .take(MAX_FILE_BYTES as u64 + 1)
            .read_to_string(&mut contents)?;
        Self::parse(&contents)
    }

    fn parse(contents: &str) -> anyhow::Result<Self> {
        ensure!(
            contents.len() <= MAX_FILE_BYTES,
            "settings backup is too large"
        );
        let mut file: BackupFile = toml::from_str(contents).context("invalid settings backup")?;
        ensure!(
            file.version == VERSION,
            "unsupported settings backup version {}",
            file.version
        );
        if let Some(scheme) = &file.terminal_scheme {
            ensure!(
                TerminalScheme::parse(scheme)
                    .as_str()
                    .eq_ignore_ascii_case(scheme),
                "unknown terminal color scheme: {scheme}"
            );
        }
        if let Some(font) = &file.terminal_font {
            ensure!(
                !font.trim().is_empty() && !font.chars().any(char::is_control),
                "invalid terminal font"
            );
        }
        if let Some(font) = &file.terminal_cjk_font {
            ensure!(
                !font.chars().any(char::is_control),
                "invalid terminal CJK font"
            );
        }
        if let Some(size) = file.terminal_font_size {
            ensure!(
                (MIN_TERMINAL_FONT_SIZE..=MAX_TERMINAL_FONT_SIZE).contains(&size),
                "invalid terminal font size"
            );
        }
        if let Some(height) = file.terminal_line_height {
            ensure!(
                (MIN_TERMINAL_LINE_HEIGHT..=MAX_TERMINAL_LINE_HEIGHT).contains(&height),
                "invalid terminal line height"
            );
        }
        ensure!(
            file.background_opacity.is_none_or(|value| value <= 100),
            "invalid background opacity"
        );
        ensure!(
            file.terminal_brightness
                .is_none_or(|value| (50..=150).contains(&value)),
            "invalid terminal brightness"
        );
        if let Some(highlights) = &file.highlights {
            for (index, rule) in highlights.rules.iter().enumerate() {
                ensure!(
                    rule.valid_color() && (rule.pattern.is_empty() || rule.valid_pattern()),
                    "invalid highlight rule {}",
                    index + 1
                );
            }
        }
        if let Some(shortcuts) = &file.shortcuts {
            shortcuts.validate()?;
        }
        let background = match file.background_image.take() {
            None => Background::Keep,
            Some(encoded) if encoded.is_empty() => Background::Clear,
            Some(encoded) => {
                ensure!(
                    encoded.len() <= MAX_IMAGE_BYTES.div_ceil(3) * 4,
                    "background image is too large"
                );
                let bytes = STANDARD
                    .decode(encoded)
                    .context("invalid background image encoding")?;
                ensure!(
                    bytes.len() <= MAX_IMAGE_BYTES,
                    "background image is too large"
                );
                Background::Replace(background::fit_for_storage(
                    background::decode_bytes(bytes).context("invalid background image")?,
                ))
            }
        };
        let backup = Self { file, background };
        ensure!(!backup.categories().is_empty(), "settings backup is empty");
        Ok(backup)
    }

    pub(crate) fn categories(&self) -> Vec<&'static str> {
        let file = &self.file;
        [
            (
                file.language.is_some() || file.appearance.is_some() || file.accent_color.is_some(),
                "General",
            ),
            (
                file.terminal_scheme.is_some()
                    || file.terminal_font.is_some()
                    || file.terminal_cjk_font.is_some()
                    || file.terminal_font_size.is_some()
                    || file.terminal_line_height.is_some()
                    || file.cursor_style.is_some()
                    || file.cursor_blinking.is_some(),
                "Terminal",
            ),
            (
                !matches!(self.background, Background::Keep)
                    || file.background_fit.is_some()
                    || file.background_opacity.is_some()
                    || file.terminal_brightness.is_some(),
                "Background image",
            ),
            (file.highlights.is_some(), "Keyword highlighting"),
            (
                file.ask_download_destination.is_some() || file.file_icon_theme.is_some(),
                "Transfers",
            ),
            (file.shortcuts.is_some(), "Keyboard shortcuts"),
        ]
        .into_iter()
        .filter_map(|(present, label)| present.then_some(label))
        .collect()
    }

    pub(crate) fn merge(&self, mut settings: Settings) -> anyhow::Result<Settings> {
        self.merge_with_background_directory(&mut settings, background::directory)?;
        Ok(settings)
    }

    fn merge_with_background_directory(
        &self,
        settings: &mut Settings,
        directory: impl FnOnce() -> anyhow::Result<std::path::PathBuf>,
    ) -> anyhow::Result<()> {
        let file = &self.file;
        match &self.background {
            Background::Keep => {}
            Background::Clear => settings.terminal_visuals.image = None,
            Background::Replace(image) => {
                settings.terminal_visuals.image =
                    Some(background::store_image(image, &directory()?)?);
            }
        }
        macro_rules! restore {
            ($($field:ident),+ $(,)?) => {$(
                if let Some(value) = &file.$field {
                    settings.$field = value.clone();
                }
            )+};
        }
        restore!(
            language,
            appearance,
            accent_color,
            terminal_font,
            terminal_font_size,
            terminal_line_height,
            ask_download_destination,
            file_icon_theme,
            cursor_style,
            cursor_blinking,
            highlights
        );
        if let Some(scheme) = &file.terminal_scheme {
            settings.terminal_scheme = TerminalScheme::parse(scheme);
        }
        if let Some(font) = &file.terminal_cjk_font {
            settings.terminal_cjk_font = (!font.trim().is_empty()).then(|| font.clone());
        }
        if let Some(value) = file.background_fit {
            settings.terminal_visuals.fit = value;
        }
        if let Some(value) = file.background_opacity {
            settings.terminal_visuals.opacity = value;
        }
        if let Some(value) = file.terminal_brightness {
            settings.terminal_visuals.brightness = value;
        }
        if let Some(shortcuts) = &file.shortcuts {
            settings.shortcut_overrides = shortcuts.overrides();
            settings.disabled_shortcut_keys = shortcuts.disabled_keys.clone();
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restored_background_and_groups_round_trip_without_machine_paths() {
        use std::io::Cursor;

        let mut source = Settings {
            terminal_font: r#"Some "Quoted" Font"#.into(),
            terminal_cjk_font: None,
            download_directory: "/private/source".into(),
            ..Settings::default()
        };
        source
            .highlights
            .rules
            .push(crate::settings::HighlightRule::new("ERROR"));
        source
            .shortcut_overrides
            .insert("open-settings".into(), None);
        source
            .disabled_shortcut_keys
            .insert("open-settings".into(), "cmd-alt-k".into());
        source.terminal_visuals.image = Some("source-only.png".into());
        let mut png = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(4, 6)
            .write_to(&mut png, image::ImageFormat::Png)
            .unwrap();
        let contents = Backup::encode(source.clone(), Some(png.get_ref())).unwrap();
        assert!(!contents.contains("/private/source"));
        assert!(!contents.contains("source-only.png"));

        let target_directory = tempfile::tempdir().unwrap();
        let mut target = Settings {
            download_directory: "/private/target".into(),
            terminal_cjk_font: Some("Existing font".into()),
            ..Settings::default()
        };
        target.shortcut_overrides.insert("close-tab".into(), None);
        Backup::parse(&contents)
            .unwrap()
            .merge_with_background_directory(&mut target, || Ok(target_directory.path().to_owned()))
            .unwrap();
        assert_eq!(target.download_directory.to_str(), Some("/private/target"));
        assert_eq!(target.terminal_cjk_font, None);
        assert_eq!(target.shortcut_overrides, source.shortcut_overrides);
        assert_eq!(target.disabled_shortcut_keys, source.disabled_shortcut_keys);
        assert_eq!(target.highlights, source.highlights);
        let name = target.terminal_visuals.image.as_deref().unwrap();
        assert_ne!(name, "source-only.png");
        assert_eq!(
            (4, 6),
            image::image_dimensions(target_directory.path().join(name)).unwrap()
        );
        assert_eq!(Settings::parse(&target.clone().serialize()), target);
    }

    #[test]
    fn partial_backup_preserves_local_preferences_and_rejects_invalid_values() {
        let mut current = Settings::default();
        current.download_directory = "/local/downloads".into();
        current.terminal_font_size = 20;
        let backup = Backup::parse("version = 1\nappearance = 'dark'").unwrap();
        let imported = backup.merge(current.clone()).unwrap();
        assert_eq!(imported.appearance, crate::settings::Appearance::Dark);
        assert_eq!(imported.download_directory, current.download_directory);
        assert_eq!(imported.terminal_font_size, 20);
        for invalid in [
            "version = 2\nappearance = 'dark'",
            "version = 1\nappearance = 'invalid'",
            "version = 1\nterminal_font_size = 900",
            "version = 1\nbackground_image = 'bm90IGFuIGltYWdl'",
            "version = 1\ndownload_directory = '/other'",
        ] {
            assert!(Backup::parse(invalid).is_err(), "{invalid}");
        }
    }
}
