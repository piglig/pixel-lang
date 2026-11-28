//! Small optional sections: sprites, bytecode cache and signature.

use crate::error::{fail, Result};
use crate::limits::MAX_SPRITE_SIDE;
use crate::reader::Reader;

/// `SPRT`: one indexed-colour sheet the view refers to by sprite name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpriteSheet {
    pub width: u16,
    pub height: u16,
    /// 256 RGB entries.
    pub palette: Box<[[u8; 3]; 256]>,
    /// width * height palette indices, row-major.
    pub pixels: Vec<u8>,
}

impl SpriteSheet {
    pub fn encode(&self) -> Result<Vec<u8>> {
        self.check()?;
        let mut out = Vec::with_capacity(4 + 768 + self.pixels.len());
        out.extend_from_slice(&self.width.to_le_bytes());
        out.extend_from_slice(&self.height.to_le_bytes());
        for rgb in self.palette.iter() {
            out.extend_from_slice(rgb);
        }
        out.extend_from_slice(&self.pixels);
        Ok(out)
    }

    pub fn decode(bytes: &[u8]) -> Result<SpriteSheet> {
        let mut r = Reader::new(bytes, "sprites.truncated");
        let width = r.u16()?;
        let height = r.u16()?;
        let mut palette = Box::new([[0u8; 3]; 256]);
        for slot in palette.iter_mut() {
            *slot = r.array()?;
        }
        let pixels = r.rest().to_vec();
        let sheet = SpriteSheet {
            width,
            height,
            palette,
            pixels,
        };
        sheet.check()?;
        Ok(sheet)
    }

    fn check(&self) -> Result<()> {
        let side = 1..=MAX_SPRITE_SIDE;
        if !side.contains(&self.width) || !side.contains(&self.height) {
            return fail(
                "sprites.size",
                format!("sheet must be 1-{MAX_SPRITE_SIDE} pixels per side"),
            );
        }
        if self.pixels.len() != self.width as usize * self.height as usize {
            return fail("sprites.size", "pixel count does not match width x height");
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
