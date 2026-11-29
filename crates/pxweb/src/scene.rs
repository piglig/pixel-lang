//! The packed scene format the player reads.

use pxr::{Camera, Corner, Effect, Shape};

use crate::{json_str, key_hash};

/// Words per mark in the packed scene.
pub const MARK_WORDS: usize = 23;
/// Words per effect in the packed scene.
pub const EFFECT_WORDS: usize = 9;
pub const SCENE_VERSION: u32 = 1;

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
            Shape::Sprite(name, s) => {
                text = texts.len() as u32;
                texts.push(name.clone());
                (4, [*s, 0.0, 0.0, 0.0])
            }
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
