//! The player runtime, built for WebAssembly.
//!
//! [`Session`] holds one running cartridge and is plain Rust, so it is tested natively.
//! The `extern "C"` functions at the bottom expose it to JavaScript without any binding
//! generator: byte buffers go through `alloc` / `dealloc`, and every result is left in
//! one output buffer read through `out_ptr` / `out_len`.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::rc::Rc;

use pxr::{Camera, Corner, Effect, Shape};
use pxvm::{Program, Snapshot, World};

/// A checkpoint is kept every this many ticks; seeking replays from the nearest one.
pub const CHECKPOINT_EVERY: i64 = 32;
/// Words per mark in the packed scene.
pub const MARK_WORDS: usize = 23;
/// Words per effect in the packed scene.
pub const EFFECT_WORDS: usize = 9;
pub const SCENE_VERSION: u32 = 1;

pub struct Session {
    program: Rc<Program>,
    world: World,
    manifest: pxc::Manifest,
    sources: Vec<(String, String)>,
    checkpoints: Vec<Snapshot>,
    log: Vec<(i64, String)>,
}

fn texts(a: &pxc::Archive) -> BTreeMap<String, String> {
    a.files()
        .map(|(p, d)| (p.to_string(), String::from_utf8_lossy(d).into_owned()))
        .collect()
}

/// A JSON string literal.
pub fn json_str(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

/// FNV-1a: a mark's key as a number the player can match between ticks.
pub fn key_hash(key: &str) -> u32 {
    let mut h: u32 = 0x811c_9dc5;
    for b in key.bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(0x0100_0193);
    }
    h
}

impl Session {
    /// Loads a cartridge PNG, checks and compiles its sources and starts its flow.
    pub fn load(png: &[u8]) -> Result<Session, String> {
        let loaded = pxc::load(png).map_err(|e| e.to_string())?;
        let cart = loaded.cartridge;
        let m = cart.manifest.clone();
        let files = texts(&cart.sources);
        let checked = pxl::check(&files);
        if !checked.ok() {
            return Err(checked.report());
        }
        let extra = checked.check_entry(&m.entry, &m.flow, m.view.as_deref());
        if let Some(d) = extra.first() {
            return Err(checked.sources.render(d));
        }
        let program = Rc::new(pxvm::compile::compile(&checked)?);
        let world = World::new(
            program.clone(),
            &m.entry,
            &m.flow,
            m.seed,
            texts(&cart.inputs),
        )
        .map_err(|f| f.render(&program))?;
        let checkpoints = vec![world.snapshot()];
        Ok(Session {
            program,
            world,
            manifest: m,
            sources: files.into_iter().collect(),
            checkpoints,
            log: Vec::new(),
        })
    }

    pub fn tick(&self) -> i64 {
        self.world.tick()
    }

    pub fn info_json(&self) -> String {
        let m = &self.manifest;
        let flow = self
            .program
            .flows
            .iter()
            .find(|f| f.module == m.entry && f.name == m.flow);
        let params: Vec<String> = flow
            .map(|f| {
                f.step_params
                    .iter()
                    .map(|(n, opt)| format!("{{\"name\":{},\"optional\":{opt}}}", json_str(n)))
                    .collect()
            })
            .unwrap_or_default();
        format!(
            "{{\"title\":{},\"author\":{},\"flow\":{},\"view\":{},\"tickRate\":{},\"seed\":{},\"coverTick\":{},\"stepParams\":[{}]}}",
            json_str(&m.title),
            json_str(&m.author),
            json_str(&m.flow),
            m.view.as_deref().map_or("null".to_string(), json_str),
            m.tick_rate,
            m.seed,
            m.cover.tick,
            params.join(",")
        )
    }

    /// Every source file, comments included: cartridges carry their full source.
    pub fn sources_json(&self) -> String {
        let items: Vec<String> = self
            .sources
            .iter()
            .map(|(p, t)| format!("{{\"path\":{},\"text\":{}}}", json_str(p), json_str(t)))
            .collect();
        format!("[{}]", items.join(","))
    }

    /// Advances one tick with no input.
    pub fn step(&mut self) -> Result<(), String> {
        let t = self.world.tick();
        if t % CHECKPOINT_EVERY == 0 && self.checkpoints.len() as i64 == t / CHECKPOINT_EVERY {
            self.checkpoints.push(self.world.snapshot());
        }
        let r = self.world.step_idle();
        for line in self.world.take_log() {
            self.log.push((t, line));
        }
        r.map(|_| ()).map_err(|f| f.render(&self.program))
    }

    /// Moves to `tick`, replaying deterministically from the nearest checkpoint.
    pub fn seek(&mut self, tick: i64) -> Result<(), String> {
        let tick = tick.max(0);
        let i = ((tick / CHECKPOINT_EVERY) as usize).min(self.checkpoints.len() - 1);
        let snap = self.checkpoints[i].clone();
        self.world.restore(&snap);
        self.log.retain(|(t, _)| *t < snap.tick());
        while self.world.tick() < tick {
            self.step()?;
        }
        Ok(())
    }

    /// The latest step output, printed.
    pub fn output_text(&self) -> String {
        self.world
            .last_output()
            .map(|v| self.program.show(v))
            .unwrap_or_default()
    }

    /// Log lines from index `from` on, as a JSON array of strings.
    pub fn logs_json(&self, from: usize) -> String {
        let items: Vec<String> = self
            .log
            .iter()
            .skip(from)
            .map(|(_, l)| json_str(l))
            .collect();
        format!("[{}]", items.join(","))
    }

    /// The view's scene now: packed numbers for marks and effects, and JSON for text.
    pub fn scene(&mut self) -> Result<(Vec<u32>, String), String> {
        let view = self
            .manifest
            .view
            .clone()
            .ok_or("this cartridge has no view")?;
        let value = self
            .world
            .view(&self.manifest.entry, &view)
            .map_err(|f| f.render(&self.program))?;
        let scene = pxr::read_scene(&self.program, &value)?;
        Ok(pack(&scene))
    }
}

fn f(v: f64) -> u32 {
    (v as f32).to_bits()
}

/// Packs a scene for the player. All words are little-endian u32; floats are f32 bits.
///
/// ```text
/// version, camera kind (0 top, 1 orbit), 6 camera floats, 3 background floats,
/// mark count, marks (MARK_WORDS each), effect count, effects (EFFECT_WORDS each)
/// mark:   key hash, shape (0 dot 1 box 2 capsule 3 line 4 sprite 5 glyph), at xyz,
///         has heading, heading xyz, 4 shape floats, fill rgb, opacity,
///         has stroke, stroke rgb, glow, text index (glyphs) or u32::MAX
/// effect: kind (0 burst 1 pulse 2 ring), key hash, at xyz, colour rgb, count
/// ```
pub fn pack(scene: &pxr::Scene) -> (Vec<u32>, String) {
    let mut w: Vec<u32> = Vec::with_capacity(
        16 + scene.marks.len() * MARK_WORDS + scene.effects.len() * EFFECT_WORDS,
    );
    let mut texts: Vec<String> = Vec::new();
    w.push(SCENE_VERSION);
    match scene.camera {
        Camera::Top { center, height } => {
            w.extend([0, f(center.x), f(center.y), f(center.z), f(height), 0, 0])
        }
        Camera::Orbit {
            target,
            distance,
            yaw,
            pitch,
        } => w.extend([
            1,
            f(target.x),
            f(target.y),
            f(target.z),
            f(distance),
            f(yaw),
            f(pitch),
        ]),
    }
    w.extend(scene.background.map(|c| (c / 255.0).to_bits()));
    w.push(scene.marks.len() as u32);
    for m in &scene.marks {
        let mut text = u32::MAX;
        let (kind, params) = match &m.shape {
            Shape::Dot(r) => (0, [*r, 0.0, 0.0, 0.0]),
            Shape::Box(s) => (1, [s.x, s.y, s.z, 0.0]),
            Shape::Capsule(r, l) => (2, [*r, *l, 0.0, 0.0]),
            Shape::Line(to, width) => (3, [to.x, to.y, to.z, *width]),
            Shape::Sprite(_, s) => (4, [*s, 0.0, 0.0, 0.0]),
            Shape::Glyph(t, s) => {
                text = texts.len() as u32;
                texts.push(t.clone());
                (5, [*s, 0.0, 0.0, 0.0])
            }
        };
        let h = m.heading.unwrap_or(pxvm::value::P3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        });
        let stroke = m.style.stroke.unwrap_or([0.0; 3]);
        w.push(key_hash(&m.key));
        w.push(kind);
        w.extend([f(m.at.x), f(m.at.y), f(m.at.z)]);
        w.extend([m.heading.is_some() as u32, f(h.x), f(h.y), f(h.z)]);
        w.extend(params.map(f));
        w.extend(m.style.fill.map(|c| (c / 255.0).to_bits()));
        w.push(f(m.style.opacity));
        w.push(m.style.stroke.is_some() as u32);
        w.extend(stroke.map(|c| (c / 255.0).to_bits()));
        w.push(f(m.style.glow));
        w.push(text);
    }
    w.push(scene.effects.len() as u32);
    for e in &scene.effects {
        let none = pxvm::value::P3 {
            x: 0.0,
            y: 0.0,
            z: 0.0,
        };
        let (kind, key, at, color, count) = match e {
            Effect::Burst { at, color, count } => (0, 0, *at, *color, *count as f64),
            Effect::Pulse { key } => (1, key_hash(key), none, [0.0; 3], 0.0),
            Effect::Ring { at, color } => (2, 0, *at, *color, 0.0),
        };
        w.extend([kind, key, f(at.x), f(at.y), f(at.z)]);
        w.extend(color.map(|c| (c / 255.0).to_bits()));
        w.push(f(count));
    }
    let labels: Vec<String> = scene
        .labels
        .iter()
        .map(|l| {
            let corner = match l.corner {
                Corner::TopLeft => "TopLeft",
                Corner::TopRight => "TopRight",
                Corner::BottomLeft => "BottomLeft",
                Corner::BottomRight => "BottomRight",
            };
            format!(
                "{{\"text\":{},\"corner\":\"{corner}\",\"size\":{}}}",
                json_str(&l.text),
                l.size
            )
        })
        .collect();
    let texts: Vec<String> = texts.iter().map(|t| json_str(t)).collect();
    (
        w,
        format!(
            "{{\"labels\":[{}],\"texts\":[{}]}}",
            labels.join(","),
            texts.join(",")
        ),
    )
}

// ---- WebAssembly interface ----

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static OUT: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
    static OUT2: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

fn set_out(bytes: Vec<u8>) {
    OUT.with(|o| *o.borrow_mut() = bytes);
}

fn finish(r: Result<(), String>) -> i32 {
    match r {
        Ok(()) => 0,
        Err(e) => {
            set_out(e.into_bytes());
            1
        }
    }
}

fn with_session(f: impl FnOnce(&mut Session) -> Result<(), String>) -> i32 {
    finish(SESSION.with(|s| match s.borrow_mut().as_mut() {
        Some(session) => f(session),
        None => Err("no cartridge is loaded".into()),
    }))
}

/// Reserves `len` bytes for JavaScript to write into.
#[no_mangle]
pub extern "C" fn alloc(len: usize) -> *mut u8 {
    let mut v = Vec::<u8>::with_capacity(len.max(1));
    let p = v.as_mut_ptr();
    std::mem::forget(v);
    p
}

/// # Safety
/// `ptr` and `len` must come from one earlier call to [`alloc`].
#[no_mangle]
pub unsafe extern "C" fn dealloc(ptr: *mut u8, len: usize) {
    drop(Vec::from_raw_parts(ptr, 0, len.max(1)));
}

#[no_mangle]
pub extern "C" fn out_ptr() -> *const u8 {
    OUT.with(|o| o.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn out_len() -> usize {
    OUT.with(|o| o.borrow().len())
}

/// The second output: scene text as JSON, filled by [`scene`].
#[no_mangle]
pub extern "C" fn out2_ptr() -> *const u8 {
    OUT2.with(|o| o.borrow().as_ptr())
}

#[no_mangle]
pub extern "C" fn out2_len() -> usize {
    OUT2.with(|o| o.borrow().len())
}

/// # Safety
/// `ptr` must point to `len` readable bytes, for example from [`alloc`].
#[no_mangle]
pub unsafe extern "C" fn load(ptr: *const u8, len: usize) -> i32 {
    let bytes = std::slice::from_raw_parts(ptr, len);
    finish(Session::load(bytes).map(|s| SESSION.with(|cell| *cell.borrow_mut() = Some(s))))
}

#[no_mangle]
pub extern "C" fn info() -> i32 {
    with_session(|s| {
        set_out(s.info_json().into_bytes());
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn sources() -> i32 {
    with_session(|s| {
        set_out(s.sources_json().into_bytes());
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn step() -> i32 {
    with_session(|s| s.step())
}

#[no_mangle]
pub extern "C" fn seek(tick: f64) -> i32 {
    with_session(|s| s.seek(tick as i64))
}

#[no_mangle]
pub extern "C" fn tick() -> f64 {
    SESSION.with(|s| s.borrow().as_ref().map_or(0.0, |s| s.tick() as f64))
}

#[no_mangle]
pub extern "C" fn output() -> i32 {
    with_session(|s| {
        set_out(s.output_text().into_bytes());
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn logs(from: u32) -> i32 {
    with_session(|s| {
        set_out(s.logs_json(from as usize).into_bytes());
        Ok(())
    })
}

#[no_mangle]
pub extern "C" fn scene() -> i32 {
    with_session(|s| {
        let (words, text) = s.scene()?;
        set_out(words.iter().flat_map(|w| w.to_le_bytes()).collect());
        OUT2.with(|o| *o.borrow_mut() = text.into_bytes());
        Ok(())
    })
}
