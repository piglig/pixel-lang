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

fn http_get(port: u16, path: &str, host: &str) -> (u16, Vec<u8>) {
    use std::io::{Read, Write};
    let mut s = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
    write!(
        s,
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nConnection: close\r\n\r\n"
    )
    .unwrap();
    let mut buf = Vec::new();
    s.read_to_end(&mut buf).unwrap();
    let split = buf.windows(4).position(|w| w == b"\r\n\r\n").unwrap();
    let head = String::from_utf8_lossy(&buf[..split]).into_owned();
    let status = head.split_whitespace().nth(1).unwrap().parse().unwrap();
    (status, buf[split + 4..].to_vec())
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for e in std::fs::read_dir(from).unwrap() {
        let e = e.unwrap();
        if e.file_type().unwrap().is_dir() {
            copy_dir(&e.path(), &to.join(e.file_name()));
        } else {
            std::fs::copy(e.path(), to.join(e.file_name())).unwrap();
        }
    }
}

#[test]
fn watch_rebuilds_on_save() {
    use std::io::{BufRead, BufReader, Read, Write};
    let dir = scratch("watch");
    let project = dir.join("pond");
    copy_dir(Path::new(&example("tidepool")), &project);
    let wasm = dir.join("player.wasm");
    std::fs::write(&wasm, b"stand-in").unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_pixel"))
        .args(["play", project.to_str().unwrap(), "--watch"])
        .env("PIXEL_NO_OPEN", "1")
        .env("PIXEL_WASM", &wasm)
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut out = BufReader::new(child.stdout.take().unwrap());
    let port: u16 = loop {
        let mut line = String::new();
        assert!(out.read_line(&mut line).unwrap() > 0, "server exited");
        if let Some(rest) = line.split("http://127.0.0.1:").nth(1) {
            break rest.split('/').next().unwrap().parse().unwrap();
        }
    };
    let host = format!("127.0.0.1:{port}");
    let result = std::panic::catch_unwind(|| {
        let (status, page) = http_get(port, "/", &host);
        assert_eq!(status, 200);
        assert!(String::from_utf8_lossy(&page).contains("const PIXEL_WATCH = \"1\""));
        let (status, cart) = http_get(port, "/cart", &host);
        assert_eq!(status, 200);
        assert_eq!(&cart[1..4], b"PNG");
        assert_eq!(
            http_get(port, "/", &format!("attacker.example:{port}")).0,
            403
        );

        // Saving a file pushes a new version to listening players.
        let mut events = std::net::TcpStream::connect(("127.0.0.1", port)).unwrap();
        write!(events, "GET /events HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        events
            .set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        std::thread::sleep(std::time::Duration::from_millis(400));
        let main = project.join("src/main.pxl");
        let src = std::fs::read_to_string(&main).unwrap();
        std::fs::write(&main, src.replace("output moved.size()", "output moved")).unwrap();
        let mut seen = String::new();
        let mut buf = [0u8; 256];
        while !seen.contains("data: 2") {
            let n = events.read(&mut buf).unwrap();
            assert!(n > 0, "event stream closed: {seen}");
            seen.push_str(&String::from_utf8_lossy(&buf[..n]));
        }
        // A broken build reports its diagnostics; the player keeps the last good one.
        let (status, body) = http_get(port, "/cart", &host);
        assert_eq!(status, 422);
        assert!(String::from_utf8_lossy(&body).contains("type.mismatch"));
    });
    child.kill().unwrap();
    child.wait().unwrap();
    if let Err(e) = result {
        std::panic::resume_unwind(e);
    }
}

#[test]
fn sprites_round_trip_through_pack_and_unpack() {
    let dir = scratch("sprites");
    let cart = dir.join("aquarium.png");
    let (ok, text) = pixel(&["pack", &example("aquarium"), "-o", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    let (ok, text) = pixel(&["verify", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    let out = dir.join("out");
    let (ok, text) = pixel(&[
        "unpack",
        cart.to_str().unwrap(),
        "-o",
        out.to_str().unwrap(),
    ]);
    assert!(ok, "{text}");
    let names = std::fs::read_to_string(out.join("sprites.json")).unwrap();
    assert!(
        names.contains("\"fish-left\": [\n    0,\n    0,\n    16,\n    9\n  ]"),
        "{names}"
    );
    // Repacking the unpacked project gives the same cartridge.
    let again = dir.join("again.png");
    let (ok, text) = pixel(&["pack", out.to_str().unwrap(), "-o", again.to_str().unwrap()]);
    assert!(ok, "{text}");
    assert_eq!(
        std::fs::read(&cart).unwrap(),
        std::fs::read(&again).unwrap()
    );

    let broken = dir.join("broken");
    copy_dir(Path::new(&example("aquarium")), &broken);
    std::fs::write(broken.join("sprites.json"), "{\"fish\": [50, 0, 16, 9]}").unwrap();
    let (ok, text) = pixel(&[
        "pack",
        broken.to_str().unwrap(),
        "-o",
        dir.join("x.png").to_str().unwrap(),
    ]);
    assert!(!ok);
    assert!(text.contains("does not fit inside the sheet"), "{text}");
}

#[test]
fn gallery_holds_projects_and_cartridges() {
    let dir = scratch("gallery");
    let wasm = dir.join("player.wasm");
    std::fs::write(&wasm, b"stand-in").unwrap();
    let cart = dir.join("elevator.png");
    let (ok, text) = pixel(&["pack", &example("elevator"), "-o", cart.to_str().unwrap()]);
    assert!(ok, "{text}");
    let page = dir.join("gallery.html");
    let out = Command::new(env!("CARGO_BIN_EXE_pixel"))
        .args(["gallery", &example("tidepool"), cart.to_str().unwrap()])
        .args(["-o", page.to_str().unwrap()])
        .env("PIXEL_WASM", &wasm)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let html = std::fs::read_to_string(&page).unwrap();
    let start = html.find("id=\"gallerydata\">").unwrap() + "id=\"gallerydata\">".len();
    let json = &html[start..start + html[start..].find("</script>").unwrap()];
    let items: serde_json::Value = serde_json::from_str(json).unwrap();
    assert_eq!(items[0]["title"], "Tide pool");
    assert_eq!(items[1]["title"], "Elevator");
    for slot in [
        "%%WASM%%",
        "%%CART%%",
        "%%WATCH%%\"",
        "%%GALLERY%%<",
        "%%PLAYER%%",
    ] {
        assert!(!html.contains(slot), "{slot} was left in the page");
    }

    let (ok, text) = pixel(&["gallery", "-o", dir.join("empty.html").to_str().unwrap()]);
    assert!(!ok);
    assert!(text.contains("at least one"), "{text}");
}
