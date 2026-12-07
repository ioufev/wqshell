use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, IntoElement, ParentElement as _, Styled as _, px, rgb};
use serde::{Deserialize, Serialize};

use crate::i18n::t;
use crate::remote_editor::language_for_name;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileIconTheme {
    Monochrome,
    #[default]
    Color,
    Engineering,
    Warm,
}

impl FileIconTheme {
    pub(crate) const ALL: [Self; 4] =
        [Self::Monochrome, Self::Color, Self::Engineering, Self::Warm];

    pub(crate) fn label(self) -> std::borrow::Cow<'static, str> {
        match self {
            Self::Monochrome => t!("Monochrome"),
            Self::Color => t!("Colorful"),
            Self::Engineering => t!("Engineering"),
            Self::Warm => t!("Warm tones"),
        }
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum EntryKind {
    Folder,
    SourceFolder,
    ConfigFolder,
    LogFolder,
    Container,
    Shell,
    Json,
    Config,
    Archive,
    Image,
    Text,
    Code,
    File,
}

use EntryKind::*;

fn entry_kind(name: &str, directory: bool) -> EntryKind {
    let lower = name.to_ascii_lowercase();
    if directory {
        return match lower.as_str() {
            "src" | "lib" | "tests" => SourceFolder,
            "config" | "etc" | ".config" => ConfigFolder,
            "log" | "logs" => LogFolder,
            _ => Folder,
        };
    }
    match language_for_name(name) {
        "dockerfile" => Container,
        "bash" => Shell,
        "json" => Json,
        "yaml" | "toml" | "ini" | "xml" | "nginx" => Config,
        "markdown" => Text,
        "log" => File,
        "plaintext" => match lower.rsplit_once('.').map(|(_, extension)| extension) {
            Some("zip" | "tar" | "gz" | "xz" | "bz2" | "7z") => Archive,
            Some("png" | "jpg" | "jpeg" | "webp" | "gif") => Image,
            _ => File,
        },
        _ => Code,
    }
}

fn glyph(theme: FileIconTheme, kind: EntryKind, expanded: bool) -> IconName {
    if expanded && matches!(kind, Folder | SourceFolder | ConfigFolder | LogFolder) {
        return IconName::FolderOpen;
    }
    match (theme, kind) {
        (FileIconTheme::Engineering, SourceFolder) => IconName::FolderCode,
        (FileIconTheme::Engineering, ConfigFolder) => IconName::FolderCog,
        (FileIconTheme::Engineering, Shell) => IconName::FileTerminal,
        (FileIconTheme::Warm, LogFolder) => IconName::FolderArchive,
        (FileIconTheme::Warm, Archive | Container) => IconName::FileBox,
        (FileIconTheme::Warm, Image) => IconName::FileImage,
        (FileIconTheme::Warm, Config) => IconName::FileSliders,
        (_, Folder | SourceFolder | ConfigFolder | LogFolder) => IconName::Folder,
        (_, Container) => IconName::Container,
        (_, Shell) => IconName::Terminal,
        (_, Json) => IconName::Braces,
        (_, Config) => IconName::FileCog,
        (_, Archive) => IconName::Archive,
        (_, Image) => IconName::Image,
        (_, Text) => IconName::FileText,
        (_, Code) => IconName::FileCode,
        (_, File) => IconName::File,
    }
}

fn palette(theme: FileIconTheme, kind: EntryKind) -> (u32, u32) {
    match theme {
        FileIconTheme::Engineering => match kind {
            Folder | SourceFolder | Code | Container => (0x0369a1, 0x7dd3fc),
            ConfigFolder | Config | Json => (0x4338ca, 0xa5b4fc),
            Shell | LogFolder => (0x0f766e, 0x5eead4),
            Archive | Image | Text | File => (0x475569, 0xcbd5e1),
        },
        FileIconTheme::Warm => match kind {
            Folder | SourceFolder | Archive => (0x9a3412, 0xfdba74),
            ConfigFolder | Config | Json => (0x854d0e, 0xfde047),
            LogFolder | Shell | Code => (0x3f6212, 0xbef264),
            Container | Image => (0x9f1239, 0xfda4af),
            Text | File => (0x57534e, 0xd6d3d1),
        },
        FileIconTheme::Color | FileIconTheme::Monochrome => match kind {
            Folder | Archive => (0x92400e, 0xfbbf24),
            SourceFolder | Code => (0x1d4ed8, 0x93c5fd),
            ConfigFolder | Config => (0x7e22ce, 0xd8b4fe),
            LogFolder => (0x0f766e, 0x5eead4),
            Container => (0x0369a1, 0x7dd3fc),
            Shell => (0x047857, 0x6ee7b7),
            Json => (0x9a5807, 0xfcd34d),
            Image => (0xbe185d, 0xf9a8d4),
            Text | File => (0x475569, 0x94a3b8),
        },
    }
}

pub(crate) fn entry_icon(
    theme: FileIconTheme,
    name: &str,
    directory: bool,
    expanded: bool,
    symlink: bool,
    cx: &App,
) -> impl IntoElement {
    let kind = entry_kind(name, directory);
    let glyph = glyph(theme, kind, expanded);
    let color = if theme == FileIconTheme::Monochrome {
        cx.theme().muted_foreground
    } else {
        let (light, dark) = palette(theme, kind);
        rgb(if cx.theme().is_dark() { dark } else { light }).into()
    };
    h_flex()
        .items_center()
        .gap_0p5()
        .flex_none()
        .child(Icon::new(glyph).size(px(14.)).text_color(color))
        .when(symlink, |icon| {
            icon.child(
                Icon::new(IconName::Link2)
                    .size(px(10.))
                    .text_color(cx.theme().muted_foreground),
            )
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn special_names_and_extensions_have_distinct_kinds() {
        assert_eq!(entry_kind("Dockerfile.dev", false), Container);
        assert_eq!(entry_kind("compose.YAML", false), Config);
        assert_eq!(entry_kind(".bashrc", false), Shell);
        assert_eq!(entry_kind("backup.tar.gz", false), Archive);
        assert_eq!(entry_kind("unknown", false), File);
    }

    #[test]
    fn themes_change_glyphs_and_colors_without_losing_folder_state() {
        for theme in FileIconTheme::ALL {
            assert_eq!(glyph(theme, ConfigFolder, true), IconName::FolderOpen);
        }
        assert_ne!(
            glyph(FileIconTheme::Engineering, ConfigFolder, false),
            glyph(FileIconTheme::Color, ConfigFolder, false)
        );
        assert_ne!(
            glyph(FileIconTheme::Warm, Image, false),
            glyph(FileIconTheme::Color, Image, false)
        );
        assert_ne!(
            palette(FileIconTheme::Engineering, Config),
            palette(FileIconTheme::Warm, Config)
        );
    }
}
