//! The payload: a 64-byte header, a section table and zlib-compressed sections.
//!
//! Header (little-endian):
//! `magic "PXC2" | version u16 | flags u16 | length u32 | sections u16 | 18 zero bytes | sha256 [32]`
//! where `length` counts every byte after the header and `sha256` covers exactly those bytes.
//! Table entries are `type [4] | compressed u32 | raw u32 | crc32(compressed) u32`.
//! Sections appear in the fixed order of [`Kind::ALL`], each at most once.

use std::io::{Read, Write};

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use flate2::{read::ZlibDecoder, write::ZlibEncoder, Compression};
use sha2::{Digest, Sha256};

use crate::archive::Archive;
use crate::error::{fail, Error, Result};
use crate::limits::*;
use crate::manifest::Manifest;
use crate::reader::Reader;
use crate::sections::{Bytecode, Signature, SpriteSheet};

pub const MAGIC: [u8; 4] = *b"PXC2";
pub const VERSION: u16 = 0;
const FLAG_SIGNED: u16 = 1;
const SIGN_CONTEXT: &[u8] = b"PXC2-SIGN\0";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Manifest,
    Sources,
    Inputs,
    Sprites,
    Replay,
    Bytecode,
    Signature,
}

impl Kind {
    pub const ALL: [Kind; 7] = [
        Kind::Manifest,
        Kind::Sources,
        Kind::Inputs,
        Kind::Sprites,
        Kind::Replay,
        Kind::Bytecode,
        Kind::Signature,
    ];

    pub fn tag(self) -> [u8; 4] {
        *match self {
            Kind::Manifest => b"MANI",
            Kind::Sources => b"SRC_",
            Kind::Inputs => b"INPT",
            Kind::Sprites => b"SPRT",
            Kind::Replay => b"RPLY",
            Kind::Bytecode => b"BYTC",
            Kind::Signature => b"SIGN",
        }
    }

    pub fn from_tag(tag: [u8; 4]) -> Option<Kind> {
        Kind::ALL.into_iter().find(|k| k.tag() == tag)
    }
}

/// Everything a cartridge carries. The cover lives in the image, not here.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cartridge {
    pub manifest: Manifest,
    /// Full project sources, comments and formatting included. Only `.pxl` files.
    pub sources: Archive,
    /// Read-only data files available while the world initializes.
    pub inputs: Archive,
    pub sprites: Option<SpriteSheet>,
    pub replay: Option<Vec<u8>>,
    pub bytecode: Option<Bytecode>,
    pub signature: Option<Signature>,
}

/// Size information about one section, for inspection tools.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SectionInfo {
    pub kind: Kind,
    pub compressed: usize,
    pub raw: usize,
}

impl Cartridge {
    pub fn new(manifest: Manifest, sources: Archive) -> Cartridge {
        Cartridge {
            manifest,
            sources,
            inputs: Archive::new(),
            sprites: None,
            replay: None,
            bytecode: None,
            signature: None,
        }
    }

    /// Checks everything that does not depend on byte encoding.
    pub fn validate(&self) -> Result<()> {
        self.manifest.validate()?;
        if self.sources.is_empty() {
            return fail(
                "sources.empty",
                "a cartridge needs at least one source file",
            );
        }
        for (path, data) in self.sources.files() {
            if !path.ends_with(".pxl") {
                return fail("sources.kind", format!("{path} is not a .pxl file"));
            }
            if std::str::from_utf8(data).is_err() {
                return fail("sources.utf8", format!("{path} is not UTF-8"));
            }
        }
        if self.sources.get(&self.manifest.entry).is_none() {
            return fail(
                "manifest.entry",
                format!("entry {} is not among the sources", self.manifest.entry),
            );
        }
        if let Some(replay) = &self.replay {
            if replay.is_empty() {
                return fail("replay.empty", "replay section is empty");
            }
        }
        Ok(())
    }

    /// Raw (uncompressed) bytes of every present section except `SIGN`, in table order.
    fn raw_sections(&self) -> Result<Vec<(Kind, Vec<u8>)>> {
        self.validate()?;
        let mut out = vec![
            (Kind::Manifest, self.manifest.encode()?),
            (Kind::Sources, self.sources.encode()),
        ];
        if !self.inputs.is_empty() {
            out.push((Kind::Inputs, self.inputs.encode()));
        }
        if let Some(s) = &self.sprites {
            out.push((Kind::Sprites, s.encode()?));
        }
        if let Some(r) = &self.replay {
            out.push((Kind::Replay, r.clone()));
        }
        if let Some(b) = &self.bytecode {
            out.push((Kind::Bytecode, b.encode()));
        }
        Ok(out)
    }

    /// What a signature signs: every non-`SIGN` section's tag, raw length and SHA-256.
    /// Independent of compression, so recompressing never invalidates a signature.
    pub fn signing_digest(&self) -> Result<[u8; 32]> {
        Ok(digest_of(&self.raw_sections()?))
    }

    /// Signs with an Ed25519 secret seed, replacing any existing signature.
    pub fn sign(&mut self, secret_seed: &[u8; 32]) -> Result<()> {
        let key = SigningKey::from_bytes(secret_seed);
        let digest = self.signing_digest()?;
        self.signature = Some(Signature {
            public_key: key.verifying_key().to_bytes(),
            signature: key.sign(&digest).to_bytes(),
        });
        Ok(())
    }

    pub fn encode(&self) -> Result<Vec<u8>> {
        let mut raws = self.raw_sections()?;
        if let Some(sig) = &self.signature {
            verify_signature(sig, &digest_of(&raws))?;
            raws.push((Kind::Signature, sig.encode()));
        }
        let mut total_raw = 0usize;
        let mut table = Vec::with_capacity(raws.len() * TABLE_ENTRY_LEN);
        let mut body = Vec::new();
        for (kind, raw) in &raws {
            total_raw += raw.len();
            let packed = compress(raw)?;
            check_sizes(*kind, packed.len(), raw.len(), total_raw)?;
            table.extend_from_slice(&kind.tag());
            table.extend_from_slice(&(packed.len() as u32).to_le_bytes());
            table.extend_from_slice(&(raw.len() as u32).to_le_bytes());
            table.extend_from_slice(&crc32fast::hash(&packed).to_le_bytes());
            body.extend_from_slice(&packed);
        }
        let mut after_header = table;
        after_header.extend_from_slice(&body);

        let mut out = Vec::with_capacity(HEADER_LEN + after_header.len());
        out.extend_from_slice(&MAGIC);
        out.extend_from_slice(&VERSION.to_le_bytes());
        let flags = if self.signature.is_some() {
            FLAG_SIGNED
        } else {
            0
        };
        out.extend_from_slice(&flags.to_le_bytes());
        out.extend_from_slice(&(after_header.len() as u32).to_le_bytes());
        out.extend_from_slice(&(raws.len() as u16).to_le_bytes());
        out.extend_from_slice(&[0u8; 18]);
        out.extend_from_slice(&Sha256::digest(&after_header));
        out.extend_from_slice(&after_header);
        if out.len() > MAX_PAYLOAD {
            return fail(
                "payload.size",
                format!("payload is {} bytes, at most {MAX_PAYLOAD}", out.len()),
            );
        }
        Ok(out)
    }

    /// Decodes exactly one payload; `bytes` must not carry trailing data.
    pub fn decode(bytes: &[u8]) -> Result<Cartridge> {
        Ok(decode_detailed(bytes)?.0)
    }
}

/// Reads the payload length declared in a header, so callers can cut padding off.
pub fn declared_len(bytes: &[u8]) -> Result<usize> {
    if bytes.len() < HEADER_LEN || bytes[0..4] != MAGIC {
        return fail("payload.magic", "not a PXC2 payload");
    }
    let length = u32::from_le_bytes([bytes[8], bytes[9], bytes[10], bytes[11]]) as usize;
    Ok(HEADER_LEN + length)
}

/// Decodes a payload and also reports section sizes.
pub fn decode_detailed(bytes: &[u8]) -> Result<(Cartridge, Vec<SectionInfo>)> {
    if bytes.len() > MAX_PAYLOAD {
        return fail(
            "payload.size",
            format!("payload is {} bytes, at most {MAX_PAYLOAD}", bytes.len()),
        );
    }
    let mut r = Reader::new(bytes, "payload.truncated");
    if r.array::<4>()? != MAGIC {
        return fail("payload.magic", "not a PXC2 payload");
    }
    let version = r.u16()?;
    if version != VERSION {
        return fail(
            "payload.version",
            format!("unsupported format version {version}"),
        );
    }
    let flags = r.u16()?;
    if flags & !FLAG_SIGNED != 0 {
        return fail("payload.flags", format!("unknown flags {flags:#06x}"));
    }
    let length = r.u32()? as usize;
    let count = r.u16()? as usize;
    if r.take(18)?.iter().any(|&b| b != 0) {
        return fail("payload.reserved", "reserved header bytes are not zero");
    }
    let digest: [u8; 32] = r.array()?;
    let after_header = r.rest();
    if after_header.len() != length {
        return fail(
            "payload.length",
            format!("header says {length} bytes, found {}", after_header.len()),
        );
    }
    if Sha256::digest(after_header).as_slice() != digest {
        return fail(
            "payload.digest",
            "SHA-256 does not match; the payload is damaged",
        );
    }
    if count == 0 || count > MAX_SECTIONS {
        return fail(
            "payload.sections",
            format!("{count} sections, expected 1-{MAX_SECTIONS}"),
        );
    }

    let mut r = Reader::new(after_header, "payload.table");
    let mut entries: Vec<(Kind, usize, usize, u32)> = Vec::with_capacity(count);
    for _ in 0..count {
        let tag: [u8; 4] = r.array()?;
        let kind = Kind::from_tag(tag).ok_or_else(|| {
            Error::new(
                "section.unknown",
                format!("unknown section {:?}", String::from_utf8_lossy(&tag)),
            )
        })?;
        let compressed = r.u32()? as usize;
        let raw = r.u32()? as usize;
        let crc = r.u32()?;
        if let Some(&(prev, ..)) = entries.last() {
            if prev >= kind {
                return fail(
                    "section.order",
                    format!("{kind:?} is duplicated or out of order"),
                );
            }
        }
        entries.push((kind, compressed, raw, crc));
    }

    let mut infos = Vec::with_capacity(count);
    let mut total_raw = 0usize;
    let mut raws: Vec<(Kind, Vec<u8>)> = Vec::with_capacity(count);
    for &(kind, compressed, raw_len, crc) in &entries {
        total_raw = total_raw.saturating_add(raw_len);
        check_sizes(kind, compressed, raw_len, total_raw)?;
        let packed = r.take(compressed)?;
        if crc32fast::hash(packed) != crc {
            return fail(
                "section.crc",
                format!("{kind:?} section CRC does not match"),
            );
        }
        raws.push((kind, decompress(kind, packed, raw_len)?));
        infos.push(SectionInfo {
            kind,
            compressed,
            raw: raw_len,
        });
    }
    r.finish()?;

    let find = |k: Kind| {
        raws.iter()
            .find(|(kind, _)| *kind == k)
            .map(|(_, d)| d.as_slice())
    };
    let manifest = Manifest::decode(
        find(Kind::Manifest).ok_or_else(|| Error::new("section.missing", "no MANI section"))?,
    )?;
    let sources = Archive::decode(
        find(Kind::Sources).ok_or_else(|| Error::new("section.missing", "no SRC_ section"))?,
    )?;
    let inputs = match find(Kind::Inputs) {
        Some(bytes) => {
            let a = Archive::decode(bytes)?;
            if a.is_empty() {
                return fail("inputs.empty", "INPT is present but empty");
            }
            a
        }
        None => Archive::new(),
    };
    let signature = find(Kind::Signature).map(Signature::decode).transpose()?;
    if signature.is_some() != (flags & FLAG_SIGNED != 0) {
        return fail(
            "payload.flags",
            "signed flag does not match the SIGN section",
        );
    }
    let cart = Cartridge {
        manifest,
        sources,
        inputs,
        sprites: find(Kind::Sprites).map(SpriteSheet::decode).transpose()?,
        replay: find(Kind::Replay).map(<[u8]>::to_vec),
        bytecode: find(Kind::Bytecode).map(Bytecode::decode).transpose()?,
        signature,
    };
    cart.validate()?;
    if let Some(sig) = &cart.signature {
        let unsigned: Vec<(Kind, Vec<u8>)> = raws
            .into_iter()
            .filter(|(k, _)| *k != Kind::Signature)
            .collect();
        verify_signature(sig, &digest_of(&unsigned))?;
    }
    Ok((cart, infos))
}

fn digest_of(raws: &[(Kind, Vec<u8>)]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(SIGN_CONTEXT);
    for (kind, raw) in raws {
        h.update(kind.tag());
        h.update((raw.len() as u32).to_le_bytes());
        h.update(Sha256::digest(raw));
    }
    h.finalize().into()
}

fn verify_signature(sig: &Signature, digest: &[u8; 32]) -> Result<()> {
    let key = VerifyingKey::from_bytes(&sig.public_key)
        .map_err(|_| Error::new("signature.key", "public key is not a valid Ed25519 point"))?;
    let signature = ed25519_dalek::Signature::from_bytes(&sig.signature);
    key.verify_strict(digest, &signature)
        .map_err(|_| Error::new("signature.invalid", "signature does not match the contents"))
}

fn check_sizes(kind: Kind, compressed: usize, raw: usize, total_raw: usize) -> Result<()> {
    if raw > MAX_SECTION_RAW {
        return fail(
            "section.size",
            format!("{kind:?} is {raw} bytes uncompressed, at most {MAX_SECTION_RAW}"),
        );
    }
    if total_raw > MAX_TOTAL_RAW {
        return fail(
            "section.size",
            format!("sections total more than {MAX_TOTAL_RAW} bytes uncompressed"),
        );
    }
    if compressed == 0 || raw > compressed.saturating_mul(MAX_RATIO) {
        return fail(
            "section.ratio",
            format!("{kind:?} compresses more than {MAX_RATIO}:1"),
        );
    }
    Ok(())
}

fn compress(raw: &[u8]) -> Result<Vec<u8>> {
    let mut enc = ZlibEncoder::new(Vec::new(), Compression::best());
    enc.write_all(raw)
        .and_then(|_| enc.finish())
        .map_err(|e| Error::new("section.compress", e.to_string()))
}

fn decompress(kind: Kind, packed: &[u8], raw_len: usize) -> Result<Vec<u8>> {
    let mut out = Vec::with_capacity(raw_len);
    let mut decoder = ZlibDecoder::new(packed);
    let read = (&mut decoder)
        .take(raw_len as u64 + 1)
        .read_to_end(&mut out)
        .map_err(|e| Error::new("section.inflate", format!("{kind:?}: {e}")))?;
    if read != raw_len {
        return fail(
            "section.inflate",
            format!("{kind:?} inflated to {read} bytes, table says {raw_len}"),
        );
    }
    // Probe for the end of the stream so trailing bytes after it are rejected too.
    let mut probe = [0u8; 1];
    let extra = decoder
        .read(&mut probe)
        .map_err(|e| Error::new("section.inflate", format!("{kind:?}: {e}")))?;
    if extra != 0 || decoder.total_in() != packed.len() as u64 {
        return fail(
            "section.inflate",
            format!("{kind:?} has bytes after its zlib stream"),
        );
    }
    Ok(out)
}
