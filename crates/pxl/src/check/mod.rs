//! Name resolution and type checking.
//!
//! Phases: collect declarations, resolve signatures, fold constants, check flow bodies (which fixes the
//! types of their `State` records), then check record defaults, functions and views.

mod body;
mod builtins;
mod consts;
mod patterns;

use std::collections::HashMap;

use crate::ast::{self, Bound, ExprId, ItemKind, TypeExpr, TypeKind};
use crate::span::{Diagnostic, Span};
use crate::types::*;

pub use builtins::{BUILTIN_FNS, BUILTIN_TYPES};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Global {
    Adt(AdtId),
    Const(ConstId),
    Fn(FnId),
    Flow(FlowId),
    View(ViewId),
}

#[derive(Debug, Clone)]
pub struct ModuleInfo {
    pub path: String,
    pub ast: ast::Module,
    pub scope: HashMap<String, Global>,
    pub imports: HashMap<String, ModId>,
}

pub struct Checker {
    pub modules: Vec<ModuleInfo>,
    pub decls: Decls,
    pub diags: Vec<Diagnostic>,
    pub expr_types: HashMap<ExprId, Ty>,
    /// Flow state names in declaration order, per flow.
    pub flow_states: Vec<Vec<String>>,
}

/// Generic parameters visible while resolving a type.
type GenScope = [(String, GenId)];

impl Checker {
    pub fn new(modules: Vec<ModuleInfo>) -> Checker {
        Checker {
            modules,
            decls: Decls::default(),
            diags: Vec::new(),
            expr_types: HashMap::new(),
            flow_states: Vec::new(),
        }
    }

    pub fn error(&mut self, code: &'static str, span: Span, msg: impl Into<String>) {
        self.diags.push(Diagnostic::new(code, span, msg));
    }

    pub fn run(&mut self) {
        self.collect();
        self.signatures();
        consts::fold_all(self);
        self.check_bodies();
    }

    // ---- phase 1: collect ----

    fn new_generics(&mut self, gs: &[ast::Generic]) -> Vec<(String, GenId)> {
        let mut out: Vec<(String, GenId)> = Vec::new();
        for g in gs {
            if out.iter().any(|(n, _)| *n == g.name.text) {
                self.error(
                    "name.duplicate",
                    g.name.span,
                    format!("generic parameter {} is declared twice", g.name.text),
                );
            }
            let id = self.decls.generics.len() as GenId;
            self.decls.generics.push(GenInfo {
                name: g.name.text.clone(),
                bound: g.bound,
            });
            out.push((g.name.text.clone(), id));
        }
        out
    }

    fn collect(&mut self) {
        for m in 0..self.modules.len() {
            let items = self.modules[m].ast.items.clone();
            for (i, item) in items.iter().enumerate() {
                let name = item.kind.name().clone();
                if BUILTIN_TYPES.contains(&name.text.as_str())
                    || BUILTIN_FNS.contains(&name.text.as_str())
                {
                    self.error(
                        "name.reserved",
                        name.span,
                        format!("{} is a built-in name", name.text),
                    );
                    continue;
                }
                if self.modules[m].imports.contains_key(&name.text) {
                    self.error(
                        "name.duplicate",
                        name.span,
                        format!("{} is already an import alias", name.text),
                    );
                    continue;
                }
                let module = m as ModId;
                let global = match &item.kind {
                    ItemKind::Const(_) => {
                        self.decls.consts.push(ConstInfo {
                            name: name.text.clone(),
                            module,
                            export: item.export,
                            value: None,
                            span: name.span,
                            item: i,
                        });
                        Global::Const(self.decls.consts.len() as ConstId - 1)
                    }
                    ItemKind::Record(d) => {
                        let generics = self
                            .new_generics(&d.generics)
                            .into_iter()
                            .map(|(_, g)| g)
                            .collect();
                        let fields = d
                            .fields
                            .iter()
                            .map(|f| FieldInfo {
                                name: f.name.text.clone(),
                                ty: Ty::Error,
                                has_default: f.default.is_some(),
                            })
                            .collect();
                        Global::Adt(self.push_adt(AdtInfo {
                            name: name.text.clone(),
                            module,
                            export: item.export,
                            generics,
                            kind: AdtKind::Record(fields),
                            span: name.span,
                            item: Some(i),
                        }))
                    }
                    ItemKind::Enum(d) => {
                        let generics = self
                            .new_generics(&d.generics)
                            .into_iter()
                            .map(|(_, g)| g)
                            .collect();
                        let variants = d
                            .variants
                            .iter()
                            .map(|v| VariantInfo {
                                name: v.name.text.clone(),
                                fields: vec![],
                            })
                            .collect();
                        Global::Adt(self.push_adt(AdtInfo {
                            name: name.text.clone(),
                            module,
                            export: item.export,
                            generics,
                            kind: AdtKind::Enum(variants),
                            span: name.span,
                            item: Some(i),
                        }))
                    }
                    ItemKind::Fn(d) => {
                        let generics = self
                            .new_generics(&d.generics)
                            .into_iter()
                            .map(|(_, g)| g)
                            .collect();
                        self.decls.fns.push(FnInfo {
                            name: name.text.clone(),
                            module,
                            export: item.export,
                            generics,
                            params: vec![],
                            ret: Ty::Error,
                            span: name.span,
                            item: i,
                        });
                        Global::Fn(self.decls.fns.len() as FnId - 1)
                    }
                    ItemKind::Flow(d) => {
                        let states: Vec<String> = d
                            .body
                            .stmts
                            .iter()
                            .filter_map(|s| match &s.kind {
                                ast::StmtKind::State { name, .. } => Some(name.text.clone()),
                                _ => None,
                            })
                            .collect();
                        let fields = states
                            .iter()
                            .map(|s| FieldInfo {
                                name: s.clone(),
                                ty: Ty::Error,
                                has_default: false,
                            })
                            .collect();
                        let state = self.push_adt(AdtInfo {
                            name: format!("{}.State", name.text),
                            module,
                            export: item.export,
                            generics: vec![],
                            kind: AdtKind::Record(fields),
                            span: name.span,
                            item: None,
                        });
                        self.flow_states.push(states);
                        self.decls.flows.push(FlowInfo {
                            name: name.text.clone(),
                            module,
                            export: item.export,
                            params: vec![],
                            step: vec![],
                            output: Ty::Unit,
                            state,
                            span: name.span,
                            item: i,
                        });
                        Global::Flow(self.decls.flows.len() as FlowId - 1)
                    }
                    ItemKind::View(_) => {
                        self.decls.views.push(ViewInfo {
                            name: name.text.clone(),
                            module,
                            export: item.export,
                            flow: None,
                            params: vec![],
                            ret: Ty::Error,
                            span: name.span,
                            item: i,
                        });
                        Global::View(self.decls.views.len() as ViewId - 1)
                    }
                };
                if self.modules[m]
                    .scope
                    .insert(name.text.clone(), global)
                    .is_some()
                {
                    self.error(
                        "name.duplicate",
                        name.span,
                        format!("{} is declared twice in this module", name.text),
                    );
                }
            }
        }
    }

    fn push_adt(&mut self, info: AdtInfo) -> AdtId {
        self.decls.adts.push(info);
        self.decls.adts.len() as AdtId - 1
    }

    fn item(&self, module: ModId, index: usize) -> &ast::Item {
        &self.modules[module as usize].ast.items[index]
    }

    fn gen_scope(&self, ids: &[GenId]) -> Vec<(String, GenId)> {
        ids.iter()
            .map(|&g| (self.decls.generics[g as usize].name.clone(), g))
            .collect()
    }

    // ---- phase 2: signatures ----

    fn params(&mut self, ps: &[ast::Param], module: ModId, gens: &GenScope) -> Vec<(String, Ty)> {
        let mut out: Vec<(String, Ty)> = Vec::new();
        for p in ps {
            if out.iter().any(|(n, _)| *n == p.name.text) {
                self.error(
                    "name.duplicate",
                    p.name.span,
                    format!("parameter {} is declared twice", p.name.text),
                );
            }
            let ty = self.resolve_type(&p.ty, module, gens);
            out.push((p.name.text.clone(), ty));
        }
        out
    }

    fn signatures(&mut self) {
        // Flows first, so `Flow.Output` is known everywhere else.
        for f in 0..self.decls.flows.len() {
            let FlowInfo { module, item, .. } = self.decls.flows[f].clone();
            let ItemKind::Flow(d) = self.item(module, item).kind.clone() else {
                unreachable!()
            };
            let params = self.params(&d.params, module, &[]);
            let step = self.params(&d.step, module, &[]);
            for (name, _) in &step {
                if params.iter().any(|(n, _)| n == name) {
                    self.error(
                        "name.duplicate",
                        d.name.span,
                        format!("{name} is both a flow parameter and a step parameter"),
                    );
                }
            }
            let output = d
                .output
                .as_ref()
                .map_or(Ty::Unit, |t| self.resolve_type(t, module, &[]));
            let info = &mut self.decls.flows[f];
            info.params = params;
            info.step = step;
            info.output = output;
        }
        for a in 0..self.decls.adts.len() {
            let AdtInfo {
                module,
                item,
                generics,
                ..
            } = self.decls.adts[a].clone();
            let Some(item) = item else { continue };
            let gens = self.gen_scope(&generics);
            match self.item(module, item).kind.clone() {
                ItemKind::Record(d) => {
                    let mut fields: Vec<FieldInfo> = Vec::new();
                    for f in &d.fields {
                        if fields.iter().any(|x| x.name == f.name.text) {
                            self.error(
                                "name.duplicate",
                                f.name.span,
                                format!("field {} is declared twice", f.name.text),
                            );
                        }
                        let ty = self.resolve_type(&f.ty, module, &gens);
                        fields.push(FieldInfo {
                            name: f.name.text.clone(),
                            ty,
                            has_default: f.default.is_some(),
                        });
                    }
                    self.decls.adts[a].kind = AdtKind::Record(fields);
                }
                ItemKind::Enum(d) => {
                    let mut variants: Vec<VariantInfo> = Vec::new();
                    for v in &d.variants {
                        if variants.iter().any(|x| x.name == v.name.text) {
                            self.error(
                                "name.duplicate",
                                v.name.span,
                                format!("variant {} is declared twice", v.name.text),
                            );
                        }
                        let fields = self.params(&v.fields, module, &gens);
                        variants.push(VariantInfo {
                            name: v.name.text.clone(),
                            fields,
                        });
                    }
                    self.decls.adts[a].kind = AdtKind::Enum(variants);
                }
                _ => unreachable!(),
            }
        }
        for f in 0..self.decls.fns.len() {
            let FnInfo {
                module,
                item,
                generics,
                ..
            } = self.decls.fns[f].clone();
            let ItemKind::Fn(d) = self.item(module, item).kind.clone() else {
                unreachable!()
            };
            let gens = self.gen_scope(&generics);
            let params = self.params(&d.params, module, &gens);
            let ret = d
                .ret
                .as_ref()
                .map_or(Ty::Unit, |t| self.resolve_type(t, module, &gens));
            let info = &mut self.decls.fns[f];
            info.params = params;
            info.ret = ret;
        }
        for v in 0..self.decls.views.len() {
            let ViewInfo { module, item, .. } = self.decls.views[v].clone();
            let ItemKind::View(d) = self.item(module, item).kind.clone() else {
                unreachable!()
            };
            let params = self.params(&d.params, module, &[]);
            let ret = self.resolve_type(&d.ret, module, &[]);
            let flow = self.view_contract(&d, &params, &ret);
            let info = &mut self.decls.views[v];
            info.params = params;
            info.ret = ret;
            info.flow = flow;
        }
    }

    /// A view takes `F.State` and optionally `F.Output` of one flow F, and returns `Scene`.
    fn view_contract(
        &mut self,
        d: &ast::ViewDecl,
        params: &[(String, Ty)],
        ret: &Ty,
    ) -> Option<FlowId> {
        let scene = self.scene_adt();
        let ret_ok =
            matches!((ret, scene), (Ty::Adt(id, _), Some(s)) if *id == s) || *ret == Ty::Error;
        if !ret_ok {
            self.error(
                "view.return",
                d.ret.span,
                "a view returns Scene from std/view.pxl",
            );
        }
        let flow = match params.first() {
            Some((_, Ty::Adt(id, _))) => self
                .decls
                .flows
                .iter()
                .position(|f| f.state == *id)
                .map(|f| f as FlowId),
            _ => None,
        };
        let Some(flow) = flow else {
            let span = d.params.first().map_or(d.name.span, |p| p.ty.span);
            self.error(
                "view.params",
                span,
                "a view's first parameter is a flow's State, e.g. `s: Pond.State`",
            );
            return None;
        };
        match params.get(1) {
            None => {}
            Some((_, t)) if *t == self.decls.flows[flow as usize].output || *t == Ty::Error => {}
            Some(_) => {
                let want = self.decls.show(&self.decls.flows[flow as usize].output);
                let name = self.decls.flows[flow as usize].name.clone();
                self.error(
                    "view.params",
                    d.params[1].ty.span,
                    format!("the second parameter must be {name}.Output ({want})"),
                );
            }
        }
        if params.len() > 2 {
            self.error(
                "view.params",
                d.params[2].name.span,
                "a view takes at most two parameters: State and Output",
            );
        }
        Some(flow)
    }

    /// The `Scene` record of std/view.pxl, if that module is loaded.
    pub fn scene_adt(&self) -> Option<AdtId> {
        self.decls
            .adts
            .iter()
            .position(|a| {
                a.name == "Scene" && self.modules[a.module as usize].path == "std/view.pxl"
            })
            .map(|i| i as AdtId)
    }

    pub fn resolve_type(&mut self, t: &TypeExpr, module: ModId, gens: &GenScope) -> Ty {
        match &t.kind {
            TypeKind::Array(inner) => Ty::array(self.resolve_type(inner, module, gens)),
            TypeKind::Map(k, v) => {
                let kt = self.resolve_type(k, module, gens);
                let vt = self.resolve_type(v, module, gens);
                if !self.satisfies(&kt, Bound::Eq) {
                    let shown = self.decls.show(&kt);
                    self.error(
                        "type.mapkey",
                        k.span,
                        format!("{shown} cannot be a map key: keys must support =="),
                    );
                }
                Ty::Map(Box::new(kt), Box::new(vt))
            }
            TypeKind::Fn(ps, r) => {
                let ps = ps
                    .iter()
                    .map(|p| self.resolve_type(p, module, gens))
                    .collect();
                let r = r
                    .as_ref()
                    .map_or(Ty::Unit, |r| self.resolve_type(r, module, gens));
                Ty::Fn(ps, Box::new(r))
            }
            TypeKind::Path(path, args) => {
                let args: Vec<Ty> = args
                    .iter()
                    .map(|a| self.resolve_type(a, module, gens))
                    .collect();
                self.resolve_path_type(path, args, t.span, module, gens)
            }
        }
    }

    fn resolve_path_type(
        &mut self,
        path: &[ast::Name],
        args: Vec<Ty>,
        span: Span,
        module: ModId,
        gens: &GenScope,
    ) -> Ty {
        let arity = |ck: &mut Checker, n: usize, what: &str| -> bool {
            if args.len() != n {
                ck.error(
                    "type.arity",
                    span,
                    format!("{what} takes {n} type argument(s), got {}", args.len()),
                );
                false
            } else {
                true
            }
        };
        if let [one] = path {
            let name = one.text.as_str();
            if let Some((_, g)) = gens.iter().find(|(n, _)| n == name) {
                return if arity(self, 0, name) {
                    Ty::Param(*g)
                } else {
                    Ty::Error
                };
            }
            let simple = match name {
                "int" => Some(Ty::Int),
                "float64" => Some(Ty::Float),
                "bool" => Some(Ty::Bool),
                "string" => Some(Ty::Str),
                "EntityId" => Some(Ty::EntityId),
                "LinkId" => Some(Ty::LinkId),
                "Point3" => Some(Ty::Point3),
                "Vec3" => Some(Ty::Vec3),
                "Rng" => Some(Ty::Rng),
                _ => None,
            };
            if let Some(t) = simple {
                return if arity(self, 0, name) { t } else { Ty::Error };
            }
            let a = |i: usize| Box::new(args[i].clone());
            match name {
                "Option" => {
                    return if arity(self, 1, name) {
                        Ty::Option(a(0))
                    } else {
                        Ty::Error
                    }
                }
                "Result" => {
                    return if arity(self, 2, name) {
                        Ty::Result(a(0), a(1))
                    } else {
                        Ty::Error
                    }
                }
                "Space" => {
                    return if arity(self, 2, name) {
                        Ty::Space(a(0), a(1))
                    } else {
                        Ty::Error
                    }
                }
                "Entity" => {
                    return if arity(self, 1, name) {
                        Ty::Entity(a(0))
                    } else {
                        Ty::Error
                    }
                }
                "Link" => {
                    return if arity(self, 1, name) {
                        Ty::Link(a(0))
                    } else {
                        Ty::Error
                    }
                }
                _ => {}
            }
        }
        match self.lookup_type_path(path, module) {
            Some(TypeTarget::Adt(id)) => {
                let n = self.decls.adts[id as usize].generics.len();
                let name = self.decls.adts[id as usize].name.clone();
                if arity(self, n, &name) {
                    Ty::Adt(id, args)
                } else {
                    Ty::Error
                }
            }
            Some(TypeTarget::Output(f)) => {
                if arity(self, 0, "Output") {
                    self.decls.flows[f as usize].output.clone()
                } else {
                    Ty::Error
                }
            }
            None => {
                let text = path
                    .iter()
                    .map(|n| n.text.as_str())
                    .collect::<Vec<_>>()
                    .join(".");
                self.error("name.type", span, format!("unknown type {text}"));
                Ty::Error
            }
        }
    }

    /// Resolves `Name`, `alias.Name`, `Flow.State`, `alias.Flow.Output`, reporting visibility errors.
    fn lookup_type_path(&mut self, path: &[ast::Name], module: ModId) -> Option<TypeTarget> {
        let (target_mod, rest) = match path {
            [first, rest @ ..]
                if !rest.is_empty()
                    && self.modules[module as usize]
                        .imports
                        .contains_key(&first.text) =>
            {
                (self.modules[module as usize].imports[&first.text], rest)
            }
            _ => (module, path),
        };
        let external = target_mod != module;
        let head = rest.first()?;
        let global = *self.modules[target_mod as usize].scope.get(&head.text)?;
        if external && !self.is_exported(global) {
            self.error(
                "name.private",
                head.span,
                format!("{} is not exported", head.text),
            );
        }
        match (global, &rest[1..]) {
            (Global::Adt(id), []) if self.decls.adts[id as usize].item.is_some() => {
                Some(TypeTarget::Adt(id))
            }
            (Global::Flow(f), [member]) if member.text == "State" => {
                Some(TypeTarget::Adt(self.decls.flows[f as usize].state))
            }
            (Global::Flow(f), [member]) if member.text == "Output" => Some(TypeTarget::Output(f)),
            _ => None,
        }
    }

    pub fn is_exported(&self, g: Global) -> bool {
        match g {
            Global::Adt(id) => self.decls.adts[id as usize].export,
            Global::Const(id) => self.decls.consts[id as usize].export,
            Global::Fn(id) => self.decls.fns[id as usize].export,
            Global::Flow(id) => self.decls.flows[id as usize].export,
            Global::View(id) => self.decls.views[id as usize].export,
        }
    }

    /// Whether a (fully known) type supports a capability. Unknown variables pass here;
    /// bodies check them again once inference has finished.
    pub fn satisfies(&self, ty: &Ty, bound: Bound) -> bool {
        self.satisfies_inner(ty, bound, &mut Vec::new())
    }

    fn satisfies_inner(&self, ty: &Ty, bound: Bound, seen: &mut Vec<AdtId>) -> bool {
        match bound {
            Bound::Num => match ty {
                Ty::Int | Ty::Float | Ty::Var(_) | Ty::Error => true,
                Ty::Param(g) => self.decls.generics[*g as usize].bound == Some(Bound::Num),
                _ => false,
            },
            Bound::Ord => match ty {
                Ty::Int | Ty::Float | Ty::Str | Ty::Var(_) | Ty::Error => true,
                Ty::Param(g) => matches!(
                    self.decls.generics[*g as usize].bound,
                    Some(Bound::Ord | Bound::Num)
                ),
                _ => false,
            },
            Bound::Eq => match ty {
                Ty::Fn(..) | Ty::Space(..) | Ty::Rng | Ty::Unit => false,
                Ty::Param(g) => self.decls.generics[*g as usize].bound.is_some(),
                Ty::Adt(id, args) => {
                    if seen.contains(id) {
                        return true;
                    }
                    seen.push(*id);
                    let info = &self.decls.adts[*id as usize];
                    let field_tys: Vec<Ty> = match &info.kind {
                        AdtKind::Record(fs) => fs.iter().map(|f| f.ty.clone()).collect(),
                        AdtKind::Enum(vs) => vs
                            .iter()
                            .flat_map(|v| v.fields.iter().map(|(_, t)| t.clone()))
                            .collect(),
                    };
                    let ok = field_tys
                        .iter()
                        .all(|t| self.satisfies_inner(&t.subst(&info.generics, args), bound, seen));
                    seen.pop();
                    ok
                }
                Ty::Array(t) | Ty::Option(t) | Ty::Entity(t) | Ty::Link(t) => {
                    self.satisfies_inner(t, bound, seen)
                }
                Ty::Map(k, v) | Ty::Result(k, v) => {
                    self.satisfies_inner(k, bound, seen) && self.satisfies_inner(v, bound, seen)
                }
                Ty::Tuple(ts) => ts.iter().all(|t| self.satisfies_inner(t, bound, seen)),
                _ => true,
            },
        }
    }

    // ---- phase 3 and 4: bodies ----

    fn check_bodies(&mut self) {
        for f in 0..self.decls.flows.len() {
            body::check_flow(self, f as FlowId);
        }
        for a in 0..self.decls.adts.len() {
            body::check_defaults(self, a as AdtId);
        }
        for f in 0..self.decls.fns.len() {
            body::check_fn(self, f as FnId);
        }
        for v in 0..self.decls.views.len() {
            body::check_view(self, v as ViewId);
        }
    }
}

#[derive(Debug, Clone, Copy)]
enum TypeTarget {
    Adt(AdtId),
    Output(FlowId),
}
