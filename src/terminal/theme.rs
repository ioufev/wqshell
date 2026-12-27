//! Default terminal palette (xterm-compatible) on a dark background.

use std::borrow::Cow;

use alacritty_terminal::vte::ansi::{NamedColor, Rgb};
use gpui_kit::{
    Background, Hsla, linear_color_stop, linear_gradient, rgb as ui_rgb, solid_background,
};

#[path = "custom_themes.rs"]
mod custom_themes;
#[path = "ghostty_themes.rs"]
mod ghostty_themes;

use ghostty_themes::THEMES;

pub const FOREGROUND: Rgb = Rgb {
    r: 0xd6,
    g: 0xd6,
    b: 0xd6,
};
pub const BACKGROUND: Rgb = Rgb {
    r: 0x16,
    g: 0x18,
    b: 0x1d,
};
pub const CURSOR: Rgb = Rgb {
    r: 0xe8,
    g: 0xe8,
    b: 0xe8,
};

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalGradient {
    pub top: Rgb,
    pub bottom: Rgb,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
    pub gradient: Option<TerminalGradient>,
}

impl Palette {
    pub(crate) const WQSHELL_LIGHT: Self = Self {
        foreground: rgb(0x24292f),
        background: rgb(0xfafbfc),
        cursor: rgb(0x2563eb),
        ansi: [
            rgb(0x24292f),
            rgb(0xcf222e),
            rgb(0x117a45),
            rgb(0x9a6700),
            rgb(0x0969da),
            rgb(0x8250df),
            rgb(0x087c87),
            rgb(0x656d76),
            rgb(0x576477),
            rgb(0xb41137),
            rgb(0x006c43),
            rgb(0x8b5000),
            rgb(0x004fc1),
            rgb(0x7035be),
            rgb(0x006b78),
            rgb(0x394455),
        ],
        gradient: None,
    };

    pub(crate) const WQSHELL_DARK: Self = Self {
        foreground: rgb(0xc3cbd6),
        background: rgb(0x151b24),
        cursor: rgb(0x82b9f5),
        ansi: [
            rgb(0x343e4d),
            rgb(0xe78284),
            rgb(0x98c379),
            rgb(0xddbb78),
            rgb(0x79a8e8),
            rgb(0xb39ddb),
            rgb(0x72c1c3),
            rgb(0xc3cbd6),
            rgb(0x79889c),
            rgb(0xf19a9c),
            rgb(0xafd895),
            rgb(0xebcb8b),
            rgb(0x99c1f1),
            rgb(0xc9b5ed),
            rgb(0x91d5d5),
            rgb(0xe2e8f0),
        ],
        gradient: Some(TerminalGradient {
            top: rgb(0x181f29),
            bottom: rgb(0x111720),
        }),
    };

    pub(crate) fn paste_tint(&self) -> Option<Hsla> {
        match *self {
            Self::WQSHELL_LIGHT => Some(to_hsla(self.cursor).opacity(0.09)),
            Self::WQSHELL_DARK => Some(to_hsla(self.cursor).opacity(0.12)),
            _ => None,
        }
    }

    pub(crate) fn selection_tint(&self) -> Hsla {
        // On Light this blends to approximately #cfe2ff over the paper surface.
        if *self == Self::WQSHELL_LIGHT {
            to_hsla(rgb(0x217fff)).opacity(0.20)
        } else if *self == Self::WQSHELL_DARK {
            to_hsla(rgb(0x79a8e8)).opacity(0.30)
        } else {
            to_hsla(self.cursor).opacity(0.35)
        }
    }

    pub fn indexed_color(&self, index: usize) -> Rgb {
        match index {
            0..=15 => self.ansi[index],
            256 => self.foreground,
            257 => self.background,
            258 => self.cursor,
            _ => default_color(index),
        }
    }

    pub fn adjusted_fill(&self, brightness: u8, has_image: bool) -> Background {
        if has_image || brightness == 100 {
            return self.background_fill();
        }
        let scale = |v: u8| (f32::from(v) * f32::from(brightness) / 100.).round() as u8;
        let adjust = |c: Rgb| Rgb {
            r: scale(c.r),
            g: scale(c.g),
            b: scale(c.b),
        };
        let mut adjusted = *self;
        adjusted.background = adjust(self.background);
        adjusted.gradient = self.gradient.map(|g| TerminalGradient {
            top: adjust(g.top),
            bottom: adjust(g.bottom),
        });
        adjusted.background_fill()
    }

    pub fn background_fill(&self) -> Background {
        match self.gradient {
            Some(gradient) => linear_gradient(
                180.,
                linear_color_stop(to_hsla(gradient.top), 0.),
                linear_color_stop(to_hsla(gradient.bottom), 1.),
            ),
            None => solid_background(to_hsla(self.background)),
        }
    }
}

pub fn palette() -> Palette {
    Palette {
        foreground: FOREGROUND,
        background: BACKGROUND,
        cursor: CURSOR,
        ansi: ANSI_16,
        gradient: None,
    }
}

pub const ANSI_16: [Rgb; 16] = [
    Rgb {
        r: 0x22,
        g: 0x25,
        b: 0x2a,
    }, // black
    Rgb {
        r: 0xe0,
        g: 0x61,
        b: 0x61,
    }, // red
    Rgb {
        r: 0x87,
        g: 0xc0,
        b: 0x75,
    }, // green
    Rgb {
        r: 0xe3,
        g: 0xb9,
        b: 0x65,
    }, // yellow
    Rgb {
        r: 0x6f,
        g: 0xa8,
        b: 0xdc,
    }, // blue
    Rgb {
        r: 0xc6,
        g: 0x88,
        b: 0xd4,
    }, // magenta
    Rgb {
        r: 0x64,
        g: 0xc1,
        b: 0xc9,
    }, // cyan
    Rgb {
        r: 0xd6,
        g: 0xd6,
        b: 0xd6,
    }, // white
    Rgb {
        r: 0x5c,
        g: 0x63,
        b: 0x70,
    }, // bright black
    Rgb {
        r: 0xf0,
        g: 0x7d,
        b: 0x7d,
    }, // bright red
    Rgb {
        r: 0xa3,
        g: 0xd7,
        b: 0x91,
    }, // bright green
    Rgb {
        r: 0xf2,
        g: 0xcc,
        b: 0x82,
    }, // bright yellow
    Rgb {
        r: 0x8c,
        g: 0xbe,
        b: 0xf0,
    }, // bright blue
    Rgb {
        r: 0xdc,
        g: 0xa3,
        b: 0xe7,
    }, // bright magenta
    Rgb {
        r: 0x82,
        g: 0xd8,
        b: 0xdf,
    }, // bright cyan
    Rgb {
        r: 0xf2,
        g: 0xf2,
        b: 0xf2,
    }, // bright white
];

/// Resolve a palette index the way xterm does, including the special
/// foreground/background/cursor slots used by OSC color queries.
pub fn default_color(index: usize) -> Rgb {
    match index {
        0..=15 => ANSI_16[index],
        16..=231 => {
            let i = index - 16;
            let step = |v: usize| if v == 0 { 0 } else { 55 + v * 40 };
            Rgb {
                r: step(i / 36) as u8,
                g: step((i / 6) % 6) as u8,
                b: step(i % 6) as u8,
            }
        }
        232..=255 => {
            let v = (8 + (index - 232) * 10) as u8;
            Rgb { r: v, g: v, b: v }
        }
        256 => FOREGROUND,
        257 => BACKGROUND,
        258 => CURSOR,
        _ => FOREGROUND,
    }
}

pub fn named_color(color: NamedColor) -> Rgb {
    match color {
        NamedColor::Foreground => FOREGROUND,
        NamedColor::Background => BACKGROUND,
        NamedColor::Cursor => CURSOR,
        NamedColor::BrightForeground => ANSI_16[15],
        NamedColor::DimForeground => Rgb {
            r: 0x8a,
            g: 0x8a,
            b: 0x8a,
        },
        NamedColor::DimBlack
        | NamedColor::DimRed
        | NamedColor::DimGreen
        | NamedColor::DimYellow
        | NamedColor::DimBlue
        | NamedColor::DimMagenta
        | NamedColor::DimCyan
        | NamedColor::DimWhite => ANSI_16[color as usize - NamedColor::DimBlack as usize],
        named => default_color(named as usize),
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalScheme {
    id: &'static str,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalTheme {
    pub scheme: TerminalScheme,
    pub label: &'static str,
    pub palette: Palette,
    pub license: &'static str,
    pub source: &'static str,
}

impl Default for TerminalScheme {
    fn default() -> Self {
        Self::WQSHELL
    }
}

impl TerminalScheme {
    pub const WQSHELL: Self = Self::new("wqshell");
    pub const WQSHELL_LIGHT: Self = Self::new("wqshell-light");
    pub const WQSHELL_DARK: Self = Self::new("wqshell-dark");

    pub fn is_dark(self) -> bool {
        to_hsla(self.palette().background).l < 0.5
    }

    pub const GHOSTTY: Self = Self::new("ghostty");
    pub const MOLOKAI: Self = Self::new("molokai");

    pub const ALL: [Self; ghostty_themes::THEME_COUNT] = ghostty_themes::ALL;

    pub fn available() -> Vec<Self> {
        Self::ALL
            .iter()
            .copied()
            .chain(custom_themes::schemes())
            .collect()
    }

    pub const fn new(id: &'static str) -> Self {
        Self { id }
    }

    pub fn parse(value: &str) -> Self {
        let value = value.trim();
        if value.eq_ignore_ascii_case("finallyshell") {
            return Self::WQSHELL;
        }
        Self::ALL
            .iter()
            .copied()
            .find(|scheme| scheme.id.eq_ignore_ascii_case(value))
            .or_else(|| custom_themes::find(value))
            .unwrap_or_default()
    }

    pub fn as_str(self) -> &'static str {
        self.id
    }

    pub fn theme(self) -> TerminalTheme {
        THEMES
            .iter()
            .copied()
            .find(|theme| theme.scheme == self)
            .or_else(|| custom_themes::theme(self))
            .expect("every terminal scheme has a theme")
    }

    pub fn label(self) -> Cow<'static, str> {
        Cow::Borrowed(self.theme().label)
    }

    /// Match the terminal edge touching the tab, independent of wallpaper opacity.
    pub(crate) fn active_tab_colors(self) -> (Rgb, Rgb) {
        let white = rgb(0xffffff);
        if self == Self::WQSHELL {
            return (rgb(0x52758a), white);
        }
        if self == Self::WQSHELL_DARK {
            return (rgb(0x354b64), white);
        }
        let palette = self.palette();
        let edge = palette.gradient.map_or(palette.background, |g| g.top);
        tab_colors(edge, palette.foreground)
    }

    pub fn palette(self) -> Palette {
        self.theme().palette
    }
}

fn tab_colors(edge: Rgb, foreground: Rgb) -> (Rgb, Rgb) {
    const MIN_CONTRAST: f64 = 4.5;
    let white = rgb(0xffffff);
    let dark = edge.contrast(white) >= 3.0 || foreground.contrast(rgb(0)) > edge.contrast(rgb(0));
    let (target, weight) = if dark {
        (white, 0.25)
    } else {
        // Tint light schemes toward blue before enforcing white text contrast.
        (rgb(0x2a5f9b), 0.85)
    };
    let mix = |a: u8, b: u8| (a as f32 + (b as f32 - a as f32) * weight).round() as u8;
    let background = Rgb {
        r: mix(edge.r, target.r),
        g: mix(edge.g, target.g),
        b: mix(edge.b, target.b),
    };
    // Preserve white labels by darkening the blended surface in the same hue.
    let mut surface = background;
    while surface.contrast(white) < MIN_CONTRAST {
        let dim = |v: u8| (v as f32 * 0.96) as u8;
        surface = Rgb {
            r: dim(surface.r),
            g: dim(surface.g),
            b: dim(surface.b),
        };
    }
    (surface, white)
}

pub(crate) const fn rgb(value: u32) -> Rgb {
    Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    }
}

pub(crate) fn to_hsla(color: Rgb) -> Hsla {
    ui_rgb((u32::from(color.r) << 16) | (u32::from(color.g) << 8) | u32::from(color.b)).into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn background_brightness_only_affects_uncovered_terminal_fills() {
        for palette in [TerminalScheme::default().palette(), palette()] {
            let base = palette.background_fill();
            assert_eq!(palette.adjusted_fill(100, false), base);
            assert_eq!(palette.adjusted_fill(70, true), base);
            assert_ne!(palette.adjusted_fill(70, false), base);
            assert_ne!(palette.adjusted_fill(120, false), base);
        }
    }

    #[test]
    fn active_tabs_follow_palette_and_keep_text_readable() {
        assert_eq!(
            TerminalScheme::default().active_tab_colors(),
            (rgb(0x52758a), rgb(0xffffff))
        );
        assert_eq!(
            tab_colors(rgb(0), rgb(0xffffff)),
            (rgb(0x404040), rgb(0xffffff))
        );
        for edge in [rgb(0xffffff), rgb(0xf8fafc), rgb(0xfff8ed)] {
            let (background, text) = tab_colors(edge, rgb(0));
            assert_eq!(text, rgb(0xffffff));
            assert!(background.contrast(text) >= 4.5);
        }
        for scheme in TerminalScheme::ALL {
            let (background, text) = scheme.active_tab_colors();
            assert_eq!(text, rgb(0xffffff), "{}", scheme.as_str());
            assert!(background.contrast(text) >= 4.5, "{}", scheme.as_str());
        }
    }

    #[test]
    fn default_palette_is_dark_and_readable() {
        let palette = palette();
        assert_eq!(palette.background, BACKGROUND);
        assert_eq!(palette.foreground, FOREGROUND);
        assert_ne!(palette.background, palette.foreground);
        assert_ne!(palette.background, palette.cursor);
        assert_eq!(palette.indexed_color(1), palette.ansi[1]);
        assert_eq!(palette.indexed_color(256), palette.foreground);
        assert_eq!(palette.indexed_color(257), palette.background);
        assert_eq!(palette.indexed_color(258), palette.cursor);
        assert_eq!(palette.indexed_color(16), default_color(16));
    }

    #[test]
    fn terminal_scheme_identifiers_round_trip() {
        for scheme in TerminalScheme::ALL.iter().copied() {
            assert_eq!(TerminalScheme::parse(scheme.as_str()), scheme);
        }
        assert_eq!(TerminalScheme::parse("unknown"), TerminalScheme::default());
        assert_eq!(
            TerminalScheme::parse("finallyshell"),
            TerminalScheme::WQSHELL
        );
    }

    #[test]
    fn built_in_schemes_have_complete_palettes() {
        for scheme in TerminalScheme::ALL.iter().copied() {
            let palette = scheme.palette();
            assert_ne!(palette.foreground, palette.background);
            assert_eq!(palette.indexed_color(16), default_color(16));
            assert_eq!(palette.indexed_color(255), default_color(255));
        }
        assert_ne!(
            TerminalScheme::GHOSTTY.palette().background,
            palette().background
        );
        assert_ne!(
            TerminalScheme::parse("modus-operandi-tritanopia")
                .palette()
                .background,
            palette().background
        );
    }

    #[test]
    fn wqshell_dark_is_independent_and_readable() {
        let scheme = TerminalScheme::WQSHELL_DARK;
        assert_eq!(TerminalScheme::parse("wqshell-dark"), scheme);
        assert_eq!(scheme.label(), "WqShell Dark");
        assert_eq!(
            &TerminalScheme::ALL[..3],
            &[
                TerminalScheme::WQSHELL,
                TerminalScheme::WQSHELL_LIGHT,
                scheme
            ]
        );
        assert_eq!(scheme.active_tab_colors(), (rgb(0x354b64), rgb(0xffffff)));
        let palette = scheme.palette();
        let gradient = palette.gradient.unwrap();
        for edge in [gradient.top, gradient.bottom] {
            assert!(palette.foreground.contrast(edge) >= 9.);
            for ink in &palette.ansi[1..] {
                assert!(ink.contrast(edge) >= 4.5, "{ink:?}");
            }
        }
        assert!(palette.paste_tint().unwrap().a < palette.selection_tint().a);
        let outline = crate::terminal::background::outline_strength;
        assert_eq!(outline(&TerminalScheme::WQSHELL.palette()), 1.);
        assert_eq!(outline(&TerminalScheme::WQSHELL_LIGHT.palette()), 0.);
        assert!((0.1..0.9).contains(&outline(&palette)));
    }

    #[test]
    fn wqshell_light_keeps_text_readable_on_paper() {
        let scheme = TerminalScheme::WQSHELL_LIGHT;
        assert!(!scheme.is_dark());
        assert!(TerminalScheme::WQSHELL.is_dark());
        let palette = scheme.palette();
        assert_eq!(palette.gradient, None);
        assert_eq!(palette.background, rgb(0xfafbfc));
        assert!(!crate::terminal::background::uses_text_outline(to_hsla(
            palette.background
        )));
        assert!(palette.foreground.contrast(palette.background) >= 12.);
        assert!(palette.cursor.contrast(palette.background) >= 4.5);
        assert_eq!(palette.selection_tint().a, 0.20);
        for ink in palette.ansi {
            assert!(ink.contrast(palette.background) >= 4.5, "{ink:?}");
        }
    }

    #[test]
    fn wqshell_default_uses_white_text_and_blue_gradient() {
        let scheme = TerminalScheme::default();
        let palette = scheme.palette();
        let tomorrow = TerminalScheme::parse("tomorrow-night").palette();
        assert_eq!(scheme, TerminalScheme::WQSHELL);
        assert_eq!(scheme.label(), "WqShell");
        assert_eq!(palette.ansi[12], rgb(0xc1e0ff));
        assert_eq!(palette.foreground, rgb(0xffffff));
        assert_eq!(palette.ansi[7], rgb(0xffffff));
        assert_eq!(palette.ansi[4], rgb(0xb3d8fa));
        assert_eq!(&palette.ansi[..4], &tomorrow.ansi[..4]);
        assert_eq!(&palette.ansi[5..7], &tomorrow.ansi[5..7]);
        assert_eq!(palette.background, rgb(0x2d5064));
        assert_eq!(
            palette.selection_tint(),
            to_hsla(palette.cursor).opacity(0.35)
        );
        assert_eq!(scheme.active_tab_colors(), (rgb(0x52758a), rgb(0xffffff)));
        assert_eq!(
            palette.gradient,
            Some(TerminalGradient {
                top: rgb(0x345a70),
                bottom: rgb(0x264357),
            })
        );
        assert_eq!(
            palette.background_fill(),
            linear_gradient(
                180.,
                linear_color_stop(to_hsla(rgb(0x345a70)), 0.),
                linear_color_stop(to_hsla(rgb(0x264357)), 1.),
            )
        );
    }

    #[test]
    fn redistributable_catalog_is_complete_and_attributed() {
        assert_eq!(TerminalScheme::ALL.len(), 221);
        assert_eq!(THEMES.len(), TerminalScheme::ALL.len());
        for theme in THEMES {
            assert!(!theme.label.is_empty());
            assert!(!theme.license.is_empty());
            assert!(!theme.source.is_empty());
            assert!(TerminalScheme::ALL.contains(&theme.scheme));
            assert_ne!(theme.palette.foreground, theme.palette.background);
        }
        assert!(THEMES.iter().all(|theme| {
            matches!(
                theme.license,
                "MIT"
                    | "Apache-2.0"
                    | "CC0-1.0"
                    | "ISC"
                    | "WTFPL"
                    | "0BSD"
                    | "Zlib"
                    | "Unlicense"
                    | "GPL-2.0-or-later"
                    | "GPL-3.0-or-later"
                    | "GPL-3.0-only"
            )
        }));
    }

    #[test]
    fn color_cube_and_grayscale_match_xterm() {
        assert_eq!(default_color(16), Rgb { r: 0, g: 0, b: 0 });
        assert_eq!(
            default_color(231),
            Rgb {
                r: 255,
                g: 255,
                b: 255
            }
        );
        assert_eq!(default_color(232), Rgb { r: 8, g: 8, b: 8 });
        assert_eq!(
            default_color(255),
            Rgb {
                r: 238,
                g: 238,
                b: 238
            }
        );
        assert_eq!(default_color(256), FOREGROUND);
    }
}
