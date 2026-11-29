//! Sprite sheets in a project: `sprites.png` (any 8-bit PNG) and `sprites.json`, which
//! names rectangles of it: `{"fish": [x, y, w, h], ...}`. Packing quantizes the image to
//! a palette of at most 256 colours, in order of first appearance.

use std::collections::BTreeMap;
use std::io::Cursor;
use std::path::Path;

use pxc::{SpriteRect, SpriteSheet};

pub const IMAGE: &str = "sprites.png";
pub const NAMES: &str = "sprites.json";

pub fn read(project: &Path) -> Result<Option<SpriteSheet>, String> {
    let image = project.join(IMAGE);
    if !image.exists() {
        return Ok(None);
    }
    let bytes = std::fs::read(&image).map_err(|e| format!("{IMAGE}: {e}"))?;
    let mut dec = png::Decoder::new(Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = dec.read_info().map_err(|e| format!("{IMAGE}: {e}"))?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w == 0 || h == 0 || w > 256 || h > 256 {
        return Err(format!("{IMAGE}: sprite sheets are at most 256x256 pixels"));
    }
    let mut buf = vec![0; reader.output_buffer_size()];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|e| format!("{IMAGE}: {e}"))?;
    let channels = frame.color_type.samples();
    let mut palette: Vec<[u8; 4]> = Vec::new();
    let mut pixels = Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        for x in 0..w as usize {
            let p = &buf[y * frame.line_size + x * channels..][..channels];
            let rgba = match channels {
                1 => [p[0], p[0], p[0], 255],
                2 => [p[0], p[0], p[0], p[1]],
                3 => [p[0], p[1], p[2], 255],
                _ => [p[0], p[1], p[2], p[3]],
            };
            // Every fully transparent pixel is the same colour.
            let rgba = if rgba[3] == 0 { [0, 0, 0, 0] } else { rgba };
            let index = match palette.iter().position(|c| *c == rgba) {
                Some(i) => i,
                None if palette.len() < 256 => {
                    palette.push(rgba);
                    palette.len() - 1
                }
                None => {
                    return Err(format!(
                        "{IMAGE}: more than 256 colours; reduce the palette"
                    ))
                }
            };
            pixels.push(index as u8);
        }
    }
    let names_path = project.join(NAMES);
    let text = std::fs::read_to_string(&names_path)
        .map_err(|_| format!("{IMAGE} needs {NAMES} to name its sprites"))?;
    let names: BTreeMap<String, [u16; 4]> = serde_json::from_str(&text)
        .map_err(|e| format!("{NAMES}: {e}; expected {{\"name\": [x, y, w, h]}}"))?;
    let sprites = names
        .into_iter()
        .map(|(name, [x, y, w, h])| SpriteRect { name, x, y, w, h })
        .collect();
    let sheet = SpriteSheet {
        width: w as u16,
        height: h as u16,
        palette,
        pixels,
        sprites,
    };
    // Validates names and rectangles.
    sheet.encode().map_err(|e| format!("{NAMES}: {e}"))?;
    Ok(Some(sheet))
}

/// `sprites.png` (RGBA) and `sprites.json` for a project directory.
pub fn write(sheet: &SpriteSheet) -> Result<(Vec<u8>, String), String> {
    let mut rgba = Vec::with_capacity(sheet.pixels.len() * 4);
    for y in 0..sheet.height {
        for x in 0..sheet.width {
            rgba.extend_from_slice(&sheet.rgba(x, y));
        }
    }
    let mut png_bytes = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut png_bytes, sheet.width as u32, sheet.height as u32);
        enc.set_color(png::ColorType::Rgba);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc.write_header().map_err(|e| e.to_string())?;
        w.write_image_data(&rgba).map_err(|e| e.to_string())?;
    }
    let names: BTreeMap<&str, [u16; 4]> = sheet
        .sprites
        .iter()
        .map(|s| (s.name.as_str(), [s.x, s.y, s.w, s.h]))
        .collect();
    let json = serde_json::to_string_pretty(&names).map_err(|e| e.to_string())? + "\n";
    Ok((png_bytes, json))
}
