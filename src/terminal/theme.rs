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
