//! Reference rasterizer: turns a view's Scene into pixels, identically on every machine.
//!
//! Only IEEE basic arithmetic, correctly rounded `sqrt` and the pure-Rust `libm` are
//! used, on one thread, in a fixed order: marks are drawn far to near, ties broken by
//! key. Shapes are signed distance fields in screen space, so fill, stroke and glow
//! share one code path. 3x3 supersampling smooths edges.

#[doc(hidden)]
pub mod font;

use pxvm::program::Program;
use pxvm::value::{Value, P3};

/// Output width and height in pixels.
pub const SIZE: usize = 640;
/// Samples per pixel along each axis.
const SS: usize = 3;
const W: usize = SIZE * SS;
pub const MAX_MARKS: usize = 20_000;
pub const MAX_LABELS: usize = 64;
pub const MAX_TEXT: usize = 256;
/// Samples the whole scene may touch before rendering gives up.
pub const MAX_WORK: u64 = 400_000_000;
/// Vertical field of view of the orbit camera, in degrees.
pub const ORBIT_FOV: f64 = 50.0;

type R<T> = Result<T, String>;
type Rgb = [f32; 3];

#[derive(Debug, Clone, PartialEq)]
pub enum Camera {
    Top {
        center: P3,
        height: f64,
    },
    /// Yaw and pitch in degrees; yaw 0 looks along -Z, pitch 90 looks straight down.
    Orbit {
        target: P3,
        distance: f64,
        yaw: f64,
        pitch: f64,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub enum Shape {
    Dot(f64),
    Box(P3),
    Capsule(f64, f64),
    Line(P3, f64),
    Sprite(String, f64),
    Glyph(String, f64),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Style {
    pub fill: Rgb,
    pub stroke: Option<Rgb>,
    pub glow: f64,
    pub opacity: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Mark {
    pub key: String,
    pub at: P3,
    pub heading: Option<P3>,
    pub shape: Shape,
    pub style: Style,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Corner {
    TopLeft,
    TopRight,
    BottomLeft,
    BottomRight,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Label {
    pub text: String,
    pub corner: Corner,
    pub size: f64,
}

/// A cartridge's sprite sheet in drawable form: RGBA texels and named rectangles.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Sprites {
    pub width: u16,
    pub height: u16,
    /// width x height texels, row-major.
    pub rgba: Vec<[u8; 4]>,
    /// name -> (x, y, w, h)
    pub rects: std::collections::BTreeMap<String, (u16, u16, u16, u16)>,
}

/// One-off visual effects. The reference rasterizer does not draw them; players animate them.
#[derive(Debug, Clone, PartialEq)]
pub enum Effect {
    Burst { at: P3, color: Rgb, count: i64 },
    Pulse { key: String },
    Ring { at: P3, color: Rgb },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Scene {
    pub camera: Camera,
    pub background: Rgb,
    pub marks: Vec<Mark>,
    pub labels: Vec<Label>,
    pub effects: Vec<Effect>,
}

pub const MAX_EFFECTS: usize = 256;

// ---- reading a Scene value ----

struct Reader<'p> {
    program: &'p Program,
}

impl<'p> Reader<'p> {
    fn field<'v>(&self, v: &'v Value, name: &str) -> R<&'v Value> {
        match v {
            Value::Record(r) => {
                let names = &self.program.adts[r.adt as usize].fields;
                let i = names
                    .iter()
                    .position(|n| n == name)
                    .ok_or_else(|| format!("missing field {name}"))?;
                Ok(&r.fields[i])
            }
            other => Err(format!(
                "expected a record with {name}, found {}",
                other.kind()
            )),
        }
    }

    fn variant<'v>(&self, v: &'v Value) -> R<(&'p str, &'v [Value])> {
        match v {
            Value::Variant(var) => Ok((
                self.program.adts[var.adt as usize].variants[var.tag as usize]
                    .0
                    .as_str(),
                &var.fields,
            )),
            other => Err(format!("expected an enum, found {}", other.kind())),
        }
    }

    fn float(&self, v: &Value) -> R<f64> {
        match v {
            Value::Float(f) => Ok(*f),
            Value::Int(i) => Ok(*i as f64),
            other => Err(format!("expected float64, found {}", other.kind())),
        }
    }

    fn text(&self, v: &Value) -> R<String> {
        match v {
            Value::Str(s) => {
                if s.chars().count() > MAX_TEXT {
                    return Err(format!("text longer than {MAX_TEXT} characters"));
                }
                Ok(s.to_string())
            }
            other => Err(format!("expected string, found {}", other.kind())),
        }
    }

    fn p3(&self, v: &Value) -> R<P3> {
        match v {
            Value::Point(p) | Value::Vec(p) => Ok(*p),
            other => Err(format!("expected Point3, found {}", other.kind())),
        }
    }

    fn color(&self, v: &Value) -> R<Rgb> {
        let c = |n: &str| -> R<f32> {
            match self.field(v, n)? {
                Value::Int(i) => Ok((*i).clamp(0, 255) as f32),
                other => Err(format!("expected int, found {}", other.kind())),
            }
        };
        Ok([c("r")?, c("g")?, c("b")?])
    }

    fn option<'v>(&self, v: &'v Value) -> R<Option<&'v Value>> {
        let (name, fields) = self.variant(v)?;
        Ok(if name == "Some" { fields.first() } else { None })
    }

    fn list<'v>(&self, v: &'v Value) -> R<&'v [Value]> {
        match v {
            Value::Array(a) => Ok(a),
            other => Err(format!("expected an array, found {}", other.kind())),
        }
    }

    fn scene(&self, v: &Value) -> R<Scene> {
        let (cam, f) = self.variant(self.field(v, "camera")?)?;
        let camera = match cam {
            "Top" => Camera::Top {
                center: self.p3(&f[0])?,
                height: self.float(&f[1])?,
            },
            "Orbit" => Camera::Orbit {
                target: self.p3(&f[0])?,
                distance: self.float(&f[1])?,
                yaw: self.float(&f[2])?,
                pitch: self.float(&f[3])?,
            },
            other => return Err(format!("unknown camera {other}")),
        };
        let marks = self.list(self.field(v, "marks")?)?;
        if marks.len() > MAX_MARKS {
            return Err(format!(
                "a scene may hold at most {MAX_MARKS} marks, this one has {}",
                marks.len()
            ));
        }
        let labels = self.list(self.field(v, "labels")?)?;
        if labels.len() > MAX_LABELS {
            return Err(format!("a scene may hold at most {MAX_LABELS} labels"));
        }
        Ok(Scene {
            camera,
            background: self.color(self.field(v, "background")?)?,
            marks: marks.iter().map(|m| self.mark(m)).collect::<R<_>>()?,
            labels: labels.iter().map(|l| self.label(l)).collect::<R<_>>()?,
            effects: {
                let effects = self.list(self.field(v, "effects")?)?;
                if effects.len() > MAX_EFFECTS {
                    return Err(format!("a scene may hold at most {MAX_EFFECTS} effects"));
                }
                effects.iter().map(|e| self.effect(e)).collect::<R<_>>()?
            },
        })
    }

    fn mark(&self, v: &Value) -> R<Mark> {
        let (shape, f) = self.variant(self.field(v, "shape")?)?;
        let shape = match shape {
            "Dot" => Shape::Dot(self.float(&f[0])?),
            "Box" => Shape::Box(self.p3(&f[0])?),
            "Capsule" => Shape::Capsule(self.float(&f[0])?, self.float(&f[1])?),
            "Line" => Shape::Line(self.p3(&f[0])?, self.float(&f[1])?),
            "Sprite" => Shape::Sprite(self.text(&f[0])?, self.float(&f[1])?),
            "Glyph" => Shape::Glyph(self.text(&f[0])?, self.float(&f[1])?),
            other => return Err(format!("unknown shape {other}")),
        };
        let style = self.field(v, "style")?;
        Ok(Mark {
            key: self.text(self.field(v, "key")?)?,
            at: self.p3(self.field(v, "at")?)?,
            heading: self
                .option(self.field(v, "heading")?)?
                .map(|h| self.p3(h))
                .transpose()?,
            shape,
            style: Style {
                fill: self.color(self.field(style, "fill")?)?,
                stroke: self
                    .option(self.field(style, "stroke")?)?
                    .map(|c| self.color(c))
                    .transpose()?,
                glow: self.float(self.field(style, "glow")?)?.clamp(0.0, 1.0),
                opacity: self.float(self.field(style, "opacity")?)?.clamp(0.0, 1.0),
            },
        })
    }

    fn effect(&self, v: &Value) -> R<Effect> {
        let (name, f) = self.variant(v)?;
        Ok(match name {
            "Burst" => Effect::Burst {
                at: self.p3(&f[0])?,
                color: self.color(&f[1])?,
                count: match &f[2] {
                    Value::Int(i) => (*i).clamp(0, 256),
                    other => return Err(format!("expected int, found {}", other.kind())),
                },
            },
            "Pulse" => Effect::Pulse {
                key: self.text(&f[0])?,
            },
            "Ring" => Effect::Ring {
                at: self.p3(&f[0])?,
                color: self.color(&f[1])?,
            },
            other => return Err(format!("unknown effect {other}")),
        })
    }

    fn label(&self, v: &Value) -> R<Label> {
        let (corner, _) = self.variant(self.field(v, "corner")?)?;
        let corner = match corner {
            "TopLeft" => Corner::TopLeft,
            "TopRight" => Corner::TopRight,
            "BottomLeft" => Corner::BottomLeft,
            _ => Corner::BottomRight,
        };
        let size = match self.field(v, "size")? {
            Value::Int(i) => (*i).clamp(8, 64) as f64,
            other => return Err(format!("expected int, found {}", other.kind())),
        };
        Ok(Label {
            text: self.text(self.field(v, "text")?)?,
            corner,
            size,
        })
    }
}

/// Reads a `Scene` value produced by a view of `program`.
pub fn read_scene(program: &Program, v: &Value) -> R<Scene> {
    Reader { program }.scene(v)
}

// ---- projection ----

fn sub(a: P3, b: P3) -> P3 {
    P3 {
        x: a.x - b.x,
        y: a.y - b.y,
        z: a.z - b.z,
    }
}

fn dot(a: P3, b: P3) -> f64 {
    a.x * b.x + a.y * b.y + a.z * b.z
}

fn cross(a: P3, b: P3) -> P3 {
    P3 {
        x: a.y * b.z - a.z * b.y,
        y: a.z * b.x - a.x * b.z,
        z: a.x * b.y - a.y * b.x,
    }
}

fn norm(a: P3) -> Option<P3> {
    let l = dot(a, a).sqrt();
    (l > 1e-12 && l.is_finite()).then(|| P3 {
        x: a.x / l,
        y: a.y / l,
        z: a.z / l,
    })
}

enum Proj {
    Ortho {
        center: P3,
        scale: f64,
    },
    Persp {
        eye: P3,
        right: P3,
        up: P3,
        fwd: P3,
        focal: f64,
    },
}

impl Proj {
    fn new(camera: &Camera) -> R<Proj> {
        let half = SIZE as f64 / 2.0;
        match *camera {
            Camera::Top { center, height } => {
                if !(height > 0.0 && height.is_finite()) {
                    return Err("the Top camera height must be positive".into());
                }
                Ok(Proj::Ortho {
                    center,
                    scale: SIZE as f64 / height,
                })
            }
            Camera::Orbit {
                target,
                distance,
                yaw,
                pitch,
            } => {
                if !(distance > 0.0 && distance.is_finite()) {
                    return Err("the Orbit camera distance must be positive".into());
                }
                let (y, p) = (yaw.to_radians(), pitch.clamp(-89.9, 89.9).to_radians());
                let offset = P3 {
                    x: libm::cos(p) * libm::sin(y),
                    y: libm::sin(p),
                    z: libm::cos(p) * libm::cos(y),
                };
                let eye = P3 {
                    x: target.x + distance * offset.x,
                    y: target.y + distance * offset.y,
                    z: target.z + distance * offset.z,
                };
                let fwd = norm(sub(target, eye)).ok_or("degenerate camera")?;
                let right = norm(cross(
                    fwd,
                    P3 {
                        x: 0.0,
                        y: 1.0,
                        z: 0.0,
                    },
                ))
                .ok_or("degenerate camera")?;
                let up = cross(right, fwd);
                let focal = half / libm::tan(ORBIT_FOV.to_radians() / 2.0);
                Ok(Proj::Persp {
                    eye,
                    right,
                    up,
                    fwd,
                    focal,
                })
            }
        }
    }

    /// Screen position in output pixels, depth (larger is farther) and pixels per world unit.
    fn project(&self, p: P3) -> Option<(f64, f64, f64, f64)> {
        let half = SIZE as f64 / 2.0;
        let r = match *self {
            Proj::Ortho { center, scale } => Some((
                half + (p.x - center.x) * scale,
                half + (p.z - center.z) * scale,
                -p.y,
                scale,
            )),
            Proj::Persp {
                eye,
                right,
                up,
                fwd,
                focal,
            } => {
                let v = sub(p, eye);
                let z = dot(v, fwd);
                if z < 1e-3 {
                    return None;
                }
                let k = focal / z;
                Some((half + dot(v, right) * k, half - dot(v, up) * k, z, k))
            }
        };
        r.filter(|(x, y, d, s)| x.is_finite() && y.is_finite() && d.is_finite() && s.is_finite())
    }
}

// ---- primitives ----

#[derive(Debug, Clone)]
enum Prim {
    Circle {
        c: (f64, f64),
        r: f64,
    },
    /// A segment with round caps of radius r.
    Segment {
        a: (f64, f64),
        b: (f64, f64),
        r: f64,
    },
    /// A convex polygon, counter-clockwise or clockwise.
    Polygon(Vec<(f64, f64)>),
}

fn seg_dist(p: (f64, f64), a: (f64, f64), b: (f64, f64)) -> f64 {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    let len2 = dx * dx + dy * dy;
    let t = if len2 > 0.0 {
        (((p.0 - a.0) * dx + (p.1 - a.1) * dy) / len2).clamp(0.0, 1.0)
    } else {
        0.0
    };
    let (qx, qy) = (a.0 + t * dx - p.0, a.1 + t * dy - p.1);
    (qx * qx + qy * qy).sqrt()
}

impl Prim {
    /// Signed distance in output pixels: negative inside.
    fn sdf(&self, p: (f64, f64)) -> f64 {
        match self {
            Prim::Circle { c, r } => {
                ((p.0 - c.0) * (p.0 - c.0) + (p.1 - c.1) * (p.1 - c.1)).sqrt() - r
            }
            Prim::Segment { a, b, r } => seg_dist(p, *a, *b) - r,
            Prim::Polygon(pts) => {
                let n = pts.len();
                let mut d = f64::INFINITY;
                let mut sign = 0i32;
                let mut inside = true;
                for i in 0..n {
                    let (a, b) = (pts[i], pts[(i + 1) % n]);
                    d = d.min(seg_dist(p, a, b));
                    let c = (b.0 - a.0) * (p.1 - a.1) - (b.1 - a.1) * (p.0 - a.0);
                    let s = if c > 0.0 {
                        1
                    } else if c < 0.0 {
                        -1
                    } else {
                        0
                    };
                    if s != 0 {
                        if sign == 0 {
                            sign = s;
                        } else if s != sign {
                            inside = false;
                        }
                    }
                }
                if inside {
                    -d
                } else {
                    d
                }
            }
        }
    }

    fn bounds(&self) -> (f64, f64, f64, f64) {
        match self {
            Prim::Circle { c, r } => (c.0 - r, c.1 - r, c.0 + r, c.1 + r),
            Prim::Segment { a, b, r } => (
                a.0.min(b.0) - r,
                a.1.min(b.1) - r,
                a.0.max(b.0) + r,
                a.1.max(b.1) + r,
            ),
            Prim::Polygon(pts) => pts.iter().fold(
                (
                    f64::INFINITY,
                    f64::INFINITY,
                    f64::NEG_INFINITY,
                    f64::NEG_INFINITY,
                ),
                |b, p| (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1)),
            ),
        }
    }

    /// Characteristic size in pixels, for scaling the glow.
    fn size(&self) -> f64 {
        let (x0, y0, x1, y1) = self.bounds();
        ((x1 - x0) * (x1 - x0) + (y1 - y0) * (y1 - y0)).sqrt() / 2.0
    }
}

/// Convex hull of points (monotone chain), for projected boxes.
fn hull(mut pts: Vec<(f64, f64)>) -> Vec<(f64, f64)> {
    pts.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)));
    pts.dedup();
    if pts.len() < 3 {
        return pts;
    }
    let turn = |o: (f64, f64), a: (f64, f64), b: (f64, f64)| {
        (a.0 - o.0) * (b.1 - o.1) - (a.1 - o.1) * (b.0 - o.0)
    };
    let mut lower: Vec<(f64, f64)> = Vec::new();
    for &p in &pts {
        while lower.len() >= 2 && turn(lower[lower.len() - 2], lower[lower.len() - 1], p) <= 0.0 {
            lower.pop();
        }
        lower.push(p);
    }
    let mut upper: Vec<(f64, f64)> = Vec::new();
    for &p in pts.iter().rev() {
        while upper.len() >= 2 && turn(upper[upper.len() - 2], upper[upper.len() - 1], p) <= 0.0 {
            upper.pop();
        }
        upper.push(p);
    }
    lower.pop();
    upper.pop();
    lower.extend(upper);
    lower
}

// ---- canvas ----

struct Canvas {
    buf: Vec<f32>,
    work: u64,
}

impl Canvas {
    fn new(bg: Rgb) -> Canvas {
        let mut buf = Vec::with_capacity(W * W * 3);
        for _ in 0..W * W {
            buf.extend_from_slice(&bg);
        }
        Canvas { buf, work: 0 }
    }

    fn blend(&mut self, i: usize, c: Rgb, a: f32) {
        let px = &mut self.buf[i * 3..i * 3 + 3];
        for k in 0..3 {
            px[k] = px[k] * (1.0 - a) + c[k] * a;
        }
    }

    fn add(&mut self, i: usize, c: Rgb, a: f32) {
        let px = &mut self.buf[i * 3..i * 3 + 3];
        for k in 0..3 {
            px[k] = (px[k] + c[k] * a).min(255.0);
        }
    }

    /// Sample rows and columns covering `bounds` (in output pixels), clipped to the canvas.
    fn range(&mut self, b: (f64, f64, f64, f64)) -> R<Option<(usize, usize, usize, usize)>> {
        let ss = SS as f64;
        let clip = |v: f64| (v * ss).floor().clamp(0.0, W as f64) as usize;
        if !(b.0.is_finite() && b.1.is_finite() && b.2.is_finite() && b.3.is_finite()) {
            return Ok(None);
        }
        let (x0, y0, x1, y1) = (clip(b.0), clip(b.1), clip(b.2 + 1.0), clip(b.3 + 1.0));
        if x0 >= x1 || y0 >= y1 {
            return Ok(None);
        }
        self.work += ((x1 - x0) * (y1 - y0)) as u64;
        if self.work > MAX_WORK {
            return Err(
                "the scene covers too much area to render; use fewer or smaller marks".into(),
            );
        }
        Ok(Some((x0, y0, x1, y1)))
    }

    fn draw(&mut self, prim: &Prim, style: &Style) -> R<()> {
        let glow = if style.glow > 0.0 {
            style.glow * 2.0 * prim.size().max(6.0)
        } else {
            0.0
        };
        let margin = glow.max(1.0);
        let (bx0, by0, bx1, by1) = prim.bounds();
        let Some((x0, y0, x1, y1)) =
            self.range((bx0 - margin, by0 - margin, bx1 + margin, by1 + margin))?
        else {
            return Ok(());
        };
        let alpha = style.opacity as f32;
        let ss = SS as f64;
        for sy in y0..y1 {
            for sx in x0..x1 {
                let p = ((sx as f64 + 0.5) / ss, (sy as f64 + 0.5) / ss);
                let d = prim.sdf(p);
                let i = sy * W + sx;
                if d <= 0.0 {
                    self.blend(i, style.fill, alpha);
                    if let Some(stroke) = style.stroke {
                        if d > -1.5 {
                            self.blend(i, stroke, alpha);
                        }
                    }
                } else if glow > 0.0 && d < glow {
                    let k = 1.0 - d / glow;
                    self.add(i, style.fill, (style.glow * 0.55 * k * k) as f32 * alpha);
                }
            }
        }
        Ok(())
    }

    /// Bitmap text with its top-left corner at `(x, y)` in output pixels, `px` pixels tall.
    fn text(&mut self, text: &str, x: f64, y: f64, px: f64, color: Rgb, alpha: f32) -> R<()> {
        let cell = px / font::HEIGHT as f64;
        let glyphs: Vec<font::Glyph> = text.chars().map(font::glyph).collect();
        // Left edge of each glyph, in font pixels.
        let mut starts = Vec::with_capacity(glyphs.len());
        let mut total = 0usize;
        for g in &glyphs {
            starts.push(total);
            total += g.width;
        }
        let Some((x0, y0, x1, y1)) = self.range((x, y, x + total as f64 * cell, y + px))? else {
            return Ok(());
        };
        let ss = SS as f64;
        for sy in y0..y1 {
            let v = ((sy as f64 + 0.5) / ss - y) / cell;
            if !(0.0..font::HEIGHT as f64).contains(&v) {
                continue;
            }
            for sx in x0..x1 {
                let u = ((sx as f64 + 0.5) / ss - x) / cell;
                if u < 0.0 || u >= total as f64 {
                    continue;
                }
                let col = u.floor() as usize;
                let i = starts.partition_point(|&s| s <= col) - 1;
                if glyphs[i].on(col - starts[i], v.floor() as usize) {
                    self.blend(sy * W + sx, color, alpha);
                }
            }
        }
        Ok(())
    }

    /// A sprite: its texels scaled to `px` output pixels each, centred on `c`, its +x axis
    /// along `dir`. Nearest-neighbour sampling keeps pixel art crisp.
    fn sprite(
        &mut self,
        sheet: &Sprites,
        (rx, ry, rw, rh): (u16, u16, u16, u16),
        c: (f64, f64),
        px: f64,
        dir: (f64, f64),
        alpha: f32,
    ) -> R<()> {
        let (hx, hy) = (rw as f64 * px / 2.0, rh as f64 * px / 2.0);
        if !(hx > 0.0 && hy > 0.0) {
            return Ok(());
        }
        let perp = (-dir.1, dir.0);
        let corner = |lx: f64, ly: f64| {
            (
                c.0 + dir.0 * lx + perp.0 * ly,
                c.1 + dir.1 * lx + perp.1 * ly,
            )
        };
        let pts = [
            corner(-hx, -hy),
            corner(hx, -hy),
            corner(hx, hy),
            corner(-hx, hy),
        ];
        let b = pts.iter().fold(
            (
                f64::INFINITY,
                f64::INFINITY,
                f64::NEG_INFINITY,
                f64::NEG_INFINITY,
            ),
            |b, p| (b.0.min(p.0), b.1.min(p.1), b.2.max(p.0), b.3.max(p.1)),
        );
        let Some((x0, y0, x1, y1)) = self.range(b)? else {
            return Ok(());
        };
        let ss = SS as f64;
        for sy in y0..y1 {
            for sx in x0..x1 {
                let (px_, py_) = ((sx as f64 + 0.5) / ss - c.0, (sy as f64 + 0.5) / ss - c.1);
                let (lx, ly) = (px_ * dir.0 + py_ * dir.1, px_ * perp.0 + py_ * perp.1);
                if lx.abs() >= hx || ly.abs() >= hy {
                    continue;
                }
                let tx = (((lx + hx) / (2.0 * hx) * rw as f64).floor() as u16).min(rw - 1);
                let ty = (((ly + hy) / (2.0 * hy) * rh as f64).floor() as u16).min(rh - 1);
                let [r, g, bl, a] =
                    sheet.rgba[(ry + ty) as usize * sheet.width as usize + (rx + tx) as usize];
                if a > 0 {
                    self.blend(
                        sy * W + sx,
                        [r as f32, g as f32, bl as f32],
                        a as f32 / 255.0 * alpha,
                    );
                }
            }
        }
        Ok(())
    }

    fn finish(&self) -> Vec<u8> {
        let mut out = vec![0u8; SIZE * SIZE * 3];
        let norm = 1.0 / (SS * SS) as f32;
        for y in 0..SIZE {
            for x in 0..SIZE {
                for k in 0..3 {
                    let mut sum = 0.0f32;
                    for dy in 0..SS {
                        for dx in 0..SS {
                            sum += self.buf[((y * SS + dy) * W + x * SS + dx) * 3 + k];
                        }
                    }
                    out[(y * SIZE + x) * 3 + k] =
                        (sum * norm + 0.5).floor().clamp(0.0, 255.0) as u8;
                }
            }
        }
        out
    }
}

/// Renders a scene to SIZE x SIZE RGB bytes, row-major. `sprites` is the cartridge's sheet.
pub fn render(scene: &Scene, sprites: Option<&Sprites>) -> R<Vec<u8>> {
    let proj = Proj::new(&scene.camera)?;
    let mut canvas = Canvas::new(scene.background);
    // Far to near; equal depths in key order, so the result never depends on list order alone.
    let mut order: Vec<(f64, &Mark)> = scene
        .marks
        .iter()
        .filter_map(|m| proj.project(m.at).map(|(_, _, d, _)| (d, m)))
        .collect();
    order.sort_by(|a, b| b.0.total_cmp(&a.0).then_with(|| a.1.key.cmp(&b.1.key)));
    for (_, m) in order {
        draw_mark(&mut canvas, &proj, m, sprites)?;
    }
    for corner in [
        Corner::TopLeft,
        Corner::TopRight,
        Corner::BottomLeft,
        Corner::BottomRight,
    ] {
        let mut y = 0.0;
        for l in scene.labels.iter().filter(|l| l.corner == corner) {
            let w = font::width(&l.text) as f64 * l.size / font::HEIGHT as f64;
            let margin = 14.0;
            let lx = match corner {
                Corner::TopLeft | Corner::BottomLeft => margin,
                _ => SIZE as f64 - margin - w,
            };
            let ly = match corner {
                Corner::TopLeft | Corner::TopRight => margin + y,
                _ => SIZE as f64 - margin - l.size - y,
            };
            canvas.text(&l.text, lx + 1.0, ly + 1.0, l.size, [0.0, 0.0, 0.0], 0.6)?;
            canvas.text(&l.text, lx, ly, l.size, [232.0, 240.0, 238.0], 1.0)?;
            y += l.size + 6.0;
        }
    }
    Ok(canvas.finish())
}

fn draw_mark(canvas: &mut Canvas, proj: &Proj, m: &Mark, sprites: Option<&Sprites>) -> R<()> {
    let Some((x, y, _, scale)) = proj.project(m.at) else {
        return Ok(());
    };
    let screen = |p: P3| proj.project(p).map(|(x, y, _, _)| (x, y));
    let positive = |v: f64| if v.is_finite() { v.max(0.0) } else { 0.0 };
    let prim = match &m.shape {
        Shape::Sprite(name, k) => {
            let dir = m
                .heading
                .and_then(|h| {
                    let tip = screen(P3 {
                        x: m.at.x + h.x,
                        y: m.at.y + h.y,
                        z: m.at.z + h.z,
                    })?;
                    let (dx, dy) = (tip.0 - x, tip.1 - y);
                    let l = (dx * dx + dy * dy).sqrt();
                    (l > 1e-9).then(|| (dx / l, dy / l))
                })
                .unwrap_or((1.0, 0.0));
            return match sprites.and_then(|s| s.rects.get(name).map(|r| (s, *r))) {
                Some((sheet, rect)) => canvas.sprite(
                    sheet,
                    rect,
                    (x, y),
                    positive(*k) * scale,
                    dir,
                    m.style.opacity as f32,
                ),
                // A name the sheet lacks shows as a magenta square, so the mistake is visible.
                None => {
                    let h = 6.0;
                    let square = Prim::Polygon(vec![
                        (x - h, y - h),
                        (x + h, y - h),
                        (x + h, y + h),
                        (x - h, y + h),
                    ]);
                    canvas.draw(
                        &square,
                        &Style {
                            fill: [255.0, 0.0, 255.0],
                            stroke: Some([20.0, 0.0, 20.0]),
                            glow: 0.0,
                            opacity: 1.0,
                        },
                    )
                }
            };
        }
        Shape::Dot(r) => Prim::Circle {
            c: (x, y),
            r: positive(*r) * scale,
        },
        Shape::Capsule(r, len) => {
            let dir = m.heading.and_then(|h| {
                let tip = screen(P3 {
                    x: m.at.x + h.x,
                    y: m.at.y + h.y,
                    z: m.at.z + h.z,
                })?;
                let (dx, dy) = (tip.0 - x, tip.1 - y);
                let l = (dx * dx + dy * dy).sqrt();
                (l > 1e-9).then(|| (dx / l, dy / l))
            });
            let (dx, dy) = dir.unwrap_or((1.0, 0.0));
            let half = positive(*len) * scale / 2.0;
            Prim::Segment {
                a: (x - dx * half, y - dy * half),
                b: (x + dx * half, y + dy * half),
                r: positive(*r) * scale,
            }
        }
        Shape::Line(to, width) => match screen(*to) {
            Some(b) => Prim::Segment {
                a: (x, y),
                b,
                r: (positive(*width) * scale / 2.0).max(0.5),
            },
            None => return Ok(()),
        },
        Shape::Box(size) => {
            let (hx, hy, hz) = (
                positive(size.x) / 2.0,
                positive(size.y) / 2.0,
                positive(size.z) / 2.0,
            );
            let mut pts = Vec::with_capacity(8);
            for sx in [-1.0, 1.0] {
                for sy in [-1.0, 1.0] {
                    for sz in [-1.0, 1.0] {
                        match screen(P3 {
                            x: m.at.x + sx * hx,
                            y: m.at.y + sy * hy,
                            z: m.at.z + sz * hz,
                        }) {
                            Some(p) => pts.push(p),
                            None => return Ok(()),
                        }
                    }
                }
            }
            Prim::Polygon(hull(pts))
        }
        Shape::Glyph(text, size) => {
            let px = positive(*size) * scale;
            let w = font::width(text) as f64 * px / font::HEIGHT as f64;
            return canvas.text(
                text,
                x - w / 2.0,
                y - px / 2.0,
                px,
                m.style.fill,
                m.style.opacity as f32,
            );
        }
    };
    if let Prim::Polygon(p) = &prim {
        if p.len() < 3 {
            return Ok(());
        }
    }
    canvas.draw(&prim, &m.style)
}

/// The 640x32 title row of a cartridge: title in faux bold, then author in a quieter
/// colour. Any language in the Basic Multilingual Plane renders.
pub fn title_row(title: &str, author: &str, background: [u8; 3]) -> Vec<u8> {
    const H: usize = 32;
    const TOP: usize = (H - font::HEIGHT) / 2;
    let mut out = Vec::with_capacity(SIZE * H * 3);
    for _ in 0..SIZE * H {
        out.extend_from_slice(&background);
    }
    let mut put = |text: &str, color: [u8; 3], bold: bool, x: &mut usize| {
        for ch in text.chars() {
            let g = font::glyph(ch);
            if *x + g.width + 1 > SIZE - 12 {
                return;
            }
            for row in 0..font::HEIGHT {
                for col in 0..g.width {
                    if g.on(col, row) {
                        for dx in 0..=bold as usize {
                            let i = ((TOP + row) * SIZE + *x + col + dx) * 3;
                            out[i..i + 3].copy_from_slice(&color);
                        }
                    }
                }
            }
            *x += g.width + bold as usize;
        }
    };
    let mut x = 12usize;
    put(title, [232, 240, 238], true, &mut x);
    if !author.is_empty() {
        x += 12;
        put(author, [130, 152, 150], false, &mut x);
    }
    out
}
