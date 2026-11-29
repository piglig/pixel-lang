//! Folding `const` declarations to values.
//!
//! A constant is a literal, or operators applied to literals and other constants. The
//! rules match the VM's: integers are checked for overflow, `/` and `%` by zero fail, `%`
//! is for integers, and float results must be finite. Each use compiles to a plain push.

use super::{Checker, Global};
use crate::ast::{BinOp, ConstDecl, Expr, ExprKind, ItemKind, UnOp};
use crate::span::Span;
use crate::types::*;

#[derive(Clone, Copy, PartialEq)]
enum Mark {
    Todo,
    Busy,
    Done,
}

pub(super) fn fold_all(ck: &mut Checker) {
    let mut marks = vec![Mark::Todo; ck.decls.consts.len()];
    for id in 0..marks.len() {
        fold(ck, id as ConstId, &mut marks);
    }
}

fn decl(ck: &Checker, id: ConstId) -> ConstDecl {
    let info = &ck.decls.consts[id as usize];
    match &ck.modules[info.module as usize].ast.items[info.item].kind {
        ItemKind::Const(d) => d.clone(),
        _ => unreachable!("a constant points at its declaration"),
    }
}

fn fold(ck: &mut Checker, id: ConstId, marks: &mut [Mark]) -> Option<ConstVal> {
    match marks[id as usize] {
        Mark::Done => return ck.decls.consts[id as usize].value.clone(),
        Mark::Busy => {
            let name = ck.decls.consts[id as usize].name.clone();
            let span = ck.decls.consts[id as usize].span;
            ck.error(
                "const.cycle",
                span,
                format!("{name} is defined in terms of itself"),
            );
            return None;
        }
        Mark::Todo => {}
    }
    marks[id as usize] = Mark::Busy;
    let d = decl(ck, id);
    let module = ck.decls.consts[id as usize].module;
    let mut value = eval(ck, module, &d.value, marks);
    if let (Some(v), Some(t)) = (&value, &d.ty) {
        let want = ck.resolve_type(t, module, &[]);
        if want != Ty::Error && want != v.ty() {
            let (w, got) = (ck.decls.show(&want), ck.decls.show(&v.ty()));
            ck.error(
                "type.mismatch",
                d.value.span,
                format!("{} is declared {w} but its value is {got}", d.name.text),
            );
            value = None;
        }
    }
    marks[id as usize] = Mark::Done;
    ck.decls.consts[id as usize].value = value.clone();
    value
}

/// The constant a name or `module.name` refers to.
fn target(ck: &mut Checker, module: ModId, e: &Expr) -> Option<Option<ConstId>> {
    let (m, name) = match &e.kind {
        ExprKind::Name(n) => (module, n),
        ExprKind::Field(base, n) => match &base.kind {
            ExprKind::Name(alias) => (*ck.modules[module as usize].imports.get(&alias.text)?, n),
            _ => return None,
        },
        _ => return None,
    };
    let g = ck.modules[m as usize].scope.get(&name.text).copied();
    Some(match g {
        Some(Global::Const(c)) => {
            if m != module && !ck.decls.consts[c as usize].export {
                ck.error(
                    "name.private",
                    name.span,
                    format!("{} is not exported", name.text),
                );
            }
            Some(c)
        }
        _ => None,
    })
}

fn bad(ck: &mut Checker, span: Span, msg: impl Into<String>) -> Option<ConstVal> {
    ck.error("const.value", span, msg);
    None
}

fn eval(ck: &mut Checker, module: ModId, e: &Expr, marks: &mut [Mark]) -> Option<ConstVal> {
    use ConstVal::*;
    match &e.kind {
        ExprKind::Int(v) => Some(Int(*v)),
        ExprKind::Float(v) => Some(Float(*v)),
        ExprKind::Bool(v) => Some(Bool(*v)),
        ExprKind::Str(s) => Some(Str(s.clone())),
        ExprKind::Name(_) | ExprKind::Field(..) => match target(ck, module, e) {
            Some(Some(c)) => fold(ck, c, marks),
            _ => bad(ck, e.span, "a constant can only refer to other constants"),
        },
        ExprKind::Unary(op, x) => {
            let v = eval(ck, module, x, marks)?;
            match (op, v) {
                (UnOp::Neg, Int(i)) => match i.checked_neg() {
                    Some(r) => Some(Int(r)),
                    None => bad(ck, e.span, "integer overflow"),
                },
                (UnOp::Neg, Float(f)) => Some(Float(-f)),
                (UnOp::Not, Bool(b)) => Some(Bool(!b)),
                (op, v) => {
                    let sym = if *op == UnOp::Neg { "-" } else { "!" };
                    let t = ck.decls.show(&v.ty());
                    bad(ck, e.span, format!("{sym} is not defined for {t}"))
                }
            }
        }
        ExprKind::Binary(op, l, r) => {
            let a = eval(ck, module, l, marks)?;
            let b = eval(ck, module, r, marks)?;
            binary(ck, *op, a, b, e.span)
        }
        _ => bad(
            ck,
            e.span,
            "a constant is a literal, or operators on literals and other constants",
        ),
    }
}

fn binary(ck: &mut Checker, op: BinOp, a: ConstVal, b: ConstVal, span: Span) -> Option<ConstVal> {
    use BinOp::*;
    use ConstVal::*;
    if a.ty() != b.ty() {
        let (x, y) = (ck.decls.show(&a.ty()), ck.decls.show(&b.ty()));
        return bad(ck, span, format!("{x} {} {y} is not defined", op.symbol()));
    }
    let out = match (op, &a, &b) {
        (Eq, _, _) => Some(Bool(a == b)),
        (Ne, _, _) => Some(Bool(a != b)),
        (And, Bool(x), Bool(y)) => Some(Bool(*x && *y)),
        (Or, Bool(x), Bool(y)) => Some(Bool(*x || *y)),
        (Lt | Le | Gt | Ge, Int(_) | Float(_) | Str(_), _) => {
            let ord = match (&a, &b) {
                (Int(x), Int(y)) => x.partial_cmp(y),
                (Float(x), Float(y)) => x.partial_cmp(y),
                (Str(x), Str(y)) => x.partial_cmp(y),
                _ => None,
            }?;
            Some(Bool(match op {
                Lt => ord.is_lt(),
                Le => ord.is_le(),
                Gt => ord.is_gt(),
                _ => ord.is_ge(),
            }))
        }
        (Add, Str(x), Str(y)) => Some(Str(format!("{x}{y}"))),
        (Add | Sub | Mul | Div | Rem, Int(x), Int(y)) => {
            if matches!(op, Div | Rem) && *y == 0 {
                return bad(ck, span, "division by zero");
            }
            let r = match op {
                Add => x.checked_add(*y),
                Sub => x.checked_sub(*y),
                Mul => x.checked_mul(*y),
                Div => x.checked_div(*y),
                _ => x.checked_rem(*y),
            };
            match r {
                Some(r) => Some(Int(r)),
                None => return bad(ck, span, "integer overflow"),
            }
        }
        (Add | Sub | Mul | Div, Float(x), Float(y)) => {
            let r = match op {
                Add => x + y,
                Sub => x - y,
                Mul => x * y,
                _ => x / y,
            };
            if !r.is_finite() {
                return bad(ck, span, "the result is not a finite number");
            }
            Some(Float(r))
        }
        _ => None,
    };
    match out {
        Some(v) => Some(v),
        None => {
            let t = ck.decls.show(&a.ty());
            bad(ck, span, format!("{t} {} {t} is not defined", op.symbol()))
        }
    }
}
