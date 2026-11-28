//! `pixel`: the PixelLang toolchain. Cartridges and the language frontend.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use pxc::{Archive, Cartridge, Copy, Cover, Kind, Manifest, SectionInfo, SpriteSheet};

const USAGE: &str = "\
usage:
  pixel pack <project-dir> -o <cartridge.png> [--sign-key <key-file>]
  pixel unpack <cartridge.png> -o <empty-dir>
  pixel check <project-dir | cartridge.png>
  pixel run <project-dir | cartridge.png> [--ticks N]      print each tick's output (default 20 ticks)
  pixel scene <project-dir | cartridge.png> [--ticks N]    print the view's Scene (default: the cover tick)
  pixel render <project-dir | cartridge.png> [--ticks N] -o <frame.png>   render the view to a PNG
  pixel play <project-dir | cartridge.png> [-o player.html]   open the cartridge in the browser player
  pixel inspect <cartridge.png>
  pixel verify <cartridge.png>
  pixel keygen -o <key-file>

project layout:
  cartridge.json   manifest
  src/**.pxl       sources (comments and formatting are kept)
  input/**         read-only data files (optional)
  sprites.pxs      sprite sheet (optional)
  replay.bin       replay (optional)";

const MANIFEST_FILE: &str = "cartridge.json";
const SPRITES_FILE: &str = "sprites.pxs";
const REPLAY_FILE: &str = "replay.bin";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(code) => code,
        Err(Failure::Usage(msg)) => {
            eprintln!("error: {msg}\n\n{USAGE}");
            ExitCode::from(2)
        }
        Err(Failure::Other(msg)) => {
            eprintln!("error: {msg}");
            ExitCode::from(1)
        }
    }
}

enum Failure {
    Usage(String),
    Other(String),
}

impl From<pxc::Error> for Failure {
    fn from(e: pxc::Error) -> Self {
        Failure::Other(e.to_string())
    }
}

fn io(path: &Path) -> impl Fn(std::io::Error) -> Failure + '_ {
    move |e| Failure::Other(format!("{}: {e}", path.display()))
}

/// Positional arguments plus `-o` and `--sign-key`.
struct Args {
    positional: Vec<String>,
    output: Option<PathBuf>,
    sign_key: Option<PathBuf>,
    ticks: Option<u64>,
}

fn parse(args: &[String]) -> Result<Args, Failure> {
    let mut out = Args {
        positional: vec![],
        output: None,
        sign_key: None,
        ticks: None,
    };
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut value = |name: &str| {
            it.next()
                .map(PathBuf::from)
                .ok_or_else(|| Failure::Usage(format!("{name} needs a value")))
        };
        match a.as_str() {
            "-o" | "--output" => out.output = Some(value(a)?),
            "--sign-key" => out.sign_key = Some(value(a)?),
            "--ticks" => {
                let v = value(a)?;
                out.ticks = Some(
                    v.to_string_lossy()
                        .parse()
                        .map_err(|_| Failure::Usage("--ticks needs a whole number".into()))?,
                );
            }
            s if s.starts_with('-') => return Err(Failure::Usage(format!("unknown option {s}"))),
            s => out.positional.push(s.to_string()),
        }
    }
    Ok(out)
}

fn run(args: &[String]) -> Result<ExitCode, Failure> {
    let (cmd, rest) = args
        .split_first()
        .ok_or_else(|| Failure::Usage("missing command".into()))?;
    let a = parse(rest)?;
    let one = |a: &Args| -> Result<PathBuf, Failure> {
        match a.positional.as_slice() {
            [p] => Ok(PathBuf::from(p)),
            _ => Err(Failure::Usage(format!("{cmd} takes exactly one path"))),
        }
    };
    let output = |a: &Args| {
        a.output
            .clone()
            .ok_or_else(|| Failure::Usage(format!("{cmd} needs -o")))
    };
    match cmd.as_str() {
        "pack" => pack(&one(&a)?, &output(&a)?, a.sign_key.as_deref()),
        "unpack" => unpack(&one(&a)?, &output(&a)?),
        "check" => check(&one(&a)?),
        "run" => run_world(&one(&a)?, a.ticks.unwrap_or(20), false),
        "scene" => run_world(&one(&a)?, a.ticks.unwrap_or(u64::MAX), true),
        "render" => render_frame(&one(&a)?, a.ticks, &output(&a)?),
        "play" => play(&one(&a)?, a.output.as_deref()),
        "inspect" => inspect(&one(&a)?),
        "verify" => verify(&one(&a)?),
        "keygen" => keygen(&output(&a)?),
        "help" | "-h" | "--help" => {
            println!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        other => Err(Failure::Usage(format!("unknown command {other}"))),
    }
}

fn load_project(project: &Path) -> Result<Cartridge, Failure> {
    let manifest_path = project.join(MANIFEST_FILE);
    let manifest = Manifest::parse(&fs::read(&manifest_path).map_err(io(&manifest_path))?)
        .map_err(|e| Failure::Other(format!("{}: {e}", manifest_path.display())))?;
    let sources = collect(&project.join("src"), true)?;
    let mut cart = Cartridge::new(manifest, sources);
    let input_dir = project.join("input");
    if input_dir.exists() {
        cart.inputs = collect(&input_dir, false)?;
    }
    if let Some(bytes) = read_optional(&project.join(SPRITES_FILE))? {
        cart.sprites = Some(SpriteSheet::decode(&bytes)?);
    }
    cart.replay = read_optional(&project.join(REPLAY_FILE))?;
    Ok(cart)
}

/// Type-checks a cartridge's sources and its manifest contract; prints every diagnostic.
fn check_sources(cart: &Cartridge) -> Result<(), Failure> {
    let files: std::collections::BTreeMap<String, String> = cart
        .sources
        .files()
        .map(|(p, d)| (p.to_string(), String::from_utf8_lossy(d).into_owned()))
        .collect();
    let checked = pxl::check(&files);
    let m = &cart.manifest;
    let mut diagnostics = checked.diagnostics.clone();
    if checked.ok() {
        diagnostics = checked.check_entry(&m.entry, &m.flow, m.view.as_deref());
    }
    for d in &diagnostics {
        eprintln!("{}", checked.sources.render(d));
    }
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(Failure::Other(format!(
            "{} problem(s) in the sources",
            diagnostics.len()
        )))
    }
}

fn load_any(path: &Path) -> Result<Cartridge, Failure> {
    if path.is_dir() {
        load_project(path)
    } else {
        Ok(pxc::load(&fs::read(path).map_err(io(path))?)?.cartridge)
    }
}

fn texts(archive: &Archive) -> std::collections::BTreeMap<String, String> {
    archive
        .files()
        .map(|(p, d)| (p.to_string(), String::from_utf8_lossy(d).into_owned()))
        .collect()
}

/// Runs the cartridge's flow, printing outputs (`run`) or the view's final Scene (`scene`).
fn run_world(path: &Path, ticks: u64, scene: bool) -> Result<ExitCode, Failure> {
    let cart = load_any(path)?;
    check_sources(&cart)?;
    let m = &cart.manifest;
    let program = std::rc::Rc::new(pxvm::build(&texts(&cart.sources)).map_err(Failure::Other)?);
    let fault = |f: pxvm::Fault| Failure::Other(f.render(&program));
    let mut world = pxvm::World::new(
        program.clone(),
        &m.entry,
        &m.flow,
        m.seed,
        texts(&cart.inputs),
    )
    .map_err(fault)?;
    let ticks = if scene && ticks == u64::MAX {
        m.cover.tick
    } else {
        ticks
    };
    if scene && m.view.is_none() {
        return Err(Failure::Other("the manifest names no view".into()));
    }
    for _ in 0..ticks {
        let tick = world.tick();
        let out = world.step_idle().map_err(fault)?;
        for line in world.take_log() {
            println!("log  {line}");
        }
        if !scene {
            println!("tick {tick}: {}", program.show(&out));
        }
    }
    if let (true, Some(view)) = (scene, &m.view) {
        let s = world.view(&m.entry, view).map_err(fault)?;
        println!("{}", program.show(&s));
    }
    Ok(ExitCode::SUCCESS)
}

/// Runs the manifest flow for `ticks` idle ticks and renders the manifest view.
fn render_view(cart: &Cartridge, ticks: u64) -> Result<Vec<u8>, Failure> {
    let m = &cart.manifest;
    let view = m
        .view
        .as_ref()
        .ok_or_else(|| Failure::Other("the manifest names no view".into()))?;
    let program = std::rc::Rc::new(pxvm::build(&texts(&cart.sources)).map_err(Failure::Other)?);
    let fault = |f: pxvm::Fault| Failure::Other(f.render(&program));
    let mut world = pxvm::World::new(
        program.clone(),
        &m.entry,
        &m.flow,
        m.seed,
        texts(&cart.inputs),
    )
    .map_err(fault)?;
    for _ in 0..ticks {
        world.step_idle().map_err(fault)?;
    }
    let value = world.view(&m.entry, view).map_err(fault)?;
    let scene = pxr::read_scene(&program, &value)
        .map_err(|e| Failure::Other(format!("view {view}: {e}")))?;
    pxr::render(&scene).map_err(|e| Failure::Other(format!("rendering view {view}: {e}")))
}

/// The cover: the view rendered at the cover tick, or the solid colour when there is no view.
fn render_cover(cart: &Cartridge) -> Result<Cover, Failure> {
    match cart.manifest.view {
        Some(_) => Ok(Cover::Pixels(render_view(cart, cart.manifest.cover.tick)?)),
        None => Ok(Cover::Solid(cart.manifest.cover.rgb()?)),
    }
}

fn render_frame(path: &Path, ticks: Option<u64>, out: &Path) -> Result<ExitCode, Failure> {
    let cart = load_any(path)?;
    check_sources(&cart)?;
    let ticks = ticks.unwrap_or(cart.manifest.cover.tick);
    let rgb = render_view(&cart, ticks)?;
    let mut bytes = Vec::new();
    {
        let size = pxr::SIZE as u32;
        let mut enc = png::Encoder::new(&mut bytes, size, size);
        enc.set_color(png::ColorType::Rgb);
        enc.set_depth(png::BitDepth::Eight);
        let mut w = enc
            .write_header()
            .map_err(|e| Failure::Other(e.to_string()))?;
        w.write_image_data(&rgb)
            .map_err(|e| Failure::Other(e.to_string()))?;
    }
    write_new(out, &bytes)?;
    println!("rendered tick {ticks} to {}", out.display());
    Ok(ExitCode::SUCCESS)
}

fn check(path: &Path) -> Result<ExitCode, Failure> {
    let cart = load_any(path)?;
    check_sources(&cart)?;
    println!("ok: {} source file(s)", cart.sources.len());
    Ok(ExitCode::SUCCESS)
}

/// Checks a project, renders its cover and returns the cartridge PNG.
fn pack_bytes(project: &Path, sign_key: Option<&Path>) -> Result<(Cartridge, Vec<u8>), Failure> {
    let mut cart = load_project(project)?;
    check_sources(&cart)?;
    if let Some(key_path) = sign_key {
        cart.sign(&read_key(key_path)?)?;
    }
    let cover = render_cover(&cart)?;
    let title = pxr::title_row(
        &cart.manifest.title,
        &cart.manifest.author,
        pxc::image::TITLE_RGB,
    );
    let png = pxc::pack_with_title(&cart, &cover, Some(&title))?;
    Ok((cart, png))
}

fn pack(project: &Path, out: &Path, sign_key: Option<&Path>) -> Result<ExitCode, Failure> {
    let (cart, png) = pack_bytes(project, sign_key)?;
    write_new(out, &png)?;
    println!(
        "packed {} ({} bytes, {} source files)",
        out.display(),
        png.len(),
        cart.sources.len()
    );
    Ok(ExitCode::SUCCESS)
}

/// Collects a directory tree into an archive. Symlinks are refused; hidden files and
/// common OS clutter are skipped with a note.
fn collect(root: &Path, required: bool) -> Result<Archive, Failure> {
    let mut archive = Archive::new();
    if !root.is_dir() {
        if required {
            return Err(Failure::Other(format!(
                "{} is not a directory",
                root.display()
            )));
        }
        return Ok(archive);
    }
    let mut stack = vec![(root.to_path_buf(), String::new())];
    while let Some((dir, prefix)) = stack.pop() {
        let mut entries: Vec<_> = fs::read_dir(&dir)
            .map_err(io(&dir))?
            .collect::<Result<_, _>>()
            .map_err(io(&dir))?;
        entries.sort_by_key(|e| e.file_name());
        for entry in entries {
            let path = entry.path();
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') || name == "Thumbs.db" || name == "desktop.ini" {
                eprintln!("skipped {}", path.display());
                continue;
            }
            let rel = if prefix.is_empty() {
                name.clone()
            } else {
                format!("{prefix}/{name}")
            };
            let kind = fs::symlink_metadata(&path).map_err(io(&path))?.file_type();
            if kind.is_symlink() {
                return Err(Failure::Other(format!(
                    "{}: symbolic links are not packed",
                    path.display()
                )));
            } else if kind.is_dir() {
                stack.push((path, rel));
            } else {
                let data = fs::read(&path).map_err(io(&path))?;
                archive
                    .insert(&rel, data)
                    .map_err(|e| Failure::Other(format!("{}: {e}", path.display())))?;
            }
        }
    }
    Ok(archive)
}

fn read_optional(path: &Path) -> Result<Option<Vec<u8>>, Failure> {
    match fs::read(path) {
        Ok(b) => Ok(Some(b)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(path)(e)),
    }
}

fn read_key(path: &Path) -> Result<[u8; 32], Failure> {
    let text = fs::read_to_string(path).map_err(io(path))?;
    let hex = text.trim();
    let bad = || Failure::Other(format!("{}: expected 64 hex characters", path.display()));
    if hex.len() != 64 {
        return Err(bad());
    }
    let mut key = [0u8; 32];
    for (i, slot) in key.iter_mut().enumerate() {
        *slot = u8::from_str_radix(hex.get(2 * i..2 * i + 2).ok_or_else(bad)?, 16)
            .map_err(|_| bad())?;
    }
    Ok(key)
}

/// Creates a file that must not exist yet.
fn write_new(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    use std::io::Write;
    let mut f = fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
        .map_err(io(path))?;
    f.write_all(bytes).map_err(io(path))
}

fn unpack(file: &Path, out: &Path) -> Result<ExitCode, Failure> {
    let loaded = pxc::load(&fs::read(file).map_err(io(file))?)?;
    if out.exists() && fs::read_dir(out).map_err(io(out))?.next().is_some() {
        return Err(Failure::Other(format!("{} is not empty", out.display())));
    }
    fs::create_dir_all(out).map_err(io(out))?;
    let cart = &loaded.cartridge;
    write_new(
        &out.join(MANIFEST_FILE),
        (cart.manifest.to_pretty()? + "\n").as_bytes(),
    )?;
    for (dir, archive) in [("src", &cart.sources), ("input", &cart.inputs)] {
        for (path, data) in archive.files() {
            // Archive paths are validated relative paths of safe components.
            let target = out.join(dir).join(path);
            if let Some(parent) = target.parent() {
                fs::create_dir_all(parent).map_err(io(parent))?;
            }
            write_new(&target, data)?;
        }
    }
    if let Some(s) = &cart.sprites {
        write_new(&out.join(SPRITES_FILE), &s.encode()?)?;
    }
    if let Some(r) = &cart.replay {
        write_new(&out.join(REPLAY_FILE), r)?;
    }
    println!("unpacked {} into {}", cart.manifest.title, out.display());
    if cart.signature.is_some() {
        println!("note: the signature is not kept; sign again with --sign-key when packing");
    }
    Ok(ExitCode::SUCCESS)
}

fn tag(kind: Kind) -> String {
    String::from_utf8_lossy(&kind.tag()).into_owned()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn print_sections(sections: &[SectionInfo]) {
    for s in sections {
        println!(
            "    {}  {:>9} bytes  ({} uncompressed)",
            tag(s.kind),
            s.compressed,
            s.raw
        );
    }
}

fn inspect(file: &Path) -> Result<ExitCode, Failure> {
    let bytes = fs::read(file).map_err(io(file))?;
    let loaded = pxc::load(&bytes)?;
    let c = &loaded.cartridge;
    let m = &c.manifest;
    let by = if m.author.is_empty() {
        String::new()
    } else {
        format!(" by {}", m.author)
    };
    println!("{}{by}", m.title);
    println!("  entry      {}", m.entry);
    println!(
        "  flow       {}{}",
        m.flow,
        m.view
            .as_ref()
            .map(|v| format!("   view {v}"))
            .unwrap_or_default()
    );
    println!(
        "  language   {}   seed {}   {} ticks/s   cover at tick {}",
        m.language, m.seed, m.tick_rate, m.cover.tick
    );
    println!(
        "  loaded from {}",
        if loaded.source == Copy::Chunk {
            "the pxCa chunk"
        } else {
            "the label strip pixels"
        }
    );
    match &c.signature {
        Some(s) => println!("  signed by  ed25519:{} (valid)", hex(&s.public_key)),
        None => println!("  unsigned"),
    }
    println!("  sources");
    for (path, data) in c.sources.files() {
        println!("    {path}  {} bytes", data.len());
    }
    if !c.inputs.is_empty() {
        println!("  inputs");
        for (path, data) in c.inputs.files() {
            println!("    {path}  {} bytes", data.len());
        }
    }
    println!("  sections");
    print_sections(&loaded.sections);
    Ok(ExitCode::SUCCESS)
}

fn verify(file: &Path) -> Result<ExitCode, Failure> {
    let bytes = fs::read(file).map_err(io(file))?;
    let report = pxc::verify(&bytes);
    let line = |name: &str, r: &pxc::Result<Vec<SectionInfo>>| match r {
        Ok(_) => println!("  {name:<7} ok"),
        Err(e) => println!("  {name:<7} {e}"),
    };
    line("chunk", &report.chunk);
    line("pixels", &report.pixels);
    println!(
        "  copies  {}",
        if report.copies_match {
            "identical"
        } else {
            "differ or unavailable"
        }
    );
    // The cover is deterministic, so it can be recomputed from the program and compared.
    let cover_ok = match pxc::load(&bytes) {
        Ok(loaded) => {
            let expected = render_cover(&loaded.cartridge).map(|c| match c {
                Cover::Pixels(p) => p,
                Cover::Solid(rgb) => rgb.repeat(pxr::SIZE * pxr::SIZE),
            });
            match (expected, pxc::image::read_cover(&bytes)) {
                (Ok(e), Ok(actual)) if e == actual => {
                    println!(
                        "  cover   verified: it is what the program draws at tick {}",
                        loaded.cartridge.manifest.cover.tick
                    );
                    true
                }
                (Ok(_), Ok(_)) => {
                    println!("  cover   does not match what the program draws; the image was edited or made elsewhere");
                    false
                }
                (Err(Failure::Other(e) | Failure::Usage(e)), _) => {
                    println!("  cover   could not be recomputed: {e}");
                    false
                }
                (_, Err(e)) => {
                    println!("  cover   unreadable: {e}");
                    false
                }
            }
        }
        Err(_) => false,
    };
    if report.ok() && cover_ok {
        println!("ok");
        Ok(ExitCode::SUCCESS)
    } else if report.chunk.is_ok() || report.pixels.is_ok() {
        println!("loadable, but not every check passed");
        Ok(ExitCode::from(1))
    } else {
        println!("unreadable");
        Ok(ExitCode::from(1))
    }
}

fn keygen(out: &Path) -> Result<ExitCode, Failure> {
    let mut seed = [0u8; 32];
    getrandom::getrandom(&mut seed)
        .map_err(|e| Failure::Other(format!("no system randomness: {e}")))?;
    write_new(out, format!("{}\n", hex(&seed)).as_bytes())?;
    println!("wrote secret key {}; keep it private", out.display());
    Ok(ExitCode::SUCCESS)
}

const PLAYER_HTML: &str = include_str!("../../../player/index.html");
const PLAYER_JS: &str = include_str!("../../../player/player.js");

fn base64(bytes: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        for i in 0..4 {
            if i <= c.len() {
                out.push(T[(n >> (18 - 6 * i)) as usize & 63] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

/// The player runtime: `PIXEL_WASM`, next to this executable, or a build in `target/`.
fn find_player_wasm() -> Result<Vec<u8>, Failure> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(p) = std::env::var("PIXEL_WASM") {
        candidates.push(PathBuf::from(p));
    }
    if let Ok(exe) = std::env::current_exe() {
        let mut dir = exe.parent().map(Path::to_path_buf);
        if let Some(d) = &dir {
            candidates.push(d.join("pixel-player.wasm"));
        }
        while let Some(d) = dir {
            candidates.push(d.join("wasm32-unknown-unknown/release/pxweb.wasm"));
            candidates.push(d.join("target/wasm32-unknown-unknown/release/pxweb.wasm"));
            dir = d.parent().map(Path::to_path_buf);
        }
    }
    for c in &candidates {
        if let Ok(bytes) = fs::read(c) {
            return Ok(bytes);
        }
    }
    Err(Failure::Other(
        "the player runtime is not built; run `cargo build --release --target wasm32-unknown-unknown -p pxweb` or set PIXEL_WASM".into(),
    ))
}

fn play(path: &Path, out: Option<&Path>) -> Result<ExitCode, Failure> {
    let (title, png) = if path.is_dir() {
        let (cart, png) = pack_bytes(path, None)?;
        (cart.manifest.title, png)
    } else {
        let bytes = fs::read(path).map_err(io(path))?;
        let cart = pxc::load(&bytes)?.cartridge;
        (cart.manifest.title, bytes)
    };
    let wasm = find_player_wasm()?;
    let html = PLAYER_HTML
        .replace("%%WASM%%", &base64(&wasm))
        .replace("%%CART%%", &base64(&png))
        .replace("%%PLAYER%%", PLAYER_JS);
    let target = match out {
        Some(p) => p.to_path_buf(),
        None => {
            let safe: String = title
                .chars()
                .map(|c| {
                    if c.is_ascii_alphanumeric() {
                        c.to_ascii_lowercase()
                    } else {
                        '-'
                    }
                })
                .collect();
            std::env::temp_dir().join(format!("pixel-play-{safe}.html"))
        }
    };
    fs::write(&target, html).map_err(io(&target))?;
    println!("player written to {}", target.display());
    if out.is_none() {
        let opened = if cfg!(target_os = "windows") {
            std::process::Command::new("cmd")
                .args(["/C", "start", ""])
                .arg(&target)
                .status()
        } else if cfg!(target_os = "macos") {
            std::process::Command::new("open").arg(&target).status()
        } else {
            std::process::Command::new("xdg-open").arg(&target).status()
        };
        if !opened.is_ok_and(|s| s.success()) {
            println!("open it in a browser to play");
        }
    }
    Ok(ExitCode::SUCCESS)
}
