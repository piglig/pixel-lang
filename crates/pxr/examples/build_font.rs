//! Regenerates `data/unifont.z` from the `unifont` crate:
//! `cargo run -p pxr --example build_font`.
//!
//! Layout before compression (little-endian): u32 range count, then (start, end) u32
//! pairs of contiguous code points, then for each glyph in order one width byte (8 or 16)
//! followed by 16 rows of 1 or 2 bytes, leftmost pixel in the highest bit.

use std::io::Write;

fn main() {
    let mut ranges: Vec<(u32, u32)> = Vec::new();
    let mut glyphs: Vec<u8> = Vec::new();
    for (c, g) in unifont::enumerate_glyphs() {
        let cp = c as u32;
        match ranges.last_mut() {
            Some((_, end)) if *end == cp => *end += 1,
            _ => ranges.push((cp, cp + 1)),
        }
        match g {
            unifont::Glyph::Halfwidth(rows) => {
                glyphs.push(8);
                glyphs.extend_from_slice(rows);
            }
            unifont::Glyph::Fullwidth(rows) => {
                glyphs.push(16);
                for r in rows {
                    glyphs.extend_from_slice(&r.to_be_bytes());
                }
            }
        }
    }
    let mut raw = (ranges.len() as u32).to_le_bytes().to_vec();
    for (s, e) in &ranges {
        raw.extend_from_slice(&s.to_le_bytes());
        raw.extend_from_slice(&e.to_le_bytes());
    }
    raw.extend_from_slice(&glyphs);
    let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    enc.write_all(&raw).unwrap();
    let packed = enc.finish().unwrap();
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("data/unifont.z");
    std::fs::write(&path, &packed).unwrap();
    println!(
        "{} ranges, {} bytes raw, {} bytes compressed -> {}",
        ranges.len(),
        raw.len(),
        packed.len(),
        path.display()
    );
}
