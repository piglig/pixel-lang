//! Bitmap glyphs from GNU Unifont 15.1: 16 pixels tall, 8 wide for halfwidth characters
//! and 16 wide for fullwidth ones such as CJK ideographs and kana. Every character of the
//! Basic Multilingual Plane is covered; anything else draws as a hollow box.
//!
//! The glyphs ship compressed in `data/unifont.z` (see `examples/build_font.rs`) and are
//! unpacked on first use, which keeps the binary and the player's WebAssembly small.
//! Unifont is dual-licensed under the SIL Open Font License 1.1 and the GPL with the
//! font embedding exception; see `data/README.md`.

use std::io::Read;
use std::sync::OnceLock;

/// Glyph height in font pixels.
pub const HEIGHT: usize = 16;

#[derive(Clone, Copy)]
pub struct Glyph {
    pub width: usize,
    /// One row per line, leftmost column in the highest bit.
    rows: [u16; 16],
}

impl Glyph {
    pub fn on(&self, x: usize, y: usize) -> bool {
        x < self.width && y < HEIGHT && self.rows[y] & (0x8000 >> x) != 0
    }
}

const MISSING: Glyph = Glyph {
    width: 8,
    rows: [
        0, 0, 0x7e00, 0x4200, 0x4200, 0x4200, 0x4200, 0x4200, 0x4200, 0x4200, 0x4200, 0x4200,
        0x7e00, 0, 0, 0,
    ],
};

struct Font {
    /// (first code point, one past the last, index of the first glyph)
    ranges: Vec<(u32, u32, usize)>,
    glyphs: Vec<Glyph>,
}

static FONT: OnceLock<Font> = OnceLock::new();
const DATA: &[u8] = include_bytes!("../data/unifont.z");

fn load() -> Font {
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(DATA)
        .read_to_end(&mut raw)
        .expect("bundled font data");
    let u32_at = |i: usize| u32::from_le_bytes([raw[i], raw[i + 1], raw[i + 2], raw[i + 3]]);
    let n = u32_at(0) as usize;
    let mut ranges = Vec::with_capacity(n);
    let mut base = 0;
    for k in 0..n {
        let (s, e) = (u32_at(4 + k * 8), u32_at(8 + k * 8));
        ranges.push((s, e, base));
        base += (e - s) as usize;
    }
    let mut at = 4 + n * 8;
    let mut glyphs = Vec::with_capacity(base);
    while at < raw.len() {
        let width = raw[at] as usize;
        at += 1;
        let mut rows = [0u16; 16];
        for r in rows.iter_mut() {
            if width == 8 {
                *r = (raw[at] as u16) << 8;
                at += 1;
            } else {
                *r = u16::from_be_bytes([raw[at], raw[at + 1]]);
                at += 2;
            }
        }
        glyphs.push(Glyph { width, rows });
    }
    Font { ranges, glyphs }
}

pub fn glyph(c: char) -> Glyph {
    let font = FONT.get_or_init(load);
    let cp = c as u32;
    let i = font.ranges.partition_point(|&(s, _, _)| s <= cp);
    match i.checked_sub(1).map(|i| font.ranges[i]) {
        Some((s, e, base)) if cp < e => font
            .glyphs
            .get(base + (cp - s) as usize)
            .copied()
            .unwrap_or(MISSING),
        _ => MISSING,
    }
}

/// Width of a line of text in font pixels.
pub fn width(text: &str) -> usize {
    text.chars().map(|c| glyph(c).width).sum()
}

/// For tests: every bundled glyph, as (character, width, rows).
#[doc(hidden)]
pub fn all() -> impl Iterator<Item = (char, usize, [u16; 16])> {
    let font = FONT.get_or_init(load);
    font.ranges.iter().flat_map(move |&(s, e, base)| {
        (s..e).filter_map(move |cp| {
            let g = font.glyphs[base + (cp - s) as usize];
            char::from_u32(cp).map(|c| (c, g.width, g.rows))
        })
    })
}
