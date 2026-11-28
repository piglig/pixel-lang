//! Patterns and match coverage (usefulness over a pattern matrix).

use super::body::{Body, EnumRef, Path};
use crate::ast::{Expr, ExprId, ExprKind, Name, Pattern, PatternKind};
use crate::types::*;

/// A pattern reduced to what coverage needs.
#[derive(Debug, Clone)]
pub(super) enum P {
    Wild,
    /// Constructor index and sub-patterns: enum variants, `false`/`true`, tuples (index 0).
    Ctor(usize, Vec<P>),
    /// A literal of a type with unboundedly many values.
    Lit(String),
}

impl<'c> Body<'c> {
    /// Field types of each constructor, or None for types with unbounded values.
    fn ctors(&self, ty: &Ty) -> Option<Vec<Vec<Ty>>> {
        match self.shallow(ty) {
            Ty::Bool => Some(vec![vec![], vec![]]),
            Ty::Option(t) => Some(vec![vec![*t], vec![]]),
            Ty::Result(t, e) => Some(vec![vec![*t], vec![*e]]),
            Ty::Tuple(ts) => Some(vec![ts]),
            Ty::Adt(id, args) => {
                let info = &self.ck.decls.adts[id as usize];
                match &info.kind {
                    AdtKind::Enum(vs) => Some(
                        vs.iter()
                            .map(|v| {
                                v.fields
                                    .iter()
                                    .map(|(_, t)| t.subst(&info.generics, &args))
                                    .collect()
                            })
                            .collect(),
                    ),
                    AdtKind::Record(_) => None,
                }
            }
            _ => None,
        }
    }

    fn ctor_name(&self, ty: &Ty, i: usize) -> String {
        match self.shallow(ty) {
            Ty::Bool => ["false", "true"][i].into(),
            Ty::Option(_) => [".Some", ".None"][i].into(),
            Ty::Result(..) => [".Ok", ".Err"][i].into(),
            Ty::Adt(id, _) => match &self.ck.decls.adts[id as usize].kind {
                AdtKind::Enum(vs) => format!(".{}", vs[i].name),
                AdtKind::Record(_) => "?".into(),
            },
            _ => "some combination of values".into(),
        }
    }

    /// Checks a pattern against the subject type and collects its bindings.
    pub(super) fn pattern(&mut self, p: &Pattern, ty: &Ty, binds: &mut Vec<(Name, Ty)>) -> P {
        match &p.kind {
            PatternKind::Wildcard => P::Wild,
            PatternKind::Bind(n) => {
                if binds.iter().any(|(b, _)| b.text == n.text) {
                    self.ck.error(
                        "name.duplicate",
                        n.span,
                        format!("{} is bound twice in this pattern", n.text),
                    );
                }
                binds.push((n.clone(), ty.clone()));
                P::Wild
            }
            PatternKind::Int(v) => {
                self.coerce(&Ty::Int, ty, p.span);
                P::Lit(format!("i{v}"))
            }
            PatternKind::Str(s) => {
                self.coerce(&Ty::Str, ty, p.span);
                P::Lit(format!("s{s}"))
            }
            PatternKind::Bool(b) => {
                self.coerce(&Ty::Bool, ty, p.span);
                P::Ctor(*b as usize, vec![])
            }
            PatternKind::Tuple(items) => match self.shallow(ty) {
                Ty::Tuple(ts) if ts.len() == items.len() => P::Ctor(
                    0,
                    items
                        .iter()
                        .zip(&ts)
                        .map(|(i, t)| self.pattern(i, t, binds))
                        .collect(),
                ),
                Ty::Error => P::Wild,
                other => {
                    let shown = self.ck.decls.show(&self.resolve(&other));
                    self.ck.error(
                        "type.pattern",
                        p.span,
                        format!(
                            "a {}-element tuple pattern cannot match {shown}",
                            items.len()
                        ),
                    );
                    P::Wild
                }
            },
            PatternKind::Variant(path, name, args) => {
                let subject = self.shallow(ty);
                if subject == Ty::Error {
                    return P::Wild;
                }
                let index = if path.is_empty() {
                    match &subject {
                        Ty::Option(_) => ["Some", "None"].iter().position(|v| *v == name.text),
                        Ty::Result(..) => ["Ok", "Err"].iter().position(|v| *v == name.text),
                        Ty::Adt(id, _) => match &self.ck.decls.adts[*id as usize].kind {
                            AdtKind::Enum(vs) => vs.iter().position(|v| v.name == name.text),
                            AdtKind::Record(_) => None,
                        },
                        _ => None,
                    }
                } else {
                    self.qualified_variant(path, name, &subject, p)
                };
                let Some(index) = index else {
                    if path.is_empty() {
                        let shown = self.ck.decls.show(&self.resolve(&subject));
                        self.ck.error(
                            "type.pattern",
                            name.span,
                            format!("{shown} has no variant {}", name.text),
                        );
                    }
                    return P::Wild;
                };
                let fields = self
                    .ctors(&subject)
                    .map(|c| c[index].clone())
                    .unwrap_or_default();
                if fields.len() != args.len() {
                    self.ck.error(
                        "type.pattern",
                        p.span,
                        format!(
                            "{} has {} field(s), the pattern lists {}",
                            name.text,
                            fields.len(),
                            args.len()
                        ),
                    );
                    return P::Wild;
                }
                P::Ctor(
                    index,
                    args.iter()
                        .zip(&fields)
                        .map(|(a, t)| self.pattern(a, t, binds))
                        .collect(),
                )
            }
        }
    }

    /// `Enum.V` / `alias.Enum.V` / `Option.Some`: resolves and checks it matches the subject.
    fn qualified_variant(
        &mut self,
        path: &[Name],
        name: &Name,
        subject: &Ty,
        p: &Pattern,
    ) -> Option<usize> {
        let dummy = |kind| Expr {
            id: ExprId(u32::MAX),
            kind,
            span: p.span,
        };
        let mut e = dummy(ExprKind::Name(path[0].clone()));
        for n in &path[1..] {
            e = dummy(ExprKind::Field(Box::new(e), n.clone()));
        }
        let er = match self.try_path(&e) {
            Some(Path::Adt(id, args)) => EnumRef::Adt(id, args),
            Some(Path::Opt(args)) => EnumRef::Opt(args),
            Some(Path::Res(args)) => EnumRef::Res(args),
            Some(Path::Error) => return None,
            _ => {
                self.ck.error(
                    "type.pattern",
                    p.span,
                    "expected an enum name before the variant",
                );
                return None;
            }
        };
        let index = match &er {
            EnumRef::Adt(id, _) => match &self.ck.decls.adts[*id as usize].kind {
                AdtKind::Enum(vs) => vs.iter().position(|v| v.name == name.text),
                AdtKind::Record(_) => None,
            },
            EnumRef::Opt(_) => ["Some", "None"].iter().position(|v| *v == name.text),
            EnumRef::Res(_) => ["Ok", "Err"].iter().position(|v| *v == name.text),
        };
        let Some(index) = index else {
            self.ck.error(
                "type.pattern",
                name.span,
                format!("no variant {}", name.text),
            );
            return None;
        };
        let (ty, _) = self.enum_variant(&er, index, p.span, None);
        if !self.unify(&ty, subject) {
            let (a, b) = (
                self.ck.decls.show(&self.resolve(&ty)),
                self.ck.decls.show(&self.resolve(subject)),
            );
            self.ck.error(
                "type.pattern",
                p.span,
                format!("a {a} pattern cannot match {b}"),
            );
            return None;
        }
        Some(index)
    }

    pub(super) fn is_useful(&self, rows: &[P], q: &P, ty: &Ty) -> bool {
        let matrix: Vec<Vec<P>> = rows.iter().map(|r| vec![r.clone()]).collect();
        self.useful(&matrix, std::slice::from_ref(q), std::slice::from_ref(ty))
    }

    pub(super) fn missing_case(&self, rows: &[P], ty: &Ty) -> Option<String> {
        if self.resolve(ty).any(&|t| matches!(t, Ty::Error)) || !self.is_useful(rows, &P::Wild, ty)
        {
            return None;
        }
        if let Some(cs) = self.ctors(ty) {
            if !matches!(self.shallow(ty), Ty::Tuple(_)) {
                for i in 0..cs.len() {
                    let covered = rows
                        .iter()
                        .any(|r| matches!(r, P::Wild) || matches!(r, P::Ctor(c, _) if *c == i));
                    if !covered {
                        return Some(self.ctor_name(ty, i));
                    }
                }
                for (i, fields) in cs.iter().enumerate() {
                    let sub: Vec<P> = fields.iter().map(|_| P::Wild).collect();
                    if self.is_useful(rows, &P::Ctor(i, sub), ty) {
                        return Some(format!("every case of {}", self.ctor_name(ty, i)));
                    }
                }
            }
        }
        Some("every value; add a `_ =>` arm".into())
    }

    fn useful(&self, rows: &[Vec<P>], q: &[P], tys: &[Ty]) -> bool {
        let Some((head, rest)) = q.split_first() else {
            return rows.is_empty();
        };
        let ty = &tys[0];
        let ctors = self.ctors(ty);
        let specialize = |c: usize, arity: usize| -> Vec<Vec<P>> {
            rows.iter()
                .filter_map(|r| match &r[0] {
                    P::Ctor(rc, args) if *rc == c => {
                        Some(args.iter().cloned().chain(r[1..].iter().cloned()).collect())
                    }
                    P::Wild => Some(
                        std::iter::repeat_n(P::Wild, arity)
                            .chain(r[1..].iter().cloned())
                            .collect(),
                    ),
                    _ => None,
                })
                .collect()
        };
        let sub_tys = |fields: &[Ty]| -> Vec<Ty> {
            fields
                .iter()
                .cloned()
                .chain(tys[1..].iter().cloned())
                .collect()
        };
        match head {
            P::Ctor(c, args) => {
                let fields = ctors
                    .as_ref()
                    .and_then(|cs| cs.get(*c).cloned())
                    .unwrap_or_else(|| args.iter().map(|_| Ty::Error).collect());
                let q2: Vec<P> = args.iter().cloned().chain(rest.iter().cloned()).collect();
                self.useful(&specialize(*c, args.len()), &q2, &sub_tys(&fields))
            }
            P::Lit(l) => {
                let m: Vec<Vec<P>> = rows
                    .iter()
                    .filter(|r| matches!(&r[0], P::Wild) || matches!(&r[0], P::Lit(x) if x == l))
                    .map(|r| r[1..].to_vec())
                    .collect();
                self.useful(&m, rest, &tys[1..])
            }
            P::Wild => {
                let complete = ctors.as_ref().filter(|cs| {
                    (0..cs.len()).all(|i| {
                        rows.iter()
                            .any(|r| matches!(&r[0], P::Ctor(c, _) if *c == i))
                    })
                });
                match complete {
                    Some(cs) => cs.iter().enumerate().any(|(i, fields)| {
                        let q2: Vec<P> = std::iter::repeat_n(P::Wild, fields.len())
                            .chain(rest.iter().cloned())
                            .collect();
                        self.useful(&specialize(i, fields.len()), &q2, &sub_tys(fields))
                    }),
                    None => {
                        let m: Vec<Vec<P>> = rows
                            .iter()
                            .filter(|r| matches!(r[0], P::Wild))
                            .map(|r| r[1..].to_vec())
                            .collect();
                        self.useful(&m, rest, &tys[1..])
                    }
                }
            }
        }
    }
}
