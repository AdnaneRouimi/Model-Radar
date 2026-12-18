//! Embedded pixel fonts and sprite maps.

use ab_glyph::{FontArc, FontRef};

pub struct Fonts {
    pub press: FontArc,
    pub silk_bold: FontArc,
    pub vt: FontArc,
}

fn font(bytes: &'static [u8]) -> FontArc {
    FontRef::try_from_slice(bytes)
        .map(|f| FontArc::new(f))
        .expect("embedded pixel font is valid")
}

impl Fonts {
    pub fn load() -> Fonts {
        Fonts {
            press: font(include_bytes!("../assets/fonts/PressStart2P-Regular.ttf")),
            silk_bold: font(include_bytes!("../assets/fonts/Silkscreen-Bold.ttf")),
            vt: font(include_bytes!("../assets/fonts/VT323-Regular.ttf")),
        }
    }
}

pub const CLOSE: &[&str] = &[
    "............",
    "..XX....XX..",
    "..XXX..XXX..",
    "...XXXXXX...",
    "....XXXX....",
    ".....XX.....",
    "....XXXX....",
    "...XXXXXX...",
    "..XXX..XXX..",
    "..XX....XX..",
    "............",
    "............",
];

pub const PLUS: &[&str] = &[
    "............",
    "............",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "..XXXXXXXX..",
    "..XXXXXXXX..",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "............",
    "............",
];

pub const EXCL: &[&str] = &[
    ".....XX.....",
    ".....XX.....",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    ".....XX.....",
    "............",
    "....XXXX....",
    "....XXXX....",
    "............",
];

pub const ARROW_UP: &[&str] = &[
    ".....XX.....",
    "....XXXX....",
    "...XXXXXX...",
    "..XXXXXXXX..",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "....XXXX....",
    "............",
    "............",
];

/// Copy / prompt icon: two offset sheets with a plus on the front one.
pub const COPY: &[&str] = &[
    "............",
    ".XXXXXXXX...",
    ".X......X...",
    ".X.XXXX.XXXX",
    ".X.X..X.X..X",
    ".X.X.XX.X.XX",
    ".X.X..X.X..X",
    ".X.X.XX.X.XX",
    ".X.X..X.X..X",
    ".X.XXXX.XXXX",
    ".X......X...",
    ".XXXXXXXX...",
];

pub const CROSS: &[&str] = &[
    "............",
    "..XX....XX..",
    "..XXX..XXX..",
    "...XXXXXX...",
    "....XXXX....",
    ".....XX.....",
    "....XXXX....",
    "...XXXXXX...",
    "..XXX..XXX..",
    "..XX....XX..",
    "............",
    "............",
];

/// ∞ mark for the "unlimited" badge (Silkscreen has no infinity glyph).
pub const INFINITY: &[&str] = &[
    ".XX...XX.",
    "X..X.X..X",
    "X...X...X",
    "X..X.X..X",
    ".XX...XX.",
];
