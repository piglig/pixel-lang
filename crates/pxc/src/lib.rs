//! PixelLang cartridge v2.
//!
//! A cartridge is a 640-pixel-wide PNG: a 640x640 cover on top, a title row, and a label
//! strip whose pixels hold the payload. The same payload is also stored in a private
//! `pxCa` chunk. See `docs/cartridge.md` for the format.

pub mod archive;
pub mod error;
pub mod image;
pub mod limits;
pub mod manifest;
pub mod payload;
mod reader;
pub mod sections;

pub use archive::Archive;
pub use error::{Error, Result};
pub use image::Cover;
pub use manifest::{CoverSpec, Manifest};
pub use payload::{Cartridge, Kind, SectionInfo};
pub use sections::{Bytecode, Signature, SpriteRect, SpriteSheet};

/// Which stored copy a cartridge was loaded from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Copy {
    Chunk,
    Pixels,
}

#[derive(Debug, Clone)]
pub struct Loaded {
    pub cartridge: Cartridge,
    pub sections: Vec<SectionInfo>,
    pub source: Copy,
}

/// The state of both copies, for `pixel verify`.
#[derive(Debug, Clone)]
pub struct Report {
    pub chunk: Result<Vec<SectionInfo>>,
    pub pixels: Result<Vec<SectionInfo>>,
    /// Both copies decoded and hold identical payload bytes.
    pub copies_match: bool,
}

impl Report {
    pub fn ok(&self) -> bool {
        self.chunk.is_ok() && self.pixels.is_ok() && self.copies_match
    }
}

/// Encodes a cartridge into PNG bytes and proves both copies read back.
pub fn pack(cartridge: &Cartridge, cover: &Cover) -> Result<Vec<u8>> {
    pack_with_title(cartridge, cover, None)
}

/// Like [`pack`], with a rendered 640x32 RGB title row.
pub fn pack_with_title(
    cartridge: &Cartridge,
    cover: &Cover,
    title: Option<&[u8]>,
) -> Result<Vec<u8>> {
    let payload = cartridge.encode()?;
    let file = image::write_png(&payload, cover, title)?;
    let report = verify(&file);
    if !report.ok() {
        return Err(Error::new(
            "pack.selfcheck",
            format!("written cartridge does not read back: {report:?}"),
        ));
    }
    Ok(file)
}

/// Loads from the chunk when it is intact, otherwise from the pixels.
pub fn load(file: &[u8]) -> Result<Loaded> {
    let chunk_err = match image::read_chunk(file).and_then(|p| payload::decode_detailed(&p)) {
        Ok((cartridge, sections)) => {
            return Ok(Loaded {
                cartridge,
                sections,
                source: Copy::Chunk,
            })
        }
        Err(e) => e,
    };
    match image::read_pixels(file).and_then(|p| payload::decode_detailed(&p)) {
        Ok((cartridge, sections)) => Ok(Loaded {
            cartridge,
            sections,
            source: Copy::Pixels,
        }),
        Err(pixel_err) => Err(Error::new(
            "cartridge.unreadable",
            format!("chunk copy: {chunk_err}; pixel copy: {pixel_err}"),
        )),
    }
}

/// Checks both copies independently.
pub fn verify(file: &[u8]) -> Report {
    let chunk_bytes = image::read_chunk(file);
    let pixel_bytes = image::read_pixels(file);
    let decode = |b: &Result<Vec<u8>>| -> Result<Vec<SectionInfo>> {
        b.clone()
            .and_then(|p| payload::decode_detailed(&p).map(|(_, s)| s))
    };
    let chunk = decode(&chunk_bytes);
    let pixels = decode(&pixel_bytes);
    let copies_match = matches!((&chunk_bytes, &pixel_bytes), (Ok(a), Ok(b)) if a == b);
    Report {
        chunk,
        pixels,
        copies_match,
    }
}
