//! Lowers a checked program to bytecode. Assumes the checker accepted it.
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

struct Loop {
    breaks: Vec<usize>,
    continues: Vec<usize>,
}

struct Builder {
    name: String,
    module: ModId,
    code: Vec<Op>,
    spans: Vec<Span>,
    scopes: Vec<HashMap<String, u16>>,
    locals: u32,
    params: u16,
    /// (name, slot here, slot in the enclosing function)
    captures: Vec<(String, u16, u16)>,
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

    // ---- builders ----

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
        let op = &mut self.cur().code[at];
        *op = match *op {
            Op::Jump(_) => Op::Jump(target),
            Op::JumpIfFalse(_) => Op::JumpIfFalse(target),
            Op::JumpIfTrue(_) => Op::JumpIfTrue(target),
            Op::TryOr(_) => Op::TryOr(target),
            Op::BrCmpLL(c, a, b, _) => Op::BrCmpLL(c, a, b, target),
            Op::BrCmpLI(c, a, v, _) => Op::BrCmpLI(c, a, v, target),
            Op::ForNext(a, i, x, _) => Op::ForNext(a, i, x, target),
            Op::BrTagL(s, tag, _) => Op::BrTagL(s, tag, target),
            other => other,
        };
    }

    fn new_slot(&mut self) -> CResult<u16> {
        let b = self.cur();
        if b.locals >= u16::MAX as u32 {
            return Err(format!("{} uses too many local variables", b.name));
        }
        b.locals += 1;
        Ok((b.locals - 1) as u16)
    }

    fn declare(&mut self, name: &str) -> CResult<u16> {
        let slot = self.new_slot()?;
        self.cur()
            .scopes
            .last_mut()
            .unwrap()
            .insert(name.to_string(), slot);
        Ok(slot)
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

    /// Slot of a local in the current function, capturing it from enclosing functions if needed.
    fn local(&mut self, name: &str) -> CResult<Option<u16>> {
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
                b.locals += 1;
                let s = (b.locals - 1) as u16;
                b.captures.push((name.to_string(), s, outer));
                b.scopes[0].insert(name.to_string(), s);
                s
            };
        }
        Ok(Some(slot))
    }

    fn finish(&mut self, index: u32) {
        let mut b = self.b.pop().expect("builder");
        thread_jumps(&mut b.code);
        let captures: Vec<u16> = b.captures.iter().map(|c| c.1).collect();
        self.funcs[index as usize] = Some(Function {
            name: b.name,
            params: b.params,
            locals: b.locals as u16,
            captures,
            code: b.code,
            spans: b.spans,
        });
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
                self.expr(e)?;
                self.emit(Op::Return, e.span);
            }
            Body::Block(b) => {
                self.block(b)?;
                self.emit(Op::Unit, b.span);
                self.emit(Op::Return, b.span);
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
        self.finish(f);
        Ok(())
    }

    fn compile_view(&mut self, v: ViewId, slot: u32) -> CResult<()> {
        let info = &self.ck.decls.views[v as usize];
        let ItemKind::View(d) = &self.item(info.module, info.item).kind else {
            unreachable!()
        };
        let params: Vec<&str> = d.params.iter().map(|p| p.name.text.as_str()).collect();
        self.start(info.name.clone(), info.module, &params)?;
        self.body(&d.body)?;
        self.finish(slot);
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
        self.expr(e)?;
        self.emit(Op::Return, e.span);
        self.finish(slot);
        Ok(())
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

        let params: Vec<&str> = d.params.iter().map(|p| p.name.text.as_str()).collect();
        self.start(format!("{} init", info.name), info.module, &params)?;
        for (name, e) in &states {
            self.expr(e)?;
            let slot = self.declare(&name.text)?;
            self.emit(Op::Store(slot), name.span);
        }
        for (name, _) in &states {
            let slot = self.local(&name.text)?.expect("state local");
            self.emit(Op::Load(slot), name.span);
        }
        self.emit(Op::Record(state_adt, states.len() as u16), d.name.span);
        self.emit(Op::Return, d.name.span);
        self.finish(init);

        let mut step_params: Vec<&str> = vec!["$state"];
        step_params.extend(d.step.iter().map(|p| p.name.text.as_str()));
        step_params.push("tick");
        self.start(format!("{} step", info.name), info.module, &step_params)?;
        let state_slot = self.local("$state")?.expect("state param");
        let mut state_slots = Vec::new();
        let mut next_slots = Vec::new();
        for (i, (name, _)) in states.iter().enumerate() {
            self.emit(Op::Load(state_slot), name.span);
            self.emit(Op::Field(i as u16), name.span);
            let s = self.declare(&name.text)?;
            self.emit(Op::Store(s), name.span);
            state_slots.push(s);
            next_slots.push(None);
        }
        let out = self.new_slot()?;
        self.emit(Op::Unit, d.name.span);
        self.emit(Op::Store(out), d.name.span);
        for s in d.body.stmts.iter().skip(states.len()) {
            match &s.kind {
                StmtKind::Next { name, value } => {
                    let i = states
                        .iter()
                        .position(|(n, _)| n.text == name.text)
                        .expect("checked state");
                    self.expr(value)?;
                    let slot = self.new_slot()?;
                    self.emit(Op::Store(slot), s.span);
                    next_slots[i] = Some(slot);
                }
                StmtKind::Output(e) => {
                    self.expr(e)?;
                    self.emit(Op::Store(out), s.span);
                }
                _ => self.stmt(s)?,
            }
        }
        for (i, (name, _)) in states.iter().enumerate() {
            let slot = next_slots[i].unwrap_or(state_slots[i]);
            self.emit(Op::Take(slot), name.span);
        }
        self.emit(Op::Record(state_adt, states.len() as u16), d.name.span);
        self.emit(Op::Take(out), d.name.span);
        self.emit(Op::Tuple(2), d.name.span);
        self.emit(Op::Return, d.name.span);
        self.finish(step);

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

    fn path_value(&mut self, p: CPath, span: Span) -> CResult<()> {
        match p {
            CPath::Const(id) => match self.ck.decls.consts[id as usize].value.clone() {
                Some(ConstVal::Int(v)) => {
                    self.emit(Op::Int(v), span);
                }
                Some(ConstVal::Float(v)) => {
                    self.emit(Op::Float(v), span);
                }
                Some(ConstVal::Bool(v)) => {
                    self.emit(Op::Bool(v), span);
                }
                Some(ConstVal::Str(s)) => {
                    let c = self.str_const(&s);
                    self.emit(Op::Const(c), span);
                }
                None => return Err("internal: a constant without a value".into()),
            },
            CPath::Fn(f) => {
                let c = self.fn_value(f);
                self.emit(Op::Const(c), span);
            }
            CPath::Variant(adt, tag) => {
                let c = self.unit_variant(adt, tag);
                self.emit(Op::Const(c), span);
            }
            _ => return Err("internal: a type or module used as a value".into()),
        }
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

    fn expr(&mut self, e: &Expr) -> CResult<()> {
        let span = e.span;
        match &e.kind {
            ExprKind::Int(v) => {
                self.emit(Op::Int(*v), span);
            }
            ExprKind::Float(v) => {
                self.emit(Op::Float(*v), span);
            }
            ExprKind::Bool(v) => {
                self.emit(Op::Bool(*v), span);
            }
            ExprKind::Str(s) => {
                let c = self.str_const(s);
                self.emit(Op::Const(c), span);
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
                        self.emit(Op::Take(slot), span);
                    } else {
                        self.emit(Op::Load(slot), span);
                    }
                }
                None => {
                    let p = self
                        .path(e)
                        .ok_or_else(|| format!("internal: unresolved name {}", n.text))?;
                    self.path_value(p, span)?;
                }
            },
            ExprKind::Variant(name, args) => {
                let ty = self.ty(e);
                let (adt, tag) = self
                    .variant_of(&ty, &name.text)
                    .ok_or("internal: unresolved variant")?;
                self.variant(adt, tag, args.as_deref(), span)?;
            }
            ExprKind::Field(base, name) => {
                if let Some(p) = self.path(e) {
                    return self.path_value(p, span);
                }
                let local = self.plain_local(base)?;
                if local.is_none() {
                    self.expr(base)?;
                }
                let bt = self.ty(base);
                let op = match (&bt, name.text.as_str()) {
                    (Ty::Adt(..), _) => Op::Field(
                        self.record_field(&bt, &name.text)
                            .ok_or("internal: field")?,
                    ),
                    (_, "id") => Op::BuiltinField(BField::Id),
                    (_, "position") => Op::BuiltinField(BField::Position),
                    (_, "payload") => Op::BuiltinField(BField::Payload),
                    (_, "source") => Op::BuiltinField(BField::Source),
                    (_, "target") => Op::BuiltinField(BField::Target),
                    (_, "key") => Op::BuiltinField(BField::Key),
                    (_, "x") => Op::BuiltinField(BField::X),
                    (_, "y") => Op::BuiltinField(BField::Y),
                    (_, "z") => Op::BuiltinField(BField::Z),
                    _ => return Err(format!("internal: field {}", name.text)),
                };
                // Reading a field of a local needs no copy of the whole value.
                let op = match (local, op) {
                    (Some(s), Op::Field(i)) => Op::LoadField(s, i),
                    (Some(s), Op::BuiltinField(f)) => Op::LoadBField(s, f),
                    (Some(_), _) => return Err("internal: field op".into()),
                    (None, op) => op,
                };
                self.emit(op, span);
            }
            ExprKind::TypeArgs(..) => {
                let p = self.path(e).ok_or("internal: type arguments")?;
                self.path_value(p, span)?;
            }
            ExprKind::Call(callee, args) => self.call(e, callee, args)?,
            ExprKind::Index(base, index) => {
                self.expr(base)?;
                self.expr(index)?;
                self.emit(Op::Index, span);
            }
            ExprKind::Construct(path, fields) => {
                let ty = self.ty(e);
                match &ty {
                    Ty::Point3 | Ty::Vec3 => {
                        for name in ["x", "y", "z"] {
                            let f = fields
                                .iter()
                                .find(|f| f.name.text == name)
                                .ok_or("internal: point field")?;
                            self.field_init(f)?;
                        }
                        self.emit(Op::P3(ty == Ty::Vec3), span);
                    }
                    Ty::Adt(id, _) => {
                        let id = *id;
                        let AdtKind::Record(decl) = &self.ck.decls.adts[id as usize].kind else {
                            return Err("internal: construct".into());
                        };
                        let names: Vec<String> = decl.iter().map(|f| f.name.clone()).collect();
                        for (i, name) in names.iter().enumerate() {
                            match fields.iter().find(|f| &f.name.text == name) {
                                Some(f) => self.field_init(f)?,
                                None => {
                                    let func = *self
                                        .defaults
                                        .get(&(id, i))
                                        .ok_or("internal: missing default")?;
                                    self.emit(Op::Call(func, 0), path.span);
                                }
                            }
                        }
                        self.emit(Op::Record(rt_adt(id), names.len() as u16), span);
                    }
                    _ => return Err("internal: construct type".into()),
                }
            }
            ExprKind::With(base, fields) => {
                self.expr(base)?;
                let bt = self.ty(base);
                for f in fields {
                    let i = self
                        .record_field(&bt, &f.name.text)
                        .ok_or("internal: with field")?;
                    self.field_init(f)?;
                    self.emit(Op::SetField(i), f.name.span);
                }
            }
            ExprKind::Array(items) => {
                for i in items {
                    self.expr(i)?;
                }
                self.emit(Op::Array(items.len() as u32), span);
            }
            ExprKind::MapLit(_, _, entries) => {
                for (k, v) in entries {
                    self.expr(k)?;
                    self.expr(v)?;
                }
                self.emit(Op::Map(entries.len() as u32), span);
            }
            ExprKind::Unary(op, inner) => {
                self.expr(inner)?;
                let t = self.ty(inner);
                let op = match (op, t) {
                    (UnOp::Not, _) => Op::Not,
                    (UnOp::Neg, Ty::Int) => Op::NegI,
                    (UnOp::Neg, Ty::Float) => Op::NegF,
                    (UnOp::Neg, _) => Op::Neg,
                };
                self.emit(op, span);
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, span)?,
            ExprKind::Try(inner) => {
                self.expr(inner)?;
                let at = self.emit(Op::TryOr(0), span);
                self.emit(Op::Return, span);
                let ok = self.here();
                self.patch(at, ok);
            }
            ExprKind::Match(subject, arms) => self.match_(subject, arms, false)?,
            ExprKind::Tuple(items) => {
                for i in items {
                    self.expr(i)?;
                }
                self.emit(Op::Tuple(items.len() as u16), span);
            }
            ExprKind::Lambda(params, _, body) => self.lambda(params, body, span)?,
        }
        Ok(())
    }

    fn field_init(&mut self, f: &FieldInit) -> CResult<()> {
        match &f.value {
            Some(v) => self.expr(v),
            None => {
                let slot = self.local(&f.name.text)?.ok_or("internal: shorthand")?;
                self.emit(Op::Load(slot), f.name.span);
                Ok(())
            }
        }
    }

    fn variant(&mut self, adt: AdtRef, tag: u32, args: Option<&[Expr]>, span: Span) -> CResult<()> {
        match args {
            Some(args) if !args.is_empty() => {
                for a in args {
                    self.expr(a)?;
                }
                self.emit(Op::Variant(adt, tag, args.len() as u16), span);
            }
            _ => {
                let c = self.unit_variant(adt, tag);
                self.emit(Op::Const(c), span);
            }
        }
        Ok(())
    }

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr, span: Span) -> CResult<()> {
        match op {
            BinOp::And | BinOp::Or => {
                self.expr(l)?;
                let short = self.emit(
                    if op == BinOp::And {
                        Op::JumpIfFalse(0)
                    } else {
                        Op::JumpIfTrue(0)
                    },
                    span,
                );
                self.expr(r)?;
                let done = self.emit(Op::Jump(0), span);
                let at = self.here();
                self.patch(short, at);
                self.emit(Op::Bool(op == BinOp::Or), span);
                let end = self.here();
                self.patch(done, end);
                return Ok(());
            }
            _ => {}
        }
        self.expr(l)?;
        self.expr(r)?;
        let (lt, rt) = (self.ty(l), self.ty(r));
        let int = lt == Ty::Int && rt == Ty::Int;
        let float = lt == Ty::Float && rt == Ty::Float;
        let o = match op {
            BinOp::Eq => Op::Eq,
            BinOp::Ne => Op::Ne,
            BinOp::Lt => Op::Lt,
            BinOp::Le => Op::Le,
            BinOp::Gt => Op::Gt,
            BinOp::Ge => Op::Ge,
            BinOp::Add if int => Op::AddI,
            BinOp::Sub if int => Op::SubI,
            BinOp::Mul if int => Op::MulI,
            BinOp::Div if int => Op::DivI,
            BinOp::Rem if int => Op::RemI,
            BinOp::Add if float => Op::AddF,
            BinOp::Sub if float => Op::SubF,
            BinOp::Mul if float => Op::MulF,
            BinOp::Div if float => Op::DivF,
            BinOp::Add => Op::Arith(Arith::Add),
            BinOp::Sub => Op::Arith(Arith::Sub),
            BinOp::Mul => Op::Arith(Arith::Mul),
            BinOp::Div => Op::Arith(Arith::Div),
            BinOp::Rem => Op::Arith(Arith::Rem),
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

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Expr]) -> CResult<()> {
        let span = e.span;
        let module = self.cur().module;
        if let ExprKind::Name(n) = &callee.kind {
            if !self.is_local(&n.text)
                && !self.ck.modules[module as usize].scope.contains_key(&n.text)
            {
                let builtin = match n.text.as_str() {
                    "Rng" => Some(Builtin::RngNew),
                    "Space" => Some(Builtin::SpaceNew),
                    other => Builtin::from_name(other),
                };
                if let Some(b) = builtin {
                    for a in args {
                        self.expr(a)?;
                    }
                    self.emit(Op::Builtin(b, args.len() as u8), span);
                    return Ok(());
                }
            }
        }
        if let ExprKind::TypeArgs(base, _) = &callee.kind {
            if matches!(&base.kind, ExprKind::Name(n) if n.text == "Space" && !self.is_local("Space"))
            {
                self.emit(Op::Builtin(Builtin::SpaceNew, 0), span);
                return Ok(());
            }
        }
        if let ExprKind::Field(base, name) = &callee.kind {
            if self.path(base).is_none() {
                let bt = self.ty(base);
                if let Some((m, mutating)) = Self::method_of(&bt, &name.text) {
                    if mutating {
                        return self.mutating_call(base, m, args, span);
                    }
                    self.expr(base)?;
                    for a in args {
                        self.expr(a)?;
                    }
                    self.emit(Op::Method(m, args.len() as u8), span);
                    return Ok(());
                }
            }
        }
        match self.path(callee) {
            Some(CPath::Variant(adt, tag)) => return self.variant(adt, tag, Some(args), span),
            Some(CPath::Fn(f)) => {
                for a in args {
                    self.expr(a)?;
                }
                self.emit(Op::Call(f, args.len() as u8), span);
                return Ok(());
            }
            Some(_) => return Err("internal: calling a type".into()),
            None => {}
        }
        for a in args {
            self.expr(a)?;
        }
        self.expr(callee)?;
        self.emit(Op::CallValue(args.len() as u8), span);
        Ok(())
    }

    /// Splits a place such as `a.b[i]` into its root local and the steps below it.
    fn place<'e>(&mut self, e: &'e Expr, steps: &mut Vec<Step<'e>>) -> CResult<u16> {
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

    /// Evaluates index expressions of a place into temporaries, in order.
    fn place_keys(&mut self, steps: &[Step]) -> CResult<Vec<Option<u16>>> {
        let mut keys = Vec::new();
        for s in steps {
            match s {
                Step::Field(_) => keys.push(None),
                Step::Index(e) => {
                    self.expr(e)?;
                    let t = self.new_slot()?;
                    self.emit(Op::Store(t), e.span);
                    keys.push(Some(t));
                }
            }
        }
        Ok(keys)
    }

    /// Moves the root out and walks down `steps`, leaving the chain of containers on the stack.
    fn take_down(&mut self, root: u16, steps: &[Step], keys: &[Option<u16>], span: Span) {
        self.emit(Op::Take(root), span);
        for (s, k) in steps.iter().zip(keys) {
            match (s, k) {
                (Step::Field(i), _) => {
                    self.emit(Op::TakeField(*i), span);
                }
                (Step::Index(_), Some(k)) => {
                    self.emit(Op::Load(*k), span);
                    self.emit(Op::TakeIndex, span);
                }
                _ => {}
            }
        }
    }

    /// Puts the modified value at the top back through the chain and stores the root.
    fn put_up(&mut self, root: u16, steps: &[Step], span: Span) {
        for s in steps.iter().rev() {
            match s {
                Step::Field(i) => self.emit(Op::PutField(*i), span),
                Step::Index(_) => self.emit(Op::PutIndex, span),
            };
        }
        self.emit(Op::Store(root), span);
    }

    fn mutating_call(&mut self, recv: &Expr, m: Method, args: &[Expr], span: Span) -> CResult<()> {
        let mut steps = Vec::new();
        let root = self.place(recv, &mut steps)?;
        if m == Method::Append && steps.is_empty() {
            self.expr(&args[0])?;
            self.emit(Op::AppendLocal(root), span);
            self.emit(Op::Unit, span);
            return Ok(());
        }
        let keys = self.place_keys(&steps)?;
        let mut arg_slots = Vec::new();
        for a in args {
            self.expr(a)?;
            let t = self.new_slot()?;
            self.emit(Op::Store(t), a.span);
            arg_slots.push(t);
        }
        self.take_down(root, &steps, &keys, span);
        for t in &arg_slots {
            self.emit(Op::Load(*t), span);
        }
        self.emit(Op::MethodMut(m, args.len() as u8), span);
        let result = self.new_slot()?;
        self.emit(Op::Store(result), span);
        self.put_up(root, &steps, span);
        self.emit(Op::Load(result), span);
        Ok(())
    }

    fn lambda(&mut self, params: &[LambdaParam], body: &Body, span: Span) -> CResult<()> {
        let module = self.cur().module;
        let index = self.reserve();
        let names: Vec<&str> = params.iter().map(|p| p.name.text.as_str()).collect();
        let parent = self.cur().name.clone();
        self.start(format!("{parent} lambda"), module, &names)?;
        self.body(body)?;
        let captures: Vec<u16> = self.cur().captures.iter().map(|c| c.2).collect();
        self.finish(index);
        for slot in &captures {
            self.emit(Op::Load(*slot), span);
        }
        self.emit(Op::Closure(index, captures.len() as u16), span);
        Ok(())
    }

    // ---- match ----

    /// Leaves the match value on the stack for expressions; nothing for statements.
    fn match_(&mut self, subject: &Expr, arms: &[Arm], as_stmt: bool) -> CResult<()> {
        let st = self.ty(subject);
        // Arm tests run before any arm body and bindings copy, so a local subject is tested
        // where it lives.
        let subj = match self.plain_local(subject)? {
            Some(s) => s,
            None => {
                self.expr(subject)?;
                let s = self.new_slot()?;
                self.emit(Op::Store(s), subject.span);
                s
            }
        };
        let mut ends = Vec::new();
        for arm in arms {
            self.push_scope();
            let mut fails = Vec::new();
            self.pattern(&arm.pattern, subj, &st, &mut fails)?;
            if let Some(g) = &arm.guard {
                self.expr(g)?;
                fails.push(self.emit(Op::JumpIfFalse(0), g.span));
            }
            match &arm.body {
                ArmBody::Expr(body) => {
                    self.expr(body)?;
                    if as_stmt {
                        self.emit(Op::Pop, body.span);
                    }
                }
                ArmBody::Block(b) => self.block(b)?,
            }
            ends.push(self.emit(Op::Jump(0), arm.span));
            let next = self.here();
            for f in fails {
                self.patch(f, next);
            }
            self.pop_scope();
        }
        if !as_stmt {
            // Unreachable: the checker proved the arms exhaustive.
            self.emit(Op::Unit, subject.span);
        }
        let end = self.here();
        for j in ends {
            self.patch(j, end);
        }
        Ok(())
    }

    fn pattern(&mut self, p: &Pattern, slot: u16, ty: &Ty, fails: &mut Vec<usize>) -> CResult<()> {
        let span = p.span;
        match &p.kind {
            PatternKind::Wildcard => {}
            PatternKind::Bind(n) => {
                self.emit(Op::Load(slot), span);
                let s = self.declare(&n.text)?;
                self.emit(Op::Store(s), span);
            }
            PatternKind::Int(v) => {
                self.emit(Op::Load(slot), span);
                self.emit(Op::Int(*v), span);
                self.emit(Op::Eq, span);
                fails.push(self.emit(Op::JumpIfFalse(0), span));
            }
            PatternKind::Str(s) => {
                self.emit(Op::Load(slot), span);
                let c = self.str_const(s);
                self.emit(Op::Const(c), span);
                self.emit(Op::Eq, span);
                fails.push(self.emit(Op::JumpIfFalse(0), span));
            }
            PatternKind::Bool(b) => {
                self.emit(Op::Load(slot), span);
                fails.push(self.emit(
                    if *b {
                        Op::JumpIfFalse(0)
                    } else {
                        Op::JumpIfTrue(0)
                    },
                    span,
                ));
            }
            PatternKind::Tuple(items) => {
                let Ty::Tuple(tys) = ty else {
                    return Err("internal: tuple pattern".into());
                };
                for (i, (item, t)) in items.iter().zip(tys).enumerate() {
                    if matches!(item.kind, PatternKind::Wildcard) {
                        continue;
                    }
                    self.emit(Op::LoadVariantField(slot, i as u16), span);
                    let s = self.new_slot()?;
                    self.emit(Op::Store(s), span);
                    self.pattern(item, s, t, fails)?;
                }
            }
            PatternKind::Variant(_, name, args) => {
                let (_, tag) = self
                    .variant_of(ty, &name.text)
                    .ok_or("internal: pattern variant")?;
                fails.push(self.emit(Op::BrTagL(slot, tag, 0), span));
                let tys = self.variant_fields(ty, tag);
                for (i, (a, t)) in args.iter().zip(&tys).enumerate() {
                    if matches!(a.kind, PatternKind::Wildcard) {
                        continue;
                    }
                    self.emit(Op::LoadVariantField(slot, i as u16), span);
                    let s = self.new_slot()?;
                    self.emit(Op::Store(s), span);
                    self.pattern(a, s, t, fails)?;
                }
            }
        }
        Ok(())
    }

    // ---- statements ----

    fn block(&mut self, b: &Block) -> CResult<()> {
        self.push_scope();
        for s in &b.stmts {
            self.stmt(s)?;
        }
        self.pop_scope();
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> CResult<()> {
        let span = s.span;
        match &s.kind {
            StmtKind::Let { name, value, .. } => {
                self.expr(value)?;
                let slot = self.declare(&name.text)?;
                self.emit(Op::Store(slot), span);
            }
            StmtKind::Assign { target, op, value } => self.assign(target, *op, value, span)?,
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                let skip = self.jump_if_false(cond)?;
                self.block(then)?;
                match otherwise {
                    Some(o) => {
                        let done = self.emit(Op::Jump(0), span);
                        let at = self.here();
                        self.patch(skip, at);
                        self.block(o)?;
                        let end = self.here();
                        self.patch(done, end);
                    }
                    None => {
                        let at = self.here();
                        self.patch(skip, at);
                    }
                }
            }
            StmtKind::While { cond, body } => {
                let top = self.here();
                let exit = self.jump_if_false(cond)?;
                self.cur().loops.push(Loop {
                    breaks: vec![],
                    continues: vec![],
                });
                self.block(body)?;
                self.emit(Op::Jump(top), span);
                let end = self.here();
                self.patch(exit, end);
                self.close_loop(top, end);
            }
            StmtKind::For {
                index,
                item,
                iter,
                body,
            } => {
                let it = self.ty(iter);
                self.expr(iter)?;
                let coll = self.new_slot()?;
                self.emit(Op::Store(coll), span);
                let i = self.new_slot()?;
                self.emit(Op::Int(0), span);
                self.emit(Op::Store(i), span);
                if !matches!(it, Ty::Map(..)) {
                    // Arrays: one fused op per iteration; the index advances before the body.
                    self.push_scope();
                    let x = self.declare(&item.text)?;
                    let top = self.here();
                    let exit = self.emit(Op::ForNext(coll, i, x, 0), span);
                    if let Some(idx) = index {
                        let s = self.declare(&idx.text)?;
                        self.emit(Op::Load(i), span);
                        self.emit(Op::Int(1), span);
                        self.emit(Op::SubI, span);
                        self.emit(Op::Store(s), span);
                    }
                    self.cur().loops.push(Loop {
                        breaks: vec![],
                        continues: vec![],
                    });
                    self.block(body)?;
                    let cont = self.here();
                    self.emit(Op::Jump(top), span);
                    let end = self.here();
                    self.patch(exit, end);
                    self.close_loop(cont, end);
                    self.pop_scope();
                    return Ok(());
                }
                let top = self.here();
                self.emit(Op::Load(i), span);
                self.emit(Op::Load(coll), span);
                self.emit(Op::Builtin(Builtin::Len, 1), span);
                self.emit(Op::Lt, span);
                let exit = self.emit(Op::JumpIfFalse(0), span);
                self.push_scope();
                let is_map = matches!(it, Ty::Map(..));
                if let Some(idx) = index {
                    if is_map {
                        self.emit(Op::Load(coll), span);
                        self.emit(Op::Load(i), span);
                        self.emit(Op::MapKeyAt, span);
                    } else {
                        self.emit(Op::Load(i), span);
                    }
                    let s = self.declare(&idx.text)?;
                    self.emit(Op::Store(s), span);
                }
                self.emit(Op::Load(coll), span);
                self.emit(Op::Load(i), span);
                self.emit(
                    match (is_map, index.is_some()) {
                        (true, true) => Op::MapValueAt,
                        (true, false) => Op::MapKeyAt,
                        (false, _) => Op::Index,
                    },
                    span,
                );
                let s = self.declare(&item.text)?;
                self.emit(Op::Store(s), span);
                self.cur().loops.push(Loop {
                    breaks: vec![],
                    continues: vec![],
                });
                self.block(body)?;
                let cont = self.here();
                self.emit(Op::Load(i), span);
                self.emit(Op::Int(1), span);
                self.emit(Op::AddI, span);
                self.emit(Op::Store(i), span);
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
                match v {
                    Some(v) => self.expr(v)?,
                    None => {
                        self.emit(Op::Unit, span);
                    }
                }
                self.emit(Op::Return, span);
            }
            StmtKind::Expr(e) => match &e.kind {
                ExprKind::Match(subject, arms) => self.match_(subject, arms, true)?,
                _ => {
                    self.expr(e)?;
                    self.emit(Op::Pop, span);
                }
            },
            StmtKind::State { .. } | StmtKind::Next { .. } | StmtKind::Output(_) => {
                return Err("internal: flow statement outside a flow body".into());
            }
        }
        Ok(())
    }

    /// Emits a jump taken when `cond` is false; int comparisons of locals become one fused op.
    fn jump_if_false(&mut self, cond: &Expr) -> CResult<usize> {
        if let ExprKind::Binary(op, l, r) = &cond.kind {
            let cmp = match op {
                BinOp::Eq => Some(Cmp::Eq),
                BinOp::Ne => Some(Cmp::Ne),
                BinOp::Lt => Some(Cmp::Lt),
                BinOp::Le => Some(Cmp::Le),
                BinOp::Gt => Some(Cmp::Gt),
                BinOp::Ge => Some(Cmp::Ge),
                _ => None,
            };
            if let (Some(cmp), Ty::Int, Ty::Int) = (cmp, self.ty(l), self.ty(r)) {
                if let Some(a) = self.plain_local(l)? {
                    if let Some(b) = self.plain_local(r)? {
                        return Ok(self.emit(Op::BrCmpLL(cmp, a, b, 0), cond.span));
                    }
                    if let Some(v) = self.int_known(r) {
                        if let Ok(v) = i32::try_from(v) {
                            return Ok(self.emit(Op::BrCmpLI(cmp, a, v, 0), cond.span));
                        }
                    }
                }
            }
        }
        self.expr(cond)?;
        Ok(self.emit(Op::JumpIfFalse(0), cond.span))
    }

    fn plain_local(&mut self, e: &Expr) -> CResult<Option<u16>> {
        match &e.kind {
            ExprKind::Name(n) if self.cur().take.as_deref() != Some(n.text.as_str()) => {
                self.local(&n.text)
            }
            _ => Ok(None),
        }
    }

    fn close_loop(&mut self, cont: u32, end: u32) {
        let l = self.cur().loops.pop().expect("loop");
        for j in l.breaks {
            self.patch(j, end);
        }
        for j in l.continues {
            self.patch(j, cont);
        }
    }

    fn assign(&mut self, target: &Expr, op: AssignOp, value: &Expr, span: Span) -> CResult<()> {
        let arith = |op: AssignOp, t: &Ty| -> Op {
            let (int, float) = (*t == Ty::Int, *t == Ty::Float);
            match op {
                AssignOp::Add if int => Op::AddI,
                AssignOp::Sub if int => Op::SubI,
                AssignOp::Mul if int => Op::MulI,
                AssignOp::Div if int => Op::DivI,
                AssignOp::Rem if int => Op::RemI,
                AssignOp::Add if float => Op::AddF,
                AssignOp::Sub if float => Op::SubF,
                AssignOp::Mul if float => Op::MulF,
                AssignOp::Div if float => Op::DivF,
                AssignOp::Add => Op::Arith(Arith::Add),
                AssignOp::Sub => Op::Arith(Arith::Sub),
                AssignOp::Mul => Op::Arith(Arith::Mul),
                AssignOp::Div => Op::Arith(Arith::Div),
                AssignOp::Rem | AssignOp::Set => Op::Arith(Arith::Rem),
            }
        };
        let tt = self.ty(target);
        if let ExprKind::Name(n) = &target.kind {
            let slot = self.local(&n.text)?.ok_or("internal: assign target")?;
            if op == AssignOp::Set {
                // `x = x.update(..)` with a single use of x moves x instead of copying it.
                if count_name(value, &n.text) == 1 {
                    self.cur().take = Some(n.text.clone());
                }
                self.expr(value)?;
                self.cur().take = None;
            } else {
                // `x += 1` on an int local updates the slot directly.
                let imm = match (self.int_known(value), op, &tt) {
                    (Some(v), AssignOp::Add, Ty::Int) => i32::try_from(v).ok(),
                    (Some(v), AssignOp::Sub, Ty::Int) => {
                        i32::try_from(v).ok().and_then(|v| v.checked_neg())
                    }
                    _ => None,
                };
                if let Some(imm) = imm {
                    self.emit(Op::AddLocalI(slot, imm), span);
                    return Ok(());
                }
                self.emit(Op::Load(slot), span);
                self.expr(value)?;
                self.emit(arith(op, &tt), span);
            }
            self.emit(Op::Store(slot), span);
            return Ok(());
        }
        let mut steps = Vec::new();
        let root = self.place(target, &mut steps)?;
        let keys = self.place_keys(&steps)?;
        if op == AssignOp::Set {
            self.expr(value)?;
        } else {
            self.emit(Op::Load(root), span);
            for (s, k) in steps.iter().zip(&keys) {
                match (s, k) {
                    (Step::Field(i), _) => {
                        self.emit(Op::Field(*i), span);
                    }
                    (Step::Index(_), Some(k)) => {
                        self.emit(Op::Load(*k), span);
                        self.emit(Op::Index, span);
                    }
                    _ => {}
                }
            }
            self.expr(value)?;
            self.emit(arith(op, &tt), span);
        }
        let v = self.new_slot()?;
        self.emit(Op::Store(v), span);
        let (last, upper) = steps.split_last().ok_or("internal: empty place")?;
        let (last_key, upper_keys) = keys.split_last().ok_or("internal: empty place")?;
        self.take_down(root, upper, upper_keys, span);
        match (last, last_key) {
            (Step::Field(i), _) => {
                self.emit(Op::Load(v), span);
                self.emit(Op::PutField(*i), span);
            }
            (Step::Index(_), Some(k)) => {
                self.emit(Op::Load(*k), span);
                self.emit(Op::Load(v), span);
                self.emit(Op::PutIndex, span);
            }
            _ => return Err("internal: place key".into()),
        }
        self.put_up(root, upper, span);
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

/// The jump target of an op, if it has one.
fn target_of(op: &Op) -> Option<u32> {
    match *op {
        Op::Jump(t)
        | Op::JumpIfFalse(t)
        | Op::JumpIfTrue(t)
        | Op::TryOr(t)
        | Op::BrCmpLL(_, _, _, t)
        | Op::BrCmpLI(_, _, _, t)
        | Op::ForNext(_, _, _, t)
        | Op::BrTagL(_, _, t) => Some(t),
        _ => None,
    }
}

fn with_target(op: Op, t: u32) -> Op {
    match op {
        Op::Jump(_) => Op::Jump(t),
        Op::JumpIfFalse(_) => Op::JumpIfFalse(t),
        Op::JumpIfTrue(_) => Op::JumpIfTrue(t),
        Op::TryOr(_) => Op::TryOr(t),
        Op::BrCmpLL(c, a, b, _) => Op::BrCmpLL(c, a, b, t),
        Op::BrCmpLI(c, a, v, _) => Op::BrCmpLI(c, a, v, t),
        Op::ForNext(a, i, x, _) => Op::ForNext(a, i, x, t),
        Op::BrTagL(s, tag, _) => Op::BrTagL(s, tag, t),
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
        code[at] = if jump && code.get(t as usize) == Some(&Op::Return) {
            Op::Return
        } else {
            with_target(code[at], t)
        };
    }
}
