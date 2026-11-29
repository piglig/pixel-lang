//! The cartridge image: cover, title row, label strip, plus the `pxCa` chunk.
//!
//! The same payload is stored twice: in the pixels of the data band and in a private
//! ancillary PNG chunk. Either copy alone is enough to load the cartridge.

use std::io::Cursor;

use crate::error::{fail, Error, Result};
use crate::limits::*;

pub const CHUNK_TYPE: [u8; 4] = *b"pxCa";
const PNG_SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

/// Border rows above and below the data band.
pub const BORDER_RGB: [u8; 3] = [0x10, 0x14, 0x18];
/// Title row background until text rendering lands with the reference rasterizer.
pub const TITLE_RGB: [u8; 3] = [0x1c, 0x22, 0x28];

/// What fills the 640x640 cover.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cover {
    Solid([u8; 3]),
    /// WIDTH * COVER_HEIGHT * 3 bytes of RGB, row-major.
    Pixels(Vec<u8>),
}

/// Locator colour for the pixel at column `x` (0..MARK_WIDTH) of data row `row`.
fn mark_rgb(x: u32, row: u32) -> [u8; 3] {
    if ((x >> 1) + (row >> 1)) & 1 == 0 {
        [0, 0, 0]
    } else {
        [255, 255, 255]
    }
}

/// Writes a cartridge PNG around an encoded payload.
/// `title` is an optional 640x32 RGB title row; without it the row is a plain band.
pub fn write_png(payload: &[u8], cover: &Cover, title: Option<&[u8]>) -> Result<Vec<u8>> {
    if payload.len() > MAX_PAYLOAD {
        return fail(
            "payload.size",
            format!("payload is {} bytes, at most {MAX_PAYLOAD}", payload.len()),
        );
    }
    let rows = rows_for_payload(payload.len())
        .ok_or_else(|| Error::new("payload.size", "payload does not fit the data band"))?;
    let height = height_for_rows(rows);
    let stride = WIDTH as usize * 3;
    let mut img = vec![0u8; stride * height as usize];
    let fill = |img: &mut [u8], y0: u32, y1: u32, rgb: [u8; 3]| {
        for px in img[y0 as usize * stride..y1 as usize * stride]
            .as_chunks_mut::<3>()
            .0
        {
            *px = rgb;
        }
    };

    match cover {
        Cover::Solid(rgb) => fill(&mut img, 0, COVER_HEIGHT, *rgb),
        Cover::Pixels(px) => {
            if px.len() != stride * COVER_HEIGHT as usize {
                return fail("cover.size", "cover must be 640x640 RGB");
            }
            img[..px.len()].copy_from_slice(px);
        }
    }
    match title {
        Some(row) if row.len() == stride * TITLE_HEIGHT as usize => {
            img[COVER_HEIGHT as usize * stride..][..row.len()].copy_from_slice(row);
        }
        Some(_) => return fail("title.size", "the title row must be 640x32 RGB"),
        None => fill(
            &mut img,
            COVER_HEIGHT,
            COVER_HEIGHT + TITLE_HEIGHT,
            TITLE_RGB,
        ),
    }
    fill(&mut img, DATA_TOP - BORDER_HEIGHT, DATA_TOP, BORDER_RGB);
    fill(&mut img, DATA_TOP + rows, height, BORDER_RGB);

    for row in 0..rows {
        let line = &mut img[(DATA_TOP + row) as usize * stride..][..stride];
        for x in 0..MARK_WIDTH {
            let rgb = mark_rgb(x, row);
            let right = (WIDTH - MARK_WIDTH + x) as usize * 3;
            line[x as usize * 3..][..3].copy_from_slice(&rgb);
            line[right..][..3].copy_from_slice(&rgb);
        }
        let start = row as usize * ROW_BYTES;
        if start < payload.len() {
            let end = (start + ROW_BYTES).min(payload.len());
            line[MARK_WIDTH as usize * 3..][..end - start].copy_from_slice(&payload[start..end]);
        }
    }

    let mut out = Vec::new();
    {
        let mut enc = png::Encoder::new(&mut out, WIDTH, height);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        enc.set_compression(png::Compression::Best);
        let mut w = enc.write_header().map_err(png_error)?;
        w.write_chunk(png::chunk::ChunkType(CHUNK_TYPE), payload)
            .map_err(png_error)?;
        w.write_image_data(&img).map_err(png_error)?;
        w.finish().map_err(png_error)?;
    }
    Ok(out)
}

fn png_error(e: impl std::fmt::Display) -> Error {
    Error::new("png.encode", e.to_string())
}

/// The `pxCa` chunk data, if the file has exactly one intact copy of it.
pub fn read_chunk(file: &[u8]) -> Result<Vec<u8>> {
    if file.len() > MAX_PNG_FILE {
        return fail(
            "png.size",
            format!("file is larger than {MAX_PNG_FILE} bytes"),
        );
    }
    if file.len() < 8 || file[..8] != PNG_SIGNATURE {
        return fail("png.signature", "not a PNG file");
    }
    let mut at = 8usize;
    let mut found: Option<Vec<u8>> = None;
    loop {
        let header = file
            .get(at..at + 8)
            .ok_or_else(|| Error::new("png.truncated", "chunk header runs past the end"))?;
        let len = u32::from_be_bytes([header[0], header[1], header[2], header[3]]) as usize;
        let kind: [u8; 4] = [header[4], header[5], header[6], header[7]];
        let end = at
            .checked_add(12)
            .and_then(|v| v.checked_add(len))
            .filter(|&e| e <= file.len())
            .ok_or_else(|| Error::new("png.truncated", "chunk runs past the end"))?;
        let data = &file[at + 8..at + 8 + len];
        let crc = u32::from_be_bytes([file[end - 4], file[end - 3], file[end - 2], file[end - 1]]);
        if kind == CHUNK_TYPE {
            let mut h = crc32fast::Hasher::new();
            h.update(&kind);
            h.update(data);
            if h.finalize() != crc {
                return fail("chunk.crc", "pxCa chunk CRC does not match");
            }
            if found.is_some() {
                return fail("chunk.duplicate", "more than one pxCa chunk");
            }
            if len > MAX_PAYLOAD {
                return fail("chunk.size", "pxCa chunk is too large");
            }
            found = Some(data.to_vec());
        }
        at = end;
        if &kind == b"IEND" {
            break;
        }
    }
    found.ok_or_else(|| Error::new("chunk.missing", "no pxCa chunk"))
}

/// The payload bytes stored in the data band, cut to the length the header declares.
pub fn read_pixels(file: &[u8]) -> Result<Vec<u8>> {
    if file.len() > MAX_PNG_FILE {
        return fail(
            "png.size",
            format!("file is larger than {MAX_PNG_FILE} bytes"),
        );
    }
    let max_height = height_for_rows(MAX_ROWS);
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(file),
        png::Limits {
            bytes: (WIDTH * max_height * 4) as usize,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| Error::new("png.decode", e.to_string()))?;
    let (w, h) = (reader.info().width, reader.info().height);
    let rows = h.saturating_sub(FIXED_HEIGHT);
    if w != WIDTH || !(MIN_ROWS..=MAX_ROWS).contains(&rows) || rows % ROW_STEP != 0 {
        return fail("png.dimensions", format!("{w}x{h} is not a cartridge size"));
    }
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|e| Error::new("png.decode", e.to_string()))?;
    let channels = match frame.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Grayscale | png::ColorType::GrayscaleAlpha => {
            return fail(
                "png.color",
                "image was converted to grayscale; pixels no longer hold data",
            )
        }
        png::ColorType::Indexed => return fail("png.color", "palette was not expanded"),
    };
    if frame.bit_depth != png::BitDepth::Eight {
        return fail("png.color", "expected 8-bit samples");
    }
    let line_size = frame.line_size;
    let pixel = |x: u32, y: u32| -> [u8; 3] {
        let i = y as usize * line_size + x as usize * channels;
        [buf[i], buf[i + 1], buf[i + 2]]
    };

    for y in (DATA_TOP - BORDER_HEIGHT..DATA_TOP).chain(DATA_TOP + rows..h) {
        if (0..WIDTH).any(|x| pixel(x, y) != BORDER_RGB) {
            return fail("strip.border", format!("border row {y} is not intact"));
        }
    }
    let mut payload = Vec::with_capacity(rows as usize * ROW_BYTES);
    for row in 0..rows {
        let y = DATA_TOP + row;
        for x in 0..MARK_WIDTH {
            let rgb = mark_rgb(x, row);
            if pixel(x, y) != rgb || pixel(WIDTH - MARK_WIDTH + x, y) != rgb {
                return fail(
                    "strip.marks",
                    format!("locator marks on data row {row} are not intact"),
                );
            }
        }
        for x in MARK_WIDTH..WIDTH - MARK_WIDTH {
            payload.extend_from_slice(&pixel(x, y));
        }
    }

    let len = crate::payload::declared_len(&payload)?;
    if len > payload.len() {
        return fail(
            "strip.length",
            "header declares more bytes than the data band holds",
        );
    }
    if payload[len..].iter().any(|&b| b != 0) {
        return fail("strip.padding", "padding after the payload is not zero");
    }
    if rows_for_payload(len) != Some(rows) {
        return fail(
            "strip.rows",
            "data band is not the smallest that fits the payload",
        );
    }
    payload.truncate(len);
    Ok(payload)
}

/// The 640x640 RGB cover pixels, for checking a cover against its program.
pub fn read_cover(file: &[u8]) -> Result<Vec<u8>> {
    if file.len() > MAX_PNG_FILE {
        return fail(
            "png.size",
            format!("file is larger than {MAX_PNG_FILE} bytes"),
        );
    }
    let max_height = height_for_rows(MAX_ROWS);
    let mut decoder = png::Decoder::new_with_limits(
        Cursor::new(file),
        png::Limits {
            bytes: (WIDTH * max_height * 4) as usize,
        },
    );
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| Error::new("png.decode", e.to_string()))?;
    let (w, h) = (reader.info().width, reader.info().height);
    if w != WIDTH || h < COVER_HEIGHT || h > max_height {
        return fail("png.dimensions", format!("{w}x{h} is not a cartridge size"));
    }
    let mut buf = vec![0u8; reader.output_buffer_size()];
    let frame = reader
        .next_frame(&mut buf)
        .map_err(|e| Error::new("png.decode", e.to_string()))?;
    let channels = match frame.color_type {
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        _ => return fail("png.color", "the cover is not RGB"),
    };
    let mut out = Vec::with_capacity((WIDTH * COVER_HEIGHT * 3) as usize);
    for y in 0..COVER_HEIGHT as usize {
        let line = &buf[y * frame.line_size..];
        for x in 0..WIDTH as usize {
            out.extend_from_slice(&line[x * channels..x * channels + 3]);
        }
    }
    Ok(out)
}
