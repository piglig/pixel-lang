//! The interpreter loop.

use std::collections::BTreeMap;
use std::rc::Rc;

use pxl::span::Span;

use crate::builtins;
use crate::program::{Arith, BField, Op, Program};
use crate::value::{Closure, Record, Value, Variant, OPTION, P3, RESULT};

/// Deepest call nesting before a run fails with a fault.
pub const MAX_CALL_DEPTH: usize = 2_000;

/// An execution failure: deterministic, attributed to a source position.
#[derive(Debug, Clone, PartialEq)]
pub struct Fault {
    pub message: String,
    pub span: Option<Span>,
    /// Innermost first: function names with their current source positions.
    pub trace: Vec<(String, Span)>,
}

impl Fault {
    pub fn new(message: impl Into<String>) -> Fault {
        Fault {
            message: message.into(),
            span: None,
            trace: vec![],
        }
    }

    pub fn render(&self, program: &Program) -> String {
        let mut out = String::new();
        match self.span {
            Some(span) => {
                let (line, col) = program.sources.line_col(span);
                out.push_str(&format!(
                    "{}:{line}:{col}: fault: {}",
                    program.sources.path(span.file),
                    self.message
                ));
            }
            None => out.push_str(&format!("fault: {}", self.message)),
        }
        for (name, span) in &self.trace {
            let (line, col) = program.sources.line_col(*span);
            out.push_str(&format!(
                "\n    in {name} ({}:{line}:{col})",
                program.sources.path(span.file)
            ));
        }
        out
    }
}

/// What a running program may observe of its host.
pub struct Env<'w> {
    pub seed: i64,
    pub tick: i64,
    pub inputs: &'w BTreeMap<String, String>,
    pub log: &'w mut Vec<String>,
}

struct Frame {
    func: u32,
    pc: usize,
    base: usize,
}

type R<T> = Result<T, String>;

fn int(v: Value) -> R<i64> {
    match v {
        Value::Int(i) => Ok(i),
        other => Err(format!("internal: expected int, found {}", other.kind())),
    }
}

fn float(v: Value) -> R<f64> {
    match v {
        Value::Float(f) => Ok(f),
        other => Err(format!(
            "internal: expected float64, found {}",
            other.kind()
        )),
    }
}

pub fn finite(f: f64) -> R<f64> {
    if f.is_finite() {
        Ok(f)
    } else {
        Err("float64 result is not finite (overflow, or an undefined operation such as 0/0)".into())
    }
}

fn finite3(p: P3) -> R<P3> {
    finite(p.x)?;
    finite(p.y)?;
    finite(p.z)?;
    Ok(p)
}

fn int_op(op: Arith, a: i64, b: i64) -> R<i64> {
    let r = match op {
        Arith::Add => a.checked_add(b),
        Arith::Sub => a.checked_sub(b),
        Arith::Mul => a.checked_mul(b),
        Arith::Div | Arith::Rem if b == 0 => return Err("division by zero".into()),
        Arith::Div => a.checked_div(b),
        Arith::Rem => a.checked_rem(b),
    };
    r.ok_or_else(|| "integer overflow".into())
}

fn float_op(op: Arith, a: f64, b: f64) -> R<f64> {
    finite(match op {
        Arith::Add => a + b,
        Arith::Sub => a - b,
        Arith::Mul => a * b,
        Arith::Div => a / b,
        Arith::Rem => return Err("% is defined for int only".into()),
    })
}

pub fn arith(op: Arith, a: Value, b: Value) -> R<Value> {
    use Value::*;
    let p = |a: P3, b: P3, s: f64| P3 {
        x: a.x + s * b.x,
        y: a.y + s * b.y,
        z: a.z + s * b.z,
    };
    Ok(match (op, a, b) {
        (op, Int(a), Int(b)) => Int(int_op(op, a, b)?),
        (op, Float(a), Float(b)) => Float(float_op(op, a, b)?),
        (Arith::Add, Str(a), Str(b)) => {
            let mut s = String::with_capacity(a.len() + b.len());
            s.push_str(&a);
            s.push_str(&b);
            Str(Rc::from(s))
        }
        (Arith::Sub, Point(a), Point(b)) => Vec(finite3(p(a, b, -1.0))?),
        (Arith::Add, Point(a), Vec(b)) => Point(finite3(p(a, b, 1.0))?),
        (Arith::Sub, Point(a), Vec(b)) => Point(finite3(p(a, b, -1.0))?),
        (Arith::Add, Vec(a), Vec(b)) => Vec(finite3(p(a, b, 1.0))?),
        (Arith::Sub, Vec(a), Vec(b)) => Vec(finite3(p(a, b, -1.0))?),
        (Arith::Mul, Vec(a), Float(s)) => Vec(finite3(P3 {
            x: a.x * s,
            y: a.y * s,
            z: a.z * s,
        })?),
        (Arith::Div, Vec(a), Float(s)) => Vec(finite3(P3 {
            x: a.x / s,
            y: a.y / s,
            z: a.z / s,
        })?),
        (op, a, b) => return Err(format!("internal: {op:?} on {} and {}", a.kind(), b.kind())),
    })
}

pub fn compare(a: &Value, b: &Value) -> R<std::cmp::Ordering> {
    match (a, b) {
        (Value::Int(a), Value::Int(b)) => Ok(a.cmp(b)),
        (Value::Float(a), Value::Float(b)) => a
            .partial_cmp(b)
            .ok_or_else(|| "internal: unordered floats".into()),
        (Value::Str(a), Value::Str(b)) => Ok(a.cmp(b)),
        (a, b) => Err(format!(
            "internal: cannot order {} and {}",
            a.kind(),
            b.kind()
        )),
    }
}

fn component(p: &P3, i: u16) -> f64 {
    match i {
        0 => p.x,
        1 => p.y,
        _ => p.z,
    }
}

fn set_component(p: &mut P3, i: u16, v: f64) {
    match i {
        0 => p.x = v,
        1 => p.y = v,
        _ => p.z = v,
    }
}

fn index_of(len: usize, i: i64) -> R<usize> {
    if i < 0 || i as u64 >= len as u64 {
        return Err(format!("index {i} is out of bounds for length {len}"));
    }
    Ok(i as usize)
}

/// Runs `func` with `args` to completion. `budget` caps executed instructions.
pub fn call(
    program: &Program,
    func: u32,
    args: Vec<Value>,
    env: &mut Env,
    budget: u64,
) -> Result<Value, Fault> {
    let mut vm = Vm {
        program,
        stack: Vec::with_capacity(1024),
        frames: Vec::with_capacity(64),
        budget,
        pc: 0,
    };
    let argc = args.len();
    vm.stack.extend(args);
    vm.enter(func, argc, None).map_err(|m| vm.fault(m))?;
    match vm.run(env) {
        Ok(v) => Ok(v),
        Err(m) => {
            let pc = vm.pc;
            if let Some(f) = vm.frames.last_mut() {
                f.pc = pc;
            }
            Err(vm.fault(m))
        }
    }
}

struct Vm<'p> {
    program: &'p Program,
    stack: Vec<Value>,
    frames: Vec<Frame>,
    budget: u64,
    /// Position in the innermost frame, kept current while running.
    pc: usize,
}

const BUDGET: &str = "instruction budget exceeded (an endless loop?)";

impl<'p> Vm<'p> {
    fn fault(&self, message: String) -> Fault {
        let mut trace = Vec::new();
        for f in self.frames.iter().rev() {
            let func = &self.program.funcs[f.func as usize];
            let at =
                f.pc.saturating_sub(1)
                    .min(func.spans.len().saturating_sub(1));
            if let Some(span) = func.spans.get(at) {
                trace.push((func.name.clone(), *span));
            }
        }
        let span = trace.first().map(|(_, s)| *s);
        Fault {
            message,
            span,
            trace,
        }
    }

    fn enter(&mut self, func: u32, argc: usize, captures: Option<&[Value]>) -> R<()> {
        if self.frames.len() >= MAX_CALL_DEPTH {
            return Err(format!("calls nested deeper than {MAX_CALL_DEPTH}"));
        }
        let f = &self.program.funcs[func as usize];
        let base = self.stack.len() - argc;
        self.stack.resize(base + f.locals as usize, Value::Unit);
        if let Some(caps) = captures {
            for (slot, v) in f.captures.iter().zip(caps) {
                self.stack[base + *slot as usize] = v.clone();
            }
        }
        self.frames.push(Frame { func, pc: 0, base });
        Ok(())
    }

    fn pop(&mut self) -> Value {
        self.stack.pop().unwrap_or_default()
    }

    fn drain(&mut self, n: usize) -> Vec<Value> {
        let at = self.stack.len().saturating_sub(n);
        self.stack.split_off(at)
    }

    fn run(&mut self, env: &mut Env) -> R<Value> {
        let program = self.program;
        let mut frame = self.frames.len() - 1;
        let mut code: &[Op] = &program.funcs[self.frames[frame].func as usize].code;
        let mut base = self.frames[frame].base;
        let mut pc = 0usize;
        let limit = self.budget;
        let mut steps: u64 = 0;
        loop {
            steps += 1;
            let op = code[pc];
            pc += 1;
            // A plain field, so a fault can report its position without touching the frame.
            self.pc = pc;
            match op {
                Op::Unit => self.stack.push(Value::Unit),
                Op::Bool(b) => self.stack.push(Value::Bool(b)),
                Op::Int(i) => self.stack.push(Value::Int(i)),
                Op::Float(f) => self.stack.push(Value::Float(f)),
                Op::Const(c) => self.stack.push(program.consts[c as usize].clone()),
                Op::Load(s) => {
                    let v = self.stack[base + s as usize].clone();
                    self.stack.push(v);
                }
                Op::Store(s) => {
                    let v = self.pop();
                    self.stack[base + s as usize] = v;
                }
                Op::Take(s) => {
                    let v = std::mem::take(&mut self.stack[base + s as usize]);
                    self.stack.push(v);
                }
                Op::Pop => {
                    self.stack.pop();
                }
                Op::Swap => {
                    let n = self.stack.len();
                    self.stack.swap(n - 1, n - 2);
                }
                Op::AddI | Op::SubI | Op::MulI | Op::DivI | Op::RemI => {
                    let b = int(self.pop())?;
                    let a = int(self.pop())?;
                    let o = match op {
                        Op::AddI => Arith::Add,
                        Op::SubI => Arith::Sub,
                        Op::MulI => Arith::Mul,
                        Op::DivI => Arith::Div,
                        _ => Arith::Rem,
                    };
                    self.stack.push(Value::Int(int_op(o, a, b)?));
                }
                Op::AddF | Op::SubF | Op::MulF | Op::DivF => {
                    let b = float(self.pop())?;
                    let a = float(self.pop())?;
                    let o = match op {
                        Op::AddF => Arith::Add,
                        Op::SubF => Arith::Sub,
                        Op::MulF => Arith::Mul,
                        _ => Arith::Div,
                    };
                    self.stack.push(Value::Float(float_op(o, a, b)?));
                }
                Op::NegI => {
                    let a = int(self.pop())?;
                    self.stack
                        .push(Value::Int(a.checked_neg().ok_or("integer overflow")?));
                }
                Op::NegF => {
                    let a = float(self.pop())?;
                    self.stack.push(Value::Float(-a));
                }
                Op::Arith(o) => {
                    let b = self.pop();
                    let a = self.pop();
                    self.stack.push(arith(o, a, b)?);
                }
                Op::Neg => {
                    let v = match self.pop() {
                        Value::Int(i) => Value::Int(i.checked_neg().ok_or("integer overflow")?),
                        Value::Float(f) => Value::Float(-f),
                        Value::Vec(p) => Value::Vec(P3 {
                            x: -p.x,
                            y: -p.y,
                            z: -p.z,
                        }),
                        other => return Err(format!("internal: negate {}", other.kind())),
                    };
                    self.stack.push(v);
                }
                Op::Eq | Op::Ne => {
                    let b = self.pop();
                    let a = self.pop();
                    self.stack.push(Value::Bool((a == b) == (op == Op::Eq)));
                }
                Op::Lt | Op::Le | Op::Gt | Op::Ge => {
                    let b = self.pop();
                    let a = self.pop();
                    let ord = match (&a, &b) {
                        (Value::Int(x), Value::Int(y)) => x.cmp(y),
                        _ => compare(&a, &b)?,
                    };
                    let r = match op {
                        Op::Lt => ord.is_lt(),
                        Op::Le => ord.is_le(),
                        Op::Gt => ord.is_gt(),
                        _ => ord.is_ge(),
                    };
                    self.stack.push(Value::Bool(r));
                }
                Op::Not => {
                    let v = matches!(self.pop(), Value::Bool(false));
                    self.stack.push(Value::Bool(v));
                }
                Op::Jump(t) => {
                    // Every loop jumps backwards, so checking here bounds every endless run.
                    if (t as usize) < pc && steps > limit {
                        return Err(BUDGET.into());
                    }
                    pc = t as usize;
                }
                Op::JumpIfFalse(t) => {
                    if matches!(self.pop(), Value::Bool(false)) {
                        pc = t as usize;
                    }
                }
                Op::JumpIfTrue(t) => {
                    if matches!(self.pop(), Value::Bool(true)) {
                        pc = t as usize;
                    }
                }
                Op::Call(f, argc) => {
                    if steps > limit {
                        return Err(BUDGET.into());
                    }
                    self.frames[frame].pc = pc;
                    self.enter(f, argc as usize, None)?;
                    frame = self.frames.len() - 1;
                    code = &program.funcs[f as usize].code;
                    base = self.frames[frame].base;
                    pc = 0;
                }
                Op::CallValue(argc) => {
                    if steps > limit {
                        return Err(BUDGET.into());
                    }
                    self.frames[frame].pc = pc;
                    let Value::Func(closure) = self.pop() else {
                        return Err("internal: calling a non-function".into());
                    };
                    self.enter(closure.func, argc as usize, Some(&closure.captures))?;
                    frame = self.frames.len() - 1;
                    code = &program.funcs[closure.func as usize].code;
                    base = self.frames[frame].base;
                    pc = 0;
                }
                Op::Return => {
                    let v = self.pop();
                    self.stack.truncate(base);
                    self.frames.pop();
                    if self.frames.is_empty() {
                        return Ok(v);
                    }
                    self.stack.push(v);
                    frame = self.frames.len() - 1;
                    let f = &self.frames[frame];
                    code = &program.funcs[f.func as usize].code;
                    base = f.base;
                    pc = f.pc;
                }
                Op::Closure(f, n) => {
                    let captures = self.drain(n as usize);
                    self.stack
                        .push(Value::Func(Rc::new(Closure { func: f, captures })));
                }
                Op::Builtin(b, argc) => {
                    let at = self.stack.len() - argc as usize;
                    let v = builtins::call(program, b, &self.stack[at..], env)?;
                    self.stack.truncate(at);
                    self.stack.push(v);
                }
                Op::Method(m, argc) => {
                    let at = self.stack.len() - argc as usize;
                    let recv = std::mem::take(&mut self.stack[at - 1]);
                    let v = builtins::method(m, recv, &self.stack[at..])?;
                    self.stack.truncate(at - 1);
                    self.stack.push(v);
                }
                Op::MethodMut(m, argc) => {
                    let at = self.stack.len() - argc as usize;
                    let recv = std::mem::take(&mut self.stack[at - 1]);
                    let (recv, v) = builtins::method_mut(m, recv, &self.stack[at..])?;
                    self.stack.truncate(at - 1);
                    self.stack.push(recv);
                    self.stack.push(v);
                }
                Op::Array(n) => {
                    let items = self.drain(n as usize);
                    self.stack.push(Value::Array(Rc::new(items)));
                }
                Op::Map(n) => {
                    let items = self.drain(2 * n as usize);
                    let mut m = crate::value::ValueMap::with_capacity(n as usize);
                    let mut it = items.into_iter();
                    while let (Some(k), Some(v)) = (it.next(), it.next()) {
                        if m.insert(k, v).is_some() {
                            return Err("a map literal lists the same key twice".into());
                        }
                    }
                    self.stack.push(Value::Map(Rc::new(m)));
                }
                Op::Record(adt, n) => {
                    let fields = self.drain(n as usize);
                    self.stack
                        .push(Value::Record(Rc::new(Record { adt, fields })));
                }
                Op::Variant(adt, tag, n) => {
                    let fields = self.drain(n as usize);
                    self.stack
                        .push(Value::Variant(Rc::new(Variant { adt, tag, fields })));
                }
                Op::Tuple(n) => {
                    let items = self.drain(n as usize);
                    self.stack.push(Value::Tuple(Rc::new(items)));
                }
                Op::P3(vec) => {
                    let z = float(self.pop())?;
                    let y = float(self.pop())?;
                    let x = float(self.pop())?;
                    let p = P3 { x, y, z };
                    self.stack
                        .push(if vec { Value::Vec(p) } else { Value::Point(p) });
                }
                Op::Field(i) => {
                    let v = match self.pop() {
                        Value::Record(r) => match Rc::try_unwrap(r) {
                            Ok(mut r) => std::mem::take(&mut r.fields[i as usize]),
                            Err(r) => r.fields[i as usize].clone(),
                        },
                        Value::Point(p) | Value::Vec(p) => Value::Float(component(&p, i)),
                        other => return Err(format!("internal: field of {}", other.kind())),
                    };
                    self.stack.push(v);
                }
                Op::SetField(i) => {
                    let v = self.pop();
                    match self.stack.last_mut() {
                        Some(Value::Record(r)) => Rc::make_mut(r).fields[i as usize] = v,
                        Some(Value::Point(p)) | Some(Value::Vec(p)) => {
                            set_component(p, i, float(v)?)
                        }
                        _ => return Err("internal: with on a non-record".into()),
                    }
                }
                Op::VariantField(i) | Op::TupleField(i) => {
                    let v = match self.pop() {
                        Value::Variant(var) => var.fields[i as usize].clone(),
                        Value::Tuple(t) => t[i as usize].clone(),
                        other => return Err(format!("internal: payload of {}", other.kind())),
                    };
                    self.stack.push(v);
                }
                Op::BuiltinField(f) => {
                    let v = builtin_field(&self.pop(), f)?;
                    self.stack.push(v);
                }
                Op::LoadBField(s, f) => {
                    let v = builtin_field(&self.stack[base + s as usize], f)?;
                    self.stack.push(v);
                }
                Op::LoadField(s, i) => {
                    let v = match &self.stack[base + s as usize] {
                        Value::Record(r) => r.fields[i as usize].clone(),
                        Value::Point(p) | Value::Vec(p) => Value::Float(component(p, i)),
                        other => return Err(format!("internal: field of {}", other.kind())),
                    };
                    self.stack.push(v);
                }
                Op::LoadVariantField(s, i) => {
                    let v = match &self.stack[base + s as usize] {
                        Value::Variant(var) => var.fields[i as usize].clone(),
                        Value::Tuple(t) => t[i as usize].clone(),
                        other => return Err(format!("internal: payload of {}", other.kind())),
                    };
                    self.stack.push(v);
                }
                Op::BrTagL(s, tag, t) => {
                    if self.stack[base + s as usize].tag() != Some(tag) {
                        pc = t as usize;
                    }
                }
                Op::Index => {
                    let key = self.pop();
                    let v = match (self.pop(), key) {
                        (Value::Array(a), Value::Int(i)) => a[index_of(a.len(), i)?].clone(),
                        (Value::Map(m), k) => m
                            .get(&k)
                            .cloned()
                            .ok_or("the map has no such key; use get() to check")?,
                        (c, _) => return Err(format!("internal: index {}", c.kind())),
                    };
                    self.stack.push(v);
                }
                Op::TakeField(i) => {
                    let child = match self.stack.last_mut() {
                        Some(Value::Record(r)) => {
                            std::mem::take(&mut Rc::make_mut(r).fields[i as usize])
                        }
                        Some(Value::Point(p)) | Some(Value::Vec(p)) => {
                            Value::Float(component(p, i))
                        }
                        _ => return Err("internal: take field".into()),
                    };
                    self.stack.push(child);
                }
                Op::PutField(i) => {
                    let child = self.pop();
                    match self.stack.last_mut() {
                        Some(Value::Record(r)) => Rc::make_mut(r).fields[i as usize] = child,
                        Some(Value::Point(p)) | Some(Value::Vec(p)) => {
                            set_component(p, i, float(child)?)
                        }
                        _ => return Err("internal: put field".into()),
                    }
                }
                Op::TakeIndex => {
                    let n = self.stack.len();
                    let key = self.stack[n - 1].clone();
                    let child = match (&mut self.stack[n - 2], key) {
                        (Value::Array(a), Value::Int(i)) => {
                            let at = index_of(a.len(), i)?;
                            std::mem::take(&mut Rc::make_mut(a)[at])
                        }
                        (Value::Map(m), k) => {
                            let m = Rc::make_mut(m);
                            std::mem::take(m.get_mut(&k).ok_or("the map has no such key")?)
                        }
                        _ => return Err("internal: take index".into()),
                    };
                    self.stack.push(child);
                }
                Op::PutIndex => {
                    let child = self.pop();
                    let key = self.pop();
                    match (self.stack.last_mut(), key) {
                        (Some(Value::Array(a)), Value::Int(i)) => {
                            let at = index_of(a.len(), i)?;
                            Rc::make_mut(a)[at] = child;
                        }
                        (Some(Value::Map(m)), k) => {
                            Rc::make_mut(m).insert(k, child);
                        }
                        _ => return Err("internal: put index".into()),
                    }
                }
                Op::MapKeyAt | Op::MapValueAt => {
                    let i = int(self.pop())?;
                    let Value::Map(m) = self.pop() else {
                        return Err("internal: map iteration".into());
                    };
                    let (k, v) = m
                        .get_index(i as usize)
                        .ok_or("internal: map iteration index")?;
                    self.stack.push(if op == Op::MapKeyAt {
                        k.clone()
                    } else {
                        v.clone()
                    });
                }
                Op::BrCmpLL(c, a, b, t) => match (
                    &self.stack[base + a as usize],
                    &self.stack[base + b as usize],
                ) {
                    (Value::Int(x), Value::Int(y)) => {
                        if !c.holds(*x, *y) {
                            pc = t as usize;
                        }
                    }
                    _ => return Err("internal: fused compare on a non-int".into()),
                },
                Op::BrCmpLI(c, a, v, t) => match &self.stack[base + a as usize] {
                    Value::Int(x) => {
                        if !c.holds(*x, v as i64) {
                            pc = t as usize;
                        }
                    }
                    _ => return Err("internal: fused compare on a non-int".into()),
                },
                Op::AddLocalI(s, v) => match &mut self.stack[base + s as usize] {
                    Value::Int(x) => *x = x.checked_add(v as i64).ok_or("integer overflow")?,
                    _ => return Err("internal: add to a non-int".into()),
                },
                Op::ForNext(a, i, x, t) => {
                    let idx = match &self.stack[base + i as usize] {
                        Value::Int(n) => *n as usize,
                        _ => return Err("internal: loop index".into()),
                    };
                    let item = match &self.stack[base + a as usize] {
                        Value::Array(items) => items.get(idx).cloned(),
                        _ => return Err("internal: loop over a non-array".into()),
                    };
                    match item {
                        Some(v) => {
                            self.stack[base + x as usize] = v;
                            self.stack[base + i as usize] = Value::Int(idx as i64 + 1);
                        }
                        None => pc = t as usize,
                    }
                }
                Op::AppendLocal(s) => {
                    let v = self.pop();
                    match &mut self.stack[base + s as usize] {
                        Value::Array(items) => Rc::make_mut(items).push(v),
                        _ => return Err("internal: append to a non-array".into()),
                    }
                }
                Op::TryOr(t) => {
                    let n = self.stack.len();
                    let unwrapped = match &self.stack[n - 1] {
                        Value::Variant(v) if v.tag == 0 && (v.adt == OPTION || v.adt == RESULT) => {
                            Some(v.fields[0].clone())
                        }
                        _ => None,
                    };
                    if let Some(inner) = unwrapped {
                        self.stack[n - 1] = inner;
                        pc = t as usize;
                    }
                }
            }
        }
    }
}

fn builtin_field(v: &Value, f: BField) -> R<Value> {
    Ok(match (v, f) {
        (Value::Entity(e), BField::Id) => Value::EntityId(e.id.clone()),
        (Value::Entity(e), BField::Position) => Value::Point(e.position),
        (Value::Entity(e), BField::Payload) => e.payload.clone(),
        (Value::Link(l), BField::Id) => Value::LinkId(l.id.clone()),
        (Value::Link(l), BField::Source) => Value::EntityId(l.source.clone()),
        (Value::Link(l), BField::Target) => Value::EntityId(l.target.clone()),
        (Value::Link(l), BField::Payload) => l.payload.clone(),
        (Value::EntityId(k) | Value::LinkId(k), BField::Key) => Value::Str(k.clone()),
        (Value::Point(p) | Value::Vec(p), BField::X) => Value::Float(p.x),
        (Value::Point(p) | Value::Vec(p), BField::Y) => Value::Float(p.y),
        (Value::Point(p) | Value::Vec(p), BField::Z) => Value::Float(p.z),
        (v, f) => return Err(format!("internal: field {f:?} of {}", v.kind())),
    })
}
