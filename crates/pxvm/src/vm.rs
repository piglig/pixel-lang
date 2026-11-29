//! The interpreter loop.

use std::collections::BTreeMap;
use std::rc::Rc;

use pxl::span::Span;

use crate::builtins;
use crate::program::{Arith, BField, Cmp, Op, Program, Reg};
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
    /// The world's random state; None while a view runs.
    pub random: Option<&'w mut u64>,
    pub tick: i64,
    pub inputs: &'w BTreeMap<String, String>,
    pub log: &'w mut Vec<String>,
}

struct Frame {
    func: u32,
    pc: usize,
    base: usize,
    /// The caller's register that receives the result.
    ret: Reg,
}

type R<T> = Result<T, String>;

fn float(v: Value) -> R<f64> {
    match v {
        Value::Float(f) => Ok(f),
        other => Err(format!("internal: expected float, found {}", other.kind())),
    }
}

pub fn finite(f: f64) -> R<f64> {
    if f.is_finite() {
        Ok(f)
    } else {
        Err("float result is not finite (overflow, or an undefined operation such as 0/0)".into())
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

/// Whether `a <c> b` holds, for any comparable values.
fn holds(c: Cmp, a: &Value, b: &Value) -> R<bool> {
    Ok(match (a, b) {
        (Value::Int(x), Value::Int(y)) => c.holds(*x, *y),
        (Value::Float(x), Value::Float(y)) => match c {
            Cmp::Eq => x == y,
            Cmp::Ne => x != y,
            Cmp::Lt => x < y,
            Cmp::Le => x <= y,
            Cmp::Gt => x > y,
            Cmp::Ge => x >= y,
        },
        _ => match c {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            _ => {
                let ord = compare(a, b)?;
                match c {
                    Cmp::Lt => ord.is_lt(),
                    Cmp::Le => ord.is_le(),
                    Cmp::Gt => ord.is_gt(),
                    _ => ord.is_ge(),
                }
            }
        },
    })
}

const OVERFLOW: &str = "integer overflow";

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
    vm.enter(func, argc, 0, None).map_err(|m| vm.fault(m))?;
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
    /// Frames of registers, the innermost last.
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

    /// Starts a frame whose first `argc` registers are the values on top of the stack.
    fn enter(&mut self, func: u32, argc: usize, ret: Reg, captures: Option<&[Value]>) -> R<()> {
        if self.frames.len() >= MAX_CALL_DEPTH {
            return Err(format!("calls nested deeper than {MAX_CALL_DEPTH}"));
        }
        let f = &self.program.funcs[func as usize];
        let base = self.stack.len() - argc;
        self.stack.resize(base + f.regs as usize, Value::Unit);
        if let Some(caps) = captures {
            for (slot, v) in f.captures.iter().zip(caps) {
                self.stack[base + *slot as usize] = v.clone();
            }
        }
        self.frames.push(Frame {
            func,
            pc: 0,
            base,
            ret,
        });
        Ok(())
    }

    /// Moves `n` registers from `at` onto the top of the stack, as a callee's arguments.
    fn push_args(&mut self, at: usize, n: usize) {
        for k in 0..n {
            let v = std::mem::take(&mut self.stack[at + k]);
            self.stack.push(v);
        }
    }

    fn take_range(&mut self, at: usize, n: usize) -> Vec<Value> {
        self.stack[at..at + n]
            .iter_mut()
            .map(std::mem::take)
            .collect()
    }

    fn run(&mut self, env: &mut Env) -> R<Value> {
        let program = self.program;
        let mut frame = self.frames.len() - 1;
        let mut func = &program.funcs[self.frames[frame].func as usize];
        let mut code: &[Op] = &func.code;
        let mut base = self.frames[frame].base;
        // Registers at or above this are temporaries, moved out when read.
        let mut tmp0 = func.locals as usize;
        let mut pc = 0usize;
        let limit = self.budget;
        let mut steps: u64 = 0;
        macro_rules! reg {
            ($r:expr) => {
                self.stack[base + $r as usize]
            };
        }
        macro_rules! get {
            ($r:expr) => {{
                let r = $r as usize;
                if r >= tmp0 {
                    std::mem::take(&mut self.stack[base + r])
                } else {
                    self.stack[base + r].clone()
                }
            }};
        }
        macro_rules! done {
            ($r:expr) => {{
                let r = $r as usize;
                if r >= tmp0 {
                    self.stack[base + r] = Value::Unit;
                }
            }};
        }
        macro_rules! clear {
            ($a:expr, $n:expr) => {{
                let at = base + $a as usize;
                for v in &mut self.stack[at..at + $n as usize] {
                    *v = Value::Unit;
                }
            }};
        }
        macro_rules! ints {
            ($a:expr, $b:expr) => {
                match (&reg!($a), &reg!($b)) {
                    (Value::Int(x), Value::Int(y)) => (*x, *y),
                    _ => return Err("internal: expected ints".into()),
                }
            };
        }
        macro_rules! floats {
            ($a:expr, $b:expr) => {
                match (&reg!($a), &reg!($b)) {
                    (Value::Float(x), Value::Float(y)) => (*x, *y),
                    _ => return Err("internal: expected floats".into()),
                }
            };
        }
        macro_rules! enter_frame {
            () => {{
                frame = self.frames.len() - 1;
                let f = &self.frames[frame];
                func = &program.funcs[f.func as usize];
                code = &func.code;
                base = f.base;
                tmp0 = func.locals as usize;
                pc = f.pc;
            }};
        }
        loop {
            steps += 1;
            let op = code[pc];
            pc += 1;
            // A plain field, so a fault can report its position without touching the frame.
            self.pc = pc;
            match op {
                Op::Unit(d) => reg!(d) = Value::Unit,
                Op::Bool(d, b) => reg!(d) = Value::Bool(b),
                Op::Int(d, i) => reg!(d) = Value::Int(i),
                Op::Float(d, f) => reg!(d) = Value::Float(f),
                Op::Const(d, c) => reg!(d) = program.consts[c as usize].clone(),
                Op::Move(d, s) => {
                    let v = get!(s);
                    reg!(d) = v;
                }
                Op::Take(d, s) => {
                    let v = std::mem::take(&mut reg!(s));
                    reg!(d) = v;
                }
                Op::AddI(d, a, b) => {
                    let (x, y) = ints!(a, b);
                    reg!(d) = Value::Int(x.checked_add(y).ok_or(OVERFLOW)?);
                }
                Op::SubI(d, a, b) => {
                    let (x, y) = ints!(a, b);
                    reg!(d) = Value::Int(x.checked_sub(y).ok_or(OVERFLOW)?);
                }
                Op::MulI(d, a, b) => {
                    let (x, y) = ints!(a, b);
                    reg!(d) = Value::Int(x.checked_mul(y).ok_or(OVERFLOW)?);
                }
                Op::DivI(d, a, b) => {
                    let (x, y) = ints!(a, b);
                    reg!(d) = Value::Int(int_op(Arith::Div, x, y)?);
                }
                Op::RemI(d, a, b) => {
                    let (x, y) = ints!(a, b);
                    reg!(d) = Value::Int(int_op(Arith::Rem, x, y)?);
                }
                Op::AddIK(d, a, k) => {
                    let Value::Int(x) = reg!(a) else {
                        return Err("internal: expected an int".into());
                    };
                    reg!(d) = Value::Int(x.checked_add(k as i64).ok_or(OVERFLOW)?);
                }
                Op::ArithIK(o, d, a, k) => {
                    let Value::Int(x) = reg!(a) else {
                        return Err("internal: expected an int".into());
                    };
                    reg!(d) = Value::Int(int_op(o, x, k as i64)?);
                }
                Op::ArithFK(o, d, a, k) => {
                    let Value::Float(x) = reg!(a) else {
                        return Err("internal: expected a float".into());
                    };
                    reg!(d) = Value::Float(float_op(o, x, k)?);
                }
                Op::AddF(d, a, b) => {
                    let (x, y) = floats!(a, b);
                    reg!(d) = Value::Float(finite(x + y)?);
                }
                Op::SubF(d, a, b) => {
                    let (x, y) = floats!(a, b);
                    reg!(d) = Value::Float(finite(x - y)?);
                }
                Op::MulF(d, a, b) => {
                    let (x, y) = floats!(a, b);
                    reg!(d) = Value::Float(finite(x * y)?);
                }
                Op::DivF(d, a, b) => {
                    let (x, y) = floats!(a, b);
                    reg!(d) = Value::Float(finite(x / y)?);
                }
                Op::Arith(o, d, a, b) => {
                    let x = get!(a);
                    let y = get!(b);
                    reg!(d) = arith(o, x, y)?;
                }
                Op::NegI(d, a) => {
                    let Value::Int(x) = reg!(a) else {
                        return Err("internal: expected an int".into());
                    };
                    reg!(d) = Value::Int(x.checked_neg().ok_or(OVERFLOW)?);
                }
                Op::NegF(d, a) => {
                    let Value::Float(x) = reg!(a) else {
                        return Err("internal: expected a float".into());
                    };
                    reg!(d) = Value::Float(-x);
                }
                Op::Neg(d, a) => {
                    let v = match get!(a) {
                        Value::Int(i) => Value::Int(i.checked_neg().ok_or(OVERFLOW)?),
                        Value::Float(f) => Value::Float(-f),
                        Value::Vec(p) => Value::Vec(P3 {
                            x: -p.x,
                            y: -p.y,
                            z: -p.z,
                        }),
                        other => return Err(format!("internal: negate {}", other.kind())),
                    };
                    reg!(d) = v;
                }
                Op::Not(d, a) => {
                    let v = matches!(reg!(a), Value::Bool(false));
                    reg!(d) = Value::Bool(v);
                }
                Op::Compare(c, d, a, b) => {
                    let r = holds(c, &reg!(a), &reg!(b))?;
                    done!(a);
                    done!(b);
                    reg!(d) = Value::Bool(r);
                }
                Op::Jump(t) => {
                    // Every loop jumps backwards, so checking here bounds every endless run.
                    if (t as usize) < pc && steps > limit {
                        return Err(BUDGET.into());
                    }
                    pc = t as usize;
                }
                Op::JumpIf(r, when, t) => {
                    if matches!(reg!(r), Value::Bool(b) if b == when) {
                        pc = t as usize;
                    }
                }
                Op::BrCmp(c, when, a, b, t) => {
                    let r = holds(c, &reg!(a), &reg!(b))?;
                    done!(a);
                    done!(b);
                    if r == when {
                        pc = t as usize;
                    }
                }
                Op::BrCmpI(c, a, b, t) => {
                    let (x, y) = ints!(a, b);
                    if !c.holds(x, y) {
                        pc = t as usize;
                    }
                }
                Op::BrCmpIK(c, a, k, t) => {
                    let Value::Int(x) = reg!(a) else {
                        return Err("internal: fused compare on a non-int".into());
                    };
                    if !c.holds(x, k as i64) {
                        pc = t as usize;
                    }
                }
                Op::BrTag(s, tag, t) => {
                    if reg!(s).tag() != Some(tag) {
                        pc = t as usize;
                    }
                }
                Op::ForNext(a, i, x, t) => {
                    let idx = match reg!(i) {
                        Value::Int(n) => n as usize,
                        _ => return Err("internal: loop index".into()),
                    };
                    let item = match &reg!(a) {
                        Value::Array(items) => items.get(idx).cloned(),
                        _ => return Err("internal: loop over a non-array".into()),
                    };
                    match item {
                        Some(v) => {
                            reg!(x) = v;
                            reg!(i) = Value::Int(idx as i64 + 1);
                        }
                        None => pc = t as usize,
                    }
                }
                Op::TryOr(d, s, t) => {
                    let inner = match &reg!(s) {
                        Value::Variant(v) if v.tag == 0 && (v.adt == OPTION || v.adt == RESULT) => {
                            Some(v.fields[0].clone())
                        }
                        _ => None,
                    };
                    if let Some(v) = inner {
                        done!(s);
                        reg!(d) = v;
                        pc = t as usize;
                    }
                }
                Op::Call(f, d, a, n) => {
                    if steps > limit {
                        return Err(BUDGET.into());
                    }
                    self.frames[frame].pc = pc;
                    self.push_args(base + a as usize, n as usize);
                    self.enter(f, n as usize, d, None)?;
                    enter_frame!();
                }
                Op::CallValue(d, c, a, n) => {
                    if steps > limit {
                        return Err(BUDGET.into());
                    }
                    self.frames[frame].pc = pc;
                    let Value::Func(closure) = get!(c) else {
                        return Err("internal: calling a non-function".into());
                    };
                    self.push_args(base + a as usize, n as usize);
                    self.enter(closure.func, n as usize, d, Some(&closure.captures))?;
                    enter_frame!();
                }
                Op::Return(r) => {
                    let v = std::mem::take(&mut reg!(r));
                    let callee = self.frames.pop().expect("a frame");
                    self.stack.truncate(base);
                    if self.frames.is_empty() {
                        return Ok(v);
                    }
                    enter_frame!();
                    reg!(callee.ret) = v;
                }
                Op::Closure(f, d, a, n) => {
                    let captures = self.take_range(base + a as usize, n as usize);
                    reg!(d) = Value::Func(Rc::new(Closure { func: f, captures }));
                }
                Op::Builtin(b, d, a, n) => {
                    let at = base + a as usize;
                    let v = builtins::call(program, b, &self.stack[at..at + n as usize], env)?;
                    clear!(a, n);
                    reg!(d) = v;
                }
                Op::Method(m, d, s, a, n) => {
                    let recv = get!(s);
                    let at = base + a as usize;
                    let v = builtins::method(m, recv, &self.stack[at..at + n as usize])?;
                    clear!(a, n);
                    reg!(d) = v;
                }
                Op::MethodMut(m, d, s, a, n) => {
                    let recv = std::mem::take(&mut reg!(s));
                    let at = base + a as usize;
                    let (recv, v) =
                        builtins::method_mut(m, recv, &self.stack[at..at + n as usize])?;
                    reg!(s) = recv;
                    clear!(a, n);
                    reg!(d) = v;
                }
                Op::Array(d, a, n) => {
                    let items = self.take_range(base + a as usize, n as usize);
                    reg!(d) = Value::Array(Rc::new(items));
                }
                Op::Map(d, a, n) => {
                    let items = self.take_range(base + a as usize, 2 * n as usize);
                    let mut m = crate::value::ValueMap::with_capacity(n as usize);
                    let mut it = items.into_iter();
                    while let (Some(k), Some(v)) = (it.next(), it.next()) {
                        if m.insert(k, v).is_some() {
                            return Err("a map literal lists the same key twice".into());
                        }
                    }
                    reg!(d) = Value::Map(Rc::new(m));
                }
                Op::Record(adt, d, a, n) => {
                    let fields = self.take_range(base + a as usize, n as usize);
                    reg!(d) = Value::Record(Rc::new(Record { adt, fields }));
                }
                Op::Variant(adt, tag, d, a, n) => {
                    let fields = self.take_range(base + a as usize, n as usize);
                    reg!(d) = Value::Variant(Rc::new(Variant { adt, tag, fields }));
                }
                Op::Tuple(d, a, n) => {
                    let items = self.take_range(base + a as usize, n as usize);
                    reg!(d) = Value::Tuple(Rc::new(items));
                }
                Op::P3(vec, d, x, y, z) => {
                    let (Value::Float(x), Value::Float(y), Value::Float(z)) =
                        (&reg!(x), &reg!(y), &reg!(z))
                    else {
                        return Err("internal: expected floats".into());
                    };
                    let p = P3 {
                        x: *x,
                        y: *y,
                        z: *z,
                    };
                    reg!(d) = if vec { Value::Vec(p) } else { Value::Point(p) };
                }
                Op::Field(d, s, i) => {
                    let v = if (s as usize) < tmp0 {
                        match &reg!(s) {
                            Value::Record(r) => r.fields[i as usize].clone(),
                            Value::Point(p) | Value::Vec(p) => Value::Float(component(p, i)),
                            other => return Err(format!("internal: field of {}", other.kind())),
                        }
                    } else {
                        match std::mem::take(&mut reg!(s)) {
                            Value::Record(r) => match Rc::try_unwrap(r) {
                                Ok(mut r) => std::mem::take(&mut r.fields[i as usize]),
                                Err(r) => r.fields[i as usize].clone(),
                            },
                            Value::Point(p) | Value::Vec(p) => Value::Float(component(&p, i)),
                            other => return Err(format!("internal: field of {}", other.kind())),
                        }
                    };
                    reg!(d) = v;
                }
                Op::VField(d, s, i) => {
                    let v = match &reg!(s) {
                        Value::Variant(var) => var.fields[i as usize].clone(),
                        Value::Tuple(t) => t[i as usize].clone(),
                        other => return Err(format!("internal: payload of {}", other.kind())),
                    };
                    done!(s);
                    reg!(d) = v;
                }
                Op::BField(d, s, f) => {
                    let v = builtin_field(&reg!(s), f)?;
                    done!(s);
                    reg!(d) = v;
                }
                Op::Index(d, c, k) => {
                    let v = match (&reg!(c), &reg!(k)) {
                        (Value::Array(a), Value::Int(i)) => a[index_of(a.len(), *i)?].clone(),
                        (Value::Map(m), k) => m
                            .get(k)
                            .cloned()
                            .ok_or("the map has no such key; use get() to check")?,
                        (c, _) => return Err(format!("internal: index {}", c.kind())),
                    };
                    done!(c);
                    done!(k);
                    reg!(d) = v;
                }
                Op::PutField(c, i, v) => {
                    let child = get!(v);
                    match &mut reg!(c) {
                        Value::Record(r) => Rc::make_mut(r).fields[i as usize] = child,
                        Value::Point(p) | Value::Vec(p) => set_component(p, i, float(child)?),
                        _ => return Err("internal: put field".into()),
                    }
                }
                Op::TakeField(d, c, i) => {
                    let child = match &mut reg!(c) {
                        Value::Record(r) => std::mem::take(&mut Rc::make_mut(r).fields[i as usize]),
                        Value::Point(p) | Value::Vec(p) => Value::Float(component(p, i)),
                        _ => return Err("internal: take field".into()),
                    };
                    reg!(d) = child;
                }
                Op::TakeIndex(d, c, k) => {
                    let key = reg!(k).clone();
                    let child = match (&mut reg!(c), key) {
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
                    reg!(d) = child;
                }
                Op::PutIndex(c, k, v) => {
                    let child = get!(v);
                    let key = reg!(k).clone();
                    match (&mut reg!(c), key) {
                        (Value::Array(a), Value::Int(i)) => {
                            let at = index_of(a.len(), i)?;
                            Rc::make_mut(a)[at] = child;
                        }
                        (Value::Map(m), k) => {
                            Rc::make_mut(m).insert(k, child);
                        }
                        _ => return Err("internal: put index".into()),
                    }
                }
                Op::MapAt(value, d, m, i) => {
                    let Value::Int(i) = reg!(i) else {
                        return Err("internal: map iteration".into());
                    };
                    let v = match &reg!(m) {
                        Value::Map(m) => {
                            let (k, v) = m
                                .get_index(i as usize)
                                .ok_or("internal: map iteration index")?;
                            if value {
                                v.clone()
                            } else {
                                k.clone()
                            }
                        }
                        _ => return Err("internal: map iteration".into()),
                    };
                    reg!(d) = v;
                }
                Op::Append(s, v) => {
                    let x = get!(v);
                    match &mut reg!(s) {
                        Value::Array(items) => Rc::make_mut(items).push(x),
                        _ => return Err("internal: append to a non-array".into()),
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
