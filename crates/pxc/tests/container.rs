use std::io::Cursor;
use std::panic::{catch_unwind, AssertUnwindSafe};

use pxc::limits::*;
use pxc::{
    image, load, pack, verify, Archive, Cartridge, Copy, Cover, CoverSpec, Kind, Manifest,
    SpriteSheet,
};
use sha2::{Digest, Sha256};

fn manifest() -> Manifest {
    Manifest {
        title: "潮池 Tide pool".into(),
        author: "piglig".into(),
        entry: "main.pxl".into(),
        language: "0.2".into(),
        seed: 42,
        tick_rate: 20,
        flow: "Pond".into(),
        view: Some("PondView".into()),
        cover: CoverSpec {
            tick: 600,
            color: "#04141a".into(),
        },
    }
}

fn cartridge() -> Cartridge {
    let mut sources = Archive::new();
    sources
        .insert("main.pxl", b"// entry\nflow Pond() {}\n".to_vec())
        .unwrap();
    sources
        .insert(
            "model/fish.pxl",
            "record Fish { speed: float } // 小鱼\n".as_bytes().to_vec(),
        )
        .unwrap();
    let mut c = Cartridge::new(manifest(), sources);
    c.inputs
        .insert("data/seed.csv", b"x,y\n1,2\n".to_vec())
        .unwrap();
    c
}

fn solid() -> Cover {
    Cover::Solid([4, 20, 26])
}

/// Deterministic xorshift so failures reproduce.
struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n.max(1) as u64) as usize
    }
}

/// Re-encodes the PNG's pixels without any ancillary chunk, the way many tools save images.
fn strip_chunks(file: &[u8], rgba: bool) -> Vec<u8> {
    let mut dec = png::Decoder::new(Cursor::new(file));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut reader = dec.read_info().unwrap();
    let mut buf = vec![0; reader.output_buffer_size()];
    let info = reader.next_frame(&mut buf).unwrap();
    let (w, h) = (info.width, info.height);
    let mut pixels = buf[..info.buffer_size()].to_vec();
    if rgba {
        pixels = pixels
            .as_chunks::<3>()
            .0
            .iter()
            .flat_map(|p| [p[0], p[1], p[2], 255])
            .collect();
    }
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(if rgba {
        png::ColorType::Rgba
    } else {
        png::ColorType::Rgb
    });
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().unwrap();
    wr.write_image_data(&pixels).unwrap();
    wr.finish().unwrap();
    out
}

/// Recomputes the header digest so mutations reach the deeper parsing stages.
fn fix_digest(payload: &mut [u8]) {
    if payload.len() >= HEADER_LEN {
        let d = Sha256::digest(&payload[HEADER_LEN..]);
        payload[32..64].copy_from_slice(&d);
    }
}

#[test]
fn round_trip_is_exact_and_deterministic() {
    let c = cartridge();
    let a = pack(&c, &solid()).unwrap();
    let b = pack(&c, &solid()).unwrap();
    assert_eq!(a, b, "same cartridge must give the same bytes");
    let loaded = load(&a).unwrap();
    assert_eq!(loaded.cartridge, c);
    assert_eq!(loaded.source, Copy::Chunk);
    assert!(verify(&a).ok());
    let kinds: Vec<Kind> = loaded.sections.iter().map(|s| s.kind).collect();
    assert_eq!(kinds, [Kind::Manifest, Kind::Sources, Kind::Inputs]);
}

#[test]
fn image_has_the_documented_geometry() {
    let file = pack(&cartridge(), &solid()).unwrap();
    let dec = png::Decoder::new(Cursor::new(&file));
    let reader = dec.read_info().unwrap();
    assert_eq!(reader.info().width, 640);
    assert_eq!(reader.info().height, 640 + 32 + 2 + 16 + 2);
}

#[test]
fn every_optional_section_round_trips() {
    let mut c = cartridge();
    let palette = vec![[0, 0, 0, 0], [255, 196, 120, 255]];
    c.sprites = Some(SpriteSheet {
        width: 4,
        height: 2,
        palette,
        pixels: vec![0, 1, 1, 0, 1, 0, 0, 1],
        sprites: vec![pxc::SpriteRect {
            name: "fish".into(),
            x: 0,
            y: 0,
            w: 2,
            h: 2,
        }],
    });
    c.replay = Some(vec![1, 2, 3, 4]);
    c.bytecode = Some(pxc::Bytecode {
        compiler: [7; 32],
        code: vec![9; 100],
    });
    c.sign(&[3u8; 32]).unwrap();
    let file = pack(&c, &solid()).unwrap();
    let loaded = load(&file).unwrap();
    assert_eq!(loaded.cartridge, c);
    assert_eq!(loaded.sections.len(), 7);
}

#[test]
fn pixels_carry_the_cartridge_when_the_chunk_is_stripped() {
    let file = pack(&cartridge(), &solid()).unwrap();
    for rgba in [false, true] {
        let stripped = strip_chunks(&file, rgba);
        let loaded = load(&stripped).unwrap();
        assert_eq!(loaded.source, Copy::Pixels);
        assert_eq!(loaded.cartridge, cartridge());
        let report = verify(&stripped);
        assert_eq!(report.chunk.unwrap_err().code, "chunk.missing");
        assert!(report.pixels.is_ok());
    }
}

#[test]
fn chunk_carries_the_cartridge_when_pixels_are_damaged() {
    let c = cartridge();
    let payload = c.encode().unwrap();
    let mut damaged = payload.clone();
    damaged[100] ^= 0xff;
    // Build an image whose pixels hold a damaged payload but whose chunk is intact.
    let pixel_file = image::write_png(&damaged, &solid(), None).unwrap();
    let good_chunk =
        image::read_chunk(&image::write_png(&payload, &solid(), None).unwrap()).unwrap();
    let file = replace_chunk(&pixel_file, &good_chunk);
    let loaded = load(&file).unwrap();
    assert_eq!(loaded.source, Copy::Chunk);
    let report = verify(&file);
    assert_eq!(report.pixels.unwrap_err().code, "payload.digest");
    assert!(!report.copies_match);
}

#[test]
fn both_copies_damaged_is_one_clear_error() {
    let mut payload = cartridge().encode().unwrap();
    payload[200] ^= 1;
    let file = image::write_png(&payload, &solid(), None).unwrap();
    let err = load(&file).unwrap_err();
    assert_eq!(err.code, "cartridge.unreadable");
    assert!(err.message.contains("payload.digest"));
}

#[test]
fn cover_pixels_do_not_matter() {
    let c = cartridge();
    let mut cover = vec![0u8; 640 * 640 * 3];
    let mut rng = Rng(9);
    cover.iter_mut().for_each(|b| *b = rng.next() as u8);
    let file = pack(&c, &Cover::Pixels(cover)).unwrap();
    assert_eq!(load(&strip_chunks(&file, false)).unwrap().cartridge, c);
}

#[test]
fn payload_layout_matches_the_spec() {
    let p = cartridge().encode().unwrap();
    assert_eq!(&p[0..4], b"PXC2");
    assert_eq!(u16::from_le_bytes([p[4], p[5]]), 0, "version");
    assert_eq!(u16::from_le_bytes([p[6], p[7]]), 0, "flags");
    assert_eq!(
        u32::from_le_bytes([p[8], p[9], p[10], p[11]]) as usize,
        p.len() - 64
    );
    assert_eq!(u16::from_le_bytes([p[12], p[13]]), 3, "sections");
    assert!(p[14..32].iter().all(|&b| b == 0));
    assert_eq!(&p[32..64], Sha256::digest(&p[64..]).as_slice());
    assert_eq!(&p[64..68], b"MANI");
    assert_eq!(&p[80..84], b"SRC_");
    assert_eq!(&p[96..100], b"INPT");
}

#[test]
fn manifest_must_be_canonical() {
    let m = manifest();
    let bytes = m.encode().unwrap();
    assert_eq!(Manifest::decode(&bytes).unwrap(), m);
    assert!(std::str::from_utf8(&bytes)
        .unwrap()
        .starts_with("{\"author\":"));
    let spaced = String::from_utf8(bytes).unwrap().replacen(':', ": ", 1);
    assert_eq!(
        Manifest::decode(spaced.as_bytes()).unwrap_err().code,
        "manifest.noncanonical"
    );
    assert!(
        Manifest::parse(spaced.as_bytes()).is_ok(),
        "project files may be pretty-printed"
    );
}

#[test]
fn manifest_rules() {
    let bad = |f: &dyn Fn(&mut Manifest)| {
        let mut m = manifest();
        f(&mut m);
        m.validate().unwrap_err().code
    };
    assert_eq!(bad(&|m| m.title.clear()), "manifest.title");
    assert_eq!(bad(&|m| m.title = "a\u{7}".into()), "manifest.title");
    assert_eq!(bad(&|m| m.entry = "main.txt".into()), "manifest.entry");
    assert_eq!(bad(&|m| m.entry = "../main.pxl".into()), "manifest.entry");
    assert_eq!(bad(&|m| m.seed = 1 << 53), "manifest.seed");
    assert_eq!(bad(&|m| m.tick_rate = 0), "manifest.tickRate");
    assert_eq!(bad(&|m| m.flow = "1x".into()), "manifest.flow");
    assert_eq!(bad(&|m| m.cover.color = "#FFFFFF".into()), "manifest.cover");
    assert_eq!(
        bad(&|m| m.cover.tick = MAX_COVER_TICK + 1),
        "manifest.cover"
    );
    let unknown = br##"{"title":"t","entry":"a.pxl","language":"0.2","seed":1,"tickRate":1,"flow":"F","cover":{"tick":0,"color":"#000000"},"extra":1}"##;
    assert_eq!(
        Manifest::parse(unknown).unwrap_err().code,
        "manifest.syntax"
    );
    let deep = "[".repeat(100) + &"]".repeat(100);
    assert_eq!(
        Manifest::parse(deep.as_bytes()).unwrap_err().code,
        "manifest.depth"
    );
    // A project file may name only the title and the flow; the rest has defaults, and the
    // packed bytes still spell out every field.
    let short = Manifest::parse(br#"{"title":"t","flow":"F"}"#).unwrap();
    assert_eq!(
        (short.entry.as_str(), short.seed, short.tick_rate),
        ("main.pxl", 0, 20)
    );
    assert_eq!(short.language, pxc::manifest::LANGUAGE);
    let packed = short.encode().unwrap();
    assert_eq!(Manifest::decode(&packed).unwrap(), short);
    assert!(String::from_utf8(packed)
        .unwrap()
        .contains(r##""cover":{"color":"#000000","tick":60}"##));
}

#[test]
fn archive_paths_are_safe_everywhere() {
    for bad in [
        "",
        "/a.pxl",
        "a//b.pxl",
        "../a.pxl",
        "a/../b.pxl",
        ".hidden",
        "a.",
        "a\\b",
        "CON.pxl",
        "dir/nul",
        "lpt1.txt",
        "a b.pxl",
        "é.pxl",
        "a/b/c/d/e/f/g/h/i.pxl",
    ] {
        assert!(
            pxc::archive::check_path(bad).is_err(),
            "{bad:?} should be rejected"
        );
    }
    for good in ["main.pxl", "model/fish.pxl", "a-b_c.1.pxl", "console.pxl"] {
        pxc::archive::check_path(good).unwrap();
    }
    let mut a = Archive::new();
    a.insert("Main.pxl", vec![]).unwrap();
    assert_eq!(
        a.insert("main.pxl", vec![]).unwrap_err().code,
        "archive.duplicate"
    );
    for i in 0..MAX_FILES - 1 {
        a.insert(&format!("f{i}.pxl"), vec![]).unwrap();
    }
    assert_eq!(
        a.insert("last.pxl", vec![]).unwrap_err().code,
        "archive.files"
    );
}

#[test]
fn archive_decode_rejects_noncanonical_order() {
    let mut a = Archive::new();
    a.insert("a.pxl", b"1".to_vec()).unwrap();
    a.insert("b.pxl", b"2".to_vec()).unwrap();
    let bytes = a.encode();
    // Swap the two entries: each is 2 + 5 + 4 + 1 = 12 bytes after the 4-byte count.
    let mut swapped = bytes[..4].to_vec();
    swapped.extend_from_slice(&bytes[16..28]);
    swapped.extend_from_slice(&bytes[4..16]);
    assert_eq!(Archive::decode(&swapped).unwrap_err().code, "archive.order");
    let mut trailing = bytes.clone();
    trailing.push(0);
    assert_eq!(
        Archive::decode(&trailing).unwrap_err().code,
        "archive.truncated"
    );
}

#[test]
fn cartridge_rules() {
    let mut c = cartridge();
    c.manifest.entry = "missing.pxl".into();
    assert_eq!(c.encode().unwrap_err().code, "manifest.entry");

    let mut c = cartridge();
    c.sources.insert("notes.txt", b"hi".to_vec()).unwrap();
    assert_eq!(c.encode().unwrap_err().code, "sources.kind");

    let mut c = cartridge();
    c.sources.insert("bad.pxl", vec![0xff, 0xfe]).unwrap();
    assert_eq!(c.encode().unwrap_err().code, "sources.utf8");

    let mut c = cartridge();
    c.sign(&[1; 32]).unwrap();
    c.manifest.seed = 7;
    assert_eq!(
        c.encode().unwrap_err().code,
        "signature.invalid",
        "stale signatures must be refused"
    );
}

#[test]
fn compression_bombs_are_refused() {
    let mut c = cartridge();
    c.inputs
        .insert("zeros.bin", vec![0; 4 * 1024 * 1024])
        .unwrap();
    assert_eq!(c.encode().unwrap_err().code, "section.ratio");
}

#[test]
fn oversized_payloads_are_refused() {
    let mut c = cartridge();
    let mut rng = Rng(5);
    let noise: Vec<u8> = (0..MAX_PAYLOAD).map(|_| rng.next() as u8).collect();
    c.inputs.insert("noise.bin", noise).unwrap();
    assert_eq!(c.encode().unwrap_err().code, "payload.size");
}

#[test]
fn largest_band_round_trips() {
    let mut c = cartridge();
    let mut rng = Rng(77);
    let noise: Vec<u8> = (0..MAX_PAYLOAD - 4096).map(|_| rng.next() as u8).collect();
    c.inputs.insert("noise.bin", noise).unwrap();
    let file = pack(&c, &solid()).unwrap();
    let stripped = strip_chunks(&file, false);
    let loaded = load(&stripped).unwrap();
    assert_eq!(loaded.cartridge, c);
}

#[test]
fn structural_payload_errors() {
    let good = cartridge().encode().unwrap();
    let check = |mutate: &dyn Fn(&mut Vec<u8>), code: &str| {
        let mut p = good.clone();
        mutate(&mut p);
        fix_digest(&mut p);
        assert_eq!(Cartridge::decode(&p).unwrap_err().code, code);
    };
    check(&|p| p[0] = b'X', "payload.magic");
    check(&|p| p[4] = 1, "payload.version");
    check(&|p| p[6] = 2, "payload.flags");
    check(&|p| p[6] = 1, "payload.flags");
    check(&|p| p[20] = 1, "payload.reserved");
    check(&|p| p.push(0), "payload.length");
    check(&|p| p[12] = 0, "payload.sections");
    check(&|p| p[64..68].copy_from_slice(b"ZZZZ"), "section.unknown");
    check(&|p| p[80..84].copy_from_slice(b"MANI"), "section.order");
    check(
        &|p| {
            let n = p.len();
            p[n - 1] ^= 1;
        },
        "section.crc",
    );
    // Table says MANI is one byte longer than it inflates to.
    check(
        &|p| {
            let raw = u32::from_le_bytes([p[72], p[73], p[74], p[75]]) + 1;
            p[72..76].copy_from_slice(&raw.to_le_bytes());
        },
        "section.inflate",
    );
}

fn replace_chunk(file: &[u8], data: &[u8]) -> Vec<u8> {
    // Walk chunks and swap the pxCa body, fixing its length and CRC.
    let mut out = file[..8].to_vec();
    let mut at = 8;
    while at < file.len() {
        let len = u32::from_be_bytes(file[at..at + 4].try_into().unwrap()) as usize;
        let kind = &file[at + 4..at + 8];
        if kind == b"pxCa" {
            out.extend_from_slice(&(data.len() as u32).to_be_bytes());
            out.extend_from_slice(kind);
            out.extend_from_slice(data);
            let mut h = crc32fast::Hasher::new();
            h.update(kind);
            h.update(data);
            out.extend_from_slice(&h.finalize().to_be_bytes());
        } else {
            out.extend_from_slice(&file[at..at + 12 + len]);
        }
        at += 12 + len;
    }
    out
}

/// Random damage must produce an error or a valid cartridge, never a panic.
#[test]
fn mutated_payloads_never_panic() {
    let mut c = cartridge();
    c.sprites = Some(SpriteSheet {
        width: 2,
        height: 1,
        palette: vec![[1; 4]; 2],
        pixels: vec![0, 1],
        sprites: vec![pxc::SpriteRect {
            name: "a".into(),
            x: 0,
            y: 0,
            w: 2,
            h: 1,
        }],
    });
    c.replay = Some(vec![5; 64]);
    c.sign(&[8; 32]).unwrap();
    let good = c.encode().unwrap();
    let mut rng = Rng(0x5eed);
    for i in 0..20_000 {
        let mut p = good.clone();
        let edits = 1 + rng.below(4);
        for _ in 0..edits {
            match rng.below(4) {
                0 => {
                    let at = rng.below(p.len());
                    p[at] ^= 1 << rng.below(8);
                }
                1 => {
                    let at = rng.below(p.len());
                    p[at] = rng.next() as u8;
                }
                2 => {
                    let at = rng.below(p.len());
                    p.truncate(at.max(1));
                }
                _ => {
                    let at = rng.below(p.len());
                    p.insert(at, rng.next() as u8);
                }
            }
        }
        // Half the time, repair the digest so damage reaches the table and sections.
        if i % 2 == 0 {
            fix_digest(&mut p);
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| Cartridge::decode(&p)));
        assert!(outcome.is_ok(), "panic on mutation {i}");
    }
}

#[test]
fn mutated_images_never_panic() {
    let file = pack(&cartridge(), &solid()).unwrap();
    let mut rng = Rng(0xfeed);
    for i in 0..400 {
        let mut f = file.clone();
        for _ in 0..1 + rng.below(8) {
            let at = rng.below(f.len());
            f[at] = rng.next() as u8;
        }
        if i % 10 == 0 {
            f.truncate(rng.below(f.len()));
        }
        let outcome = catch_unwind(AssertUnwindSafe(|| (load(&f).is_ok(), verify(&f).ok())));
        assert!(outcome.is_ok(), "panic on image mutation {i}");
    }
}

/// Builds a payload from raw sections, so tests can corrupt contents after compression checks.
fn assemble(raws: &[([u8; 4], Vec<u8>)], flags: u16) -> Vec<u8> {
    use std::io::Write;
    let mut table = Vec::new();
    let mut body = Vec::new();
    for (tag, raw) in raws {
        let mut enc = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
        enc.write_all(raw).unwrap();
        let packed = enc.finish().unwrap();
        table.extend_from_slice(tag);
        table.extend_from_slice(&(packed.len() as u32).to_le_bytes());
        table.extend_from_slice(&(raw.len() as u32).to_le_bytes());
        table.extend_from_slice(&crc32fast::hash(&packed).to_le_bytes());
        body.extend_from_slice(&packed);
    }
    table.extend_from_slice(&body);
    let mut out = b"PXC2".to_vec();
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&flags.to_le_bytes());
    out.extend_from_slice(&(table.len() as u32).to_le_bytes());
    out.extend_from_slice(&(raws.len() as u16).to_le_bytes());
    out.extend_from_slice(&[0; 18]);
    out.extend_from_slice(&Sha256::digest(&table));
    out.extend_from_slice(&table);
    out
}

#[test]
fn assembled_payload_matches_encoder() {
    let c = cartridge();
    let raws = vec![
        (*b"MANI", c.manifest.encode().unwrap()),
        (*b"SRC_", c.sources.encode()),
        (*b"INPT", c.inputs.encode()),
    ];
    assert_eq!(assemble(&raws, 0), c.encode().unwrap());
}

/// Corrupts section contents (not their compression), reaching every section parser.
#[test]
fn mutated_section_contents_never_panic() {
    let mut c = cartridge();
    c.sprites = Some(SpriteSheet {
        width: 2,
        height: 1,
        palette: vec![[1; 4]; 2],
        pixels: vec![0, 1],
        sprites: vec![pxc::SpriteRect {
            name: "a".into(),
            x: 0,
            y: 0,
            w: 2,
            h: 1,
        }],
    });
    c.bytecode = Some(pxc::Bytecode {
        compiler: [1; 32],
        code: vec![2; 8],
    });
    let base = vec![
        (*b"MANI", c.manifest.encode().unwrap()),
        (*b"SRC_", c.sources.encode()),
        (*b"INPT", c.inputs.encode()),
        (*b"SPRT", c.sprites.as_ref().unwrap().encode().unwrap()),
        (*b"BYTC", c.bytecode.as_ref().unwrap().encode()),
        (*b"SIGN", vec![0; 96]),
    ];
    let mut rng = Rng(0xabc);
    let mut codes = std::collections::BTreeSet::new();
    for i in 0..20_000 {
        let mut raws = base.clone();
        let signed = rng.below(4) == 0;
        if !signed {
            raws.pop();
        }
        let s = rng.below(raws.len());
        let raw = &mut raws[s].1;
        for _ in 0..1 + rng.below(3) {
            match rng.below(3) {
                0 if !raw.is_empty() => {
                    let at = rng.below(raw.len());
                    raw[at] = rng.next() as u8;
                }
                1 if !raw.is_empty() => {
                    let at = rng.below(raw.len());
                    raw.truncate(at);
                }
                _ => {
                    let at = rng.below(raw.len() + 1);
                    raw.insert(at, rng.next() as u8);
                }
            }
        }
        let p = assemble(&raws, signed as u16);
        match catch_unwind(AssertUnwindSafe(|| Cartridge::decode(&p))) {
            Ok(Err(e)) => {
                codes.insert(e.code);
            }
            Ok(Ok(_)) => {
                codes.insert("ok");
            }
            Err(_) => panic!("panic on section mutation {i}"),
        }
    }
    // The parsers themselves were exercised, not just the integrity checks in front of them.
    for expected in [
        "archive.truncated",
        "manifest.syntax",
        "sprites.palette",
        "signature.key",
        "ok",
    ] {
        assert!(
            codes.contains(expected),
            "never reached {expected}; saw {codes:?}"
        );
    }
}

#[test]
fn sprite_sheet_rules() {
    let good = SpriteSheet {
        width: 4,
        height: 4,
        palette: vec![[0, 0, 0, 0], [255, 0, 0, 255]],
        pixels: vec![1; 16],
        sprites: vec![
            pxc::SpriteRect {
                name: "a".into(),
                x: 0,
                y: 0,
                w: 2,
                h: 2,
            },
            pxc::SpriteRect {
                name: "b".into(),
                x: 2,
                y: 2,
                w: 2,
                h: 2,
            },
        ],
    };
    assert_eq!(SpriteSheet::decode(&good.encode().unwrap()).unwrap(), good);
    assert_eq!(good.get("b").unwrap().x, 2);
    assert!(good.get("c").is_none());
    let bad = |f: &dyn Fn(&mut SpriteSheet)| {
        let mut s = good.clone();
        f(&mut s);
        s.encode().unwrap_err().code
    };
    assert_eq!(bad(&|s| s.sprites.reverse()), "sprites.name");
    assert_eq!(
        bad(&|s| s.sprites[0].name = "bad name".into()),
        "sprites.name"
    );
    assert_eq!(bad(&|s| s.sprites[1].w = 3), "sprites.rect");
    assert_eq!(bad(&|s| s.pixels[0] = 2), "sprites.palette");
    assert_eq!(bad(&|s| s.palette.clear()), "sprites.palette");
}
