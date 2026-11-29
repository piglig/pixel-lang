//! Syntax tree. Every expression carries an [`ExprId`] so the checker can record its type.

use crate::span::Span;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ExprId(pub u32);

#[derive(Debug, Clone)]
pub struct Module {
    pub imports: Vec<Import>,
    pub items: Vec<Item>,
}

#[derive(Debug, Clone)]
pub struct Import {
    pub path: String,
    pub alias: Name,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name {
    pub text: String,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Item {
    pub export: bool,
    pub kind: ItemKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ItemKind {
    Const(ConstDecl),
    Fn(FnDecl),
    Record(RecordDecl),
    Enum(EnumDecl),
    Flow(FlowDecl),
    View(ViewDecl),
}

impl ItemKind {
    pub fn name(&self) -> &Name {
        match self {
            ItemKind::Const(d) => &d.name,
            ItemKind::Fn(d) => &d.name,
            ItemKind::Record(d) => &d.name,
            ItemKind::Enum(d) => &d.name,
            ItemKind::Flow(d) => &d.name,
            ItemKind::View(d) => &d.name,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bound {
    Eq,
    Ord,
    Num,
}

#[derive(Debug, Clone)]
pub struct Generic {
    pub name: Name,
    pub bound: Option<Bound>,
}

#[derive(Debug, Clone)]
pub struct Param {
    pub name: Name,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone)]
pub enum Body {
    Block(Block),
    Expr(Expr),
}

/// `const Name: Type = value`; the value is folded while checking.
#[derive(Debug, Clone)]
pub struct ConstDecl {
    pub name: Name,
    pub ty: Option<TypeExpr>,
    pub value: Expr,
}

#[derive(Debug, Clone)]
pub struct FnDecl {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub params: Vec<Param>,
    pub ret: Option<TypeExpr>,
    pub body: Body,
}

#[derive(Debug, Clone)]
pub struct Field {
    pub name: Name,
    pub ty: TypeExpr,
    pub default: Option<Expr>,
}

#[derive(Debug, Clone)]
pub struct RecordDecl {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub fields: Vec<Field>,
}

#[derive(Debug, Clone)]
pub struct Variant {
    pub name: Name,
    pub fields: Vec<Param>,
}

#[derive(Debug, Clone)]
pub struct EnumDecl {
    pub name: Name,
    pub generics: Vec<Generic>,
    pub variants: Vec<Variant>,
}

#[derive(Debug, Clone)]
pub struct FlowDecl {
    pub name: Name,
    /// What the host passes to each step.
    pub step: Vec<Param>,
    pub output: Option<TypeExpr>,
    pub body: Block,
}

#[derive(Debug, Clone)]
pub struct ViewDecl {
    pub name: Name,
    pub params: Vec<Param>,
    pub ret: TypeExpr,
    pub body: Body,
}

#[derive(Debug, Clone)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum TypeKind {
    /// `a.B[T]` or `B[T]` or `Flow.State`: a dotted path with optional arguments.
    Path(Vec<Name>, Vec<TypeExpr>),
    Array(Box<TypeExpr>),
    Map(Box<TypeExpr>, Box<TypeExpr>),
    Fn(Vec<TypeExpr>, Option<Box<TypeExpr>>),
}

#[derive(Debug, Clone)]
pub struct Block {
    pub stmts: Vec<Stmt>,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct Stmt {
    pub kind: StmtKind,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AssignOp {
    Set,
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone)]
pub enum StmtKind {
    Let {
        mutable: bool,
        name: Name,
        ty: Option<TypeExpr>,
        value: Expr,
    },
    Assign {
        target: Expr,
        op: AssignOp,
        value: Expr,
    },
    If {
        cond: Expr,
        then: Block,
        otherwise: Option<Block>,
    },
    While {
        cond: Expr,
        body: Block,
    },
    For {
        index: Option<Name>,
        item: Name,
        iter: Expr,
        body: Block,
    },
    Break,
    Continue,
    Return(Option<Expr>),
    Expr(Expr),
    /// Flow only: `state name[: T] = init`.
    State {
        name: Name,
        ty: Option<TypeExpr>,
        init: Expr,
    },
    /// Flow only: `next name = value`.
    Next {
        name: Name,
        value: Expr,
    },
    /// Flow only: `output value`.
    Output(Expr),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinOp::Add => "+",
            BinOp::Sub => "-",
            BinOp::Mul => "*",
            BinOp::Div => "/",
            BinOp::Rem => "%",
            BinOp::Eq => "==",
            BinOp::Ne => "!=",
            BinOp::Lt => "<",
            BinOp::Le => "<=",
            BinOp::Gt => ">",
            BinOp::Ge => ">=",
            BinOp::And => "&&",
            BinOp::Or => "||",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnOp {
    Neg,
    Not,
}

#[derive(Debug, Clone)]
pub struct Expr {
    pub id: ExprId,
    pub kind: ExprKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub struct FieldInit {
    pub name: Name,
    /// None for the shorthand `{name}`.
    pub value: Option<Expr>,
}

#[derive(Debug, Clone)]
pub enum ExprKind {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Name(Name),
    /// `.Variant` or `.Variant(args)`, resolved from the expected type.
    Variant(Name, Option<Vec<Expr>>),
    /// `base.name`
    Field(Box<Expr>, Name),
    /// `base::[T, U]`: explicit generic arguments for a function or type.
    TypeArgs(Box<Expr>, Vec<TypeExpr>),
    Call(Box<Expr>, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    /// `Path{field: value}`; the path is an expression that names a record type.
    Construct(Box<Expr>, Vec<FieldInit>),
    /// `base with {field: value}`
    With(Box<Expr>, Vec<FieldInit>),
    Array(Vec<Expr>),
    /// `map[K, V]{key: value}`
    MapLit(TypeExpr, TypeExpr, Vec<(Expr, Expr)>),
    Unary(UnOp, Box<Expr>),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    /// `expr?`
    Try(Box<Expr>),
    Match(Box<Expr>, Vec<Arm>),
    /// Match subject tuple `(a, b)`; only valid directly under `match`.
    Tuple(Vec<Expr>),
    Lambda(Vec<LambdaParam>, Option<TypeExpr>, Box<Body>),
}

#[derive(Debug, Clone)]
pub struct LambdaParam {
    pub name: Name,
    pub ty: Option<TypeExpr>,
}

#[derive(Debug, Clone)]
pub struct Arm {
    pub pattern: Pattern,
    pub guard: Option<Expr>,
    pub body: ArmBody,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum ArmBody {
    Expr(Expr),
    Block(Block),
}

#[derive(Debug, Clone)]
pub struct Pattern {
    pub kind: PatternKind,
    pub span: Span,
}

#[derive(Debug, Clone)]
pub enum PatternKind {
    Wildcard,
    Bind(Name),
    Int(i64),
    Str(String),
    Bool(bool),
    /// `.V(p..)` (empty path) or `Enum.V(p..)` / `alias.Enum.V(p..)`.
    Variant(Vec<Name>, Name, Vec<Pattern>),
    Tuple(Vec<Pattern>),
}
