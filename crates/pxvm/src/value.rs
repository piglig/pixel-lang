//! Runtime values. Heap values are reference counted and copied on write, which gives
//! the language its value semantics without copying on every assignment.

use std::fmt::Write as _;
use std::hash::{Hash, Hasher};
use std::rc::Rc;

use indexmap::IndexMap;

use crate::space::Space;

/// Runtime type ids: 0 and 1 are Option and Result, user records and enums follow.
pub type AdtRef = u32;
pub const OPTION: AdtRef = 0;
pub const RESULT: AdtRef = 1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct P3 {
    pub x: f64,
    pub y: f64,
    pub z: f64,
}

#[derive(Debug, Clone)]
pub struct Record {
    pub adt: AdtRef,
    pub fields: Vec<Value>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub adt: AdtRef,
    pub tag: u32,
    pub fields: Vec<Value>,
}

#[derive(Debug, Clone)]
pub struct Closure {
    pub func: u32,
    pub captures: Vec<Value>,
}

#[derive(Debug, Clone)]
pub struct EntityVal {
    pub id: Rc<str>,
    pub position: P3,
    pub payload: Value,
}

#[derive(Debug, Clone)]
pub struct LinkVal {
    pub id: Rc<str>,
    pub source: Rc<str>,
    pub target: Rc<str>,
    pub payload: Value,
}

pub type ValueMap = IndexMap<Value, Value>;

#[derive(Debug, Clone, Default)]
pub enum Value {
    #[default]
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(Rc<str>),
    Array(Rc<Vec<Value>>),
    Map(Rc<ValueMap>),
    Record(Rc<Record>),
    Variant(Rc<Variant>),
    Tuple(Rc<Vec<Value>>),
    Func(Rc<Closure>),
    Space(Rc<Space>),
    Entity(Rc<EntityVal>),
    Link(Rc<LinkVal>),
    EntityId(Rc<str>),
    LinkId(Rc<str>),
    Point(P3),
    Vec(P3),
    Rng(u64),
}

impl Value {
    pub fn str(s: &str) -> Value {
        Value::Str(Rc::from(s))
    }

    pub fn some(v: Value) -> Value {
        Value::Variant(Rc::new(Variant {
            adt: OPTION,
            tag: 0,
            fields: vec![v],
        }))
    }

    pub fn none() -> Value {
        Value::Variant(Rc::new(Variant {
            adt: OPTION,
            tag: 1,
            fields: vec![],
        }))
    }

    pub fn tag(&self) -> Option<u32> {
        match self {
            Value::Variant(v) => Some(v.tag),
            Value::Bool(b) => Some(*b as u32),
            _ => None,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Value::Unit => "unit",
            Value::Bool(_) => "bool",
            Value::Int(_) => "int",
            Value::Float(_) => "float64",
            Value::Str(_) => "string",
            Value::Array(_) => "array",
            Value::Map(_) => "map",
            Value::Record(_) => "record",
            Value::Variant(_) => "enum",
            Value::Tuple(_) => "tuple",
            Value::Func(_) => "function",
            Value::Space(_) => "Space",
            Value::Entity(_) => "Entity",
            Value::Link(_) => "Link",
            Value::EntityId(_) => "EntityId",
            Value::LinkId(_) => "LinkId",
            Value::Point(_) => "Point3",
            Value::Vec(_) => "Vec3",
            Value::Rng(_) => "Rng",
        }
    }
}

fn float_bits(f: f64) -> u64 {
    // -0.0 and 0.0 are equal, so they must hash alike.
    if f == 0.0 {
        0
    } else {
        f.to_bits()
    }
}

impl PartialEq for Value {
    fn eq(&self, other: &Value) -> bool {
        use Value::*;
        match (self, other) {
            (Unit, Unit) => true,
            (Bool(a), Bool(b)) => a == b,
            (Int(a), Int(b)) => a == b,
            (Float(a), Float(b)) => a == b,
            (Str(a), Str(b)) | (EntityId(a), EntityId(b)) | (LinkId(a), LinkId(b)) => a == b,
            (Array(a), Array(b)) | (Tuple(a), Tuple(b)) => Rc::ptr_eq(a, b) || a == b,
            (Map(a), Map(b)) => {
                Rc::ptr_eq(a, b)
                    || (a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x == y))
            }
            (Record(a), Record(b)) => Rc::ptr_eq(a, b) || (a.adt == b.adt && a.fields == b.fields),
            (Variant(a), Variant(b)) => {
                Rc::ptr_eq(a, b) || (a.adt == b.adt && a.tag == b.tag && a.fields == b.fields)
            }
            (Entity(a), Entity(b)) => {
                a.id == b.id && a.position == b.position && a.payload == b.payload
            }
            (Link(a), Link(b)) => {
                a.id == b.id
                    && a.source == b.source
                    && a.target == b.target
                    && a.payload == b.payload
            }
            (Point(a), Point(b)) | (Vec(a), Vec(b)) => a == b,
            (Rng(a), Rng(b)) => a == b,
            _ => false,
        }
    }
}

impl Eq for Value {}

impl Hash for Value {
    fn hash<H: Hasher>(&self, h: &mut H) {
        std::mem::discriminant(self).hash(h);
        match self {
            Value::Unit => {}
            Value::Bool(b) => b.hash(h),
            Value::Int(i) => i.hash(h),
            Value::Float(f) => float_bits(*f).hash(h),
            Value::Str(s) | Value::EntityId(s) | Value::LinkId(s) => s.hash(h),
            Value::Array(a) | Value::Tuple(a) => a.hash(h),
            Value::Map(m) => {
                m.len().hash(h);
                for (k, v) in m.iter() {
                    k.hash(h);
                    v.hash(h);
                }
            }
            Value::Record(r) => {
                r.adt.hash(h);
                r.fields.hash(h);
            }
            Value::Variant(v) => {
                v.adt.hash(h);
                v.tag.hash(h);
                v.fields.hash(h);
            }
            Value::Entity(e) => {
                e.id.hash(h);
                hash_p3(&e.position, h);
                e.payload.hash(h);
            }
            Value::Link(l) => {
                l.id.hash(h);
                l.payload.hash(h);
            }
            Value::Point(p) | Value::Vec(p) => hash_p3(p, h),
            Value::Rng(s) => s.hash(h),
            Value::Func(_) | Value::Space(_) => {}
        }
    }
}

fn hash_p3<H: Hasher>(p: &P3, h: &mut H) {
    float_bits(p.x).hash(h);
    float_bits(p.y).hash(h);
    float_bits(p.z).hash(h);
}

/// Shortest text that reads back as the same float, always with a decimal point.
pub fn format_float(f: f64) -> String {
    // Debug formatting is the shortest round-trip form and uses exponents for extreme values.
    let s = format!("{f:?}");
    if s.contains('.') || s.contains('e') || s.contains("inf") || s.contains("NaN") {
        s
    } else {
        s + ".0"
    }
}

/// Names of runtime types, for printing values.
pub trait Names {
    fn adt_name(&self, adt: AdtRef) -> &str;
    fn field_names(&self, adt: AdtRef) -> &[String];
    fn variant_name(&self, adt: AdtRef, tag: u32) -> &str;
    fn variant_fields(&self, adt: AdtRef, tag: u32) -> &[String];
}

/// Readable rendering, used by `pixel run` and in tests.
pub fn show(v: &Value, names: &dyn Names) -> String {
    let mut out = String::new();
    write_value(&mut out, v, names);
    out
}

fn write_p3(out: &mut String, name: &str, p: &P3) {
    let _ = write!(
        out,
        "{name}{{x: {}, y: {}, z: {}}}",
        format_float(p.x),
        format_float(p.y),
        format_float(p.z)
    );
}

fn write_list<'a>(out: &mut String, items: impl Iterator<Item = &'a Value>, names: &dyn Names) {
    for (i, item) in items.enumerate() {
        if i > 0 {
            out.push_str(", ");
        }
        write_value(out, item, names);
    }
}

fn write_value(out: &mut String, v: &Value, names: &dyn Names) {
    match v {
        Value::Unit => out.push_str("()"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Int(i) => {
            let _ = write!(out, "{i}");
        }
        Value::Float(f) => out.push_str(&format_float(*f)),
        Value::Str(s) => {
            let _ = write!(out, "{:?}", &**s);
        }
        Value::Array(items) => {
            out.push('[');
            write_list(out, items.iter(), names);
            out.push(']');
        }
        Value::Tuple(items) => {
            out.push('(');
            write_list(out, items.iter(), names);
            out.push(')');
        }
        Value::Map(m) => {
            out.push_str("map{");
            for (i, (k, val)) in m.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                write_value(out, k, names);
                out.push_str(": ");
                write_value(out, val, names);
            }
            out.push('}');
        }
        Value::Record(r) => {
            out.push_str(names.adt_name(r.adt));
            out.push('{');
            for (i, (name, val)) in names.field_names(r.adt).iter().zip(&r.fields).enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                let _ = write!(out, "{name}: ");
                write_value(out, val, names);
            }
            out.push('}');
        }
        Value::Variant(var) => {
            out.push_str(names.variant_name(var.adt, var.tag));
            if !var.fields.is_empty() {
                out.push('(');
                write_list(out, var.fields.iter(), names);
                out.push(')');
            }
        }
        Value::Func(_) => out.push_str("<function>"),
        Value::Space(s) => {
            let _ = write!(
                out,
                "Space({} entities, {} links)",
                s.entities.len(),
                s.links.len()
            );
        }
        Value::Entity(e) => {
            let _ = write!(out, "Entity({:?} at ", &*e.id);
            write_p3(out, "Point3", &e.position);
            out.push_str(", ");
            write_value(out, &e.payload, names);
            out.push(')');
        }
        Value::Link(l) => {
            let _ = write!(
                out,
                "Link({:?}: {:?} -> {:?}, ",
                &*l.id, &*l.source, &*l.target
            );
            write_value(out, &l.payload, names);
            out.push(')');
        }
        Value::EntityId(k) => {
            let _ = write!(out, "EntityId({:?})", &**k);
        }
        Value::LinkId(k) => {
            let _ = write!(out, "LinkId({:?})", &**k);
        }
        Value::Point(p) => write_p3(out, "Point3", p),
        Value::Vec(p) => write_p3(out, "Vec3", p),
        Value::Rng(_) => out.push_str("<Rng>"),
    }
}
