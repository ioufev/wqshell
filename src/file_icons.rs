use gpui_kit::assets::IconName;
use gpui_kit::component::{ActiveTheme as _, Icon, h_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::{App, IntoElement, ParentElement as _, Styled as _, px, rgb};
use serde::{Deserialize, Serialize};

use crate::remote_editor::language_for_name;

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum FileIconTheme {
    Monochrome,
    #[default]
    Color,
}

fn file_glyph(name: &str) -> (IconName, u32, u32) {
    match language_for_name(name) {
        "dockerfile" => (IconName::Container, 0x0369a1, 0x7dd3fc),
        "bash" => (IconName::Terminal, 0x047857, 0x6ee7b7),
        "json" => (IconName::Braces, 0x9a5807, 0xfcd34d),
        "yaml" | "toml" | "ini" | "xml" => (IconName::FileCog, 0x7e22ce, 0xd8b4fe),
        "plaintext" => {
            let name = name.to_ascii_lowercase();
            match name.rsplit_once('.').map(|(_, extension)| extension) {
                Some("zip" | "tar" | "gz" | "xz" | "bz2" | "7z") => {
                    (IconName::Archive, 0x92400e, 0xfbbf24)
                }
                Some("png" | "jpg" | "jpeg" | "webp" | "gif") => {
                    (IconName::Image, 0xbe185d, 0xf9a8d4)
                }
                _ => (IconName::File, 0x475569, 0x94a3b8),
            }
        }
        "markdown" => (IconName::FileText, 0x475569, 0x94a3b8),
        _ => (IconName::FileCode, 0x1d4ed8, 0x93c5fd),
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
    let (glyph, light, dark) = if directory {
        let name = name.to_ascii_lowercase();
        let (light, dark) = match name.as_str() {
            "src" | "lib" | "tests" => (0x1d4ed8, 0x93c5fd),
            "config" | "etc" | ".config" => (0x7e22ce, 0xd8b4fe),
            "log" | "logs" => (0x0f766e, 0x5eead4),
            _ => (0x92400e, 0xfbbf24),
        };
        (
            if expanded {
                IconName::FolderOpen
            } else {
                IconName::Folder
            },
            light,
            dark,
        )
    } else {
        file_glyph(name)
    };
    let color = match theme {
        FileIconTheme::Monochrome => cx.theme().muted_foreground,
        FileIconTheme::Color => rgb(if cx.theme().is_dark() { dark } else { light }).into(),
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
    fn special_names_and_extensions_have_distinct_glyphs() {
        assert_eq!(file_glyph("Dockerfile.dev").0, IconName::Container);
        assert_eq!(file_glyph("compose.YAML").0, IconName::FileCog);
        assert_eq!(file_glyph(".bashrc").0, IconName::Terminal);
        assert_eq!(file_glyph("backup.tar.gz").0, IconName::Archive);
        assert_eq!(file_glyph("unknown").0, IconName::File);
    }
}
