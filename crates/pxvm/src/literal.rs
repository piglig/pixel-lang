//! Event values written as text, read against their declared type.
//!
//! The syntax is exactly what [`Program::show`] prints, so any printed event reads back
//! unchanged: `Some(Request(3))`, `Status{floor: 2, doorsOpen: true}`, `[1, 2]`,
//! `map{"a": 1}`, `Point3{x: 0.0, y: 1.0, z: 0.0}`, `EntityId("cabin")`.
//! Enum variants may also be written `.Request(3)` or `Command.Request(3)`.

use std::rc::Rc;

use crate::program::{Program, TypeDesc};
use crate::value::{Record, Value, ValueMap, Variant, P3};

const MAX_TEXT: usize = 64 * 1024;
const MAX_DEPTH: usize = 64;

type R<T> = Result<T, String>;

/// Reads one value per type, separated by commas.
pub fn parse_args(program: &Program, text: &str, types: &[TypeDesc]) -> R<Vec<Value>> {
    if text.len() > MAX_TEXT {
        return Err("event text is too long".into());
    }
    let mut p = Parser {
        s: text.chars().collect(),
        i: 0,
        program,
        depth: 0,
    };
    let mut out = Vec::with_capacity(types.len());
    for (k, t) in types.iter().enumerate() {
        if k > 0 {
            p.expect(',')?;
        }
        out.push(p.value(t)?);
    }
    p.ws();
    if p.i < p.s.len() {
        return p.err("unexpected text after the last value");
    }
    Ok(out)
}

pub fn parse(program: &Program, text: &str, ty: &TypeDesc) -> R<Value> {
    Ok(parse_args(program, text, std::slice::from_ref(ty))?.remove(0))
}

/// The canonical text of event arguments, which [`parse_args`] reads back.
pub fn print_args(program: &Program, values: &[Value]) -> String {
    values
        .iter()
        .map(|v| program.show(v))
        .collect::<Vec<_>>()
        .join(", ")
}

struct Parser<'p> {
    s: Vec<char>,
    i: usize,
    program: &'p Program,
    depth: usize,
}

impl Parser<'_> {
    fn err<T>(&self, msg: &str) -> R<T> {
        Err(format!("{msg} (at character {})", self.i + 1))
    }

    fn ws(&mut self) {
        while self.i < self.s.len() && self.s[self.i].is_whitespace() {
            self.i += 1;
        }
    }

    fn peek(&mut self) -> Option<char> {
        self.ws();
        self.s.get(self.i).copied()
    }

    fn eat(&mut self, c: char) -> bool {
        if self.peek() == Some(c) {
            self.i += 1;
            true
        } else {
            false
        }
    }

    fn expect(&mut self, c: char) -> R<()> {
        if self.eat(c) {
            Ok(())
        } else {
            self.err(&format!("expected `{c}`"))
        }
    }

    /// A dotted name such as `Request`, `.Request` or `model.Command.Request`; returns its last part.
    fn name(&mut self) -> Option<String> {
        self.ws();
        let start = self.i;
        if self.s.get(self.i) == Some(&'.') {
            self.i += 1;
        }
        loop {
            let begin = self.i;
            while self.i < self.s.len()
                && (self.s[self.i].is_alphanumeric() || self.s[self.i] == '_')
            {
                self.i += 1;
            }
            if begin == self.i {
                self.i = start;
                return None;
            }
            let last: String = self.s[begin..self.i].iter().collect();
            if self.s.get(self.i) == Some(&'.')
                && self
                    .s
                    .get(self.i + 1)
                    .is_some_and(|c| c.is_alphabetic() || *c == '_')
            {
                self.i += 1;
            } else {
                return Some(last).filter(|l| !l.is_empty());
            }
        }
    }

    fn number(&mut self) -> R<String> {
        self.ws();
        let start = self.i;
        if matches!(self.s.get(self.i), Some('-' | '+')) {
            self.i += 1;
        }
        while self.i < self.s.len()
            && (self.s[self.i].is_ascii_alphanumeric()
                || matches!(self.s[self.i], '.' | '_' | '+' | '-'))
        {
            // A sign only continues a number right after an exponent marker.
            if matches!(self.s[self.i], '+' | '-') && !matches!(self.s[self.i - 1], 'e' | 'E') {
                break;
            }
            self.i += 1;
        }
        if start == self.i {
            return self.err("expected a number");
        }
        Ok(self.s[start..self.i]
            .iter()
            .filter(|c| **c != '_')
            .collect())
    }

    fn string(&mut self) -> R<String> {
        self.expect('"')?;
        let mut out = String::new();
        loop {
            let Some(&c) = self.s.get(self.i) else {
                return self.err("unterminated string");
            };
            self.i += 1;
            match c {
                '"' => return Ok(out),
                '\\' => {
                    let Some(&e) = self.s.get(self.i) else {
                        return self.err("unterminated string");
                    };
                    self.i += 1;
                    match e {
                        'n' => out.push('\n'),
                        't' => out.push('\t'),
                        'r' => out.push('\r'),
                        '0' => out.push('\0'),
                        '\\' => out.push('\\'),
                        '"' => out.push('"'),
                        '\'' => out.push('\''),
                        'u' => {
                            self.expect('{')?;
                            let start = self.i;
                            while self.s.get(self.i).is_some_and(|c| c.is_ascii_hexdigit()) {
                                self.i += 1;
                            }
                            let hex: String = self.s[start..self.i].iter().collect();
                            self.expect('}')?;
                            match u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32) {
                                Some(ch) => out.push(ch),
                                None => return self.err("bad \\u{...} escape"),
                            }
                        }
                        _ => return self.err("unknown escape"),
                    }
                }
                c => out.push(c),
            }
        }
    }

    fn float(&mut self) -> R<f64> {
        let t = self.number()?;
        match t.parse::<f64>() {
            Ok(f) if f.is_finite() => Ok(f),
            _ => self.err(&format!("{t} is not a finite float64")),
        }
    }

    fn value(&mut self, ty: &TypeDesc) -> R<Value> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return self.err("values are nested too deeply");
        }
        let v = self.value_inner(ty);
        self.depth -= 1;
        v
    }

    fn value_inner(&mut self, ty: &TypeDesc) -> R<Value> {
        match ty {
            TypeDesc::Int => {
                let t = self.number()?;
                match t.parse::<i64>() {
                    Ok(i) => Ok(Value::Int(i)),
                    Err(_) => self.err(&format!("{t} is not an int")),
                }
            }
            TypeDesc::Float => Ok(Value::Float(self.float()?)),
            TypeDesc::Bool => match self.name().as_deref() {
                Some("true") => Ok(Value::Bool(true)),
                Some("false") => Ok(Value::Bool(false)),
                _ => self.err("expected true or false"),
            },
            TypeDesc::Str => Ok(Value::str(&self.string()?)),
            TypeDesc::Unit => {
                self.expect('(')?;
                self.expect(')')?;
                Ok(Value::Unit)
            }
            TypeDesc::Array(t) => {
                self.expect('[')?;
                let mut items = Vec::new();
                while !self.eat(']') {
                    if !items.is_empty() {
                        self.expect(',')?;
                    }
                    items.push(self.value(t)?);
                }
                Ok(Value::Array(Rc::new(items)))
            }
            TypeDesc::Map(k, v) => {
                let save = self.i;
                if self.name().as_deref() != Some("map") {
                    self.i = save;
                }
                self.expect('{')?;
                let mut m = ValueMap::new();
                while !self.eat('}') {
                    if !m.is_empty() {
                        self.expect(',')?;
                    }
                    let key = self.value(k)?;
                    self.expect(':')?;
                    let val = self.value(v)?;
                    if m.insert(key, val).is_some() {
                        return self.err("the same key appears twice");
                    }
                }
                Ok(Value::Map(Rc::new(m)))
            }
            TypeDesc::Point | TypeDesc::Vec => {
                let save = self.i;
                if self.name().is_none() {
                    self.i = save;
                }
                let fields = self.fields(
                    &["x", "y", "z"],
                    &[TypeDesc::Float, TypeDesc::Float, TypeDesc::Float],
                )?;
                let f = |v: &Value| if let Value::Float(x) = v { *x } else { 0.0 };
                let p = P3 {
                    x: f(&fields[0]),
                    y: f(&fields[1]),
                    z: f(&fields[2]),
                };
                Ok(if *ty == TypeDesc::Point {
                    Value::Point(p)
                } else {
                    Value::Vec(p)
                })
            }
            TypeDesc::EntityId | TypeDesc::LinkId => {
                let wrapped = self.name().is_some();
                if wrapped {
                    self.expect('(')?;
                }
                let s = self.string()?;
                if wrapped {
                    self.expect(')')?;
                }
                Ok(if *ty == TypeDesc::EntityId {
                    Value::EntityId(Rc::from(s))
                } else {
                    Value::LinkId(Rc::from(s))
                })
            }
            TypeDesc::Adt(id, args) => self.adt(*id, args),
            TypeDesc::Param(_) | TypeDesc::Other(_) => {
                let shown = match ty {
                    TypeDesc::Other(name) => name.clone(),
                    _ => "a type parameter".into(),
                };
                self.err(&format!("events cannot carry {shown}"))
            }
        }
    }

    fn fields(&mut self, names: &[impl AsRef<str>], types: &[TypeDesc]) -> R<Vec<Value>> {
        self.expect('{')?;
        let mut values: Vec<Option<Value>> = vec![None; names.len()];
        let mut first = true;
        while !self.eat('}') {
            if !first {
                self.expect(',')?;
            }
            first = false;
            let Some(n) = self.name() else {
                return self.err("expected a field name");
            };
            let Some(i) = names.iter().position(|x| x.as_ref() == n) else {
                return self.err(&format!("unknown field {n}"));
            };
            self.expect(':')?;
            if values[i].is_some() {
                return self.err(&format!("field {n} is given twice"));
            }
            values[i] = Some(self.value(&types[i])?);
        }
        match values.iter().position(Option::is_none) {
            Some(i) => self.err(&format!("missing field {}", names[i].as_ref())),
            None => Ok(values.into_iter().map(|v| v.unwrap_or_default()).collect()),
        }
    }

    fn adt(&mut self, id: u32, args: &[TypeDesc]) -> R<Value> {
        let meta = self
            .program
            .adts
            .get(id as usize)
            .ok_or("internal: unknown type")?
            .clone();
        if meta.variants.is_empty() {
            // A record: an optional (possibly qualified) name, then fields.
            let save = self.i;
            if self.name().is_none() {
                self.i = save;
            }
            let types: Vec<TypeDesc> = meta.field_types.iter().map(|t| t.subst(args)).collect();
            let fields = self.fields(&meta.fields, &types)?;
            return Ok(Value::Record(Rc::new(Record { adt: id, fields })));
        }
        let Some(name) = self.name() else {
            return self.err(&format!("expected a variant of {}", meta.name));
        };
        let Some(tag) = meta.variants.iter().position(|(v, _)| *v == name) else {
            let all: Vec<&str> = meta.variants.iter().map(|(v, _)| v.as_str()).collect();
            return self.err(&format!(
                "{} has no variant {name}; it has {}",
                meta.name,
                all.join(", ")
            ));
        };
        let types: Vec<TypeDesc> = meta.variant_types[tag]
            .iter()
            .map(|t| t.subst(args))
            .collect();
        let mut fields = Vec::with_capacity(types.len());
        if !types.is_empty() {
            self.expect('(')?;
            for (k, t) in types.iter().enumerate() {
                if k > 0 {
                    self.expect(',')?;
                }
                fields.push(self.value(t)?);
            }
            self.expect(')')?;
        }
        Ok(Value::Variant(Rc::new(Variant {
            adt: id,
            tag: tag as u32,
            fields,
        })))
    }
}
