//! Default terminal palette (xterm-compatible) on a dark background.

use std::borrow::Cow;

use alacritty_terminal::vte::ansi::{NamedColor, Rgb};

use crate::i18n::t;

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
pub struct Palette {
    pub foreground: Rgb,
    pub background: Rgb,
    pub cursor: Rgb,
    pub ansi: [Rgb; 16],
}

impl Palette {
    pub fn indexed_color(&self, index: usize) -> Rgb {
        match index {
            0..=15 => self.ansi[index],
            256 => self.foreground,
            257 => self.background,
            258 => self.cursor,
            _ => default_color(index),
        }
    }
}

pub fn palette() -> Palette {
    Palette {
        foreground: FOREGROUND,
        background: BACKGROUND,
        cursor: CURSOR,
        ansi: ANSI_16,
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

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum TerminalScheme {
    #[default]
    Rssh,
    Ghostty,
    ModusOperandiTritanopia,
    ModusVivendi,
    ModusVivendiDeuteranopia,
    ModusVivendiTinted,
    ModusVivendiTritanopia,
    Molokai,
}

impl TerminalScheme {
    pub const ALL: [Self; 8] = [
        Self::Rssh,
        Self::Ghostty,
        Self::ModusOperandiTritanopia,
        Self::ModusVivendi,
        Self::ModusVivendiDeuteranopia,
        Self::ModusVivendiTinted,
        Self::ModusVivendiTritanopia,
        Self::Molokai,
    ];

    pub fn parse(value: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|scheme| scheme.as_str() == value.trim())
            .unwrap_or_default()
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rssh => "rssh",
            Self::Ghostty => "ghostty",
            Self::ModusOperandiTritanopia => "modus-operandi-tritanopia",
            Self::ModusVivendi => "modus-vivendi",
            Self::ModusVivendiDeuteranopia => "modus-vivendi-deuteranopia",
            Self::ModusVivendiTinted => "modus-vivendi-tinted",
            Self::ModusVivendiTritanopia => "modus-vivendi-tritanopia",
            Self::Molokai => "molokai",
        }
    }

    pub fn label(self) -> Cow<'static, str> {
        match self {
            Self::Rssh => t!("rssh"),
            Self::Ghostty => t!("Ghostty"),
            Self::ModusOperandiTritanopia => t!("Modus Operandi Tritanopia"),
            Self::ModusVivendi => t!("Modus Vivendi"),
            Self::ModusVivendiDeuteranopia => t!("Modus Vivendi Deuteranopia"),
            Self::ModusVivendiTinted => t!("Modus Vivendi Tinted"),
            Self::ModusVivendiTritanopia => t!("Modus Vivendi Tritanopia"),
            Self::Molokai => t!("Molokai"),
        }
    }

    pub fn palette(self) -> Palette {
        match self {
            Self::Rssh => palette(),
            Self::Ghostty => fixed_palette(
                0x0d1117,
                0xc9d1d9,
                [
                    0x484f58, 0xff7b72, 0x3fb950, 0xd29922, 0x58a6ff, 0xbc8cff, 0x39c5cf, 0xb1bac4,
                    0x6e7681, 0xffa198, 0x56d364, 0xe3b341, 0x79c0ff, 0xd2a8ff, 0x56d4dd, 0xf0f6fc,
                ],
            ),
            Self::ModusOperandiTritanopia => fixed_palette(
                0xffffff,
                0x000000,
                [
                    0x000000, 0xa60000, 0x005f5f, 0x6f5500, 0x0031a9, 0x721045, 0x00538b, 0xf0f0f0,
                    0x505050, 0xc00000, 0x008000, 0x808000, 0x0000ff, 0xa000a0, 0x008080, 0xffffff,
                ],
            ),
            Self::ModusVivendi => modus_vivendi(0x1e1e1e),
            Self::ModusVivendiDeuteranopia => fixed_palette(
                0x1e1e1e,
                0xffffff,
                [
                    0x000000, 0xff5f5f, 0x7fffff, 0xdfdf87, 0x5f87ff, 0xd787ff, 0x5fd7d7, 0xd0d0d0,
                    0x5f5f5f, 0xff8f8f, 0xafffff, 0xffffaf, 0x8fafff, 0xe7bfff, 0x9fffff, 0xffffff,
                ],
            ),
            Self::ModusVivendiTinted => fixed_palette(
                0x1e1e1e,
                0xe0e0e0,
                [
                    0x000000, 0xff5f5f, 0x87d787, 0xd7d787, 0x5fafd7, 0xd787d7, 0x87d7d7, 0xd0d0d0,
                    0x5f5f5f, 0xff8f8f, 0xafffaf, 0xffffaf, 0x8fd7ff, 0xe7bfff, 0xafffff, 0xffffff,
                ],
            ),
            Self::ModusVivendiTritanopia => fixed_palette(
                0x1e1e1e,
                0xffffff,
                [
                    0x000000, 0xff5f5f, 0x87d787, 0xd7d787, 0x5f87ff, 0xaf87ff, 0x5fafaf, 0xd0d0d0,
                    0x5f5f5f, 0xff8f8f, 0xafffaf, 0xffffaf, 0x8fafff, 0xc7afff, 0x8fd7d7, 0xffffff,
                ],
            ),
            Self::Molokai => fixed_palette(
                0x272822,
                0xf8f8f2,
                [
                    0x272822, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2,
                    0x75715e, 0xf92672, 0xa6e22e, 0xf4bf75, 0x66d9ef, 0xae81ff, 0xa1efe4, 0xf8f8f2,
                ],
            ),
        }
    }
}

fn modus_vivendi(background: u32) -> Palette {
    fixed_palette(
        background,
        0xffffff,
        [
            0x000000, 0xff5f5f, 0x87d787, 0xd7d787, 0x5f87ff, 0xd787d7, 0x5fd7d7, 0xd0d0d0,
            0x5f5f5f, 0xff8f8f, 0xafffaf, 0xffffaf, 0x8fafff, 0xe7bfff, 0x9fffff, 0xffffff,
        ],
    )
}

fn fixed_palette(background: u32, foreground: u32, ansi: [u32; 16]) -> Palette {
    Palette {
        foreground: rgb(foreground),
        background: rgb(background),
        cursor: rgb(foreground),
        ansi: ansi.map(rgb),
    }
}

fn rgb(value: u32) -> Rgb {
    Rgb {
        r: (value >> 16) as u8,
        g: (value >> 8) as u8,
        b: value as u8,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        for scheme in TerminalScheme::ALL {
            assert_eq!(TerminalScheme::parse(scheme.as_str()), scheme);
        }
        assert_eq!(TerminalScheme::parse("unknown"), TerminalScheme::Rssh);
    }

    #[test]
    fn built_in_schemes_have_complete_palettes() {
        for scheme in TerminalScheme::ALL {
            let palette = scheme.palette();
            assert_ne!(palette.foreground, palette.background);
            assert_eq!(palette.indexed_color(16), default_color(16));
            assert_eq!(palette.indexed_color(255), default_color(255));
        }
        assert_eq!(TerminalScheme::Rssh.palette(), palette());
        assert_ne!(
            TerminalScheme::Ghostty.palette().background,
            palette().background
        );
        assert_ne!(
            TerminalScheme::ModusOperandiTritanopia.palette().background,
            palette().background
        );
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
