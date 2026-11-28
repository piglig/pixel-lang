//! Built-in functions and methods. Every result is the same on every platform:
//! transcendental functions come from the pure-Rust `libm`, never the system library.

use std::rc::Rc;

use crate::program::{Builtin, Method, Program};
use crate::space::{dist2, Space};
use crate::value::{format_float, Value, P3};
use crate::vm::{compare, finite, Env};

type R<T> = Result<T, String>;

/// Largest array `range` may build.
pub const MAX_RANGE: i64 = 10_000_000;

fn int(v: &Value) -> R<i64> {
    match v {
        Value::Int(i) => Ok(*i),
        other => Err(format!("internal: expected int, found {}", other.kind())),
    }
}

fn float(v: &Value) -> R<f64> {
    match v {
        Value::Float(f) => Ok(*f),
        other => Err(format!(
            "internal: expected float64, found {}",
            other.kind()
        )),
    }
}

fn string(v: &Value) -> R<Rc<str>> {
    match v {
        Value::Str(s) => Ok(s.clone()),
        other => Err(format!("internal: expected string, found {}", other.kind())),
    }
}

fn key(v: &Value) -> R<Rc<str>> {
    match v {
        Value::Str(s) | Value::EntityId(s) | Value::LinkId(s) => Ok(s.clone()),
        other => Err(format!("internal: expected an id, found {}", other.kind())),
    }
}

fn point(v: &Value) -> R<P3> {
    match v {
        Value::Point(p) | Value::Vec(p) => Ok(*p),
        other => Err(format!("internal: expected Point3, found {}", other.kind())),
    }
}

fn math(f: fn(f64) -> f64, args: &[Value]) -> R<Value> {
    Ok(Value::Float(finite(f(float(&args[0])?))?))
}

/// splitmix64: small state, good statistical quality, identical everywhere.
pub fn rng_next(state: &mut u64) -> u64 {
    *state = state.wrapping_add(0x9E37_79B9_7F4A_7C15);
    let mut z = *state;
    z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
    z ^ (z >> 31)
}

pub fn call(program: &Program, b: Builtin, args: &[Value], env: &mut Env) -> R<Value> {
    use Builtin::*;
    Ok(match b {
        Len => Value::Int(match &args[0] {
            Value::Array(a) => a.len() as i64,
            Value::Map(m) => m.len() as i64,
            Value::Str(s) => s.chars().count() as i64,
            other => return Err(format!("internal: len of {}", other.kind())),
        }),
        Str => Value::str(&match &args[0] {
            Value::Int(i) => i.to_string(),
            Value::Float(f) => format_float(*f),
            Value::Bool(b) => b.to_string(),
            Value::Str(s) => s.to_string(),
            other => return Err(format!("internal: string of {}", other.kind())),
        }),
        Int => {
            let t = float(&args[0])?.trunc();
            if !(-9.223_372_036_854_776e18..9.223_372_036_854_776e18).contains(&t) {
                return Err(format!("{t} does not fit in int"));
            }
            Value::Int(t as i64)
        }
        Float => Value::Float(int(&args[0])? as f64),
        Abs => match &args[0] {
            Value::Int(i) => Value::Int(i.checked_abs().ok_or("integer overflow")?),
            Value::Float(f) => Value::Float(f.abs()),
            other => return Err(format!("internal: abs of {}", other.kind())),
        },
        Min | Max => {
            let less = compare(&args[0], &args[1])?.is_lt();
            let first = if b == Min {
                less || compare(&args[0], &args[1])?.is_eq()
            } else {
                !less
            };
            if first {
                args[0].clone()
            } else {
                args[1].clone()
            }
        }
        Clamp => {
            if compare(&args[1], &args[2])?.is_gt() {
                return Err("clamp: the lower bound is above the upper bound".into());
            }
            if compare(&args[0], &args[1])?.is_lt() {
                args[1].clone()
            } else if compare(&args[0], &args[2])?.is_gt() {
                args[2].clone()
            } else {
                args[0].clone()
            }
        }
        Sqrt => math(f64::sqrt, args)?,
        Sin => math(libm::sin, args)?,
        Cos => math(libm::cos, args)?,
        Exp => math(libm::exp, args)?,
        Ln => math(libm::log, args)?,
        Floor => math(f64::floor, args)?,
        Ceil => math(f64::ceil, args)?,
        Round => math(f64::round, args)?,
        Atan2 => Value::Float(finite(libm::atan2(float(&args[0])?, float(&args[1])?))?),
        Range => {
            let (a, b) = (int(&args[0])?, int(&args[1])?);
            if b.saturating_sub(a) > MAX_RANGE {
                return Err(format!("range of more than {MAX_RANGE} values"));
            }
            Value::Array(Rc::new((a..b.max(a)).map(Value::Int).collect()))
        }
        Assert => {
            if !matches!(args[0], Value::Bool(true)) {
                return Err(format!("assertion failed: {}", string(&args[1])?));
            }
            Value::Unit
        }
        Log => {
            let text = match &args[0] {
                Value::Str(s) => s.to_string(),
                other => program.show(other),
            };
            env.log.push(format!("tick {}: {text}", env.tick));
            Value::Unit
        }
        InputText => match env.inputs.get(&*string(&args[0])?) {
            Some(t) => Value::some(Value::str(t)),
            None => Value::none(),
        },
        Split => {
            let (s, sep) = (string(&args[0])?, string(&args[1])?);
            if sep.is_empty() {
                return Err("split: the separator is empty".into());
            }
            Value::Array(Rc::new(s.split(&*sep).map(Value::str).collect()))
        }
        Trim => Value::str(string(&args[0])?.trim()),
        ParseInt => match string(&args[0])?.trim().parse::<i64>() {
            Ok(i) => Value::some(Value::Int(i)),
            Err(_) => Value::none(),
        },
        ParseFloat => match string(&args[0])?.trim().parse::<f64>() {
            Ok(f) if f.is_finite() => Value::some(Value::Float(f)),
            _ => Value::none(),
        },
        Seed => Value::Int(env.seed),
        RngNew => {
            let mut state = int(&args[0])? as u64;
            rng_next(&mut state);
            Value::Rng(state)
        }
        SpaceNew => Value::Space(Rc::new(Space::default())),
    })
}

fn opt(v: Option<Value>) -> Value {
    v.map_or_else(Value::none, Value::some)
}

pub fn method(m: Method, recv: Value, args: &[Value]) -> R<Value> {
    use Method::*;
    if let Value::Space(mut space) = recv {
        let a = args;
        let update = |space: &mut Rc<Space>, f: &dyn Fn(&mut Space) -> R<()>| -> R<()> {
            f(Rc::make_mut(space))
        };
        return Ok(match m {
            Insert => {
                let (k, at) = (string(&a[0])?, point(&a[1])?);
                update(&mut space, &|s| s.insert(k.clone(), at, a[2].clone()))?;
                Value::Space(space)
            }
            Move => {
                let (id, at) = (key(&a[0])?, point(&a[1])?);
                update(&mut space, &|s| s.move_to(&id, at))?;
                Value::Space(space)
            }
            SetPayload => {
                let id = key(&a[0])?;
                update(&mut space, &|s| s.set_payload(&id, a[1].clone()))?;
                Value::Space(space)
            }
            Remove => {
                let id = key(&a[0])?;
                update(&mut space, &|s| s.remove(&id))?;
                Value::Space(space)
            }
            Connect => {
                let (k, from, to) = (string(&a[0])?, key(&a[1])?, key(&a[2])?);
                update(&mut space, &|s| {
                    s.connect(k.clone(), from.clone(), to.clone(), a[3].clone())
                })?;
                Value::Space(space)
            }
            Disconnect => {
                let id = key(&a[0])?;
                update(&mut space, &|s| s.disconnect(&id))?;
                Value::Space(space)
            }
            SetLinkPayload => {
                let id = key(&a[0])?;
                update(&mut space, &|s| s.set_link_payload(&id, a[1].clone()))?;
                Value::Space(space)
            }
            EntityId => Value::EntityId(string(&a[0])?),
            LinkId => Value::LinkId(string(&a[0])?),
            Get => opt(space.entity_value(&key(&a[0])?)),
            Require => {
                let id = key(&a[0])?;
                space
                    .entity_value(&id)
                    .ok_or_else(|| format!("no entity {:?} in this snapshot", &*id))?
            }
            GetLink => opt(space.link_value(&key(&a[0])?)),
            RequireLink => {
                let id = key(&a[0])?;
                space
                    .link_value(&id)
                    .ok_or_else(|| format!("no link {:?} in this snapshot", &*id))?
            }
            Neighbors => Value::Array(Rc::new(space.neighbors(&key(&a[0])?, float(&a[1])?)?)),
            Outgoing => {
                let id = key(&a[0])?;
                Value::Array(Rc::new(space.links_where(|l| l.source == id)))
            }
            Incoming => {
                let id = key(&a[0])?;
                Value::Array(Rc::new(space.links_where(|l| l.target == id)))
            }
            Entities => Value::Array(Rc::new(space.entities_array())),
            Links => Value::Array(Rc::new(space.links_where(|_| true))),
            Size => Value::Int(space.entities.len() as i64),
            LinkCount => Value::Int(space.links.len() as i64),
            other => return Err(format!("internal: {other:?} on Space")),
        });
    }
    Ok(match (m, &recv) {
        (MapGet, Value::Map(map)) => opt(map.get(&args[0]).cloned()),
        (MapHas, Value::Map(map)) => Value::Bool(map.contains_key(&args[0])),
        (MapKeys, Value::Map(map)) => Value::Array(Rc::new(map.keys().cloned().collect())),
        (MapValues, Value::Map(map)) => Value::Array(Rc::new(map.values().cloned().collect())),
        (Distance, Value::Point(p)) => Value::Float(dist2(p, &point(&args[0])?).sqrt()),
        (Dot, Value::Vec(p)) => {
            let q = point(&args[0])?;
            Value::Float(finite(p.x * q.x + p.y * q.y + p.z * q.z)?)
        }
        (Length, Value::Vec(p)) => {
            Value::Float(finite((p.x * p.x + p.y * p.y + p.z * p.z).sqrt())?)
        }
        (Normalized, Value::Vec(p)) => {
            let len = (p.x * p.x + p.y * p.y + p.z * p.z).sqrt();
            if len == 0.0 || !len.is_finite() {
                return Err("cannot normalize a zero-length vector".into());
            }
            Value::Vec(P3 {
                x: p.x / len,
                y: p.y / len,
                z: p.z / len,
            })
        }
        (m, r) => return Err(format!("internal: {m:?} on {}", r.kind())),
    })
}

/// Methods that update their receiver; returns the new receiver and the result.
pub fn method_mut(m: Method, recv: Value, args: &[Value]) -> R<(Value, Value)> {
    use Method::*;
    Ok(match (m, recv) {
        (Append, Value::Array(mut a)) => {
            Rc::make_mut(&mut a).push(args[0].clone());
            (Value::Array(a), Value::Unit)
        }
        (MapRemove, Value::Map(mut map)) => {
            Rc::make_mut(&mut map).shift_remove(&args[0]);
            (Value::Map(map), Value::Unit)
        }
        (RngFloat, Value::Rng(mut s)) => {
            let x = (rng_next(&mut s) >> 11) as f64 * (1.0 / (1u64 << 53) as f64);
            (Value::Rng(s), Value::Float(x))
        }
        (RngInt, Value::Rng(mut s)) => {
            let (lo, hi) = (int(&args[0])?, int(&args[1])?);
            if hi <= lo {
                return Err(format!(
                    "rng.int({lo}, {hi}): the upper bound must be above the lower bound"
                ));
            }
            let span = (hi as i128 - lo as i128) as u128;
            // Rejection sampling keeps every value equally likely.
            let limit = (1u128 << 64) / span * span;
            let x = loop {
                let x = rng_next(&mut s) as u128;
                if x < limit {
                    break x;
                }
            };
            (
                Value::Rng(s),
                Value::Int((lo as i128 + (x % span) as i128) as i64),
            )
        }
        (m, r) => return Err(format!("internal: {m:?} on {}", r.kind())),
    })
}
