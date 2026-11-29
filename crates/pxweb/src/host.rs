//! What every host does with a cartridge: build it, run it with events, record and verify
//! replays, render its cover and pack it. Shared by the `pixel` command and the player.

use std::collections::BTreeMap;
use std::rc::Rc;

use pxc::{Cartridge, Cover};
use pxvm::program::FlowMeta;
use pxvm::{Program, Value, World};

use crate::replay::{hex, Replay, HASH_EVERY};

pub type Events = BTreeMap<i64, Vec<Value>>;

pub fn texts(a: &pxc::Archive) -> BTreeMap<String, String> {
    a.files()
        .map(|(p, d)| (p.to_string(), String::from_utf8_lossy(d).into_owned()))
        .collect()
}

/// Checks the sources against the manifest and compiles them.
pub fn build(cart: &Cartridge) -> Result<Rc<Program>, String> {
    let m = &cart.manifest;
    let checked = pxl::check(&texts(&cart.sources));
    if !checked.ok() {
        return Err(checked.report());
    }
    let extra = checked.check_entry(&m.entry, &m.flow, m.view.as_deref());
    if !extra.is_empty() {
        return Err(extra
            .iter()
            .map(|d| checked.sources.render(d))
            .collect::<Vec<_>>()
            .join("\n"));
    }
    Ok(Rc::new(pxvm::compile::compile(&checked)?))
}

pub fn new_world(program: &Rc<Program>, cart: &Cartridge) -> Result<World, String> {
    let m = &cart.manifest;
    World::new(
        program.clone(),
        &m.entry,
        &m.flow,
        m.seed,
        texts(&cart.inputs),
    )
    .map_err(|f| f.render(program))
}

pub fn flow_meta<'p>(program: &'p Program, cart: &Cartridge) -> &'p FlowMeta {
    let m = &cart.manifest;
    program
        .flows
        .iter()
        .find(|f| f.module == m.entry && f.name == m.flow)
        .expect("checked entry flow")
}

/// Step arguments for `tick`: the recorded event, or no input.
pub fn args_for(flow: &FlowMeta, events: &Events, tick: i64) -> Result<Vec<Value>, String> {
    if let Some(args) = events.get(&tick) {
        return Ok(args.clone());
    }
    match flow.step_params.iter().find(|(_, optional)| !optional) {
        Some((name, _)) => Err(format!(
            "tick {tick} has no event, and step parameter {name} is not an Option"
        )),
        None => Ok(vec![Value::none(); flow.step_params.len()]),
    }
}

/// Reads event text for this flow's step parameters.
pub fn parse_event(program: &Program, flow: &FlowMeta, text: &str) -> Result<Vec<Value>, String> {
    pxvm::literal::parse_args(program, text, &flow.step_types)
}

pub fn parse_events(program: &Program, flow: &FlowMeta, replay: &Replay) -> Result<Events, String> {
    replay
        .events
        .iter()
        .map(|(t, text)| {
            parse_event(program, flow, text)
                .map(|v| (*t, v))
                .map_err(|e| format!("tick {t}: {e}"))
        })
        .collect()
}

/// A running hash over every tick: each step folds in the new state and output, so two
/// runs that differ anywhere along the way end with different traces.
#[derive(Clone)]
struct Trace([u8; 32]);

impl Trace {
    fn new() -> Trace {
        use sha2::Digest;
        Trace(sha2::Sha256::digest(b"pixellang trace 1").into())
    }

    fn fold(&mut self, world: &World) {
        use sha2::Digest;
        let mut h = sha2::Sha256::new();
        h.update(self.0);
        h.update(pxvm::value::digest(world.state()));
        h.update(world.random_state().to_le_bytes());
        h.update(pxvm::value::digest(
            world.last_output().unwrap_or(&Value::Unit),
        ));
        self.0 = h.finalize().into();
    }

    fn hex(&self) -> String {
        hex(&self.0)
    }
}

/// Runs `ticks` ticks from the start with `events` and records the replay, hashes included.
pub fn record(
    program: &Rc<Program>,
    cart: &Cartridge,
    events: &Events,
    ticks: i64,
) -> Result<Replay, String> {
    let flow = flow_meta(program, cart).clone();
    let mut world = new_world(program, cart)?;
    let mut replay = Replay::default();
    let mut trace = Trace::new();
    for (t, args) in events.range(..ticks) {
        replay
            .events
            .insert(*t, pxvm::literal::print_args(program, args));
    }
    while world.tick() < ticks {
        let args = args_for(&flow, events, world.tick())?;
        world.step(args).map_err(|f| f.render(program))?;
        trace.fold(&world);
        if world.tick() % HASH_EVERY == 0 && world.tick() < ticks {
            replay.hashes.push((world.tick(), trace.hex()));
        }
    }
    replay.end = Some((ticks, trace.hex()));
    Ok(replay)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Verified {
    pub ticks: i64,
    pub events: usize,
    pub hashes: usize,
}

/// Replays the cartridge's RPLY section and checks every recorded hash.
pub fn verify_replay(cart: &Cartridge) -> Result<Option<Verified>, String> {
    let Some(bytes) = &cart.replay else {
        return Ok(None);
    };
    let text = std::str::from_utf8(bytes).map_err(|_| "the replay is not UTF-8 text")?;
    let replay = Replay::parse(text)?;
    let Some((ticks, end_hash)) = replay.end.clone() else {
        return Err("the replay has no end line".into());
    };
    let program = build(cart)?;
    let flow = flow_meta(&program, cart).clone();
    let events = parse_events(&program, &flow, &replay)?;
    let mut world = new_world(&program, cart)?;
    let mut trace = Trace::new();
    let mut expected: BTreeMap<i64, &str> = replay
        .hashes
        .iter()
        .map(|(t, h)| (*t, h.as_str()))
        .collect();
    expected.insert(ticks, &end_hash);
    while world.tick() < ticks {
        let args = args_for(&flow, &events, world.tick())?;
        world
            .step(args)
            .map_err(|f| format!("tick {}: {}", world.tick(), f.render(&program)))?;
        trace.fold(&world);
        if let Some(h) = expected.get(&world.tick()) {
            if trace.hex() != *h {
                return Err(format!(
                    "the run diverges from the recording before tick {}",
                    world.tick()
                ));
            }
        }
    }
    Ok(Some(Verified {
        ticks,
        events: events.len(),
        hashes: expected.len(),
    }))
}

/// Runs `ticks` idle ticks and renders the manifest's view.
pub fn render_view(program: &Rc<Program>, cart: &Cartridge, ticks: u64) -> Result<Vec<u8>, String> {
    let m = &cart.manifest;
    let view = m.view.as_ref().ok_or("the manifest names no view")?;
    let mut world = new_world(program, cart)?;
    for _ in 0..ticks {
        world.step_idle().map_err(|f| f.render(program))?;
    }
    let value = world.view(&m.entry, view).map_err(|f| f.render(program))?;
    let scene = pxr::read_scene(program, &value).map_err(|e| format!("view {view}: {e}"))?;
    pxr::render(&scene, sprites(cart).as_ref()).map_err(|e| format!("rendering view {view}: {e}"))
}

/// The cartridge's sprite sheet as the renderer draws it.
pub fn sprites(cart: &Cartridge) -> Option<pxr::Sprites> {
    let s = cart.sprites.as_ref()?;
    let mut rgba = Vec::with_capacity(s.pixels.len());
    for y in 0..s.height {
        for x in 0..s.width {
            rgba.push(s.rgba(x, y));
        }
    }
    let rects = s
        .sprites
        .iter()
        .map(|r| (r.name.clone(), (r.x, r.y, r.w, r.h)))
        .collect();
    Some(pxr::Sprites {
        width: s.width,
        height: s.height,
        rgba,
        rects,
    })
}

/// The cover: the view at the cover tick with no input, or the solid colour without a view.
pub fn render_cover(program: &Rc<Program>, cart: &Cartridge) -> Result<Cover, String> {
    match cart.manifest.view {
        Some(_) => Ok(Cover::Pixels(render_view(
            program,
            cart,
            cart.manifest.cover.tick,
        )?)),
        None => Ok(Cover::Solid(
            cart.manifest.cover.rgb().map_err(|e| e.to_string())?,
        )),
    }
}

/// Builds, renders the cover and title row, and packs.
pub fn cartridge_png(cart: &Cartridge) -> Result<Vec<u8>, String> {
    let program = build(cart)?;
    let cover = render_cover(&program, cart)?;
    let title = pxr::title_row(
        &cart.manifest.title,
        &cart.manifest.author,
        pxc::image::TITLE_RGB,
    );
    pxc::pack_with_title(cart, &cover, Some(&title)).map_err(|e| e.to_string())
}
