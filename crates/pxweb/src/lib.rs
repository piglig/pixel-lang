//! The player runtime and the shared host logic.
//!
//! [`Session`] holds one cartridge with any number of timelines and is plain Rust, so
//! it is tested natively. The `extern "C"` functions at the bottom expose it to
//! JavaScript without a binding generator: byte buffers go through `alloc` / `dealloc`,
//! and results are left in output buffers read through `out_ptr` / `out_len`.

pub mod host;
pub mod replay;
pub mod scene;

use std::cell::RefCell;
use std::rc::Rc;

use pxc::Cartridge;
use pxvm::program::{FlowMeta, TypeDesc};
use pxvm::value::{OPTION, RESULT};
use pxvm::{Program, Snapshot, World};

pub use scene::{pack, EFFECT_WORDS, MARK_WORDS, SCENE_VERSION};

/// A checkpoint is kept every this many ticks; seeking replays from the nearest one.
pub const CHECKPOINT_EVERY: i64 = 32;
pub const MAX_TIMELINES: usize = 16;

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

/// One line of history: a world, its events and checkpoints.
struct Timeline {
    world: World,
    events: host::Events,
    checkpoints: Vec<Snapshot>,
    log: Vec<(i64, String)>,
    /// Furthest tick reached; seeking may go anywhere up to it and beyond.
    max_tick: i64,
    parent: Option<(usize, i64)>,
}

impl Timeline {
    fn step(&mut self, program: &Program, flow: &FlowMeta) -> Result<(), String> {
        let t = self.world.tick();
        // Checkpoints sit at exact multiples, so every timeline replays from the same ones.
        if t % CHECKPOINT_EVERY == 0 && !self.checkpoints.iter().any(|c| c.tick() == t) {
            self.checkpoints.push(self.world.snapshot());
        }
        let args = host::args_for(flow, &self.events, t)?;
        let r = self.world.step(args);
        for line in self.world.take_log() {
            self.log.push((t, line));
        }
        r.map_err(|f| f.render(program))?;
        self.max_tick = self.max_tick.max(self.world.tick());
        Ok(())
    }

    fn seek(&mut self, program: &Program, flow: &FlowMeta, tick: i64) -> Result<(), String> {
        let tick = tick.max(0);
        let snap = self
            .checkpoints
            .iter()
            .filter(|c| c.tick() <= tick)
            .max_by_key(|c| c.tick())
            .cloned();
        let snap = snap.ok_or("internal: no checkpoint")?;
        if self.world.tick() > tick || self.world.tick() < snap.tick() {
            self.world.restore(&snap);
            self.log.retain(|(t, _)| *t < snap.tick());
        }
        while self.world.tick() < tick {
            self.step(program, flow)?;
        }
        Ok(())
    }
}

pub struct Session {
    program: Rc<Program>,
    flow: FlowMeta,
    cart: Cartridge,
    timelines: Vec<Timeline>,
    active: usize,
    replay_ticks: i64,
}

impl Session {
    /// Loads a cartridge PNG. A recorded replay becomes the first timeline's events.
    pub fn load(png: &[u8]) -> Result<Session, String> {
        let cart = pxc::load(png).map_err(|e| e.to_string())?.cartridge;
        let program = host::build(&cart)?;
        let flow = host::flow_meta(&program, &cart).clone();
        let (events, replay_ticks) = match &cart.replay {
            Some(bytes) => {
                let text =
                    std::str::from_utf8(bytes).map_err(|_| "the replay is not UTF-8 text")?;
                let r = replay::Replay::parse(text)?;
                (
                    host::parse_events(&program, &flow, &r)?,
                    r.end.map_or(0, |(t, _)| t),
                )
            }
            None => (host::Events::new(), 0),
        };
        let world = host::new_world(&program, &cart)?;
        let checkpoints = vec![world.snapshot()];
        let first = Timeline {
            world,
            events,
            checkpoints,
            log: vec![],
            max_tick: 0,
            parent: None,
        };
        Ok(Session {
            program,
            flow,
            cart,
            timelines: vec![first],
            active: 0,
            replay_ticks,
        })
    }

    fn cur(&mut self) -> &mut Timeline {
        &mut self.timelines[self.active]
    }

    pub fn tick(&self) -> i64 {
        self.timelines[self.active].world.tick()
    }

    pub fn info_json(&self) -> String {
        let m = &self.cart.manifest;
        format!(
            "{{\"title\":{},\"author\":{},\"flow\":{},\"view\":{},\"tickRate\":{},\"seed\":{},\"coverTick\":{},\"replayTicks\":{},\"stepParams\":{}}}",
            json_str(&m.title),
            json_str(&m.author),
            json_str(&m.flow),
            m.view.as_deref().map_or("null".to_string(), json_str),
            m.tick_rate,
            m.seed,
            m.cover.tick,
            self.replay_ticks,
            self.schema_json()
        )
    }

    /// Step parameters and their types, for building event controls.
    pub fn schema_json(&self) -> String {
        let params: Vec<String> = self
            .flow
            .step_params
            .iter()
            .zip(&self.flow.step_types)
            .map(|((name, optional), t)| {
                format!(
                    "{{\"name\":{},\"optional\":{optional},\"type\":{}}}",
                    json_str(name),
                    type_json(&self.program, t, 0)
                )
            })
            .collect();
        format!("[{}]", params.join(","))
    }

    /// Every source file, comments included: cartridges carry their full source.
    pub fn sources_json(&self) -> String {
        let items: Vec<String> = host::texts(&self.cart.sources)
            .iter()
            .map(|(p, t)| format!("{{\"path\":{},\"text\":{}}}", json_str(p), json_str(t)))
            .collect();
        format!("[{}]", items.join(","))
    }

    /// Advances the active timeline one tick, with its event for that tick if it has one.
    pub fn step(&mut self) -> Result<(), String> {
        let (program, flow) = (self.program.clone(), self.flow.clone());
        self.cur().step(&program, &flow)
    }

    /// Moves the active timeline to `tick`, replaying from the nearest checkpoint.
    pub fn seek(&mut self, tick: i64) -> Result<(), String> {
        let (program, flow) = (self.program.clone(), self.flow.clone());
        self.cur().seek(&program, &flow, tick)
    }

    /// Sets the event for the current tick. Changing the past rewrites this timeline's
    /// future; fork first to keep it.
    pub fn send(&mut self, text: &str) -> Result<String, String> {
        let args = host::parse_event(&self.program, &self.flow, text)?;
        let printed = pxvm::literal::print_args(&self.program, &args);
        let t = self.tick();
        let line = self.cur();
        line.events.retain(|k, _| *k < t);
        line.events.insert(t, args);
        line.checkpoints.retain(|c| c.tick() <= t);
        line.max_tick = t;
        Ok(printed)
    }

    /// Starts a new timeline from the active one's current tick and makes it active.
    pub fn fork(&mut self) -> Result<usize, String> {
        if self.timelines.len() >= MAX_TIMELINES {
            return Err(format!("at most {MAX_TIMELINES} timelines"));
        }
        let program = self.program.clone();
        let src = &self.timelines[self.active];
        let t = src.world.tick();
        let mut world = host::new_world(&program, &self.cart)?;
        world.restore(&src.world.snapshot());
        let line = Timeline {
            world,
            events: src
                .events
                .range(..t)
                .map(|(k, v)| (*k, v.clone()))
                .collect(),
            checkpoints: src
                .checkpoints
                .iter()
                .filter(|c| c.tick() <= t)
                .cloned()
                .collect(),
            log: src.log.iter().filter(|(k, _)| *k < t).cloned().collect(),
            max_tick: t,
            parent: Some((self.active, t)),
        };
        self.timelines.push(line);
        self.active = self.timelines.len() - 1;
        Ok(self.active)
    }

    pub fn select(&mut self, i: usize) -> Result<(), String> {
        if i >= self.timelines.len() {
            return Err("no such timeline".into());
        }
        self.active = i;
        Ok(())
    }

    pub fn timelines_json(&self) -> String {
        let items: Vec<String> = self
            .timelines
            .iter()
            .enumerate()
            .map(|(i, l)| {
                let parent = l.parent.map_or("null".into(), |(p, t)| {
                    format!("{{\"timeline\":{p},\"tick\":{t}}}")
                });
                format!(
                    "{{\"id\":{i},\"tick\":{},\"maxTick\":{},\"events\":{},\"parent\":{parent}}}",
                    l.world.tick(),
                    l.max_tick,
                    l.events.len()
                )
            })
            .collect();
        format!(
            "{{\"active\":{},\"timelines\":[{}]}}",
            self.active,
            items.join(",")
        )
    }

    /// Ticks that carry an event in the active timeline, with their text.
    pub fn events_json(&self) -> String {
        let items: Vec<String> = self.timelines[self.active]
            .events
            .iter()
            .map(|(t, args)| {
                format!(
                    "{{\"tick\":{t},\"text\":{}}}",
                    json_str(&pxvm::literal::print_args(&self.program, args))
                )
            })
            .collect();
        format!("[{}]", items.join(","))
    }

    /// The latest step output of the active timeline, printed.
    pub fn output_text(&self) -> String {
        self.timelines[self.active]
            .world
            .last_output()
            .map(|v| self.program.show(v))
            .unwrap_or_default()
    }

    /// Log lines from index `from` on, as a JSON array of strings.
    pub fn logs_json(&self, from: usize) -> String {
        let items: Vec<String> = self.timelines[self.active]
            .log
            .iter()
            .skip(from)
            .map(|(_, l)| json_str(l))
            .collect();
        format!("[{}]", items.join(","))
    }

    /// The scene of timeline `i` at its current tick.
    pub fn scene_of(&mut self, i: usize) -> Result<(Vec<u32>, String), String> {
        let view = self
            .cart
            .manifest
            .view
            .clone()
            .ok_or("this cartridge has no view")?;
        let entry = self.cart.manifest.entry.clone();
        let program = self.program.clone();
        let line = self.timelines.get_mut(i).ok_or("no such timeline")?;
        let value = line
            .world
            .view(&entry, &view)
            .map_err(|f| f.render(&program))?;
        let s = pxr::read_scene(&program, &value)?;
        Ok(pack(&s))
    }

    pub fn scene(&mut self) -> Result<(Vec<u32>, String), String> {
        self.scene_of(self.active)
    }

    /// Timeline `i` brought to the active timeline's tick, for side-by-side comparison.
    pub fn compare(&mut self, i: usize) -> Result<(Vec<u32>, String), String> {
        let t = self.tick();
        let (program, flow) = (self.program.clone(), self.flow.clone());
        self.timelines
            .get_mut(i)
            .ok_or("no such timeline")?
            .seek(&program, &flow, t)?;
        self.scene_of(i)
    }

    /// The cartridge with the active timeline recorded as its replay, up to its furthest tick.
    pub fn save(&mut self) -> Result<Vec<u8>, String> {
        let line = &self.timelines[self.active];
        let ticks = line.max_tick.max(line.world.tick());
        let r = host::record(&self.program, &self.cart, &line.events, ticks)?;
        let mut cart = self.cart.clone();
        cart.replay = Some(r.to_text().into_bytes());
        cart.signature = None;
        host::cartridge_png(&cart)
    }
}

/// A type as JSON for the player's event controls; deep or recursive types become "text".
fn type_json(program: &Program, t: &TypeDesc, depth: usize) -> String {
    if depth > 4 {
        return "{\"k\":\"text\"}".into();
    }
    let simple = |k: &str| format!("{{\"k\":\"{k}\"}}");
    match t {
        TypeDesc::Int => simple("int"),
        TypeDesc::Float => simple("float"),
        TypeDesc::Bool => simple("bool"),
        TypeDesc::Str => simple("string"),
        TypeDesc::Adt(OPTION, args) => format!(
            "{{\"k\":\"option\",\"t\":{}}}",
            type_json(program, &args[0], depth + 1)
        ),
        TypeDesc::Adt(id, args) if *id != RESULT => {
            let meta = &program.adts[*id as usize];
            let field = |(name, ty): (&String, &TypeDesc)| {
                format!(
                    "{{\"name\":{},\"type\":{}}}",
                    json_str(name),
                    type_json(program, &ty.subst(args), depth + 1)
                )
            };
            if meta.variants.is_empty() {
                let fields: Vec<String> = meta
                    .fields
                    .iter()
                    .zip(&meta.field_types)
                    .map(field)
                    .collect();
                format!(
                    "{{\"k\":\"record\",\"name\":{},\"fields\":[{}]}}",
                    json_str(&meta.name),
                    fields.join(",")
                )
            } else {
                let variants: Vec<String> = meta
                    .variants
                    .iter()
                    .zip(&meta.variant_types)
                    .map(|((name, names), types)| {
                        let fields: Vec<String> = names.iter().zip(types).map(field).collect();
                        format!(
                            "{{\"name\":{},\"fields\":[{}]}}",
                            json_str(name),
                            fields.join(",")
                        )
                    })
                    .collect();
                format!(
                    "{{\"k\":\"enum\",\"name\":{},\"variants\":[{}]}}",
                    json_str(&meta.name),
                    variants.join(",")
                )
            }
        }
        _ => simple("text"),
    }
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

fn text_out(f: impl FnOnce(&mut Session) -> Result<String, String>) -> i32 {
    with_session(|s| {
        set_out(f(s)?.into_bytes());
        Ok(())
    })
}

fn scene_out(r: Result<(Vec<u32>, String), String>) -> Result<(), String> {
    let (words, text) = r?;
    set_out(words.iter().flat_map(|w| w.to_le_bytes()).collect());
    OUT2.with(|o| *o.borrow_mut() = text.into_bytes());
    Ok(())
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

/// The second output: scene text as JSON, filled with each scene.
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

/// # Safety
/// `ptr` must point to `len` bytes of UTF-8 event text.
#[no_mangle]
pub unsafe extern "C" fn send_event(ptr: *const u8, len: usize) -> i32 {
    let text = String::from_utf8_lossy(std::slice::from_raw_parts(ptr, len)).into_owned();
    text_out(|s| s.send(&text))
}

#[no_mangle]
pub extern "C" fn info() -> i32 {
    text_out(|s| Ok(s.info_json()))
}

#[no_mangle]
pub extern "C" fn sources() -> i32 {
    text_out(|s| Ok(s.sources_json()))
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
    text_out(|s| Ok(s.output_text()))
}

#[no_mangle]
pub extern "C" fn logs(from: u32) -> i32 {
    text_out(|s| Ok(s.logs_json(from as usize)))
}

#[no_mangle]
pub extern "C" fn events() -> i32 {
    text_out(|s| Ok(s.events_json()))
}

#[no_mangle]
pub extern "C" fn timelines() -> i32 {
    text_out(|s| Ok(s.timelines_json()))
}

#[no_mangle]
pub extern "C" fn fork() -> i32 {
    text_out(|s| s.fork().map(|i| i.to_string()))
}

#[no_mangle]
pub extern "C" fn select_timeline(i: u32) -> i32 {
    with_session(|s| s.select(i as usize))
}

#[no_mangle]
pub extern "C" fn scene() -> i32 {
    with_session(|s| scene_out(s.scene()))
}

#[no_mangle]
pub extern "C" fn compare(i: u32) -> i32 {
    with_session(|s| scene_out(s.compare(i as usize)))
}

/// The sprite sheet: RGBA texels in the output buffer, and its size and named rectangles
/// as JSON in the second output. Fails when the cartridge has no sheet.
#[no_mangle]
pub extern "C" fn sprites() -> i32 {
    with_session(|s| {
        let sheet = host::sprites(&s.cart).ok_or("this cartridge has no sprites")?;
        set_out(sheet.rgba.iter().flatten().copied().collect());
        let rects: Vec<String> = sheet
            .rects
            .iter()
            .map(|(n, (x, y, w, h))| format!("{}:[{x},{y},{w},{h}]", json_str(n)))
            .collect();
        let json = format!(
            "{{\"width\":{},\"height\":{},\"rects\":{{{}}}}}",
            sheet.width,
            sheet.height,
            rects.join(",")
        );
        OUT2.with(|o| *o.borrow_mut() = json.into_bytes());
        Ok(())
    })
}

/// The cartridge PNG with the active timeline as its replay, in the output buffer.
#[no_mangle]
pub extern "C" fn save() -> i32 {
    with_session(|s| {
        set_out(s.save()?);
        Ok(())
    })
}
