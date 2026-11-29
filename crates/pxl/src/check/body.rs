//! Checking function, flow and view bodies: expressions, statements and inference.

use std::collections::HashMap;

use super::builtins::{self, BUILTIN_FNS};
use super::{Checker, Global};
use crate::ast::*;
use crate::span::Span;
use crate::types::*;

#[derive(Debug, Clone)]
pub(super) struct Local {
    pub ty: Ty,
    pub mutable: bool,
    /// Why the binding is read-only, for diagnostics.
    pub what: &'static str,
    pub frame: usize,
}

struct Frame {
    /// None in a flow body, where `return` is not allowed.
    ret: Option<Ty>,
    loops: u32,
}

struct FlowCtx {
    states: Vec<(String, Ty)>,
    nexts: Vec<String>,
}

/// What a resolved path names.
#[derive(Debug, Clone)]
pub(super) enum Path {
    Module(ModId),
    Adt(AdtId, Option<Vec<Ty>>),
    Opt(Option<Vec<Ty>>),
    Res(Option<Vec<Ty>>),
    Flow(FlowId),
    Fn(FnId, Option<Vec<Ty>>),
    Const(ConstId),
    Variant(EnumRef, usize),
    /// Already reported.
    Error,
}

#[derive(Debug, Clone)]
pub(super) enum EnumRef {
    Adt(AdtId, Option<Vec<Ty>>),
    Opt(Option<Vec<Ty>>),
    Res(Option<Vec<Ty>>),
}

pub(super) struct Body<'c> {
    pub ck: &'c mut Checker,
    pub module: ModId,
    gens: Vec<(String, GenId)>,
    scopes: Vec<HashMap<String, Local>>,
    frames: Vec<Frame>,
    subst: Vec<Option<Ty>>,
    obligations: Vec<(Ty, Bound, Span)>,
    types: Vec<(ExprId, Ty, Span)>,
    flow: Option<FlowCtx>,
}

pub(super) fn check_fn(ck: &mut Checker, f: FnId) {
    let info = ck.decls.fns[f as usize].clone();
    let ItemKind::Fn(d) = ck.modules[info.module as usize].ast.items[info.item]
        .kind
        .clone()
    else {
        unreachable!()
    };
    let gens = ck.gen_scope(&info.generics);
    let mut b = Body::new(ck, info.module, gens, Some(info.ret.clone()));
    for (p, (name, ty)) in d.params.iter().zip(&info.params) {
        b.declare(&p.name, ty.clone(), false, "parameter");
        let _ = name;
    }
    b.function_body(&d.body, &info.ret, d.name.span);
    b.finish();
}

pub(super) fn check_view(ck: &mut Checker, v: ViewId) {
    let info = ck.decls.views[v as usize].clone();
    let ItemKind::View(d) = ck.modules[info.module as usize].ast.items[info.item]
        .kind
        .clone()
    else {
        unreachable!()
    };
    let mut b = Body::new(ck, info.module, vec![], Some(info.ret.clone()));
    for (p, (_, ty)) in d.params.iter().zip(&info.params) {
        b.declare(&p.name, ty.clone(), false, "parameter");
    }
    b.function_body(&d.body, &info.ret, d.name.span);
    b.finish();
}

pub(super) fn check_defaults(ck: &mut Checker, a: AdtId) {
    let info = ck.decls.adts[a as usize].clone();
    let Some(item) = info.item else { return };
    let ItemKind::Record(d) = ck.modules[info.module as usize].ast.items[item]
        .kind
        .clone()
    else {
        return;
    };
    let AdtKind::Record(fields) = &info.kind else {
        return;
    };
    let gens = ck.gen_scope(&info.generics);
    let mut b = Body::new(ck, info.module, gens, None);
    for (f, fi) in d.fields.iter().zip(fields) {
        if let Some(e) = &f.default {
            b.expect(e, &fi.ty);
        }
    }
    b.finish();
}

pub(super) fn check_flow(ck: &mut Checker, f: FlowId) {
    let info = ck.decls.flows[f as usize].clone();
    let ItemKind::Flow(d) = ck.modules[info.module as usize].ast.items[info.item]
        .kind
        .clone()
    else {
        unreachable!()
    };
    let mut b = Body::new(ck, info.module, vec![], None);
    b.flow = Some(FlowCtx {
        states: vec![],
        nexts: vec![],
    });
    for (p, (_, ty)) in d.params.iter().zip(&info.params) {
        b.declare(&p.name, ty.clone(), false, "flow parameter");
    }
    let stmts = &d.body.stmts;
    let state_count = stmts
        .iter()
        .take_while(|s| matches!(s.kind, StmtKind::State { .. }))
        .count();
    // State initializers see flow parameters and earlier states only.
    for s in &stmts[..state_count] {
        let StmtKind::State { name, ty, init } = &s.kind else {
            unreachable!()
        };
        let t = match ty {
            Some(t) => {
                let t = b.ck.resolve_type(t, b.module, &[]);
                b.expect(init, &t);
                t
            }
            None => {
                let t = b.expr(init, None);
                b.require_known(&t, init.span, &format!("state {}", name.text));
                b.resolve(&t)
            }
        };
        b.declare(name, t.clone(), false, "state");
        b.flow.as_mut().unwrap().states.push((name.text.clone(), t));
    }
    b.push_scope();
    for (p, (_, ty)) in d.step.iter().zip(&info.step) {
        b.declare(&p.name, ty.clone(), false, "step parameter");
    }
    b.declare(
        &Name {
            text: "tick".into(),
            span: d.name.span,
        },
        Ty::Int,
        false,
        "built-in tick",
    );
    let mut output_seen = false;
    let mut ended = false;
    for (i, s) in stmts.iter().enumerate().skip(state_count) {
        if ended {
            b.ck.error(
                "flow.unreachable",
                s.span,
                "statements after `return`, `break` or `continue` never run",
            );
            break;
        }
        match &s.kind {
            StmtKind::State { name, .. } => {
                b.ck.error(
                    "flow.state",
                    name.span,
                    "state declarations come first in a flow body",
                );
            }
            StmtKind::Next { name, value } => {
                let Some((_, ty)) = b
                    .flow
                    .as_ref()
                    .unwrap()
                    .states
                    .iter()
                    .find(|(n, _)| *n == name.text)
                    .cloned()
                else {
                    b.ck.error(
                        "flow.next",
                        name.span,
                        format!("{} is not a state of this flow", name.text),
                    );
                    b.expr(value, None);
                    continue;
                };
                if b.flow.as_ref().unwrap().nexts.contains(&name.text) {
                    b.ck.error(
                        "flow.next",
                        name.span,
                        format!("next {} is set twice", name.text),
                    );
                }
                b.flow.as_mut().unwrap().nexts.push(name.text.clone());
                b.expect(value, &ty);
            }
            StmtKind::Output(e) => {
                if i + 1 != stmts.len() {
                    b.ck.error(
                        "flow.output",
                        s.span,
                        "`output` must be the last statement of the flow body",
                    );
                }
                if info.output == Ty::Unit {
                    b.ck.error(
                        "flow.output",
                        s.span,
                        "this flow declares no output type; add `-> T` after step(...)",
                    );
                }
                b.expect(e, &info.output);
                output_seen = true;
            }
            _ => ended = b.stmt(s),
        }
    }
    if !output_seen && info.output != Ty::Unit {
        let out = b.ck.decls.show(&info.output);
        b.ck.error(
            "flow.output",
            d.name.span,
            format!("the flow must end with `output` of type {out}"),
        );
    }
    let states = b.flow.take().unwrap().states;
    let states: Vec<(String, Ty)> = states
        .into_iter()
        .map(|(n, t)| (n, b.resolve(&t)))
        .collect();
    b.finish();
    let state_adt = ck.decls.flows[f as usize].state;
    if let AdtKind::Record(fields) = &mut ck.decls.adts[state_adt as usize].kind {
        for (field, (_, t)) in fields.iter_mut().zip(states) {
            field.ty = t;
        }
    }
}

impl<'c> Body<'c> {
    fn new(
        ck: &'c mut Checker,
        module: ModId,
        gens: Vec<(String, GenId)>,
        ret: Option<Ty>,
    ) -> Body<'c> {
        Body {
            ck,
            module,
            gens,
            scopes: vec![HashMap::new()],
            frames: vec![Frame { ret, loops: 0 }],
            subst: Vec::new(),
            obligations: Vec::new(),
            types: Vec::new(),
            flow: None,
        }
    }

    fn function_body(&mut self, body: &crate::ast::Body, ret: &Ty, name_span: Span) {
        match body {
            crate::ast::Body::Expr(e) => {
                self.expect(e, ret);
            }
            crate::ast::Body::Block(block) => {
                let ends = self.block(block);
                if !ends && *ret != Ty::Unit && *ret != Ty::Error {
                    let shown = self.ck.decls.show(ret);
                    self.ck.error(
                        "flow.return",
                        name_span,
                        format!("not every path returns a {shown}"),
                    );
                }
            }
        }
    }

    /// Writes resolved expression types back and checks deferred capability obligations.
    fn finish(mut self) {
        let mut reported = false;
        let types = std::mem::take(&mut self.types);
        for (id, t, span) in types {
            let t = self.resolve(&t);
            if !reported && t.any(&|x| matches!(x, Ty::Var(_))) {
                self.ck.error(
                    "type.infer",
                    span,
                    "cannot infer this type; add a type annotation",
                );
                reported = true;
            }
            self.ck.expr_types.insert(id, t);
        }
        for (t, bound, span) in std::mem::take(&mut self.obligations) {
            let t = self.resolve(&t);
            if t.any(&|x| matches!(x, Ty::Var(_))) {
                continue;
            }
            if !self.ck.satisfies(&t, bound) {
                let shown = self.ck.decls.show(&t);
                let what = match bound {
                    Bound::Eq => "== and !=",
                    Bound::Ord => "ordering comparisons",
                    Bound::Num => "arithmetic",
                };
                self.ck.error(
                    "type.bound",
                    span,
                    format!("{shown} does not support {what}"),
                );
            }
        }
    }

    // ---- scopes ----

    pub(super) fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub(super) fn pop_scope(&mut self) {
        self.scopes.pop();
    }

    fn frame(&self) -> usize {
        self.frames.len() - 1
    }

    pub(super) fn declare(&mut self, name: &Name, ty: Ty, mutable: bool, what: &'static str) {
        if name.text == "_" {
            return;
        }
        if let Some(Global::Const(_)) = self.ck.modules[self.module as usize].scope.get(&name.text)
        {
            // Above all in patterns, where `Limit =>` would bind instead of compare.
            self.ck.error(
                "name.shadow",
                name.span,
                format!("{} is a constant; a local needs another name", name.text),
            );
        }
        let frame = self.frame();
        let clash = self
            .scopes
            .iter()
            .any(|s| s.get(&name.text).is_some_and(|l| l.frame == frame));
        if clash {
            self.ck.error(
                "name.shadow",
                name.span,
                format!("{} is already defined here", name.text),
            );
        }
        self.scopes.last_mut().unwrap().insert(
            name.text.clone(),
            Local {
                ty,
                mutable,
                what,
                frame,
            },
        );
    }

    pub(super) fn local(&self, name: &str) -> Option<&Local> {
        self.scopes.iter().rev().find_map(|s| s.get(name))
    }

    // ---- inference ----

    pub(super) fn fresh(&mut self) -> Ty {
        self.subst.push(None);
        Ty::Var(self.subst.len() as u32 - 1)
    }

    /// Follows bound variables at the top level only.
    pub(super) fn shallow(&self, t: &Ty) -> Ty {
        let mut t = t.clone();
        while let Ty::Var(v) = t {
            match &self.subst[v as usize] {
                Some(next) => t = next.clone(),
                None => break,
            }
        }
        t
    }

    pub(super) fn resolve(&self, t: &Ty) -> Ty {
        match self.shallow(t) {
            Ty::Var(v) => Ty::Var(v),
            other => other.map_children(&mut |c| self.resolve(c)),
        }
    }

    fn occurs(&self, v: u32, t: &Ty) -> bool {
        self.resolve(t).any(&|x| *x == Ty::Var(v))
    }

    pub(super) fn unify(&mut self, a: &Ty, b: &Ty) -> bool {
        let (a, b) = (self.shallow(a), self.shallow(b));
        match (&a, &b) {
            (Ty::Error, _) | (_, Ty::Error) => true,
            (Ty::Var(x), Ty::Var(y)) if x == y => true,
            (Ty::Var(x), _) => {
                if self.occurs(*x, &b) {
                    return false;
                }
                self.subst[*x as usize] = Some(b.clone());
                true
            }
            (_, Ty::Var(_)) => self.unify(&b, &a),
            (Ty::Array(x), Ty::Array(y))
            | (Ty::Option(x), Ty::Option(y))
            | (Ty::Entity(x), Ty::Entity(y))
            | (Ty::Link(x), Ty::Link(y)) => self.unify(x, y),
            (Ty::Map(k1, v1), Ty::Map(k2, v2))
            | (Ty::Result(k1, v1), Ty::Result(k2, v2))
            | (Ty::Space(k1, v1), Ty::Space(k2, v2)) => self.unify(k1, k2) & self.unify(v1, v2),
            (Ty::Adt(i, xs), Ty::Adt(j, ys)) => {
                i == j && xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Tuple(xs), Ty::Tuple(ys)) => {
                xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| self.unify(x, y))
            }
            (Ty::Fn(p1, r1), Ty::Fn(p2, r2)) => {
                p1.len() == p2.len()
                    && p1.iter().zip(p2).all(|(x, y)| self.unify(x, y))
                    && self.unify(r1, r2)
            }
            _ => a == b,
        }
    }

    /// Unifies and reports a mismatch at `span`.
    pub(super) fn coerce(&mut self, found: &Ty, want: &Ty, span: Span) -> Ty {
        if !self.unify(found, want) {
            let (f, w) = (self.resolve(found), self.resolve(want));
            let (f, w) = (self.ck.decls.show(&f), self.ck.decls.show(&w));
            self.ck
                .error("type.mismatch", span, format!("expected {w}, found {f}"));
            return Ty::Error;
        }
        want.clone()
    }

    fn require_known(&mut self, t: &Ty, span: Span, what: &str) {
        if self.resolve(t).any(&|x| matches!(x, Ty::Var(_))) {
            self.ck.error(
                "type.infer",
                span,
                format!(
                    "cannot infer the type of {what}; add an annotation, e.g. `let xs: [int] = []`"
                ),
            );
        }
    }

    fn oblige(&mut self, t: &Ty, bound: Bound, span: Span) {
        self.obligations.push((t.clone(), bound, span));
    }

    fn instantiate(
        &mut self,
        generics: &[GenId],
        explicit: Option<Vec<Ty>>,
        span: Span,
        what: &str,
    ) -> Vec<Ty> {
        match explicit {
            Some(args) if args.len() == generics.len() => args,
            Some(args) => {
                self.ck.error(
                    "type.arity",
                    span,
                    format!(
                        "{what} takes {} type argument(s), got {}",
                        generics.len(),
                        args.len()
                    ),
                );
                generics.iter().map(|_| Ty::Error).collect()
            }
            None => generics.iter().map(|_| self.fresh()).collect(),
        }
    }

    fn bounds_of(&mut self, generics: &[GenId], args: &[Ty], span: Span) {
        for (g, a) in generics.iter().zip(args) {
            if let Some(bound) = self.ck.decls.generics[*g as usize].bound {
                self.oblige(a, bound, span);
            }
        }
    }

    // ---- expressions ----

    pub(super) fn expect(&mut self, e: &Expr, want: &Ty) -> Ty {
        let t = self.expr(e, Some(want));
        self.coerce(&t, want, e.span)
    }

    pub(super) fn expr(&mut self, e: &Expr, hint: Option<&Ty>) -> Ty {
        let t = self.expr_inner(e, hint);
        self.types.push((e.id, t.clone(), e.span));
        t
    }

    fn expr_inner(&mut self, e: &Expr, hint: Option<&Ty>) -> Ty {
        match &e.kind {
            ExprKind::Int(_) => Ty::Int,
            ExprKind::Float(_) => Ty::Float,
            ExprKind::Str(_) => Ty::Str,
            ExprKind::Bool(_) => Ty::Bool,
            ExprKind::Name(n) => self.name_expr(n, e),
            ExprKind::Variant(name, args) => {
                self.contextual_variant(name, args.as_deref(), hint, e.span)
            }
            ExprKind::Field(base, name) => self.field_expr(e, base, name),
            ExprKind::TypeArgs(..) => match self.try_path(e) {
                Some(p) => self.path_value(p, e.span, hint),
                None => {
                    self.ck.error(
                        "type.args",
                        e.span,
                        "type arguments apply to generic functions and types",
                    );
                    Ty::Error
                }
            },
            ExprKind::Call(callee, args) => self.call(e, callee, args, hint),
            ExprKind::Index(base, index) => {
                let bt = self.expr(base, None);
                match self.shallow(&bt) {
                    Ty::Array(t) => {
                        self.expect(index, &Ty::Int);
                        *t
                    }
                    Ty::Map(k, v) => {
                        self.expect(index, &k);
                        *v
                    }
                    Ty::Error => Ty::Error,
                    other => {
                        self.expr(index, None);
                        let shown = self.ck.decls.show(&self.resolve(&other));
                        self.ck
                            .error("type.index", e.span, format!("{shown} cannot be indexed"));
                        Ty::Error
                    }
                }
            }
            ExprKind::Construct(path, fields) => self.construct(path, fields, hint, e.span),
            ExprKind::With(base, fields) => {
                let bt = self.expr(base, hint);
                let bt = self.shallow(&bt);
                let field_tys = self.record_fields(&bt, e.span);
                if let Some(field_tys) = field_tys {
                    let mut seen: Vec<&str> = Vec::new();
                    for f in fields {
                        if seen.contains(&f.name.text.as_str()) {
                            self.ck.error(
                                "name.duplicate",
                                f.name.span,
                                format!("field {} is set twice", f.name.text),
                            );
                        }
                        seen.push(&f.name.text);
                        match field_tys.iter().find(|(n, _, _)| *n == f.name.text) {
                            Some((_, t, _)) => {
                                let t = t.clone();
                                self.field_value(f, &t);
                            }
                            None => {
                                let shown = self.ck.decls.show(&bt);
                                self.ck.error(
                                    "name.field",
                                    f.name.span,
                                    format!("{shown} has no field {}", f.name.text),
                                );
                            }
                        }
                    }
                }
                bt
            }
            ExprKind::Array(items) => {
                let elem = match hint.map(|h| self.shallow(h)) {
                    Some(Ty::Array(t)) => *t,
                    _ => self.fresh(),
                };
                for item in items {
                    self.expect(item, &elem);
                }
                Ty::array(elem)
            }
            ExprKind::MapLit(k, v, entries) => {
                let gens = self.gens.clone();
                let kt = self.ck.resolve_type(k, self.module, &gens);
                let vt = self.ck.resolve_type(v, self.module, &gens);
                if !self.ck.satisfies(&kt, Bound::Eq) {
                    let shown = self.ck.decls.show(&kt);
                    self.ck.error(
                        "type.mapkey",
                        k.span,
                        format!("{shown} cannot be a map key"),
                    );
                }
                for (key, value) in entries {
                    self.expect(key, &kt);
                    self.expect(value, &vt);
                }
                Ty::Map(Box::new(kt), Box::new(vt))
            }
            ExprKind::Unary(op, inner) => {
                let t = self.expr(inner, hint);
                match op {
                    UnOp::Not => self.coerce(&t, &Ty::Bool, inner.span),
                    UnOp::Neg => match self.shallow(&t) {
                        Ty::Vec3 => Ty::Vec3,
                        _ => {
                            self.oblige(&t, Bound::Num, e.span);
                            t
                        }
                    },
                }
            }
            ExprKind::Binary(op, l, r) => self.binary(*op, l, r, hint, e.span),
            ExprKind::Try(inner) => self.try_expr(inner, e.span),
            ExprKind::Match(subject, arms) => self.match_expr(subject, arms, hint, false).0,
            ExprKind::Tuple(_) => {
                self.ck.error(
                    "syntax.tuple",
                    e.span,
                    "tuples are only allowed as a match subject",
                );
                Ty::Error
            }
            ExprKind::Lambda(params, ret, body) => {
                self.lambda(params, ret.as_ref(), body, hint, e.span)
            }
        }
    }

    fn name_expr(&mut self, n: &Name, e: &Expr) -> Ty {
        if let Some(l) = self.local(&n.text) {
            return l.ty.clone();
        }
        if BUILTIN_FNS.contains(&n.text.as_str()) {
            self.ck.error(
                "name.builtin",
                n.span,
                format!("{} is a built-in function; call it directly", n.text),
            );
            return Ty::Error;
        }
        match self.try_path(e) {
            Some(p) => self.path_value(p, e.span, None),
            None => {
                self.ck
                    .error("name.unknown", n.span, format!("unknown name {}", n.text));
                Ty::Error
            }
        }
    }

    /// Resolves a non-local path: module members, types, variants and functions.
    pub(super) fn try_path(&mut self, e: &Expr) -> Option<Path> {
        match &e.kind {
            ExprKind::Name(n) => {
                if self.local(&n.text).is_some() {
                    return None;
                }
                let m = &self.ck.modules[self.module as usize];
                if let Some(&id) = m.imports.get(&n.text) {
                    return Some(Path::Module(id));
                }
                match n.text.as_str() {
                    "Option" => return Some(Path::Opt(None)),
                    "Result" => return Some(Path::Res(None)),
                    _ => {}
                }
                let g = *m.scope.get(&n.text)?;
                Some(self.global_path(g))
            }
            ExprKind::Field(base, name) => {
                let p = self.try_path(base)?;
                Some(match p {
                    Path::Module(m) => {
                        match self.ck.modules[m as usize].scope.get(&name.text).copied() {
                            Some(g) => {
                                if !self.ck.is_exported(g) {
                                    self.ck.error(
                                        "name.private",
                                        name.span,
                                        format!("{} is not exported", name.text),
                                    );
                                }
                                self.global_path(g)
                            }
                            None => {
                                let path = self.ck.modules[m as usize].path.clone();
                                self.ck.error(
                                    "name.unknown",
                                    name.span,
                                    format!("{path} has no {}", name.text),
                                );
                                Path::Error
                            }
                        }
                    }
                    Path::Adt(id, args) => match &self.ck.decls.adts[id as usize].kind {
                        AdtKind::Enum(vs) => match vs.iter().position(|v| v.name == name.text) {
                            Some(i) => Path::Variant(EnumRef::Adt(id, args), i),
                            None => {
                                let en = self.ck.decls.adts[id as usize].name.clone();
                                self.ck.error(
                                    "name.variant",
                                    name.span,
                                    format!("{en} has no variant {}", name.text),
                                );
                                Path::Error
                            }
                        },
                        AdtKind::Record(_) => {
                            let rn = self.ck.decls.adts[id as usize].name.clone();
                            self.ck.error(
                                "name.variant",
                                name.span,
                                format!("{rn} is a record, not an enum"),
                            );
                            Path::Error
                        }
                    },
                    Path::Opt(args) => match name.text.as_str() {
                        "Some" => Path::Variant(EnumRef::Opt(args), 0),
                        "None" => Path::Variant(EnumRef::Opt(args), 1),
                        _ => {
                            self.ck.error(
                                "name.variant",
                                name.span,
                                "Option has variants Some and None",
                            );
                            Path::Error
                        }
                    },
                    Path::Res(args) => match name.text.as_str() {
                        "Ok" => Path::Variant(EnumRef::Res(args), 0),
                        "Err" => Path::Variant(EnumRef::Res(args), 1),
                        _ => {
                            self.ck.error(
                                "name.variant",
                                name.span,
                                "Result has variants Ok and Err",
                            );
                            Path::Error
                        }
                    },
                    Path::Flow(f) if name.text == "State" => {
                        Path::Adt(self.ck.decls.flows[f as usize].state, None)
                    }
                    Path::Flow(_) => {
                        self.ck.error(
                            "name.unknown",
                            name.span,
                            "a flow only exposes State (and Output as a type)",
                        );
                        Path::Error
                    }
                    Path::Error => Path::Error,
                    Path::Fn(..) | Path::Const(_) | Path::Variant(..) => return None,
                })
            }
            ExprKind::TypeArgs(base, tys) => {
                let p = self.try_path(base)?;
                let gens = self.gens.clone();
                let args: Vec<Ty> = tys
                    .iter()
                    .map(|t| self.ck.resolve_type(t, self.module, &gens))
                    .collect();
                Some(match p {
                    Path::Adt(id, None) => Path::Adt(id, Some(args)),
                    Path::Opt(None) => Path::Opt(Some(args)),
                    Path::Res(None) => Path::Res(Some(args)),
                    Path::Fn(id, None) => Path::Fn(id, Some(args)),
                    Path::Error => Path::Error,
                    _ => {
                        self.ck.error(
                            "type.args",
                            e.span,
                            "type arguments apply to generic functions and types",
                        );
                        Path::Error
                    }
                })
            }
            _ => None,
        }
    }

    fn global_path(&mut self, g: Global) -> Path {
        match g {
            Global::Adt(id) => Path::Adt(id, None),
            Global::Const(id) => Path::Const(id),
            Global::Fn(id) => Path::Fn(id, None),
            Global::Flow(id) => Path::Flow(id),
            Global::View(_) => Path::Error,
        }
    }

    /// The value a path denotes when used as an expression (not called).
    fn path_value(&mut self, p: Path, span: Span, hint: Option<&Ty>) -> Ty {
        match p {
            // A constant that failed to fold was already reported.
            Path::Const(id) => self.ck.decls.consts[id as usize]
                .value
                .as_ref()
                .map_or(Ty::Error, ConstVal::ty),
            Path::Fn(id, explicit) => {
                let info = self.ck.decls.fns[id as usize].clone();
                let args = self.instantiate(&info.generics, explicit, span, &info.name);
                self.bounds_of(&info.generics, &args, span);
                let ps = info
                    .params
                    .iter()
                    .map(|(_, t)| t.subst(&info.generics, &args))
                    .collect();
                Ty::Fn(ps, Box::new(info.ret.subst(&info.generics, &args)))
            }
            Path::Variant(er, i) => {
                let (ty, fields) = self.enum_variant(&er, i, span, hint);
                if !fields.is_empty() {
                    let name = self.variant_name(&er, i);
                    self.ck
                        .error("type.variant", span, format!("{name} needs arguments"));
                }
                ty
            }
            Path::Error => Ty::Error,
            _ => {
                self.ck.error(
                    "name.value",
                    span,
                    "this names a type, module or flow, not a value",
                );
                Ty::Error
            }
        }
    }

    pub(super) fn variant_name(&self, er: &EnumRef, i: usize) -> String {
        match er {
            EnumRef::Adt(id, _) => match &self.ck.decls.adts[*id as usize].kind {
                AdtKind::Enum(vs) => {
                    format!("{}.{}", self.ck.decls.adts[*id as usize].name, vs[i].name)
                }
                AdtKind::Record(_) => "?".into(),
            },
            EnumRef::Opt(_) => ["Some", "None"][i].into(),
            EnumRef::Res(_) => ["Ok", "Err"][i].into(),
        }
    }

    /// The enum type (unified with `hint`) and the variant's field types.
    pub(super) fn enum_variant(
        &mut self,
        er: &EnumRef,
        i: usize,
        span: Span,
        hint: Option<&Ty>,
    ) -> (Ty, Vec<Ty>) {
        let (ty, fields) = match er {
            EnumRef::Adt(id, explicit) => {
                let info = self.ck.decls.adts[*id as usize].clone();
                let args = self.instantiate(&info.generics, explicit.clone(), span, &info.name);
                let fields = match &info.kind {
                    AdtKind::Enum(vs) => vs[i]
                        .fields
                        .iter()
                        .map(|(_, t)| t.subst(&info.generics, &args))
                        .collect(),
                    AdtKind::Record(_) => vec![],
                };
                (Ty::Adt(*id, args), fields)
            }
            EnumRef::Opt(explicit) => {
                let args = self.instantiate(&[0], explicit.clone(), span, "Option");
                let t = args[0].clone();
                (Ty::option(t.clone()), if i == 0 { vec![t] } else { vec![] })
            }
            EnumRef::Res(explicit) => {
                let args = self.instantiate(&[0, 0], explicit.clone(), span, "Result");
                let (t, err) = (args[0].clone(), args[1].clone());
                (
                    Ty::result(t.clone(), err.clone()),
                    vec![if i == 0 { t } else { err }],
                )
            }
        };
        if let Some(h) = hint {
            // Only a hint: a mismatch is reported by whoever demanded the type.
            let snapshot = self.subst.clone();
            if !self.unify(&ty, h) {
                self.subst = snapshot;
            }
        }
        (ty, fields)
    }

    /// `.Variant` / `.Variant(args)` resolved against the expected type.
    fn contextual_variant(
        &mut self,
        name: &Name,
        args: Option<&[Expr]>,
        hint: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let er = match hint.map(|h| self.shallow(h)) {
            Some(Ty::Adt(id, _))
                if matches!(self.ck.decls.adts[id as usize].kind, AdtKind::Enum(_)) =>
            {
                let AdtKind::Enum(vs) = &self.ck.decls.adts[id as usize].kind else {
                    unreachable!()
                };
                vs.iter()
                    .position(|v| v.name == name.text)
                    .map(|i| (EnumRef::Adt(id, None), i))
            }
            Some(Ty::Option(_)) => match name.text.as_str() {
                "Some" => Some((EnumRef::Opt(None), 0)),
                "None" => Some((EnumRef::Opt(None), 1)),
                _ => None,
            },
            Some(Ty::Result(..)) => match name.text.as_str() {
                "Ok" => Some((EnumRef::Res(None), 0)),
                "Err" => Some((EnumRef::Res(None), 1)),
                _ => None,
            },
            Some(Ty::Error) => {
                args.unwrap_or(&[]).iter().for_each(|a| {
                    self.expr(a, None);
                });
                return Ty::Error;
            }
            other => {
                let msg = match other {
                    Some(t) if !matches!(t, Ty::Var(_)) => {
                        let shown = self.ck.decls.show(&self.resolve(&t));
                        format!("{shown} has no variant {}", name.text)
                    }
                    _ => format!("cannot tell which enum .{} belongs to; write the enum name, e.g. Status.{}", name.text, name.text),
                };
                self.ck.error("type.variant", span, msg);
                args.unwrap_or(&[]).iter().for_each(|a| {
                    self.expr(a, None);
                });
                return Ty::Error;
            }
        };
        let Some((er, i)) = er else {
            let shown = self.ck.decls.show(&self.resolve(hint.unwrap()));
            self.ck.error(
                "name.variant",
                name.span,
                format!("{shown} has no variant {}", name.text),
            );
            return Ty::Error;
        };
        self.variant_call(er, i, args, hint, span)
    }

    fn variant_call(
        &mut self,
        er: EnumRef,
        i: usize,
        args: Option<&[Expr]>,
        hint: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let (ty, fields) = self.enum_variant(&er, i, span, hint);
        let name = self.variant_name(&er, i);
        match args {
            None if !fields.is_empty() => {
                self.ck.error(
                    "type.variant",
                    span,
                    format!("{name} needs {} argument(s)", fields.len()),
                );
            }
            None => {}
            Some(args) => {
                if args.len() != fields.len() {
                    self.ck.error(
                        "type.arity",
                        span,
                        format!(
                            "{name} takes {} argument(s), got {}",
                            fields.len(),
                            args.len()
                        ),
                    );
                }
                for (a, f) in args.iter().zip(&fields) {
                    self.expect(a, f);
                }
            }
        }
        ty
    }

    fn field_expr(&mut self, e: &Expr, base: &Expr, name: &Name) -> Ty {
        if let Some(p) = self.try_path(e) {
            return self.path_value(p, e.span, None);
        }
        let bt = self.expr(base, None);
        let bt = self.shallow(&bt);
        match &bt {
            Ty::Error => return Ty::Error,
            Ty::Adt(id, args) => {
                let info = self.ck.decls.adts[*id as usize].clone();
                if let AdtKind::Record(fields) = &info.kind {
                    if let Some(f) = fields.iter().find(|f| f.name == name.text) {
                        return f.ty.subst(&info.generics, args);
                    }
                }
            }
            Ty::Var(_) => {
                self.ck.error(
                    "type.infer",
                    base.span,
                    "the type of this value is not known yet; add an annotation",
                );
                return Ty::Error;
            }
            other => {
                if let Some(t) = builtins::field(other, &name.text) {
                    return t;
                }
                if builtins::method(other, &name.text).is_some() {
                    self.ck.error(
                        "type.method",
                        name.span,
                        format!("{} is a method; call it with ()", name.text),
                    );
                    return Ty::Error;
                }
            }
        }
        let shown = self.ck.decls.show(&self.resolve(&bt));
        self.ck.error(
            "name.field",
            name.span,
            format!("{shown} has no field {}", name.text),
        );
        Ty::Error
    }

    /// Field list of a record-like type: (name, type, has default).
    fn record_fields(&mut self, t: &Ty, span: Span) -> Option<Vec<(String, Ty, bool)>> {
        match t {
            Ty::Adt(id, args) => {
                let info = self.ck.decls.adts[*id as usize].clone();
                match &info.kind {
                    AdtKind::Record(fs) => Some(
                        fs.iter()
                            .map(|f| {
                                (
                                    f.name.clone(),
                                    f.ty.subst(&info.generics, args),
                                    f.has_default,
                                )
                            })
                            .collect(),
                    ),
                    AdtKind::Enum(_) => {
                        self.ck.error(
                            "type.record",
                            span,
                            format!("{} is an enum, not a record", info.name),
                        );
                        None
                    }
                }
            }
            Ty::Error => None,
            other => match builtins::builtin_record_fields(other) {
                Some(names) => Some(
                    names
                        .iter()
                        .map(|n| (n.to_string(), Ty::Float, false))
                        .collect(),
                ),
                None => {
                    let shown = self.ck.decls.show(&self.resolve(other));
                    self.ck
                        .error("type.record", span, format!("{shown} is not a record"));
                    None
                }
            },
        }
    }

    fn field_value(&mut self, f: &FieldInit, t: &Ty) {
        match &f.value {
            Some(v) => {
                self.expect(v, t);
            }
            None => match self.local(&f.name.text).map(|l| l.ty.clone()) {
                Some(lt) => {
                    self.coerce(&lt, t, f.name.span);
                }
                None => self.ck.error(
                    "name.unknown",
                    f.name.span,
                    format!("unknown name {} (shorthand field)", f.name.text),
                ),
            },
        }
    }

    fn construct(
        &mut self,
        path: &Expr,
        fields: &[FieldInit],
        hint: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let ty = match &path.kind {
            ExprKind::Name(n) if n.text == "Point3" && self.local("Point3").is_none() => Ty::Point3,
            ExprKind::Name(n) if n.text == "Vec3" && self.local("Vec3").is_none() => Ty::Vec3,
            _ => match self.try_path(path) {
                Some(Path::Adt(id, explicit)) => {
                    let info = self.ck.decls.adts[id as usize].clone();
                    let args = self.instantiate(&info.generics, explicit, span, &info.name);
                    let t = Ty::Adt(id, args);
                    if let Some(h) = hint {
                        let snapshot = self.subst.clone();
                        if !self.unify(&t, h) {
                            self.subst = snapshot;
                        }
                    }
                    t
                }
                Some(Path::Error) => {
                    fields
                        .iter()
                        .filter_map(|f| f.value.as_ref())
                        .for_each(|v| {
                            self.expr(v, None);
                        });
                    return Ty::Error;
                }
                _ => {
                    self.ck.error(
                        "type.record",
                        path.span,
                        "expected a record type before `{`",
                    );
                    return Ty::Error;
                }
            },
        };
        let Some(decl) = self.record_fields(&ty, path.span) else {
            return Ty::Error;
        };
        let mut seen: Vec<String> = Vec::new();
        for f in fields {
            if seen.contains(&f.name.text) {
                self.ck.error(
                    "name.duplicate",
                    f.name.span,
                    format!("field {} is set twice", f.name.text),
                );
            }
            seen.push(f.name.text.clone());
            match decl.iter().find(|(n, _, _)| *n == f.name.text) {
                Some((_, t, _)) => {
                    let t = t.clone();
                    self.field_value(f, &t);
                }
                None => {
                    let shown = self.ck.decls.show(&ty);
                    self.ck.error(
                        "name.field",
                        f.name.span,
                        format!("{shown} has no field {}", f.name.text),
                    );
                }
            }
        }
        let missing: Vec<&str> = decl
            .iter()
            .filter(|(n, _, d)| !d && !seen.contains(n))
            .map(|(n, _, _)| n.as_str())
            .collect();
        if !missing.is_empty() {
            let shown = self.ck.decls.show(&self.resolve(&ty));
            self.ck.error(
                "type.fields",
                span,
                format!("{shown} is missing field(s): {}", missing.join(", ")),
            );
        }
        ty
    }

    // ---- calls ----

    fn call(&mut self, e: &Expr, callee: &Expr, args: &[Expr], hint: Option<&Ty>) -> Ty {
        // Built-in functions and constructors.
        if let ExprKind::Name(n) = &callee.kind {
            if self.local(&n.text).is_none()
                && !self.ck.modules[self.module as usize]
                    .scope
                    .contains_key(&n.text)
            {
                if BUILTIN_FNS.contains(&n.text.as_str()) {
                    return self.builtin_call(&n.text, args, e.span);
                }
                if n.text == "Rng" {
                    self.arity(args, 1, "Rng", e.span);
                    if let Some(a) = args.first() {
                        self.expect(a, &Ty::Int);
                    }
                    return Ty::Rng;
                }
                if n.text == "Space" {
                    return self.space_ctor(None, args, hint, e.span);
                }
            }
        }
        if let ExprKind::TypeArgs(base, tys) = &callee.kind {
            if matches!(&base.kind, ExprKind::Name(n) if n.text == "Space" && self.local("Space").is_none())
            {
                return self.space_ctor(Some(tys), args, hint, e.span);
            }
        }
        // Methods on built-in types.
        if let ExprKind::Field(base, name) = &callee.kind {
            if self.try_path(base).is_none() {
                let bt = self.expr(base, None);
                let bt = self.shallow(&bt);
                if let Some(m) = builtins::method(&bt, &name.text) {
                    if m.mutating {
                        if let Err(why) = self.mutable_place(base) {
                            self.ck.error(
                                "type.mutate",
                                base.span,
                                format!("{} changes its receiver, but {why}", name.text),
                            );
                        }
                    }
                    self.arity(args, m.params.len(), &name.text, e.span);
                    for (a, p) in args.iter().zip(&m.params) {
                        self.expect(a, p);
                    }
                    if name.text == "get" || name.text == "has" || name.text == "remove" {
                        if let Ty::Map(k, _) = &bt {
                            self.oblige(k, Bound::Eq, e.span);
                        }
                    }
                    self.types.push((
                        callee.id,
                        Ty::Fn(m.params.clone(), Box::new(m.ret.clone())),
                        callee.span,
                    ));
                    return m.ret;
                }
                if let Ty::Var(_) = bt {
                    self.ck.error(
                        "type.infer",
                        base.span,
                        "the type of this value is not known yet; add an annotation",
                    );
                    args.iter().for_each(|a| {
                        self.expr(a, None);
                    });
                    return Ty::Error;
                }
                // Otherwise: a record field holding a function, handled below.
            }
        }
        match self.try_path(callee) {
            Some(Path::Variant(er, i)) => {
                return self.variant_call(er, i, Some(args), hint, e.span)
            }
            Some(Path::Fn(id, explicit)) => {
                let info = self.ck.decls.fns[id as usize].clone();
                let targs = self.instantiate(&info.generics, explicit, callee.span, &info.name);
                self.bounds_of(&info.generics, &targs, e.span);
                let params: Vec<Ty> = info
                    .params
                    .iter()
                    .map(|(_, t)| t.subst(&info.generics, &targs))
                    .collect();
                let ret = info.ret.subst(&info.generics, &targs);
                if let Some(h) = hint {
                    let snapshot = self.subst.clone();
                    if !self.unify(&ret, h) {
                        self.subst = snapshot;
                    }
                }
                self.types.push((
                    callee.id,
                    Ty::Fn(params.clone(), Box::new(ret.clone())),
                    callee.span,
                ));
                self.args(args, &params, &info.name, e.span);
                return ret;
            }
            Some(Path::Error) => {
                args.iter().for_each(|a| {
                    self.expr(a, None);
                });
                return Ty::Error;
            }
            Some(_) => {
                self.ck.error(
                    "type.call",
                    callee.span,
                    "this names a type, module or flow; it cannot be called",
                );
                return Ty::Error;
            }
            None => {}
        }
        let ft = self.expr(callee, None);
        match self.shallow(&ft) {
            Ty::Fn(params, ret) => {
                self.args(args, &params, "function", e.span);
                *ret
            }
            Ty::Error => Ty::Error,
            other => {
                let shown = self.ck.decls.show(&self.resolve(&other));
                self.ck.error(
                    "type.call",
                    callee.span,
                    format!("{shown} is not a function"),
                );
                Ty::Error
            }
        }
    }

    fn arity(&mut self, args: &[Expr], n: usize, what: &str, span: Span) -> bool {
        if args.len() != n {
            self.ck.error(
                "type.arity",
                span,
                format!("{what} takes {n} argument(s), got {}", args.len()),
            );
            return false;
        }
        true
    }

    /// Checks arguments, leaving anonymous functions for last so they see inferred types.
    fn args(&mut self, args: &[Expr], params: &[Ty], what: &str, span: Span) {
        self.arity(args, params.len(), what, span);
        let pairs: Vec<(&Expr, &Ty)> = args.iter().zip(params).collect();
        for (a, p) in &pairs {
            if !matches!(a.kind, ExprKind::Lambda(..)) {
                self.expect(a, p);
            }
        }
        for (a, p) in &pairs {
            if matches!(a.kind, ExprKind::Lambda(..)) {
                self.expect(a, p);
            }
        }
        for a in args.iter().skip(params.len()) {
            self.expr(a, None);
        }
    }

    fn space_ctor(
        &mut self,
        tys: Option<&Vec<TypeExpr>>,
        args: &[Expr],
        hint: Option<&Ty>,
        span: Span,
    ) -> Ty {
        self.arity(args, 0, "Space", span);
        match tys {
            Some(tys) if tys.len() == 2 => {
                let gens = self.gens.clone();
                let a = self.ck.resolve_type(&tys[0], self.module, &gens);
                let b = self.ck.resolve_type(&tys[1], self.module, &gens);
                Ty::Space(Box::new(a), Box::new(b))
            }
            Some(_) => {
                self.ck.error(
                    "type.arity",
                    span,
                    "Space takes 2 type arguments: entity payload and link payload",
                );
                Ty::Error
            }
            None => {
                let t = Ty::Space(Box::new(self.fresh()), Box::new(self.fresh()));
                if let Some(h) = hint {
                    self.unify(&t, h);
                }
                t
            }
        }
    }

    fn builtin_call(&mut self, name: &str, args: &[Expr], span: Span) -> Ty {
        use Ty::*;
        let fixed = |b: &mut Self, params: &[Ty], ret: Ty| -> Ty {
            if b.arity(args, params.len(), name, span) {
                for (a, p) in args.iter().zip(params) {
                    b.expect(a, p);
                }
            } else {
                args.iter().for_each(|a| {
                    b.expr(a, None);
                });
            }
            ret
        };
        match name {
            "sqrt" | "sin" | "cos" | "exp" | "ln" | "floor" | "ceil" | "round" => {
                fixed(self, &[Float], Float)
            }
            "atan2" => fixed(self, &[Float, Float], Float),
            "range" => fixed(self, &[Int, Int], Ty::array(Int)),
            "assert" => fixed(self, &[Bool, Str], Unit),
            "inputText" => fixed(self, &[Str], Ty::option(Str)),
            "split" => fixed(self, &[Str, Str], Ty::array(Str)),
            "trim" => fixed(self, &[Str], Str),
            "parseInt" => fixed(self, &[Str], Ty::option(Int)),
            "parseFloat" => fixed(self, &[Str], Ty::option(Float)),
            "seed" => fixed(self, &[], Int),
            "int" => fixed(self, &[Float], Int),
            "float64" => fixed(self, &[Int], Float),
            _ => {
                let ok = match name {
                    "min" | "max" => self.arity(args, 2, name, span),
                    "clamp" => self.arity(args, 3, name, span),
                    _ => self.arity(args, 1, name, span),
                };
                if !ok {
                    args.iter().for_each(|a| {
                        self.expr(a, None);
                    });
                    return Error;
                }
                let t = self.expr(&args[0], None);
                let st = self.shallow(&t);
                match name {
                    "len" => match st {
                        Array(_) | Map(..) | Str | Error => Int,
                        other => {
                            let shown = self.ck.decls.show(&self.resolve(&other));
                            self.ck.error(
                                "type.builtin",
                                args[0].span,
                                format!("len takes an array, map or string, not {shown}"),
                            );
                            Int
                        }
                    },
                    "string" => match st {
                        Int | Float | Bool | Str | Error => Str,
                        other => {
                            let shown = self.ck.decls.show(&self.resolve(&other));
                            self.ck.error(
                                "type.builtin",
                                args[0].span,
                                format!("string() converts int, float64 or bool, not {shown}"),
                            );
                            Str
                        }
                    },
                    "log" => Unit,
                    "abs" => {
                        self.oblige(&t, Bound::Num, args[0].span);
                        t
                    }
                    _ => {
                        // min, max, clamp
                        for a in &args[1..] {
                            self.expect(a, &t);
                        }
                        self.oblige(&t, Bound::Ord, span);
                        t
                    }
                }
            }
        }
    }

    // ---- operators ----

    fn binary(&mut self, op: BinOp, l: &Expr, r: &Expr, hint: Option<&Ty>, span: Span) -> Ty {
        use BinOp::*;
        match op {
            And | Or => {
                self.expect(l, &Ty::Bool);
                self.expect(r, &Ty::Bool);
                Ty::Bool
            }
            Eq | Ne => {
                let lt = self.expr(l, None);
                self.expect(r, &lt);
                self.oblige(&lt, Bound::Eq, span);
                Ty::Bool
            }
            Lt | Le | Gt | Ge => {
                let lt = self.expr(l, None);
                self.expect(r, &lt);
                self.oblige(&lt, Bound::Ord, span);
                Ty::Bool
            }
            Add | Sub | Mul | Div | Rem => {
                let lt = self.expr(l, hint);
                let ls = self.shallow(&lt);
                if matches!(ls, Ty::Point3 | Ty::Vec3) {
                    let rt = self.expr(r, None);
                    let rs = self.shallow(&rt);
                    let out = match (op, &ls, &rs) {
                        (Sub, Ty::Point3, Ty::Point3) => Some(Ty::Vec3),
                        (Add | Sub, Ty::Point3, Ty::Vec3) => Some(Ty::Point3),
                        (Add | Sub, Ty::Vec3, Ty::Vec3) => Some(Ty::Vec3),
                        (Mul | Div, Ty::Vec3, Ty::Float) => Some(Ty::Vec3),
                        (_, _, Ty::Error) => Some(Ty::Error),
                        _ => None,
                    };
                    return out.unwrap_or_else(|| {
                        let (a, b) = (
                            self.ck.decls.show(&ls),
                            self.ck.decls.show(&self.resolve(&rs)),
                        );
                        self.ck.error(
                            "type.operator",
                            span,
                            format!("{a} {} {b} is not defined", op.symbol()),
                        );
                        Ty::Error
                    });
                }
                self.expect(r, &lt);
                match (op, self.shallow(&lt)) {
                    (Add, Ty::Str) => Ty::Str,
                    (Rem, Ty::Float) => {
                        self.ck
                            .error("type.operator", span, "% is defined for int only");
                        Ty::Error
                    }
                    _ => {
                        self.oblige(&lt, Bound::Num, span);
                        lt
                    }
                }
            }
        }
    }

    fn try_expr(&mut self, inner: &Expr, span: Span) -> Ty {
        let ret = self.frames.last().unwrap().ret.clone();
        let t = self.expr(inner, None);
        let Some(ret) = ret else {
            self.ck.error(
                "type.try",
                span,
                "`?` needs an enclosing function that returns Option or Result",
            );
            return Ty::Error;
        };
        match (self.shallow(&t), self.shallow(&ret)) {
            (Ty::Option(v), Ty::Option(_)) => *v,
            (Ty::Result(v, e1), Ty::Result(_, e2)) => {
                if !self.unify(&e1, &e2) {
                    let (a, b) = (
                        self.ck.decls.show(&self.resolve(&e1)),
                        self.ck.decls.show(&self.resolve(&e2)),
                    );
                    self.ck.error(
                        "type.try",
                        span,
                        format!("the error type {a} does not match the function's {b}"),
                    );
                }
                *v
            }
            (Ty::Error, _) | (_, Ty::Error) => Ty::Error,
            (found, want) => {
                let (a, b) = (
                    self.ck.decls.show(&self.resolve(&found)),
                    self.ck.decls.show(&self.resolve(&want)),
                );
                self.ck.error("type.try", span, format!("`?` on {a} needs a function returning a matching Option or Result, not {b}"));
                Ty::Error
            }
        }
    }

    fn lambda(
        &mut self,
        params: &[LambdaParam],
        ret: Option<&TypeExpr>,
        body: &crate::ast::Body,
        hint: Option<&Ty>,
        span: Span,
    ) -> Ty {
        let hinted = match hint.map(|h| self.shallow(h)) {
            Some(Ty::Fn(ps, r)) if ps.len() == params.len() => Some((ps, *r)),
            _ => None,
        };
        let gens = self.gens.clone();
        let mut ptys = Vec::new();
        for (i, p) in params.iter().enumerate() {
            let t = match (&p.ty, &hinted) {
                (Some(t), _) => self.ck.resolve_type(t, self.module, &gens),
                (None, Some((ps, _))) => ps[i].clone(),
                (None, None) => {
                    self.ck.error(
                        "type.infer",
                        p.name.span,
                        format!("add a type to parameter {}", p.name.text),
                    );
                    Ty::Error
                }
            };
            ptys.push(t);
        }
        let ret_ty = match (ret, &hinted) {
            (Some(t), _) => self.ck.resolve_type(t, self.module, &gens),
            (None, Some((_, r))) => r.clone(),
            (None, None) => self.fresh(),
        };
        self.frames.push(Frame {
            ret: Some(ret_ty.clone()),
            loops: 0,
        });
        self.push_scope();
        for (p, t) in params.iter().zip(&ptys) {
            self.declare(&p.name, t.clone(), false, "parameter");
        }
        match body {
            crate::ast::Body::Expr(e) => {
                self.expect(e, &ret_ty);
            }
            crate::ast::Body::Block(b) => {
                let ends = self.block(b);
                let r = self.resolve(&ret_ty);
                if let Ty::Var(_) = r {
                    self.unify(&ret_ty, &Ty::Unit);
                } else if !ends && r != Ty::Unit && r != Ty::Error {
                    self.ck.error(
                        "flow.return",
                        span,
                        "not every path of this function returns a value",
                    );
                }
            }
        }
        self.pop_scope();
        self.frames.pop();
        Ty::Fn(ptys, Box::new(ret_ty))
    }

    // ---- statements ----

    /// Checks a block in a new scope; true when it never falls through.
    pub(super) fn block(&mut self, b: &Block) -> bool {
        self.push_scope();
        let mut ends = false;
        for s in &b.stmts {
            if ends {
                self.ck.error(
                    "flow.unreachable",
                    s.span,
                    "statements after `return`, `break` or `continue` never run",
                );
                break;
            }
            ends = self.stmt(s);
        }
        self.pop_scope();
        ends
    }

    /// True when the statement never falls through.
    pub(super) fn stmt(&mut self, s: &Stmt) -> bool {
        match &s.kind {
            StmtKind::Let {
                mutable,
                name,
                ty,
                value,
            } => {
                let t = match ty {
                    Some(t) => {
                        let gens = self.gens.clone();
                        let t = self.ck.resolve_type(t, self.module, &gens);
                        self.expect(value, &t)
                    }
                    None => {
                        let t = self.expr(value, None);
                        self.require_known(&t, value.span, &name.text);
                        t
                    }
                };
                if self.shallow(&t) == Ty::Unit {
                    self.ck
                        .error("type.unit", value.span, "this expression produces no value");
                }
                self.declare(name, t, *mutable, "let binding");
                false
            }
            StmtKind::Assign { target, op, value } => {
                let tt = self.expr(target, None);
                if let Err(why) = self.mutable_place(target) {
                    self.ck
                        .error("type.assign", target.span, format!("cannot assign: {why}"));
                }
                self.expect(value, &tt);
                match (op, self.shallow(&tt)) {
                    (AssignOp::Set, _) | (AssignOp::Add, Ty::Str) => {}
                    (AssignOp::Rem, t) if t != Ty::Int && t != Ty::Error => {
                        self.ck
                            .error("type.operator", s.span, "%= is defined for int only");
                    }
                    _ => self.oblige(&tt, Bound::Num, s.span),
                }
                false
            }
            StmtKind::If {
                cond,
                then,
                otherwise,
            } => {
                self.expect(cond, &Ty::Bool);
                let a = self.block(then);
                let b = otherwise.as_ref().is_some_and(|o| self.block(o));
                a && b
            }
            StmtKind::While { cond, body } => {
                self.expect(cond, &Ty::Bool);
                self.loop_body(body);
                false
            }
            StmtKind::For {
                index,
                item,
                iter,
                body,
            } => {
                let it = self.expr(iter, None);
                let (it_index, it_item) = match self.shallow(&it) {
                    Ty::Array(t) => (Ty::Int, *t),
                    Ty::Map(k, v) => match index {
                        Some(_) => (*k, *v),
                        None => (Ty::Error, *k),
                    },
                    Ty::Error => (Ty::Error, Ty::Error),
                    other => {
                        let shown = self.ck.decls.show(&self.resolve(&other));
                        self.ck.error(
                            "type.iterate",
                            iter.span,
                            format!("cannot iterate over {shown}; use an array or a map"),
                        );
                        (Ty::Error, Ty::Error)
                    }
                };
                self.push_scope();
                if let Some(i) = index {
                    self.declare(i, it_index, false, "loop binding");
                }
                self.declare(item, it_item, false, "loop binding");
                self.loop_body(body);
                self.pop_scope();
                false
            }
            StmtKind::Break | StmtKind::Continue => {
                if self.frames.last().unwrap().loops == 0 {
                    self.ck.error(
                        "flow.loop",
                        s.span,
                        "break and continue belong inside a loop",
                    );
                }
                true
            }
            StmtKind::Return(value) => {
                let ret = self.frames.last().unwrap().ret.clone();
                match (ret, value) {
                    (None, v) => {
                        self.ck.error(
                            "flow.return",
                            s.span,
                            "a flow body produces its result with `output`, not `return`",
                        );
                        if let Some(v) = v {
                            self.expr(v, None);
                        }
                    }
                    (Some(r), Some(v)) => {
                        if self.shallow(&r) == Ty::Unit {
                            self.ck
                                .error("flow.return", v.span, "this function returns no value");
                            self.expr(v, None);
                        } else {
                            self.expect(v, &r);
                        }
                    }
                    (Some(r), None) => {
                        if !matches!(self.shallow(&r), Ty::Unit | Ty::Error | Ty::Var(_)) {
                            let shown = self.ck.decls.show(&self.resolve(&r));
                            self.ck.error(
                                "flow.return",
                                s.span,
                                format!("return needs a {shown} value"),
                            );
                        } else {
                            self.unify(&r, &Ty::Unit);
                        }
                    }
                }
                true
            }
            StmtKind::Expr(e) => match &e.kind {
                ExprKind::Match(subject, arms) => {
                    let (t, ends) = self.match_expr(subject, arms, None, true);
                    self.types.push((e.id, t, e.span));
                    ends
                }
                ExprKind::Call(..) => {
                    let t = self.expr(e, None);
                    if let Ty::Result(..) = self.shallow(&t) {
                        self.ck.error(
                            "type.unused",
                            e.span,
                            "this Result must be used: match on it or propagate it with ?",
                        );
                    }
                    false
                }
                _ => {
                    self.expr(e, None);
                    self.ck
                        .error("type.unused", e.span, "this value is not used");
                    false
                }
            },
            StmtKind::State { .. } | StmtKind::Next { .. } | StmtKind::Output(_) => {
                self.ck.error(
                    "flow.placement",
                    s.span,
                    "state, next and output belong at the top level of a flow body",
                );
                false
            }
        }
    }

    fn loop_body(&mut self, body: &Block) {
        self.frames.last_mut().unwrap().loops += 1;
        self.block(body);
        self.frames.last_mut().unwrap().loops -= 1;
    }

    /// Ok when `e` is something that can be written: a `var`, or a field or element of one.
    pub(super) fn mutable_place(&self, e: &Expr) -> Result<(), String> {
        match &e.kind {
            ExprKind::Name(n) => match self.local(&n.text) {
                Some(l) if l.frame != self.frame() => Err(format!(
                    "{} is captured from the enclosing function and is read-only",
                    n.text
                )),
                Some(l) if l.mutable => Ok(()),
                Some(l) => Err(format!(
                    "{} is a {} and cannot change; declare it with var",
                    n.text, l.what
                )),
                None => Err(format!("{} is not a local variable", n.text)),
            },
            ExprKind::Field(base, _) | ExprKind::Index(base, _) => self.mutable_place(base),
            _ => Err("only variables, their fields and their elements can change".into()),
        }
    }

    // ---- match ----

    /// Returns the match type and, for statements, whether every arm ends.
    fn match_expr(
        &mut self,
        subject: &Expr,
        arms: &[Arm],
        hint: Option<&Ty>,
        as_stmt: bool,
    ) -> (Ty, bool) {
        let st = match &subject.kind {
            ExprKind::Tuple(items) => {
                let ts: Vec<Ty> = items.iter().map(|i| self.expr(i, None)).collect();
                let t = Ty::Tuple(ts);
                self.types.push((subject.id, t.clone(), subject.span));
                t
            }
            _ => self.expr(subject, None),
        };
        let result = match hint {
            Some(h) if !as_stmt => h.clone(),
            _ => self.fresh(),
        };
        let mut rows = Vec::new();
        let mut all_end = true;
        for arm in arms {
            self.push_scope();
            let mut binds = Vec::new();
            let pat = self.pattern(&arm.pattern, &st, &mut binds);
            for (name, t) in binds {
                self.declare(&name, t, false, "pattern binding");
            }
            if let Some(g) = &arm.guard {
                self.expect(g, &Ty::Bool);
            }
            match &arm.body {
                ArmBody::Expr(body) => {
                    if as_stmt {
                        let t = self.expr(body, None);
                        if !matches!(body.kind, ExprKind::Call(..) | ExprKind::Match(..)) {
                            let _ = t;
                            self.ck.error(
                                "type.unused",
                                body.span,
                                "this value is not used; wrap statements in { }",
                            );
                        }
                        all_end = false;
                    } else {
                        self.expect(body, &result);
                    }
                }
                ArmBody::Block(b) => {
                    if !as_stmt {
                        self.ck.error(
                            "syntax.arm",
                            b.span,
                            "a match that produces a value needs expression arms",
                        );
                    }
                    all_end &= self.block(b);
                }
            }
            self.pop_scope();
            if !self.is_useful(&rows, &pat, &st) {
                self.ck.error(
                    "match.unreachable",
                    arm.pattern.span,
                    "this pattern is already covered by earlier arms",
                );
            }
            if arm.guard.is_none() {
                rows.push(pat);
            }
        }
        if let Some(missing) = self.missing_case(&rows, &st) {
            self.ck.error(
                "match.exhaustive",
                subject.span,
                format!("match does not cover {missing}"),
            );
        }
        let t = if as_stmt { Ty::Unit } else { result };
        (t, as_stmt && all_end && !arms.is_empty())
    }
}
