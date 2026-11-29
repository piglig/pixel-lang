//! Lowers a checked program to register bytecode. Assumes the checker accepted it.
//!
//! Generic code is compiled once: values carry their runtime kind, so operations on
//! type parameters dispatch at run time while concrete int and float code gets
//! specialized instructions.

use std::collections::HashMap;
use std::rc::Rc;

use pxl::ast::*;
use pxl::check::{Checker, Global};
use pxl::span::Span;
use pxl::types::*;

use crate::program::*;
use crate::value::{AdtRef, Value, Variant as VariantVal, OPTION, RESULT};

pub fn compile(checked: &pxl::Checked) -> Result<Program, String> {
    if !checked.ok() {
        return Err(format!("the program has errors:\n{}", checked.report()));
    }
    let ck = checked
        .checker
        .as_ref()
        .ok_or("the program did not parse")?;
    let mut c = Compiler::new(ck);
    c.run()?;
    Ok(Program {
        funcs: c
            .funcs
            .into_iter()
            .map(|f| f.expect("every function is compiled"))
            .collect(),
        consts: c.consts,
        adts: c.adts,
        flows: c.flows,
        views: c.views,
        sources: checked.sources.clone(),
    })
}

fn rt_adt(id: AdtId) -> AdtRef {
    id + 2
}

/// Marks a provisional temporary register; `finish` moves temporaries after the locals.
const TEMP: Reg = 0x8000;

struct Loop {
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

struct Builder {
    name: String,
    module: ModId,
    code: Vec<Op>,
    spans: Vec<Span>,
    scopes: Vec<HashMap<String, Reg>>,
    locals: u32,
    /// Temporaries in use, and the most ever in use at once.
    temps: u32,
    max_temps: u32,
    params: u16,
    /// (name, slot here, slot in the enclosing function)
    captures: Vec<(String, Reg, Reg)>,
    loops: Vec<Loop>,
    /// A local whose next read may move the value out (see `x = x.f(..)`).
    take: Option<String>,
}

impl Builder {
    fn new(name: String, module: ModId) -> Builder {
        Builder {
            name,
            module,
            code: vec![],
            spans: vec![],
            scopes: vec![HashMap::new()],
            locals: 0,
            temps: 0,
            max_temps: 0,
            params: 0,
            captures: vec![],
            loops: vec![],
            take: None,
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum CPath {
    Module(ModId),
    Adt(AdtId),
    Opt,
    Res,
    Flow(FlowId),
    Fn(FnId),
    Const(ConstId),
    Variant(AdtRef, u32),
}

#[derive(Clone, Copy)]
enum Imm {
    I(i32),
    F(f64),
}

enum Step<'e> {
    Field(u16),
    Index(&'e Expr),
}

struct Compiler<'a> {
    ck: &'a Checker,
    funcs: Vec<Option<Function>>,
    consts: Vec<Value>,
    const_index: HashMap<String, u32>,
    adts: Vec<AdtMeta>,
    flows: Vec<FlowMeta>,
    views: Vec<ViewMeta>,
    defaults: HashMap<(AdtId, usize), u32>,
    b: Vec<Builder>,
}

type CResult<T> = Result<T, String>;

impl<'a> Compiler<'a> {
    fn new(ck: &'a Checker) -> Compiler<'a> {
        Compiler {
            ck,
            funcs: Vec::new(),
            consts: Vec::new(),
            const_index: HashMap::new(),
            adts: Vec::new(),
            flows: Vec::new(),
            views: Vec::new(),
            defaults: HashMap::new(),
            b: Vec::new(),
        }
    }

    fn run(&mut self) -> CResult<()> {
        let d = &self.ck.decls;
        self.adts.push(AdtMeta {
            name: "Option".into(),
            fields: vec![],
            variants: vec![
                ("Some".into(), vec!["value".into()]),
                ("None".into(), vec![]),
            ],
            field_types: vec![],
            variant_types: vec![vec![TypeDesc::Param(0)], vec![]],
        });
        self.adts.push(AdtMeta {
            name: "Result".into(),
            fields: vec![],
            variants: vec![
                ("Ok".into(), vec!["value".into()]),
                ("Err".into(), vec!["error".into()]),
            ],
            field_types: vec![],
            variant_types: vec![vec![TypeDesc::Param(0)], vec![TypeDesc::Param(1)]],
        });
        for a in &d.adts {
            let (fields, variants) = match &a.kind {
                AdtKind::Record(fs) => (fs.iter().map(|f| f.name.clone()).collect(), vec![]),
                AdtKind::Enum(vs) => (
                    vec![],
                    vs.iter()
                        .map(|v| {
                            (
                                v.name.clone(),
                                v.fields.iter().map(|(n, _)| n.clone()).collect(),
                            )
                        })
                        .collect(),
                ),
            };
            let (field_types, variant_types) = match &a.kind {
                AdtKind::Record(fs) => (
                    fs.iter()
                        .map(|f| desc(self.ck, &f.ty, &a.generics))
                        .collect(),
                    vec![],
                ),
                AdtKind::Enum(vs) => (
                    vec![],
                    vs.iter()
                        .map(|v| {
                            v.fields
                                .iter()
                                .map(|(_, t)| desc(self.ck, t, &a.generics))
                                .collect()
                        })
                        .collect(),
                ),
            };
            self.adts.push(AdtMeta {
                name: a.name.clone(),
                fields,
                variants,
                field_types,
                variant_types,
            });
        }
        // Function indices: user functions first, in FnId order.
        self.funcs = (0..d.fns.len()).map(|_| None).collect();
        let mut flow_slots = Vec::new();
        for _ in &d.flows {
            flow_slots.push((self.reserve(), self.reserve()));
        }
        let view_slots: Vec<u32> = d.views.iter().map(|_| self.reserve()).collect();
        for (a, info) in d.adts.iter().enumerate() {
            if let AdtKind::Record(fs) = &info.kind {
                for (i, f) in fs.iter().enumerate() {
                    if f.has_default {
                        let slot = self.reserve();
                        self.defaults.insert((a as AdtId, i), slot);
                    }
                }
            }
        }
        for f in 0..d.fns.len() {
            self.compile_fn(f as FnId)?;
        }
        for (f, (init, step)) in flow_slots.into_iter().enumerate() {
            self.compile_flow(f as FlowId, init, step)?;
        }
        for (v, slot) in view_slots.into_iter().enumerate() {
            self.compile_view(v as ViewId, slot)?;
        }
        let defaults: Vec<((AdtId, usize), u32)> =
            self.defaults.iter().map(|(k, v)| (*k, *v)).collect();
        for ((a, i), slot) in defaults {
            self.compile_default(a, i, slot)?;
        }
        Ok(())
    }

    fn reserve(&mut self) -> u32 {
        self.funcs.push(None);
        self.funcs.len() as u32 - 1
    }

    // ---- builders and registers ----

    fn cur(&mut self) -> &mut Builder {
        self.b.last_mut().expect("inside a function")
    }

    fn emit(&mut self, op: Op, span: Span) -> usize {
        let b = self.cur();
        b.code.push(op);
        b.spans.push(span);
        b.code.len() - 1
    }

    fn here(&mut self) -> u32 {
        self.cur().code.len() as u32
    }

    fn patch(&mut self, at: usize, target: u32) {
        let code = &mut self.cur().code;
        code[at] = with_target(code[at], target);
    }

    fn patch_all(&mut self, jumps: Vec<usize>, target: u32) {
        for j in jumps {
            self.patch(j, target);
        }
    }

    fn new_local(&mut self) -> CResult<Reg> {
        let b = self.cur();
        if b.locals >= TEMP as u32 - 1 {
            return Err(format!("{} uses too many local variables", b.name));
        }
        b.locals += 1;
        Ok((b.locals - 1) as Reg)
    }

    fn bind(&mut self, name: &str, r: Reg) {
        self.cur()
            .scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), r);
    }

    fn declare(&mut self, name: &str) -> CResult<Reg> {
        let r = self.new_local()?;
        self.bind(name, r);
        Ok(r)
    }

    /// `n` consecutive temporaries; returns the first.
    fn temps(&mut self, n: usize) -> CResult<Reg> {
        let b = self.cur();
        let first = b.temps;
        if first as usize + n >= TEMP as usize - 1 {
            return Err(format!("{} needs too many temporaries", b.name));
        }
        b.temps += n as u32;
        b.max_temps = b.max_temps.max(b.temps);
        Ok(TEMP | first as Reg)
    }

    fn temp(&mut self) -> CResult<Reg> {
        self.temps(1)
    }

    fn mark(&mut self) -> u32 {
        self.cur().temps
    }

    fn release(&mut self, mark: u32) {
        self.cur().temps = mark;
    }

    fn push_scope(&mut self) {
        self.cur().scopes.push(HashMap::new());
    }

    fn pop_scope(&mut self) {
        self.cur().scopes.pop();
    }

    fn is_local(&self, name: &str) -> bool {
        self.b.iter().any(|b| {
            b.scopes.iter().any(|s| s.contains_key(name)) || b.captures.iter().any(|c| c.0 == name)
        })
    }

    /// Register of a local in the current function, capturing it from enclosing functions if needed.
    fn local(&mut self, name: &str) -> CResult<Option<Reg>> {
        let find = |b: &Builder| b.scopes.iter().rev().find_map(|s| s.get(name).copied());
        let Some(level) = (0..self.b.len())
            .rev()
            .find(|&i| find(&self.b[i]).is_some())
        else {
            return Ok(None);
        };
        let mut slot = find(&self.b[level]).expect("found");
        for k in level + 1..self.b.len() {
            let outer = slot;
            slot = {
                let b = &mut self.b[k];
                if b.locals >= TEMP as u32 - 1 {
                    return Err(format!("{} uses too many local variables", b.name));
                }
                b.locals += 1;
                let s = (b.locals - 1) as Reg;
                b.captures.push((name.to_string(), s, outer));
                b.scopes[0].insert(name.to_string(), s);
                s
            };
        }
        Ok(Some(slot))
    }

    fn finish(&mut self, index: u32) -> CResult<()> {
        let mut b = self.b.pop().expect("builder");
        let locals = b.locals;
        let regs = locals + b.max_temps;
        if regs > Reg::MAX as u32 {
            return Err(format!("{} needs too many registers", b.name));
        }
        // Temporaries go after the locals.
        let fix = |r: Reg| {
            if r & TEMP != 0 {
                (locals + (r & !TEMP) as u32) as Reg
            } else {
                r
            }
        };
        for op in &mut b.code {
            map_regs(op, &fix);
        }
        thread_jumps(&mut b.code);
        let captures: Vec<Reg> = b.captures.iter().map(|c| c.1).collect();
        self.funcs[index as usize] = Some(Function {
            name: b.name,
            params: b.params,
            locals: locals as u16,
            regs: regs as u16,
            captures,
            code: b.code,
            spans: b.spans,
        });
        Ok(())
    }

    fn constant(&mut self, key: String, v: impl FnOnce() -> Value) -> u32 {
        if let Some(&i) = self.const_index.get(&key) {
            return i;
        }
        self.consts.push(v());
        let i = self.consts.len() as u32 - 1;
        self.const_index.insert(key, i);
        i
    }

    fn str_const(&mut self, s: &str) -> u32 {
        self.constant(format!("s:{s}"), || Value::str(s))
    }

    fn unit_variant(&mut self, adt: AdtRef, tag: u32) -> u32 {
        self.constant(format!("v:{adt}:{tag}"), || {
            Value::Variant(Rc::new(VariantVal {
                adt,
                tag,
                fields: vec![],
            }))
        })
    }

    fn fn_value(&mut self, func: u32) -> u32 {
        self.constant(format!("f:{func}"), || {
            Value::Func(Rc::new(crate::value::Closure {
                func,
                captures: vec![],
            }))
        })
    }

    fn ty(&self, e: &Expr) -> Ty {
        self.ck.expr_types.get(&e.id).cloned().unwrap_or(Ty::Error)
    }

    // ---- declarations ----

    fn item(&self, module: ModId, index: usize) -> &'a Item {
        &self.ck.modules[module as usize].ast.items[index]
    }

    fn start(&mut self, name: String, module: ModId, params: &[&str]) -> CResult<()> {
        self.b.push(Builder::new(name, module));
        for p in params {
            self.declare(p)?;
        }
        self.cur().params = params.len() as u16;
        Ok(())
    }

    fn body(&mut self, body: &Body) -> CResult<()> {
        match body {
            Body::Expr(e) => {
                let r = self.operand(e, &[])?;
                self.emit(Op::Return(r), e.span);
            }
            Body::Block(b) => {
                self.block(b)?;
                let t = self.temp()?;
                self.emit(Op::Unit(t), b.span);
                self.emit(Op::Return(t), b.span);
            }
        }
        Ok(())
    }

    fn compile_fn(&mut self, f: FnId) -> CResult<()> {
        let info = &self.ck.decls.fns[f as usize];
        let ItemKind::Fn(d) = &self.item(info.module, info.item).kind else {
            unreachable!()
        };
        let params: Vec<&str> = d.params.iter().map(|p| p.name.text.as_str()).collect();
        self.start(info.name.clone(), info.module, &params)?;
        self.body(&d.body)?;
        self.finish(f)
    }

    fn compile_view(&mut self, v: ViewId, slot: u32) -> CResult<()> {
        let info = &self.ck.decls.views[v as usize];
        let ItemKind::View(d) = &self.item(info.module, info.item).kind else {
            unreachable!()
        };
        let params: Vec<&str> = d.params.iter().map(|p| p.name.text.as_str()).collect();
        self.start(info.name.clone(), info.module, &params)?;
        self.body(&d.body)?;
        self.finish(slot)?;
        self.views.push(ViewMeta {
            name: info.name.clone(),
            module: self.ck.modules[info.module as usize].path.clone(),
            func: slot,
            flow: info.flow.unwrap_or(0),
            takes_output: d.params.len() == 2,
        });
        Ok(())
    }

    fn compile_default(&mut self, a: AdtId, field: usize, slot: u32) -> CResult<()> {
        let info = &self.ck.decls.adts[a as usize];
        let ItemKind::Record(d) = &self
            .item(info.module, info.item.expect("declared record"))
            .kind
        else {
            unreachable!()
        };
        let e = d.fields[field].default.as_ref().expect("has default");
        self.start(
            format!("{}.{} default", info.name, d.fields[field].name.text),
            info.module,
            &[],
        )?;
        let r = self.operand(e, &[])?;
        self.emit(Op::Return(r), e.span);
        self.finish(slot)
    }

    /// Flows compile to two functions:
    /// init(flow params) -> State, and step(State, step params, tick) -> (State, output).
    fn compile_flow(&mut self, f: FlowId, init: u32, step: u32) -> CResult<()> {
        let info = &self.ck.decls.flows[f as usize];
        let ItemKind::Flow(d) = &self.item(info.module, info.item).kind else {
            unreachable!()
        };
        let state_adt = rt_adt(info.state);
        let states: Vec<(&Name, &Expr)> = d
            .body
            .stmts
            .iter()
            .filter_map(|s| match &s.kind {
                StmtKind::State { name, init, .. } => Some((name, init)),
                _ => None,
            })
            .collect();
        let n = states.len();

        let params: Vec<&str> = d.params.iter().map(|p| p.name.text.as_str()).collect();
        self.start(format!("{} init", info.name), info.module, &params)?;
        let mut slots = Vec::new();
        for (name, e) in &states {
            let r = self.new_local()?;
            let m = self.mark();
            self.expr_to(e, r)?;
            self.release(m);
            self.bind(&name.text, r);
            slots.push(r);
        }
        let a = self.temps(n)?;
        for (i, s) in slots.iter().enumerate() {
            self.emit(Op::Take(a + i as Reg, *s), d.name.span);
        }
        let t = self.temp()?;
        self.emit(Op::Record(state_adt, t, a, n as u16), d.name.span);
        self.emit(Op::Return(t), d.name.span);
        self.finish(init)?;

        let mut step_params: Vec<&str> = vec!["$state"];
        step_params.extend(d.step.iter().map(|p| p.name.text.as_str()));
        step_params.push("tick");
        self.start(format!("{} step", info.name), info.module, &step_params)?;
        let state_slot = self.local("$state")?.expect("state param");
        let mut state_slots = Vec::new();
        let mut next_slots = Vec::new();
        for (i, (name, _)) in states.iter().enumerate() {
            let s = self.declare(&name.text)?;
            self.emit(Op::TakeField(s, state_slot, i as u16), name.span);
            state_slots.push(s);
            next_slots.push(None);
        }
        let out = self.new_local()?;
        self.emit(Op::Unit(out), d.name.span);
        for s in d.body.stmts.iter().skip(n) {
            let m = self.mark();
            match &s.kind {
                StmtKind::Next { name, value } => {
                    let i = states
                        .iter()
                        .position(|(n, _)| n.text == name.text)
                        .expect("checked state");
                    let slot = self.new_local()?;
                    self.expr_to(value, slot)?;
                    next_slots[i] = Some(slot);
                }
                StmtKind::Output(e) => self.expr_to(e, out)?,
                _ => self.stmt(s)?,
            }
            self.release(m);
        }
        let pair = self.temps(2)?;
        let a = self.temps(n)?;
        for (i, (name, _)) in states.iter().enumerate() {
            let slot = next_slots[i].unwrap_or(state_slots[i]);
            self.emit(Op::Take(a + i as Reg, slot), name.span);
        }
        self.emit(Op::Record(state_adt, pair, a, n as u16), d.name.span);
        self.emit(Op::Take(pair + 1, out), d.name.span);
        let t = self.temp()?;
        self.emit(Op::Tuple(t, pair, 2), d.name.span);
        self.emit(Op::Return(t), d.name.span);
        self.finish(step)?;

        self.flows.push(FlowMeta {
            name: info.name.clone(),
            module: self.ck.modules[info.module as usize].path.clone(),
            init,
            step,
            params: info.params.iter().map(|(n, _)| n.clone()).collect(),
            step_params: info
                .step
                .iter()
                .map(|(n, t)| (n.clone(), matches!(t, Ty::Option(_))))
                .collect(),
            step_types: info
                .step
                .iter()
                .map(|(_, t)| desc(self.ck, t, &[]))
                .collect(),
            states: states.iter().map(|(n, _)| n.text.clone()).collect(),
        });
        Ok(())
    }

    // ---- paths ----

    fn path(&self, e: &Expr) -> Option<CPath> {
        let module = self.b.last().map_or(0, |b| b.module);
        match &e.kind {
            ExprKind::Name(n) => {
                if self.is_local(&n.text) {
                    return None;
                }
                let m = &self.ck.modules[module as usize];
                if let Some(&id) = m.imports.get(&n.text) {
                    return Some(CPath::Module(id));
                }
                match n.text.as_str() {
                    "Option" => return Some(CPath::Opt),
                    "Result" => return Some(CPath::Res),
                    _ => {}
                }
                global_path(*m.scope.get(&n.text)?)
            }
            ExprKind::Field(base, name) => match self.path(base)? {
                CPath::Module(m) => {
                    global_path(*self.ck.modules[m as usize].scope.get(&name.text)?)
                }
                CPath::Adt(id) => match &self.ck.decls.adts[id as usize].kind {
                    AdtKind::Enum(vs) => vs
                        .iter()
                        .position(|v| v.name == name.text)
                        .map(|i| CPath::Variant(rt_adt(id), i as u32)),
                    AdtKind::Record(_) => None,
                },
                CPath::Opt => ["Some", "None"]
                    .iter()
                    .position(|v| *v == name.text)
                    .map(|i| CPath::Variant(OPTION, i as u32)),
                CPath::Res => ["Ok", "Err"]
                    .iter()
                    .position(|v| *v == name.text)
                    .map(|i| CPath::Variant(RESULT, i as u32)),
                CPath::Flow(f) if name.text == "State" => {
                    Some(CPath::Adt(self.ck.decls.flows[f as usize].state))
                }
                _ => None,
            },
            ExprKind::TypeArgs(base, _) => self.path(base),
            _ => None,
        }
    }

    /// An integer known while compiling: a literal or an integer constant.
    fn int_known(&self, e: &Expr) -> Option<i64> {
        if let ExprKind::Int(v) = e.kind {
            return Some(v);
        }
        match self.path(e)? {
            CPath::Const(id) => match self.ck.decls.consts[id as usize].value {
                Some(ConstVal::Int(v)) => Some(v),
                _ => None,
            },
            _ => None,
        }
    }

    /// A float known while compiling: a literal or a float constant.
    fn float_known(&self, e: &Expr) -> Option<f64> {
        if let ExprKind::Float(v) = e.kind {
            return Some(v);
        }
        match self.path(e)? {
            CPath::Const(id) => match self.ck.decls.consts[id as usize].value {
                Some(ConstVal::Float(v)) => Some(v),
                _ => None,
            },
            _ => None,
        }
    }

    fn path_value(&mut self, p: CPath, dst: Reg, span: Span) -> CResult<()> {
        let op = match p {
            CPath::Const(id) => match self.ck.decls.consts[id as usize].value.clone() {
                Some(ConstVal::Int(v)) => Op::Int(dst, v),
                Some(ConstVal::Float(v)) => Op::Float(dst, v),
                Some(ConstVal::Bool(v)) => Op::Bool(dst, v),
                Some(ConstVal::Str(s)) => Op::Const(dst, self.str_const(&s)),
                None => return Err("internal: a constant without a value".into()),
            },
            CPath::Fn(f) => Op::Const(dst, self.fn_value(f)),
            CPath::Variant(adt, tag) => Op::Const(dst, self.unit_variant(adt, tag)),
            _ => return Err("internal: a type or module used as a value".into()),
        };
        self.emit(op, span);
        Ok(())
    }

    /// Runtime type id and variant tag for a variant name at a known enum type.
    fn variant_of(&self, ty: &Ty, name: &str) -> Option<(AdtRef, u32)> {
        match ty {
            Ty::Option(_) => ["Some", "None"]
                .iter()
                .position(|v| *v == name)
                .map(|i| (OPTION, i as u32)),
            Ty::Result(..) => ["Ok", "Err"]
                .iter()
                .position(|v| *v == name)
                .map(|i| (RESULT, i as u32)),
            Ty::Adt(id, _) => match &self.ck.decls.adts[*id as usize].kind {
                AdtKind::Enum(vs) => vs
                    .iter()
                    .position(|v| v.name == name)
                    .map(|i| (rt_adt(*id), i as u32)),
                AdtKind::Record(_) => None,
            },
            _ => None,
        }
    }

    fn variant_fields(&self, ty: &Ty, tag: u32) -> Vec<Ty> {
        match ty {
            Ty::Option(t) if tag == 0 => vec![(**t).clone()],
            Ty::Result(t, _) if tag == 0 => vec![(**t).clone()],
            Ty::Result(_, e) => vec![(**e).clone()],
            Ty::Adt(id, args) => {
                let info = &self.ck.decls.adts[*id as usize];
                match &info.kind {
                    AdtKind::Enum(vs) => vs[tag as usize]
                        .fields
                        .iter()
                        .map(|(_, t)| t.subst(&info.generics, args))
                        .collect(),
                    AdtKind::Record(_) => vec![],
                }
            }
            _ => vec![],
        }
    }

    fn record_field(&self, ty: &Ty, name: &str) -> Option<u16> {
        match ty {
            Ty::Adt(id, _) => match &self.ck.decls.adts[*id as usize].kind {
                AdtKind::Record(fs) => fs.iter().position(|f| f.name == name).map(|i| i as u16),
                AdtKind::Enum(_) => None,
            },
            Ty::Point3 | Ty::Vec3 => ["x", "y", "z"]
                .iter()
                .position(|f| *f == name)
                .map(|i| i as u16),
            _ => None,
        }
    }

    // ---- expressions ----

    /// A local that `e` names and that may be read in place: not about to be moved.
    fn plain_local(&mut self, e: &Expr) -> CResult<Option<Reg>> {
        match &e.kind {
            ExprKind::Name(n) if self.cur().take.as_deref() != Some(n.text.as_str()) => {
                self.local(&n.text)
            }
            _ => Ok(None),
        }
    }

    /// A register holding the value of `e`: the local itself when `e` names one that the
    /// operands evaluated after it (`later`) cannot change, else a fresh temporary.
    fn operand(&mut self, e: &Expr, later: &[&Expr]) -> CResult<Reg> {
        if let ExprKind::Name(n) = &e.kind {
            if let Some(r) = self.plain_local(e)? {
                if !later.iter().any(|x| may_change(x, &n.text)) {
                    return Ok(r);
                }
            }
        }
        let t = self.temp()?;
        self.expr_to(e, t)?;
        Ok(t)
    }

    /// Evaluates `args` into consecutive temporaries; returns the first.
    fn args_to(&mut self, args: &[Expr]) -> CResult<Reg> {
        let a = self.temps(args.len())?;
        for (i, x) in args.iter().enumerate() {
            self.expr_to(x, a + i as Reg)?;
        }
        Ok(a)
    }

    /// Compiles `e` so that its value ends up in `dst`.
    fn expr_to(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        let m = self.mark();
        self.expr_inner(e, dst)?;
        self.release(m);
        Ok(())
    }

    fn expr_inner(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        let span = e.span;
        match &e.kind {
            ExprKind::Int(v) => {
                self.emit(Op::Int(dst, *v), span);
            }
            ExprKind::Float(v) => {
                self.emit(Op::Float(dst, *v), span);
            }
            ExprKind::Bool(v) => {
                self.emit(Op::Bool(dst, *v), span);
            }
            ExprKind::Str(s) => {
                let c = self.str_const(s);
                self.emit(Op::Const(dst, c), span);
            }
            ExprKind::Name(n) => match self.local(&n.text)? {
                Some(slot) => {
                    let take = self.cur().take.as_deref() == Some(n.text.as_str())
                        && self
                            .cur()
                            .scopes
                            .iter()
                            .any(|s| s.get(&n.text) == Some(&slot));
                    if take {
                        self.cur().take = None;
                        self.emit(Op::Take(dst, slot), span);
                    } else if slot != dst {
                        self.emit(Op::Move(dst, slot), span);
                    }
                }
                None => {
                    let p = self
                        .path(e)
                        .ok_or_else(|| format!("internal: unresolved name {}", n.text))?;
                    self.path_value(p, dst, span)?;
                }
            },
            ExprKind::Variant(name, args) => {
                let ty = self.ty(e);
                let (adt, tag) = self
                    .variant_of(&ty, &name.text)
                    .ok_or("internal: unresolved variant")?;
                self.variant(adt, tag, args.as_deref(), dst, span)?;
            }
            ExprKind::Field(base, name) => {
                if let Some(p) = self.path(e) {
                    return self.path_value(p, dst, span);
                }
                let bt = self.ty(base);
                let b = self.operand(base, &[])?;
                let op = match (&bt, name.text.as_str()) {
                    (Ty::Adt(..), _) => Op::Field(
                        dst,
                        b,
                        self.record_field(&bt, &name.text)
                            .ok_or("internal: field")?,
                    ),
                    (_, "id") => Op::BField(dst, b, BField::Id),
                    (_, "position") => Op::BField(dst, b, BField::Position),
                    (_, "payload") => Op::BField(dst, b, BField::Payload),
                    (_, "source") => Op::BField(dst, b, BField::Source),
                    (_, "target") => Op::BField(dst, b, BField::Target),
                    (_, "key") => Op::BField(dst, b, BField::Key),
                    (_, "x") => Op::BField(dst, b, BField::X),
                    (_, "y") => Op::BField(dst, b, BField::Y),
                    (_, "z") => Op::BField(dst, b, BField::Z),
                    _ => return Err(format!("internal: field {}", name.text)),
                };
                self.emit(op, span);
            }
            ExprKind::TypeArgs(..) => {
                let p = self.path(e).ok_or("internal: type arguments")?;
                self.path_value(p, dst, span)?;
            }
            ExprKind::Call(callee, args) => self.call(e, callee, args, dst)?,
            ExprKind::Index(base, index) => {
                let b = self.operand(base, &[index])?;
                let k = self.operand(index, &[])?;
                self.emit(Op::Index(dst, b, k), span);
            }
            ExprKind::Construct(path, fields) => {
                let ty = self.ty(e);
                match &ty {
                    Ty::Point3 | Ty::Vec3 => {
                        let mut regs = [0 as Reg; 3];
                        let order: Vec<&FieldInit> = ["x", "y", "z"]
                            .iter()
                            .map(|n| fields.iter().find(|f| f.name.text == *n))
                            .collect::<Option<_>>()
                            .ok_or("internal: point field")?;
                        for i in 0..3 {
                            let later: Vec<&Expr> = order[i + 1..]
                                .iter()
                                .filter_map(|f| f.value.as_ref())
                                .collect();
                            regs[i] = self.field_operand(order[i], &later)?;
                        }
                        self.emit(Op::P3(ty == Ty::Vec3, dst, regs[0], regs[1], regs[2]), span);
                    }
                    Ty::Adt(id, _) => {
                        let id = *id;
                        let AdtKind::Record(decl) = &self.ck.decls.adts[id as usize].kind else {
                            return Err("internal: construct".into());
                        };
                        let names: Vec<String> = decl.iter().map(|f| f.name.clone()).collect();
                        let a = self.temps(names.len())?;
                        for (i, name) in names.iter().enumerate() {
                            let r = a + i as Reg;
                            match fields.iter().find(|f| &f.name.text == name) {
                                Some(f) => self.field_to(f, r)?,
                                None => {
                                    let func = *self
                                        .defaults
                                        .get(&(id, i))
                                        .ok_or("internal: missing default")?;
                                    self.emit(Op::Call(func, r, r, 0), path.span);
                                }
                            }
                        }
                        self.emit(Op::Record(rt_adt(id), dst, a, names.len() as u16), span);
                    }
                    _ => return Err("internal: construct type".into()),
                }
            }
            ExprKind::With(base, fields) => {
                // Built in a fresh register: the fields may still read the destination.
                if dst & TEMP == 0 {
                    let t = self.temp()?;
                    self.expr_inner(e, t)?;
                    self.emit(Op::Move(dst, t), span);
                    return Ok(());
                }
                self.expr_to(base, dst)?;
                let bt = self.ty(base);
                for f in fields {
                    let i = self
                        .record_field(&bt, &f.name.text)
                        .ok_or("internal: with field")?;
                    let m = self.mark();
                    let v = self.field_operand(f, &[])?;
                    self.emit(Op::PutField(dst, i, v), f.name.span);
                    self.release(m);
                }
            }
            ExprKind::Array(items) => {
                let a = self.args_to(items)?;
                self.emit(Op::Array(dst, a, items.len() as u16), span);
            }
            ExprKind::MapLit(_, _, entries) => {
                let a = self.temps(2 * entries.len())?;
                for (i, (k, v)) in entries.iter().enumerate() {
                    self.expr_to(k, a + 2 * i as Reg)?;
                    self.expr_to(v, a + 2 * i as Reg + 1)?;
                }
                self.emit(Op::Map(dst, a, entries.len() as u16), span);
            }
            ExprKind::Unary(op, inner) => {
                if *op == UnOp::Neg {
                    if let Some(v) = self.int_known(inner).and_then(i64::checked_neg) {
                        self.emit(Op::Int(dst, v), span);
                        return Ok(());
                    }
                    if let Some(v) = self.float_known(inner) {
                        self.emit(Op::Float(dst, -v), span);
                        return Ok(());
                    }
                }
                let x = self.operand(inner, &[])?;
                let op = match (op, self.ty(inner)) {
                    (UnOp::Not, _) => Op::Not(dst, x),
                    (UnOp::Neg, Ty::Int) => Op::NegI(dst, x),
                    (UnOp::Neg, Ty::Float) => Op::NegF(dst, x),
                    (UnOp::Neg, _) => Op::Neg(dst, x),
                };
                self.emit(op, span);
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, dst, span)?,
            ExprKind::Try(inner) => {
                let r = self.operand(inner, &[])?;
                let at = self.emit(Op::TryOr(dst, r, 0), span);
                self.emit(Op::Return(r), span);
                let ok = self.here();
                self.patch(at, ok);
            }
            ExprKind::Match(subject, arms) => self.match_(subject, arms, Some(dst))?,
            ExprKind::Tuple(items) => {
                let a = self.args_to(items)?;
                self.emit(Op::Tuple(dst, a, items.len() as u16), span);
            }
            ExprKind::Lambda(params, _, body) => self.lambda(params, body, dst, span)?,
        }
        Ok(())
    }

    fn field_to(&mut self, f: &FieldInit, dst: Reg) -> CResult<()> {
        match &f.value {
            Some(v) => self.expr_to(v, dst),
            None => {
                let slot = self.local(&f.name.text)?.ok_or("internal: shorthand")?;
                self.emit(Op::Move(dst, slot), f.name.span);
                Ok(())
            }
        }
    }

    fn field_operand(&mut self, f: &FieldInit, later: &[&Expr]) -> CResult<Reg> {
        match &f.value {
            Some(v) => self.operand(v, later),
            None => {
                let slot = self.local(&f.name.text)?.ok_or("internal: shorthand")?;
                if later.iter().any(|x| may_change(x, &f.name.text)) {
                    let t = self.temp()?;
                    self.emit(Op::Move(t, slot), f.name.span);
                    return Ok(t);
                }
                Ok(slot)
            }
        }
    }

    fn variant(
        &mut self,
        adt: AdtRef,
        tag: u32,
        args: Option<&[Expr]>,
        dst: Reg,
        span: Span,
    ) -> CResult<()> {
        match args {
            Some(args) if !args.is_empty() => {
                let a = self.args_to(args)?;
                self.emit(Op::Variant(adt, tag, dst, a, args.len() as u16), span);
            }
            _ => {
                let c = self.unit_variant(adt, tag);
                self.emit(Op::Const(dst, c), span);
            }
        }
        Ok(())
    }

    /// A right operand known while compiling, as an immediate for `ty`.
    fn imm(&self, e: &Expr, int: bool, float: bool) -> Option<Imm> {
        if int {
            return i32::try_from(self.int_known(e)?).ok().map(Imm::I);
        }
        if float {
            return self.float_known(e).map(Imm::F);
        }
        None
    }

    fn imm_op(op: Arith, d: Reg, a: Reg, k: Imm) -> Op {
        match (op, k) {
            (Arith::Add, Imm::I(k)) => Op::AddIK(d, a, k),
            (Arith::Sub, Imm::I(k)) => match k.checked_neg() {
                Some(n) => Op::AddIK(d, a, n),
                None => Op::ArithIK(op, d, a, k),
            },
            (op, Imm::I(k)) => Op::ArithIK(op, d, a, k),
            (op, Imm::F(k)) => Op::ArithFK(op, d, a, k),
        }
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr, dst: Reg, span: Span) -> CResult<()> {
        if let BinOp::And | BinOp::Or = op {
            // The left value lands in the destination first, so build it in a fresh register.
            if dst & TEMP == 0 {
                let t = self.temp()?;
                self.binary(op, l, r, t, span)?;
                self.emit(Op::Move(dst, t), span);
                return Ok(());
            }
            self.expr_to(l, dst)?;
            let short = self.emit(Op::JumpIf(dst, op == BinOp::Or, 0), span);
            self.expr_to(r, dst)?;
            let end = self.here();
            self.patch(short, end);
            return Ok(());
        }
        let (lt, rt) = (self.ty(l), self.ty(r));
        let int = lt == Ty::Int && rt == Ty::Int;
        let float = lt == Ty::Float && rt == Ty::Float;
        let ar = match op {
            BinOp::Add => Some(Arith::Add),
            BinOp::Sub => Some(Arith::Sub),
            BinOp::Mul => Some(Arith::Mul),
            BinOp::Div => Some(Arith::Div),
            BinOp::Rem => Some(Arith::Rem),
            _ => None,
        };
        if let Some(ar) = ar {
            if let Some(k) = self.imm(r, int, float) {
                let a = self.operand(l, &[])?;
                self.emit(Self::imm_op(ar, dst, a, k), span);
                return Ok(());
            }
            // `2.0 * x`: the constant can go on the right.
            if matches!(ar, Arith::Add | Arith::Mul) {
                if let Some(k) = self.imm(l, int, float) {
                    let b = self.operand(r, &[])?;
                    self.emit(Self::imm_op(ar, dst, b, k), span);
                    return Ok(());
                }
            }
        }
        let a = self.operand(l, &[r])?;
        let b = self.operand(r, &[])?;
        let o = match op {
            BinOp::Eq => Op::Compare(Cmp::Eq, dst, a, b),
            BinOp::Ne => Op::Compare(Cmp::Ne, dst, a, b),
            BinOp::Lt => Op::Compare(Cmp::Lt, dst, a, b),
            BinOp::Le => Op::Compare(Cmp::Le, dst, a, b),
            BinOp::Gt => Op::Compare(Cmp::Gt, dst, a, b),
            BinOp::Ge => Op::Compare(Cmp::Ge, dst, a, b),
            BinOp::Add if int => Op::AddI(dst, a, b),
            BinOp::Sub if int => Op::SubI(dst, a, b),
            BinOp::Mul if int => Op::MulI(dst, a, b),
            BinOp::Div if int => Op::DivI(dst, a, b),
            BinOp::Rem if int => Op::RemI(dst, a, b),
            BinOp::Add if float => Op::AddF(dst, a, b),
            BinOp::Sub if float => Op::SubF(dst, a, b),
            BinOp::Mul if float => Op::MulF(dst, a, b),
            BinOp::Div if float => Op::DivF(dst, a, b),
            BinOp::Add => Op::Arith(Arith::Add, dst, a, b),
            BinOp::Sub => Op::Arith(Arith::Sub, dst, a, b),
            BinOp::Mul => Op::Arith(Arith::Mul, dst, a, b),
            BinOp::Div => Op::Arith(Arith::Div, dst, a, b),
            BinOp::Rem => Op::Arith(Arith::Rem, dst, a, b),
            BinOp::And | BinOp::Or => unreachable!(),
        };
        self.emit(o, span);
        Ok(())
    }

    fn method_of(recv: &Ty, name: &str) -> Option<(Method, bool)> {
        use Method::*;
        Some(match (recv, name) {
            (Ty::Array(_), "append") => (Append, true),
            (Ty::Map(..), "get") => (MapGet, false),
            (Ty::Map(..), "has") => (MapHas, false),
            (Ty::Map(..), "keys") => (MapKeys, false),
            (Ty::Map(..), "values") => (MapValues, false),
            (Ty::Map(..), "remove") => (MapRemove, true),
            (Ty::Space(..), n) => (
                match n {
                    "insert" => Insert,
                    "entityId" => EntityId,
                    "linkId" => LinkId,
                    "get" => Get,
                    "require" => Require,
                    "getLink" => GetLink,
                    "requireLink" => RequireLink,
                    "move" => Move,
                    "setPayload" => SetPayload,
                    "remove" => Remove,
                    "connect" => Connect,
                    "disconnect" => Disconnect,
                    "setLinkPayload" => SetLinkPayload,
                    "neighbors" => Neighbors,
                    "outgoing" => Outgoing,
                    "incoming" => Incoming,
                    "entities" => Entities,
                    "links" => Links,
                    "size" => Size,
                    "linkCount" => LinkCount,
                    _ => return None,
                },
                false,
            ),
            (Ty::Point3, "distance") => (Distance, false),
            (Ty::Vec3, "dot") => (Dot, false),
            (Ty::Vec3, "length") => (Length, false),
            (Ty::Vec3, "normalized") => (Normalized, false),
            (Ty::Rng, "int") => (RngInt, true),
            (Ty::Rng, "float") => (RngFloat, true),
            _ => return None,
        })
    }

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Expr], dst: Reg) -> CResult<()> {
        let span = e.span;
        let n = args.len() as u8;
        let module = self.cur().module;
        if let ExprKind::Name(name) = &callee.kind {
            if !self.is_local(&name.text)
                && !self.ck.modules[module as usize]
                    .scope
                    .contains_key(&name.text)
            {
                let builtin = match name.text.as_str() {
                    "Rng" => Some(Builtin::RngNew),
                    "Space" => Some(Builtin::SpaceNew),
                    other => Builtin::from_name(other),
                };
                if let Some(b) = builtin {
                    let a = self.args_to(args)?;
                    self.emit(Op::Builtin(b, dst, a, n), span);
                    return Ok(());
                }
            }
        }
        if let ExprKind::TypeArgs(base, _) = &callee.kind {
            if matches!(&base.kind, ExprKind::Name(n) if n.text == "Space" && !self.is_local("Space"))
            {
                self.emit(Op::Builtin(Builtin::SpaceNew, dst, dst, 0), span);
                return Ok(());
            }
        }
        if let ExprKind::Field(base, name) = &callee.kind {
            if self.path(base).is_none() {
                let bt = self.ty(base);
                if let Some((m, mutating)) = Self::method_of(&bt, &name.text) {
                    if mutating {
                        return self.mutating_call(base, m, args, dst, span);
                    }
                    let later: Vec<&Expr> = args.iter().collect();
                    let recv = self.operand(base, &later)?;
                    let a = self.args_to(args)?;
                    self.emit(Op::Method(m, dst, recv, a, n), span);
                    return Ok(());
                }
            }
        }
        match self.path(callee) {
            Some(CPath::Variant(adt, tag)) => return self.variant(adt, tag, Some(args), dst, span),
            Some(CPath::Fn(f)) => {
                let a = self.args_to(args)?;
                self.emit(Op::Call(f, dst, a, n), span);
                return Ok(());
            }
            Some(_) => return Err("internal: calling a type".into()),
            None => {}
        }
        let a = self.args_to(args)?;
        let c = self.operand(callee, &[])?;
        self.emit(Op::CallValue(dst, c, a, n), span);
        Ok(())
    }

    /// Splits a place such as `a.b[i]` into its root local and the steps below it.
    fn place<'e>(&mut self, e: &'e Expr, steps: &mut Vec<Step<'e>>) -> CResult<Reg> {
        match &e.kind {
            ExprKind::Name(n) => self
                .local(&n.text)?
                .ok_or_else(|| format!("internal: {} is not local", n.text)),
            ExprKind::Field(base, name) => {
                let root = self.place(base, steps)?;
                let bt = self.ty(base);
                steps.push(Step::Field(
                    self.record_field(&bt, &name.text)
                        .ok_or("internal: place field")?,
                ));
                Ok(root)
            }
            ExprKind::Index(base, index) => {
                let root = self.place(base, steps)?;
                steps.push(Step::Index(index));
                Ok(root)
            }
            _ => Err("internal: not a place".into()),
        }
    }

    /// Evaluates the index expressions of a place, in order, into locals: each is used twice.
    fn place_keys(&mut self, steps: &[Step]) -> CResult<Vec<Option<Reg>>> {
        let mut keys = Vec::new();
        for s in steps {
            match s {
                Step::Field(_) => keys.push(None),
                Step::Index(e) => {
                    let k = self.new_local()?;
                    self.expr_to(e, k)?;
                    keys.push(Some(k));
                }
            }
        }
        Ok(keys)
    }

    /// Moves each container along `steps` out of its parent into a temporary; the root is
    /// updated where it lives. Returns the chain of registers, the root first.
    fn take_down(
        &mut self,
        root: Reg,
        steps: &[Step],
        keys: &[Option<Reg>],
        span: Span,
    ) -> CResult<Vec<Reg>> {
        let mut chain = vec![root];
        for (s, k) in steps.iter().zip(keys) {
            let parent = *chain.last().unwrap();
            let t = self.temp()?;
            match (s, k) {
                (Step::Field(i), _) => self.emit(Op::TakeField(t, parent, *i), span),
                (Step::Index(_), Some(k)) => self.emit(Op::TakeIndex(t, parent, *k), span),
                _ => return Err("internal: place key".into()),
            };
            chain.push(t);
        }
        Ok(chain)
    }

    /// Puts each container of the chain back into its parent, innermost first.
    fn put_up(&mut self, steps: &[Step], keys: &[Option<Reg>], chain: &[Reg], span: Span) {
        for (j, (s, k)) in steps.iter().zip(keys).enumerate().rev() {
            match (s, k) {
                (Step::Field(i), _) => self.emit(Op::PutField(chain[j], *i, chain[j + 1]), span),
                (_, Some(k)) => self.emit(Op::PutIndex(chain[j], *k, chain[j + 1]), span),
                _ => continue,
            };
        }
    }

    fn mutating_call(
        &mut self,
        recv: &Expr,
        m: Method,
        args: &[Expr],
        dst: Reg,
        span: Span,
    ) -> CResult<()> {
        let n = args.len() as u8;
        let mut steps = Vec::new();
        let root = self.place(recv, &mut steps)?;
        if steps.is_empty() {
            if m == Method::Append {
                let v = self.operand(&args[0], &[])?;
                self.emit(Op::Append(root, v), span);
                self.emit(Op::Unit(dst), span);
                return Ok(());
            }
            let a = self.args_to(args)?;
            self.emit(Op::MethodMut(m, dst, root, a, n), span);
            return Ok(());
        }
        let keys = self.place_keys(&steps)?;
        let a = self.args_to(args)?;
        let chain = self.take_down(root, &steps, &keys, span)?;
        self.emit(Op::MethodMut(m, dst, *chain.last().unwrap(), a, n), span);
        self.put_up(&steps, &keys, &chain, span);
        Ok(())
    }

    fn lambda(&mut self, params: &[LambdaParam], body: &Body, dst: Reg, span: Span) -> CResult<()> {
        let module = self.cur().module;
        let index = self.reserve();
        let names: Vec<&str> = params.iter().map(|p| p.name.text.as_str()).collect();
        let parent = self.cur().name.clone();
        self.start(format!("{parent} lambda"), module, &names)?;
        self.body(body)?;
        let captures: Vec<Reg> = self.cur().captures.iter().map(|c| c.2).collect();
        self.finish(index)?;
        let a = self.temps(captures.len())?;
        for (i, slot) in captures.iter().enumerate() {
            self.emit(Op::Move(a + i as Reg, *slot), span);
        }
        self.emit(Op::Closure(index, dst, a, captures.len() as u16), span);
        Ok(())
    }

    // ---- match ----

    /// Puts the value in `dst` for expressions; statements pass None.
    fn match_(&mut self, subject: &Expr, arms: &[Arm], dst: Option<Reg>) -> CResult<()> {
        let st = self.ty(subject);
        // Arm tests run before any arm body and bindings copy, so a local subject is tested
        // where it lives.
        let subj = match self.plain_local(subject)? {
            Some(s) => s,
            None => {
                let s = self.new_local()?;
                self.expr_to(subject, s)?;
                s
            }
        };
        let mut ends = Vec::new();
        for arm in arms {
            self.push_scope();
            let m = self.mark();
            let mut fails = Vec::new();
            self.pattern(&arm.pattern, subj, &st, &mut fails)?;
            if let Some(g) = &arm.guard {
                self.branch(g, false, &mut fails)?;
            }
            match (&arm.body, dst) {
                (ArmBody::Expr(body), Some(d)) => self.expr_to(body, d)?,
                (ArmBody::Expr(body), None) => {
                    let t = self.temp()?;
                    self.expr_to(body, t)?;
                }
                (ArmBody::Block(b), d) => {
                    self.block(b)?;
                    if let Some(d) = d {
                        self.emit(Op::Unit(d), b.span);
                    }
                }
            }
            self.release(m);
            ends.push(self.emit(Op::Jump(0), arm.span));
            let next = self.here();
            self.patch_all(fails, next);
            self.pop_scope();
        }
        if let Some(d) = dst {
            // Unreachable: the checker proved the arms exhaustive.
            self.emit(Op::Unit(d), subject.span);
        }
        let end = self.here();
        self.patch_all(ends, end);
        Ok(())
    }

    fn pattern(&mut self, p: &Pattern, slot: Reg, ty: &Ty, fails: &mut Vec<usize>) -> CResult<()> {
        let span = p.span;
        match &p.kind {
            PatternKind::Wildcard => {}
            PatternKind::Bind(n) => {
                let r = self.new_local()?;
                self.emit(Op::Move(r, slot), span);
                self.bind(&n.text, r);
            }
            PatternKind::Int(v) => match i32::try_from(*v) {
                Ok(k) => fails.push(self.emit(Op::BrCmpIK(Cmp::Eq, slot, k, 0), span)),
                Err(_) => {
                    let t = self.temp()?;
                    self.emit(Op::Int(t, *v), span);
                    fails.push(self.emit(Op::BrCmpI(Cmp::Eq, slot, t, 0), span));
                }
            },
            PatternKind::Str(s) => {
                let t = self.temp()?;
                let c = self.str_const(s);
                self.emit(Op::Const(t, c), span);
                fails.push(self.emit(Op::BrCmp(Cmp::Eq, false, slot, t, 0), span));
            }
            PatternKind::Bool(b) => {
                fails.push(self.emit(Op::JumpIf(slot, !*b, 0), span));
            }
            PatternKind::Tuple(items) => {
                let Ty::Tuple(tys) = ty else {
                    return Err("internal: tuple pattern".into());
                };
                for (i, (item, t)) in items.iter().zip(tys).enumerate() {
                    if matches!(item.kind, PatternKind::Wildcard) {
                        continue;
                    }
                    self.part(slot, i as u16, item, t, fails)?;
                }
            }
            PatternKind::Variant(_, name, args) => {
                let (_, tag) = self
                    .variant_of(ty, &name.text)
                    .ok_or("internal: pattern variant")?;
                fails.push(self.emit(Op::BrTag(slot, tag, 0), span));
                let tys = self.variant_fields(ty, tag);
                for (i, (a, t)) in args.iter().zip(&tys).enumerate() {
                    if matches!(a.kind, PatternKind::Wildcard) {
                        continue;
                    }
                    self.part(slot, i as u16, a, t, fails)?;
                }
            }
        }
        Ok(())
    }

    /// Matches field `i` of the variant or tuple in `slot`; a name binds it directly.
    fn part(
        &mut self,
        slot: Reg,
        i: u16,
        p: &Pattern,
        ty: &Ty,
        fails: &mut Vec<usize>,
    ) -> CResult<()> {
        let r = self.new_local()?;
        self.emit(Op::VField(r, slot, i), p.span);
        if let PatternKind::Bind(n) = &p.kind {
            self.bind(&n.text, r);
            return Ok(());
        }
        self.pattern(p, r, ty, fails)
    }

    // ---- statements ----

    fn block(&mut self, b: &Block) -> CResult<()> {
        self.push_scope();
        for s in &b.stmts {
            let m = self.mark();
            self.stmt(s)?;
            self.release(m);
        }
        self.pop_scope();
        Ok(())
    }

    fn new_loop(&mut self) {
        self.cur().loops.push(Loop {
            breaks: vec![],
            continues: vec![],
        });
    }

    fn stmt(&mut self, s: &Stmt) -> CResult<()> {
        let span = s.span;
        match &s.kind {
            StmtKind::Let { name, value, .. } => {
                let r = self.new_local()?;
                self.expr_to(value, r)?;
                self.bind(&name.text, r);
            }
            StmtKind::Assign { target, op, value } => self.assign(target, *op, value, span)?,
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                let mut skip = Vec::new();
                self.branch(cond, false, &mut skip)?;
                self.block(then)?;
                match otherwise {
                    Some(o) => {
                        let done = self.emit(Op::Jump(0), span);
                        let at = self.here();
                        self.patch_all(skip, at);
                        self.block(o)?;
                        let end = self.here();
                        self.patch(done, end);
                    }
                    None => {
                        let at = self.here();
                        self.patch_all(skip, at);
                    }
                }
            }
            StmtKind::While { cond, body } => {
                let top = self.here();
                let mut exit = Vec::new();
                self.branch(cond, false, &mut exit)?;
                self.new_loop();
                self.block(body)?;
                self.emit(Op::Jump(top), span);
                let end = self.here();
                self.patch_all(exit, end);
                self.close_loop(top, end);
            }
            StmtKind::For {
                index,
                item,
                iter,
                body,
            } => {
                let it = self.ty(iter);
                let coll = self.new_local()?;
                self.expr_to(iter, coll)?;
                let i = self.new_local()?;
                self.emit(Op::Int(i, 0), span);
                self.push_scope();
                if !matches!(it, Ty::Map(..)) {
                    // Arrays: one fused op per iteration; the index advances before the body.
                    let x = self.declare(&item.text)?;
                    let top = self.here();
                    let exit = self.emit(Op::ForNext(coll, i, x, 0), span);
                    if let Some(idx) = index {
                        let s = self.declare(&idx.text)?;
                        self.emit(Op::AddIK(s, i, -1), span);
                    }
                    self.new_loop();
                    self.block(body)?;
                    let cont = self.here();
                    self.emit(Op::Jump(top), span);
                    let end = self.here();
                    self.patch(exit, end);
                    self.close_loop(cont, end);
                    self.pop_scope();
                    return Ok(());
                }
                let n = self.new_local()?;
                let t = self.temp()?;
                self.emit(Op::Move(t, coll), span);
                self.emit(Op::Builtin(Builtin::Len, n, t, 1), span);
                let top = self.here();
                let exit = self.emit(Op::BrCmpI(Cmp::Lt, i, n, 0), span);
                if let Some(idx) = index {
                    let k = self.declare(&idx.text)?;
                    self.emit(Op::MapAt(false, k, coll, i), span);
                }
                let x = self.declare(&item.text)?;
                self.emit(Op::MapAt(index.is_some(), x, coll, i), span);
                self.new_loop();
                self.block(body)?;
                let cont = self.here();
                self.emit(Op::AddIK(i, i, 1), span);
                self.emit(Op::Jump(top), span);
                let end = self.here();
                self.patch(exit, end);
                self.close_loop(cont, end);
                self.pop_scope();
            }
            StmtKind::Break => {
                let j = self.emit(Op::Jump(0), span);
                self.cur()
                    .loops
                    .last_mut()
                    .ok_or("internal: break")?
                    .breaks
                    .push(j);
            }
            StmtKind::Continue => {
                let j = self.emit(Op::Jump(0), span);
                self.cur()
                    .loops
                    .last_mut()
                    .ok_or("internal: continue")?
                    .continues
                    .push(j);
            }
            StmtKind::Return(v) => {
                let r = match v {
                    Some(v) => self.operand(v, &[])?,
                    None => {
                        let t = self.temp()?;
                        self.emit(Op::Unit(t), span);
                        t
                    }
                };
                self.emit(Op::Return(r), span);
            }
            StmtKind::Expr(e) => match &e.kind {
                ExprKind::Match(subject, arms) => self.match_(subject, arms, None)?,
                _ => {
                    let t = self.temp()?;
                    self.expr_to(e, t)?;
                    if self.ty(e) != Ty::Unit {
                        // Drop the unused value now rather than when the register is reused.
                        self.emit(Op::Unit(t), span);
                    }
                }
            },
            StmtKind::State { .. } | StmtKind::Next { .. } | StmtKind::Output(_) => {
                return Err("internal: flow statement outside a flow body".into());
            }
        }
        Ok(())
    }

    /// Emits jumps taken when `cond` evaluates to `when`, appending them to `out` for
    /// patching. `&&`, `||` and `!` become control flow, and comparisons fuse with the jump.
    fn branch(&mut self, cond: &Expr, when: bool, out: &mut Vec<usize>) -> CResult<()> {
        let m = self.mark();
        self.branch_inner(cond, when, out)?;
        self.release(m);
        Ok(())
    }

    fn branch_inner(&mut self, cond: &Expr, when: bool, out: &mut Vec<usize>) -> CResult<()> {
        let span = cond.span;
        match &cond.kind {
            ExprKind::Unary(UnOp::Not, x) => return self.branch(x, !when, out),
            ExprKind::Binary(op @ (BinOp::And | BinOp::Or), l, r) => {
                // `a && b` is false as soon as a is; `a || b` is true as soon as a is.
                let decides = *op == BinOp::Or;
                if when == decides {
                    self.branch(l, when, out)?;
                    self.branch(r, when, out)?;
                } else {
                    let mut past = Vec::new();
                    self.branch(l, !when, &mut past)?;
                    self.branch(r, when, out)?;
                    let at = self.here();
                    self.patch_all(past, at);
                }
                return Ok(());
            }
            ExprKind::Binary(op, l, r) => {
                let cmp = match op {
                    BinOp::Eq => Some(Cmp::Eq),
                    BinOp::Ne => Some(Cmp::Ne),
                    BinOp::Lt => Some(Cmp::Lt),
                    BinOp::Le => Some(Cmp::Le),
                    BinOp::Gt => Some(Cmp::Gt),
                    BinOp::Ge => Some(Cmp::Ge),
                    _ => None,
                };
                if let Some(cmp) = cmp {
                    if (self.ty(l), self.ty(r)) == (Ty::Int, Ty::Int) {
                        // Ints are totally ordered, so jumping on true is jumping on the
                        // negated comparison being false.
                        let c = if when { cmp.negate() } else { cmp };
                        if let Some(k) = self.int_known(r).and_then(|v| i32::try_from(v).ok()) {
                            let a = self.operand(l, &[])?;
                            out.push(self.emit(Op::BrCmpIK(c, a, k, 0), span));
                            return Ok(());
                        }
                        let a = self.operand(l, &[r])?;
                        let b = self.operand(r, &[])?;
                        out.push(self.emit(Op::BrCmpI(c, a, b, 0), span));
                        return Ok(());
                    }
                    let a = self.operand(l, &[r])?;
                    let b = self.operand(r, &[])?;
                    out.push(self.emit(Op::BrCmp(cmp, when, a, b, 0), span));
                    return Ok(());
                }
            }
            ExprKind::Bool(b) => {
                if *b == when {
                    out.push(self.emit(Op::Jump(0), span));
                }
                return Ok(());
            }
            _ => {}
        }
        let r = self.operand(cond, &[])?;
        out.push(self.emit(Op::JumpIf(r, when, 0), span));
        Ok(())
    }

    fn close_loop(&mut self, cont: u32, end: u32) {
        let l = self.cur().loops.pop().expect("loop");
        self.patch_all(l.breaks, end);
        self.patch_all(l.continues, cont);
    }

    fn arith(op: AssignOp, t: &Ty, d: Reg, a: Reg, b: Reg) -> Op {
        let (int, float) = (*t == Ty::Int, *t == Ty::Float);
        match op {
            AssignOp::Add if int => Op::AddI(d, a, b),
            AssignOp::Sub if int => Op::SubI(d, a, b),
            AssignOp::Mul if int => Op::MulI(d, a, b),
            AssignOp::Div if int => Op::DivI(d, a, b),
            AssignOp::Rem if int => Op::RemI(d, a, b),
            AssignOp::Add if float => Op::AddF(d, a, b),
            AssignOp::Sub if float => Op::SubF(d, a, b),
            AssignOp::Mul if float => Op::MulF(d, a, b),
            AssignOp::Div if float => Op::DivF(d, a, b),
            AssignOp::Add => Op::Arith(Arith::Add, d, a, b),
            AssignOp::Sub => Op::Arith(Arith::Sub, d, a, b),
            AssignOp::Mul => Op::Arith(Arith::Mul, d, a, b),
            AssignOp::Div => Op::Arith(Arith::Div, d, a, b),
            AssignOp::Rem | AssignOp::Set => Op::Arith(Arith::Rem, d, a, b),
        }
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span) -> CResult<()> {
        let tt = self.ty(target);
        if let ExprKind::Name(n) = &target.kind {
            let slot = self.local(&n.text)?.ok_or("internal: assign target")?;
            if op == AssignOp::Set {
                // `x = x.update(..)` with a single use of x moves x instead of copying it.
                if count_name(value, &n.text) == 1 {
                    self.cur().take = Some(n.text.clone());
                }
                let r = self.expr_to(value, slot);
                self.cur().take = None;
                return r;
            }
            // `x += 1` updates the register with the constant directly.
            if let (Some(ar), Some(k)) = (
                assign_arith(op),
                self.imm(value, tt == Ty::Int, tt == Ty::Float),
            ) {
                self.emit(Self::imm_op(ar, slot, slot, k), span);
                return Ok(());
            }
            let v = self.operand(value, &[])?;
            self.emit(Self::arith(op, &tt, slot, slot, v), span);
            return Ok(());
        }
        let mut steps = Vec::new();
        let root = self.place(target, &mut steps)?;
        // `x.f = v` and `x.f += v` write the field of the local in place.
        if let [Step::Field(i)] = steps[..] {
            if op == AssignOp::Set {
                let v = self.operand(value, &[])?;
                self.emit(Op::PutField(root, i, v), span);
            } else {
                let t = self.temp()?;
                self.emit(Op::Field(t, root, i), span);
                match (
                    assign_arith(op),
                    self.imm(value, tt == Ty::Int, tt == Ty::Float),
                ) {
                    (Some(ar), Some(k)) => {
                        self.emit(Self::imm_op(ar, t, t, k), span);
                    }
                    _ => {
                        let v = self.operand(value, &[])?;
                        self.emit(Self::arith(op, &tt, t, t, v), span);
                    }
                }
                self.emit(Op::PutField(root, i, t), span);
            }
            return Ok(());
        }
        let keys = self.place_keys(&steps)?;
        let v = if op == AssignOp::Set {
            let t = self.temp()?;
            self.expr_to(value, t)?;
            t
        } else {
            let mut c = root;
            for (s, k) in steps.iter().zip(&keys) {
                let t = self.temp()?;
                match (s, k) {
                    (Step::Field(i), _) => self.emit(Op::Field(t, c, *i), span),
                    (_, Some(k)) => self.emit(Op::Index(t, c, *k), span),
                    _ => return Err("internal: place key".into()),
                };
                c = t;
            }
            let v = self.operand(value, &[])?;
            self.emit(Self::arith(op, &tt, c, c, v), span);
            c
        };
        let (last, upper) = steps.split_last().ok_or("internal: empty place")?;
        let (last_key, upper_keys) = keys.split_last().ok_or("internal: empty place")?;
        let chain = self.take_down(root, upper, upper_keys, span)?;
        let parent = *chain.last().unwrap();
        match (last, last_key) {
            (Step::Field(i), _) => self.emit(Op::PutField(parent, *i, v), span),
            (Step::Index(_), Some(k)) => self.emit(Op::PutIndex(parent, *k, v), span),
            _ => return Err("internal: place key".into()),
        };
        self.put_up(upper, upper_keys, &chain, span);
        Ok(())
    }
}

fn global_path(g: Global) -> Option<CPath> {
    match g {
        Global::Adt(id) => Some(CPath::Adt(id)),
        Global::Fn(id) => Some(CPath::Fn(id)),
        Global::Const(id) => Some(CPath::Const(id)),
        Global::Flow(id) => Some(CPath::Flow(id)),
        Global::View(_) => None,
    }
}

/// How often `name` is read in `e`, including inside anonymous functions.
fn count_name(e: &Expr, name: &str) -> usize {
    let mut n = 0;
    walk_expr(e, &mut |x| {
        if let ExprKind::Name(m) = &x.kind {
            if m.text == name {
                n += 1;
            }
        }
    });
    // Shorthand fields `{name}` read the local too.
    walk_expr(e, &mut |x| {
        if let ExprKind::Construct(_, fs) | ExprKind::With(_, fs) = &x.kind {
            n += fs
                .iter()
                .filter(|f| f.value.is_none() && f.name.text == name)
                .count();
        }
    });
    n
}

fn walk_expr(e: &Expr, f: &mut dyn FnMut(&Expr)) {
    f(e);
    let mut go = |x: &Expr| walk_expr(x, f);
    match &e.kind {
        ExprKind::Variant(_, Some(args)) | ExprKind::Array(args) | ExprKind::Tuple(args) => {
            args.iter().for_each(&mut go)
        }
        ExprKind::Field(b, _)
        | ExprKind::TypeArgs(b, _)
        | ExprKind::Unary(_, b)
        | ExprKind::Try(b) => go(b),
        ExprKind::Call(c, args) => {
            go(c);
            args.iter().for_each(&mut go);
        }
        ExprKind::Index(a, b) | ExprKind::Binary(_, a, b) => {
            go(a);
            go(b);
        }
        ExprKind::Construct(b, fs) | ExprKind::With(b, fs) => {
            go(b);
            fs.iter().filter_map(|x| x.value.as_ref()).for_each(&mut go);
        }
        ExprKind::MapLit(_, _, entries) => entries.iter().for_each(|(k, v)| {
            go(k);
            go(v);
        }),
        ExprKind::Match(s, arms) => {
            go(s);
            for a in arms {
                if let Some(g) = &a.guard {
                    go(g);
                }
                match &a.body {
                    ArmBody::Expr(x) => go(x),
                    ArmBody::Block(b) => walk_block(b, &mut go),
                }
            }
        }
        ExprKind::Lambda(_, _, body) => match &**body {
            Body::Expr(x) => go(x),
            Body::Block(b) => walk_block(b, &mut go),
        },
        _ => {}
    }
}

fn walk_block(b: &Block, f: &mut dyn FnMut(&Expr)) {
    for s in &b.stmts {
        match &s.kind {
            StmtKind::Let { value, .. }
            | StmtKind::Return(Some(value))
            | StmtKind::Expr(value)
            | StmtKind::Output(value) => f(value),
            StmtKind::State { init: value, .. } | StmtKind::Next { value, .. } => f(value),
            StmtKind::Assign { target, value, .. } => {
                f(target);
                f(value);
            }
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                f(cond);
                walk_block(then, f);
                if let Some(o) = otherwise {
                    walk_block(o, f);
                }
            }
            StmtKind::While { cond, body } => {
                f(cond);
                walk_block(body, f);
            }
            StmtKind::For { iter, body, .. } => {
                f(iter);
                walk_block(body, f);
            }
            _ => {}
        }
    }
}

/// A checked type as a runtime description; `gens` are the declaration's type parameters.
fn desc(ck: &Checker, ty: &Ty, gens: &[GenId]) -> TypeDesc {
    let d = |t: &Ty| desc(ck, t, gens);
    match ty {
        Ty::Int => TypeDesc::Int,
        Ty::Float => TypeDesc::Float,
        Ty::Bool => TypeDesc::Bool,
        Ty::Str => TypeDesc::Str,
        Ty::Unit => TypeDesc::Unit,
        Ty::Array(t) => TypeDesc::Array(Box::new(d(t))),
        Ty::Map(k, v) => TypeDesc::Map(Box::new(d(k)), Box::new(d(v))),
        Ty::Option(t) => TypeDesc::Adt(OPTION, vec![d(t)]),
        Ty::Result(t, e) => TypeDesc::Adt(RESULT, vec![d(t), d(e)]),
        Ty::Adt(id, args) => TypeDesc::Adt(rt_adt(*id), args.iter().map(d).collect()),
        Ty::Param(g) => match gens.iter().position(|x| x == g) {
            Some(i) => TypeDesc::Param(i as u32),
            None => TypeDesc::Other(ck.decls.show(ty)),
        },
        Ty::Point3 => TypeDesc::Point,
        Ty::Vec3 => TypeDesc::Vec,
        Ty::EntityId => TypeDesc::EntityId,
        Ty::LinkId => TypeDesc::LinkId,
        other => TypeDesc::Other(ck.decls.show(other)),
    }
}

/// Whether evaluating `e` might change the local `name` in place: a mutating method call
/// on it, or statements nested in a `match` arm.
fn may_change(e: &Expr, name: &str) -> bool {
    let mut changes = false;
    walk_expr(e, &mut |x| match &x.kind {
        ExprKind::Call(callee, _) => {
            if let ExprKind::Field(base, m) = &callee.kind {
                let mut root = &**base;
                while let ExprKind::Field(b, _) | ExprKind::Index(b, _) = &root.kind {
                    root = b;
                }
                let mutating = matches!(m.text.as_str(), "append" | "remove" | "int" | "float");
                if mutating && matches!(&root.kind, ExprKind::Name(n) if n.text == name) {
                    changes = true;
                }
            }
        }
        ExprKind::Match(_, arms) => {
            if arms.iter().any(|a| matches!(a.body, ArmBody::Block(_))) {
                changes = true;
            }
        }
        _ => {}
    });
    changes
}

/// Rewrites every register operand of an op.
fn map_regs(op: &mut Op, f: &dyn Fn(Reg) -> Reg) {
    use Op::*;
    match op {
        Jump(_) => {}
        Unit(a)
        | Return(a)
        | Bool(a, _)
        | Int(a, _)
        | Float(a, _)
        | Const(a, _)
        | JumpIf(a, _, _)
        | BrCmpIK(_, a, _, _)
        | BrTag(a, _, _) => *a = f(*a),
        Move(a, b)
        | Take(a, b)
        | NegI(a, b)
        | NegF(a, b)
        | Neg(a, b)
        | Not(a, b)
        | Append(a, b)
        | AddIK(a, b, _)
        | ArithIK(_, a, b, _)
        | ArithFK(_, a, b, _)
        | Field(a, b, _)
        | VField(a, b, _)
        | BField(a, b, _)
        | TakeField(a, b, _)
        | TryOr(a, b, _)
        | BrCmpI(_, a, b, _)
        | BrCmp(_, _, a, b, _)
        | PutField(a, _, b)
        | Array(a, b, _)
        | Map(a, b, _)
        | Record(_, a, b, _)
        | Variant(_, _, a, b, _)
        | Tuple(a, b, _)
        | Call(_, a, b, _)
        | Closure(_, a, b, _)
        | Builtin(_, a, b, _) => {
            *a = f(*a);
            *b = f(*b);
        }
        AddI(a, b, c)
        | SubI(a, b, c)
        | MulI(a, b, c)
        | DivI(a, b, c)
        | RemI(a, b, c)
        | AddF(a, b, c)
        | SubF(a, b, c)
        | MulF(a, b, c)
        | DivF(a, b, c)
        | Arith(_, a, b, c)
        | Compare(_, a, b, c)
        | Index(a, b, c)
        | TakeIndex(a, b, c)
        | PutIndex(a, b, c)
        | MapAt(_, a, b, c)
        | ForNext(a, b, c, _)
        | CallValue(a, b, c, _)
        | Method(_, a, b, c, _)
        | MethodMut(_, a, b, c, _) => {
            *a = f(*a);
            *b = f(*b);
            *c = f(*c);
        }
        P3(_, a, b, c, d) => {
            *a = f(*a);
            *b = f(*b);
            *c = f(*c);
            *d = f(*d);
        }
    }
}

/// The jump target of an op, if it has one.
fn target_of(op: &Op) -> Option<u32> {
    match *op {
        Op::Jump(t)
        | Op::JumpIf(_, _, t)
        | Op::BrCmp(_, _, _, _, t)
        | Op::BrCmpI(_, _, _, t)
        | Op::BrCmpIK(_, _, _, t)
        | Op::BrTag(_, _, t)
        | Op::ForNext(_, _, _, t)
        | Op::TryOr(_, _, t) => Some(t),
        _ => None,
    }
}

fn with_target(op: Op, t: u32) -> Op {
    match op {
        Op::Jump(_) => Op::Jump(t),
        Op::JumpIf(r, w, _) => Op::JumpIf(r, w, t),
        Op::BrCmp(c, w, a, b, _) => Op::BrCmp(c, w, a, b, t),
        Op::BrCmpI(c, a, b, _) => Op::BrCmpI(c, a, b, t),
        Op::BrCmpIK(c, a, k, _) => Op::BrCmpIK(c, a, k, t),
        Op::BrTag(s, tag, _) => Op::BrTag(s, tag, t),
        Op::ForNext(a, i, x, _) => Op::ForNext(a, i, x, t),
        Op::TryOr(d, r, _) => Op::TryOr(d, r, t),
        other => other,
    }
}

/// Jumps that land on a `Jump` go straight to its target, and a `Jump` that lands on
/// `Return` returns. The budget is checked on backward `Jump`s only, so other ops are
/// only redirected forwards.
fn thread_jumps(code: &mut [Op]) {
    for at in 0..code.len() {
        let Some(mut t) = target_of(&code[at]) else {
            continue;
        };
        let jump = matches!(code[at], Op::Jump(_));
        for _ in 0..8 {
            match code.get(t as usize) {
                Some(Op::Jump(next)) if jump || *next as usize > at => t = *next,
                _ => break,
            }
        }
        code[at] = match code.get(t as usize) {
            Some(Op::Return(r)) if jump => Op::Return(*r),
            _ => with_target(code[at], t),
        };
    }
}

fn assign_arith(op: AssignOp) -> Option<Arith> {
    match op {
        AssignOp::Add => Some(Arith::Add),
        AssignOp::Sub => Some(Arith::Sub),
        AssignOp::Mul => Some(Arith::Mul),
        AssignOp::Div => Some(Arith::Div),
        AssignOp::Rem => Some(Arith::Rem),
        AssignOp::Set => None,
    }
}
