//! End-to-end checks of the `pixel` command on the bundled examples.

use std::path::{Path, PathBuf};
use std::process::Command;

fn pixel(args: &[&str]) -> (bool, String) {
    let out = Command::new(env!("CARGO_BIN_EXE_pixel"))
        .args(args)
        .output()
        .expect("run pixel");
    let text =
        String::from_utf8_lossy(&out.stdout).into_owned() + &String::from_utf8_lossy(&out.stderr);
    (out.status.success(), text)
}

fn example(name: &str) -> String {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../examples")
        .join(name)
        .to_string_lossy()
        .into_owned()
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("pixel-cli-{}-{name}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn decode(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut dec = png::Decoder::new(std::io::Cursor::new(bytes));
    dec.set_transformations(png::Transformations::EXPAND);
    let mut r = dec.read_info().unwrap();
    let mut buf = vec![0; r.output_buffer_size()];
    let info = r.next_frame(&mut buf).unwrap();
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

fn encode(w: u32, h: u32, rgb: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    let mut enc = png::Encoder::new(&mut out, w, h);
    enc.set_color(png::ColorType::Rgb);
    enc.set_depth(png::BitDepth::Eight);
    let mut wr = enc.write_header().unwrap();
    wr.write_image_data(rgb).unwrap();
    wr.finish().unwrap();
    out
}

#[test]
fn pack_draws_a_verifiable_cover() {
    let dir = scratch("cover");
    let cart = dir.join("pond.png");
    let (ok, text) = pixel(&["pack", &example("tidepool"), "-o", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    let (ok, text) = pixel(&["verify", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    assert!(text.contains("cover   verified"), "{text}");

    // The cover is not just the solid fallback colour.
    let bytes = std::fs::read(&cart).unwrap();
    let (w, h, mut rgb) = decode(&bytes);
    assert_eq!(w, 640);
    let distinct: std::collections::BTreeSet<&[u8]> = rgb[..640 * 640 * 3].chunks(3).collect();
    assert!(
        distinct.len() > 50,
        "the cover has {} colours",
        distinct.len()
    );

    // Paint over part of the cover and save without the chunk: the program still loads
    // from the label strip, but the cover no longer matches what it draws.
    for px in rgb[..640 * 100 * 3].chunks_mut(3) {
        px.copy_from_slice(&[255, 0, 255]);
    }
    let edited = dir.join("edited.png");
    std::fs::write(&edited, encode(w, h, &rgb)).unwrap();
    let (ok, text) = pixel(&["verify", edited.to_str().unwrap()]);
    assert!(!ok);
    assert!(text.contains("pixels  ok"), "{text}");
    assert!(text.contains("cover   does not match"), "{text}");
}

#[test]
fn render_writes_a_frame() {
    let dir = scratch("render");
    let frame = dir.join("frame.png");
    let (ok, text) = pixel(&[
        "render",
        &example("elevator"),
        "--ticks",
        "2",
        "-o",
        frame.to_str().unwrap(),
    ]);
    assert!(ok, "{text}");
    let (w, h, _) = decode(&std::fs::read(&frame).unwrap());
    assert_eq!((w, h), (640, 640));
    let (ok, text) = pixel(&[
        "render",
        &example("routes"),
        "-o",
        dir.join("x.png").to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(text.contains("names no view"), "{text}");
}

#[test]
fn run_and_check() {
    let (ok, text) = pixel(&["run", &example("routes"), "--ticks", "4"]);
    assert!(ok, "{text}");
    assert!(text.contains("tick 3: [0, 5, 7, 1]"), "{text}");
    let (ok, text) = pixel(&["check", &example("orders")]);
    assert!(ok, "{text}");
}

#[test]
fn packs_without_a_view_use_the_solid_colour() {
    let dir = scratch("solid");
    let cart = dir.join("routes.png");
    let (ok, text) = pixel(&["pack", &example("routes"), "-o", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    let (_, _, rgb) = decode(&std::fs::read(&cart).unwrap());
    assert_eq!(&rgb[..3], &[0x10, 0x14, 0x18]);
    let (ok, text) = pixel(&["verify", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
}

#[test]
fn events_and_replays() {
    let events = Path::new(&example("elevator")).join("events.txt");
    let (ok, text) = pixel(&[
        "run",
        &example("elevator"),
        "--events",
        events.to_str().unwrap(),
        "--ticks",
        "14",
    ]);
    assert!(ok, "{text}");
    assert!(text.contains("event 10: Some(Request(3))"), "{text}");
    assert!(
        text.contains("tick 13: Ok(View{status: Status{floor: 3, target: 3, doorsOpen: true}"),
        "{text}"
    );

    let dir = scratch("replay");
    let cart = dir.join("elevator.png");
    let (ok, text) = pixel(&["pack", &example("elevator"), "-o", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    assert!(
        text.contains("replay verified: 120 ticks, 4 event(s)"),
        "{text}"
    );
    let (ok, text) = pixel(&["verify", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    assert!(text.contains("replay  verified: 120 ticks"), "{text}");
    // Without --events, run follows the cartridge's own replay to its end.
    let (ok, text) = pixel(&["run", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    assert!(text.contains("tick 119:"), "{text}");

    let bad = dir.join("bad.txt");
    std::fs::write(&bad, "tick 2 Some(Fly)\n").unwrap();
    let (ok, text) = pixel(&[
        "run",
        &example("elevator"),
        "--events",
        bad.to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(
        text.contains("tick 2: Command has no variant Fly"),
        "{text}"
    );
}
