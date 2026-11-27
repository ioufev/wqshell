//! Default terminal palette (xterm-compatible) on a dark background.

use alacritty_terminal::vte::ansi::{NamedColor, Rgb};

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

pub fn palette(dark: bool) -> Palette {
    if dark {
        Palette {
            foreground: FOREGROUND,
            background: BACKGROUND,
            cursor: CURSOR,
            ansi: ANSI_16,
        }
    } else {
        Palette {
            foreground: Rgb {
                r: 0x20,
                g: 0x21,
                b: 0x24,
            },
            background: Rgb {
                r: 0xf7,
                g: 0xf7,
                b: 0xf8,
            },
            cursor: Rgb {
                r: 0x00,
                g: 0x67,
                b: 0xc0,
            },
            ansi: [
                Rgb {
                    r: 0x2a,
                    g: 0x2a,
                    b: 0x2a,
                },
                Rgb {
                    r: 0xc6,
                    g: 0x28,
                    b: 0x28,
                },
                Rgb {
                    r: 0x2e,
                    g: 0x7d,
                    b: 0x32,
                },
                Rgb {
                    r: 0x9a,
                    g: 0x67,
                    b: 0x00,
                },
                Rgb {
                    r: 0x15,
                    g: 0x65,
                    b: 0xc0,
                },
                Rgb {
                    r: 0x7b,
                    g: 0x1f,
                    b: 0xa2,
                },
                Rgb {
                    r: 0x00,
                    g: 0x83,
                    b: 0x8f,
                },
                Rgb {
                    r: 0xe0,
                    g: 0xe0,
                    b: 0xe0,
                },
                Rgb {
                    r: 0x66,
                    g: 0x66,
                    b: 0x66,
                },
                Rgb {
                    r: 0xef,
                    g: 0x53,
                    b: 0x50,
                },
                Rgb {
                    r: 0x66,
                    g: 0xbb,
                    b: 0x6a,
                },
                Rgb {
                    r: 0xfd,
                    g: 0xd8,
                    b: 0x35,
                },
                Rgb {
                    r: 0x42,
                    g: 0xa5,
                    b: 0xf5,
                },
                Rgb {
                    r: 0xab,
                    g: 0x47,
                    b: 0xbc,
                },
                Rgb {
                    r: 0x26,
                    g: 0xc6,
                    b: 0xda,
                },
                Rgb {
                    r: 0xff,
                    g: 0xff,
                    b: 0xff,
                },
            ],
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn light_and_dark_palettes_use_distinct_readable_surfaces() {
        let dark = palette(true);
        let light = palette(false);
        assert_eq!(dark.background, BACKGROUND);
        assert_eq!(dark.foreground, FOREGROUND);
        assert_ne!(dark.background, light.background);
        assert_ne!(dark.foreground, light.foreground);
        assert_ne!(dark.cursor, light.cursor);
        assert_ne!(dark.ansi[1], light.ansi[1]);
        assert_eq!(light.indexed_color(1), light.ansi[1]);
        assert_eq!(light.indexed_color(256), light.foreground);
        assert_eq!(light.indexed_color(257), light.background);
        assert_eq!(light.indexed_color(258), light.cursor);
        assert_eq!(light.indexed_color(16), default_color(16));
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
