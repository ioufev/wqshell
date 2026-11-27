use std::fs;
use std::path::PathBuf;
use std::sync::{Mutex, OnceLock};

use super::{Palette, Rgb, TerminalScheme, TerminalTheme, rgb};

static CUSTOM_THEMES: OnceLock<Mutex<Vec<&'static TerminalTheme>>> = OnceLock::new();

pub fn load() {
    let themes = CUSTOM_THEMES.get_or_init(|| Mutex::new(Vec::new()));
    let mut themes = themes.lock().expect("custom theme registry poisoned");
    for path in theme_files() {
        let Ok(contents) = fs::read_to_string(&path) else {
            continue;
        };
        let Some(name) = path.file_stem().and_then(|name| name.to_str()) else {
            continue;
        };
        let Some(palette) = parse(&contents) else {
            continue;
        };
        let id = format!("custom:{}", slug(name));
        if themes.iter().any(|theme| theme.scheme.as_str() == id) {
            continue;
        }
        let id: &'static str = Box::leak(id.into_boxed_str());
        let label: &'static str = Box::leak(name.to_owned().into_boxed_str());
        let source: &'static str = Box::leak(path.to_string_lossy().into_owned().into_boxed_str());
        let theme = Box::leak(Box::new(TerminalTheme {
            scheme: TerminalScheme::new(id),
            label,
            palette,
            license: "User-provided",
            source,
        }));
        themes.push(theme);
    }
}

pub fn schemes() -> Vec<TerminalScheme> {
    load();
    CUSTOM_THEMES
        .get()
        .into_iter()
        .flat_map(|themes| {
            themes
                .lock()
                .expect("custom theme registry poisoned")
                .iter()
                .map(|theme| theme.scheme)
                .collect::<Vec<_>>()
        })
        .collect()
}

pub fn find(id: &str) -> Option<TerminalScheme> {
    schemes().into_iter().find(|scheme| scheme.as_str() == id)
}

pub fn theme(scheme: TerminalScheme) -> Option<TerminalTheme> {
    load();
    CUSTOM_THEMES
        .get()
        .into_iter()
        .flat_map(|themes| {
            themes
                .lock()
                .expect("custom theme registry poisoned")
                .iter()
                .copied()
                .collect::<Vec<_>>()
        })
        .find(|theme| theme.scheme == scheme)
        .copied()
}

pub fn parse(contents: &str) -> Option<Palette> {
    let mut ansi = [None; 16];
    let mut background = None;
    let mut foreground = None;
    let mut cursor = None;

    for line in contents.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with(['#', ';']) {
            continue;
        }
        let (key, value) = line.split_once('=')?;
        let key = key.trim().to_ascii_lowercase();
        let value = value.trim();
        if key == "palette" {
            let (index, color) = value.split_once('=')?;
            let index = index.trim().parse::<usize>().ok()?;
            if index < 16 {
                ansi[index] = Some(parse_color(color.trim())?);
            }
        } else if let Some(color) = parse_color(value) {
            match key.as_str() {
                "background" => background = Some(color),
                "foreground" => foreground = Some(color),
                "cursor-color" => cursor = Some(color),
                _ => {}
            }
        }
    }

    let foreground = foreground?;
    let mut resolved = [rgb(0); 16];
    for (slot, color) in resolved.iter_mut().zip(ansi) {
        *slot = color?;
    }
    Some(Palette {
        foreground,
        background: background?,
        cursor: cursor.unwrap_or(foreground),
        ansi: resolved,
        gradient: None,
    })
}

fn parse_color(value: &str) -> Option<Rgb> {
    let value = value.trim().strip_prefix('#').unwrap_or(value.trim());
    if value.len() != 6 || !value.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return None;
    }
    Some(rgb(u32::from_str_radix(value, 16).ok()?))
}

fn theme_files() -> Vec<PathBuf> {
    let mut directories = Vec::new();
    if let Some(config) = dirs::config_dir() {
        directories.push(config.join("ghostty/themes"));
        directories.push(config.join("com.mitchellh.ghostty/themes"));
    }
    if let Some(data) = dirs::data_local_dir() {
        directories.push(data.join("ghostty/themes"));
    }
    let mut files = Vec::new();
    for directory in directories {
        let Ok(entries) = fs::read_dir(directory) else {
            continue;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_file() {
                files.push(path);
            }
        }
    }
    files.sort();
    files.dedup();
    files
}

fn slug(name: &str) -> String {
    let slug: String = name
        .chars()
        .map(|character| {
            if character.is_ascii_alphanumeric() {
                character.to_ascii_lowercase()
            } else {
                '-'
            }
        })
        .collect();
    slug.trim_matches('-').to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_ghostty_palette_and_uses_foreground_for_cursor() {
        let palette = parse(
            r#"
            palette = 0=#000000
            palette = 1=#cc6666
            palette = 2=#b5bd68
            palette = 3=#f0c674
            palette = 4=#81a2be
            palette = 5=#b294bb
            palette = 6=#8abeb7
            palette = 7=#ffffff
            palette = 8=#4c4c4c
            palette = 9=#cc6666
            palette = 10=#b5bd68
            palette = 11=#f0c674
            palette = 12=#81a2be
            palette = 13=#b294bb
            palette = 14=#8abeb7
            palette = 15=#ffffff
            background = #1d1f21
            foreground = #c5c8c6
            "#,
        )
        .unwrap();
        assert_eq!(
            palette.background,
            Rgb {
                r: 0x1d,
                g: 0x1f,
                b: 0x21
            }
        );
        assert_eq!(palette.cursor, palette.foreground);
        assert_eq!(
            palette.ansi[1],
            Rgb {
                r: 0xcc,
                g: 0x66,
                b: 0x66
            }
        );
    }

    #[test]
    fn rejects_incomplete_or_invalid_themes() {
        assert!(parse("background = #000000\nforeground = #ffffff\n").is_none());
        assert!(parse("not a setting").is_none());
    }
}
