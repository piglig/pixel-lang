//! Types and declaration tables shared by the checker and later stages.

use crate::ast::Bound;
use crate::span::Span;

pub type AdtId = u32;
pub type FnId = u32;
pub type FlowId = u32;
pub type ViewId = u32;
pub type ConstId = u32;
pub type GenId = u32;
pub type ModId = u32;

#[derive(Debug, Clone, PartialEq)]
pub enum Ty {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    Array(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Option(Box<Ty>),
    Result(Box<Ty>, Box<Ty>),
    /// A user record or enum (including a flow's synthesized `State` record).
    Adt(AdtId, Vec<Ty>),
    Fn(Vec<Ty>, Box<Ty>),
    /// Only as a match subject.
    Tuple(Vec<Ty>),
    Space(Box<Ty>, Box<Ty>),
    Entity(Box<Ty>),
    Link(Box<Ty>),
    EntityId,
    LinkId,
    Point3,
    Vec3,
    Rng,
    /// A generic parameter of the declaration being checked.
    Param(GenId),
    /// An inference variable.
    Var(u32),
    /// Already reported; unifies with everything to avoid cascades.
    Error,
}

impl Ty {
    pub fn array(t: Ty) -> Ty {
        Ty::Array(Box::new(t))
    }
    pub fn option(t: Ty) -> Ty {
        Ty::Option(Box::new(t))
    }
    pub fn result(t: Ty, e: Ty) -> Ty {
        Ty::Result(Box::new(t), Box::new(e))
    }

    /// Applies `f` to every direct child type.
    pub fn map_children(&self, f: &mut impl FnMut(&Ty) -> Ty) -> Ty {
        let b = |t: &Ty, f: &mut dyn FnMut(&Ty) -> Ty| Box::new(f(t));
        match self {
            Ty::Array(t) => Ty::Array(b(t, f)),
            Ty::Map(k, v) => Ty::Map(b(k, f), b(v, f)),
            Ty::Option(t) => Ty::Option(b(t, f)),
            Ty::Result(t, e) => Ty::Result(b(t, f), b(e, f)),
            Ty::Adt(id, args) => Ty::Adt(*id, args.iter().map(&mut *f).collect()),
            Ty::Fn(ps, r) => Ty::Fn(ps.iter().map(&mut *f).collect(), b(r, f)),
            Ty::Tuple(ts) => Ty::Tuple(ts.iter().map(&mut *f).collect()),
            Ty::Space(t, l) => Ty::Space(b(t, f), b(l, f)),
            Ty::Entity(t) => Ty::Entity(b(t, f)),
            Ty::Link(l) => Ty::Link(b(l, f)),
            other => other.clone(),
        }
    }

    pub fn any(&self, pred: &impl Fn(&Ty) -> bool) -> bool {
        if pred(self) {
            return true;
        }
        let mut found = false;
        self.map_children(&mut |c| {
            found |= c.any(pred);
            c.clone()
        });
        found
    }

    /// Replaces generic parameters by the given types.
    pub fn subst(&self, params: &[GenId], args: &[Ty]) -> Ty {
        match self {
            Ty::Param(g) => match params.iter().position(|p| p == g) {
                Some(i) => args.get(i).cloned().unwrap_or(Ty::Error),
                None => self.clone(),
            },
            other => other.map_children(&mut |c| c.subst(params, args)),
        }
    }
}

#[derive(Debug, Clone)]
pub struct GenInfo {
    pub name: String,
    pub bound: Option<Bound>,
}

#[derive(Debug, Clone)]
pub struct FieldInfo {
    pub name: String,
    pub ty: Ty,
    pub has_default: bool,
}

#[derive(Debug, Clone)]
pub struct VariantInfo {
    pub name: String,
    pub fields: Vec<(String, Ty)>,
}

#[derive(Debug, Clone)]
pub enum AdtKind {
    Record(Vec<FieldInfo>),
    Enum(Vec<VariantInfo>),
}

#[derive(Debug, Clone)]
pub struct AdtInfo {
    pub name: String,
    pub module: ModId,
    pub export: bool,
    pub generics: Vec<GenId>,
    pub kind: AdtKind,
    pub span: Span,
    /// Index into the module's items, or None for synthesized records.
    pub item: Option<usize>,
}

#[derive(Debug, Clone)]
pub struct FnInfo {
    pub name: String,
    pub module: ModId,
    pub export: bool,
    pub generics: Vec<GenId>,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub span: Span,
    pub item: usize,
}

#[derive(Debug, Clone)]
pub struct FlowInfo {
    pub name: String,
    pub module: ModId,
    pub export: bool,
    pub params: Vec<(String, Ty)>,
    pub step: Vec<(String, Ty)>,
    pub output: Ty,
    /// The synthesized `Name.State` record.
    pub state: AdtId,
    pub span: Span,
    pub item: usize,
}

#[derive(Debug, Clone)]
pub struct ViewInfo {
    pub name: String,
    pub module: ModId,
    pub export: bool,
    pub flow: Option<FlowId>,
    pub params: Vec<(String, Ty)>,
    pub ret: Ty,
    pub span: Span,
    pub item: usize,
}

/// The value of a constant, folded while checking.
#[derive(Debug, Clone, PartialEq)]
pub enum ConstVal {
    Int(i64),
    Float(f64),
    Bool(bool),
    Str(String),
}

impl ConstVal {
    pub fn ty(&self) -> Ty {
        match self {
            ConstVal::Int(_) => Ty::Int,
            ConstVal::Float(_) => Ty::Float,
            ConstVal::Bool(_) => Ty::Bool,
            ConstVal::Str(_) => Ty::Str,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ConstInfo {
    pub name: String,
    pub module: ModId,
    pub export: bool,
    /// None until folded, and when folding failed.
    pub value: Option<ConstVal>,
    pub span: Span,
    pub item: usize,
}

#[derive(Debug, Default, Clone)]
pub struct Decls {
    pub adts: Vec<AdtInfo>,
    pub consts: Vec<ConstInfo>,
    pub fns: Vec<FnInfo>,
    pub flows: Vec<FlowInfo>,
    pub views: Vec<ViewInfo>,
    pub generics: Vec<GenInfo>,
}

impl Decls {
    pub fn show(&self, ty: &Ty) -> String {
        let list = |ts: &[Ty]| {
            ts.iter()
                .map(|t| self.show(t))
                .collect::<Vec<_>>()
                .join(", ")
        };
        match ty {
            Ty::Int => "int".into(),
            Ty::Float => "float64".into(),
            Ty::Bool => "bool".into(),
            Ty::Str => "string".into(),
            Ty::Unit => "unit".into(),
            Ty::Array(t) => format!("[{}]", self.show(t)),
            Ty::Map(k, v) => format!("map[{}, {}]", self.show(k), self.show(v)),
            Ty::Option(t) => format!("Option[{}]", self.show(t)),
            Ty::Result(t, e) => format!("Result[{}, {}]", self.show(t), self.show(e)),
            Ty::Adt(id, args) => {
                let name = &self.adts[*id as usize].name;
                if args.is_empty() {
                    name.clone()
                } else {
                    format!("{name}[{}]", list(args))
                }
            }
            Ty::Fn(ps, r) => match **r {
                Ty::Unit => format!("fn({})", list(ps)),
                _ => format!("fn({}) -> {}", list(ps), self.show(r)),
            },
            Ty::Tuple(ts) => format!("({})", list(ts)),
            Ty::Space(t, l) => format!("Space[{}, {}]", self.show(t), self.show(l)),
            Ty::Entity(t) => format!("Entity[{}]", self.show(t)),
            Ty::Link(l) => format!("Link[{}]", self.show(l)),
            Ty::EntityId => "EntityId".into(),
            Ty::LinkId => "LinkId".into(),
            Ty::Point3 => "Point3".into(),
            Ty::Vec3 => "Vec3".into(),
            Ty::Rng => "Rng".into(),
            Ty::Param(g) => self.generics[*g as usize].name.clone(),
            Ty::Var(_) => "_".into(),
            Ty::Error => "{error}".into(),
        }
    }
}
