//! Small optional sections: sprites, bytecode cache and signature.

use crate::error::{fail, Result};
use crate::limits::MAX_SPRITE_SIDE;
use crate::reader::Reader;

/// Longest sprite name, and most sprites in one sheet.
pub const MAX_SPRITE_NAME: usize = 32;
pub const MAX_SPRITES: usize = 256;

/// A named rectangle of the sheet, drawn by `Sprite(name, scale)` marks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteRect {
    pub name: String,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

/// `SPRT`: one indexed-colour sheet with named sprites.
///
/// Layout (little-endian): `u16 width | u16 height | u16 palette size (1-256) |
/// palette size x RGBA | width x height palette indices | u16 sprite count |
/// per sprite: u8 name length, name, u16 x, u16 y, u16 w, u16 h`, names strictly ascending.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteSheet {
    pub width: u16,
    pub height: u16,
    /// Up to 256 RGBA entries; alpha 0 is transparent.
    pub palette: Vec<[u8; 4]>,
    /// width * height palette indices, row-major.
    pub pixels: Vec<u8>,
    pub sprites: Vec<SpriteRect>,
}

impl SpriteSheet {
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut out = Vec::with_capacity(
            8 + self.palette.len() * 4 + self.pixels.len() + self.sprites.len() * 16,
        );
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        out.extend_from_slice(&(self.palette.len() as u16).to_le_bytes());
        for c in &self.palette {
            out.extend_from_slice(c);
        }
        out.extend_from_slice(&self.pixels);
        out.extend_from_slice(&(self.sprites.len() as u16).to_le_bytes());
        for s in &self.sprites {
            out.push(s.name.len() as u8);
            out.extend_from_slice(s.name.as_bytes());
            for v in [s.x, s.y, s.w, s.h] {
                out.extend_from_slice(&v.to_le_bytes());
            }
        }
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<SpriteSheet> {
        let mut r = Reader::new(bytes, "sprites.truncated");
        let width = r.u16()?;
        let height = r.u16()?;
        let colours = r.u16()? as usize;
        if !(1..=256).contains(&colours) {
            return fail("sprites.palette", "the palette holds 1-256 colours");
        }
        let mut palette = Vec::with_capacity(colours);
        for _ in 0..colours {
            palette.push(r.array()?);
        }
        let pixels = r.take(width as usize * height as usize)?.to_vec();
        let count = r.u16()? as usize;
        if count > MAX_SPRITES {
            return fail("sprites.count", format!("at most {MAX_SPRITES} sprites"));
        }
        let mut sprites = Vec::with_capacity(count);
        for _ in 0..count {
            let len = r.take(1)?[0] as usize;
            let name = std::str::from_utf8(r.take(len)?)
                .map_err(|_| crate::Error::new("sprites.name", "sprite names are ASCII"))?
                .to_string();
            let (x, y, w, h) = (r.u16()?, r.u16()?, r.u16()?, r.u16()?);
            sprites.push(SpriteRect { name, x, y, w, h });
        }
        r.finish()?;
        let sheet = SpriteSheet {
            width,
            height,
            palette,
            pixels,
            sprites,
        };
        sheet.check()?;
        Ok(sheet)
    }

    pub fn get(&self, name: &str) -> Option<&SpriteRect> {
        self.sprites
            .binary_search_by(|s| s.name.as_str().cmp(name))
            .ok()
            .map(|i| &self.sprites[i])
    }

    /// RGBA of the pixel at (x, y).
    pub fn rgba(&self, x: u16, y: u16) -> [u8; 4] {
        self.palette[self.pixels[y as usize * self.width as usize + x as usize] as usize]
    }

    fn check(&self) -> Result<()> {
        let side = 1..=MAX_SPRITE_SIDE;
        if !side.contains(&self.width) || !side.contains(&self.height) {
            return fail(
                "sprites.size",
                format!("sheet must be 1-{MAX_SPRITE_SIDE} pixels per side"),
            );
        }
        if self.palette.is_empty() || self.palette.len() > 256 {
            return fail("sprites.palette", "the palette holds 1-256 colours");
        }
        if self.pixels.len() != self.width as usize * self.height as usize {
            return fail("sprites.size", "pixel count does not match width x height");
        }
        if self
            .pixels
            .iter()
            .any(|&p| p as usize >= self.palette.len())
        {
            return fail(
                "sprites.palette",
                "a pixel uses a colour outside the palette",
            );
        }
        if self.sprites.len() > MAX_SPRITES {
            return fail("sprites.count", format!("at most {MAX_SPRITES} sprites"));
        }
        for (i, s) in self.sprites.iter().enumerate() {
            let ok_name = !s.name.is_empty()
                && s.name.len() <= MAX_SPRITE_NAME
                && s.name
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            if !ok_name {
                return fail(
                    "sprites.name",
                    format!(
                        "{:?}: names are 1-{MAX_SPRITE_NAME} of A-Z a-z 0-9 _ -",
                        s.name
                    ),
                );
            }
            if i > 0 && self.sprites[i - 1].name >= s.name {
                return fail(
                    "sprites.name",
                    format!("{} is duplicated or out of order", s.name),
                );
            }
            let fits = s.w > 0
                && s.h > 0
                && s.x as u32 + s.w as u32 <= self.width as u32
                && s.y as u32 + s.h as u32 <= self.height as u32;
            if !fits {
                return fail(
                    "sprites.rect",
                    format!("sprite {} does not fit inside the sheet", s.name),
                );
            }
        }
        Ok(())
    }
}

/// `BYTC`: compiled code, valid only for the compiler whose SHA-256 it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Bytecode {
    pub compiler: [u8; 32],
    pub code: Vec<u8>,
}

impl Bytecode {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.compiler.to_vec();
        out.extend_from_slice(&self.code);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Bytecode> {
        let mut r = Reader::new(bytes, "bytecode.truncated");
        let compiler = r.array()?;
        Ok(Bytecode {
            compiler,
            code: r.rest().to_vec(),
        })
    }
}

/// `SIGN`: Ed25519 public key and signature over [`crate::Cartridge::signing_digest`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub public_key: [u8; 32],
    pub signature: [u8; 64],
}

impl Signature {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = self.public_key.to_vec();
        out.extend_from_slice(&self.signature);
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Signature> {
        let mut r = Reader::new(bytes, "signature.truncated");
        let public_key = r.array()?;
        let signature = r.array()?;
        r.finish()?;
        Ok(Signature {
            public_key,
            signature,
        })
    }
}
