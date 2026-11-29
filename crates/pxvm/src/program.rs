//! Bytecode: a register machine. Each call gets a frame of registers on the value stack.

use pxl::span::{SourceMap, Span};

use crate::value::{AdtRef, Names, Value};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Builtin {
    Len,
    Str,
    Int,
    Float,
    Abs,
    Min,
    Max,
    Clamp,
    Sqrt,
    Sin,
    Cos,
    Atan2,
    Exp,
    Ln,
    Floor,
    Ceil,
    Round,
    Range,
    Assert,
    Log,
    InputText,
    Split,
    Trim,
    ParseInt,
    ParseFloat,
    Seed,
    RngNew,
    SpaceNew,
}

impl Builtin {
    pub fn from_name(name: &str) -> Option<Builtin> {
        use Builtin::*;
        Some(match name {
            "len" => Len,
            "string" => Str,
            "int" => Int,
            "float64" => Float,
            "abs" => Abs,
            "min" => Min,
            "max" => Max,
            "clamp" => Clamp,
            "sqrt" => Sqrt,
            "sin" => Sin,
            "cos" => Cos,
            "atan2" => Atan2,
            "exp" => Exp,
            "ln" => Ln,
            "floor" => Floor,
            "ceil" => Ceil,
            "round" => Round,
            "range" => Range,
            "assert" => Assert,
            "log" => Log,
            "inputText" => InputText,
            "split" => Split,
            "trim" => Trim,
            "parseInt" => ParseInt,
            "parseFloat" => ParseFloat,
            "seed" => Seed,
            _ => return None,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Append,
    MapGet,
    MapHas,
    MapKeys,
    MapValues,
    MapRemove,
    Insert,
    EntityId,
    LinkId,
    Get,
    Require,
    GetLink,
    RequireLink,
    Move,
    SetPayload,
    Remove,
    Connect,
    Disconnect,
    SetLinkPayload,
    Neighbors,
    Outgoing,
    Incoming,
    Entities,
    Links,
    Size,
    LinkCount,
    Distance,
    Dot,
    Length,
    Normalized,
    RngInt,
    RngFloat,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BField {
    Id,
    Position,
    Payload,
    Source,
    Target,
    Key,
    X,
    Y,
    Z,
}

/// A register: a slot in the running function's frame. Locals come first, then
/// temporaries; reading a temporary as an operand moves it out, so values stay unshared.
pub type Reg = u16;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Unit(Reg),
    Bool(Reg, bool),
    Int(Reg, i64),
    Float(Reg, f64),
    Const(Reg, u32),
    /// `dst = src`: copies a local, moves a temporary.
    Move(Reg, Reg),
    /// Moves a local out, leaving unit behind (see `x = x.f(..)`).
    Take(Reg, Reg),
    AddI(Reg, Reg, Reg),
    SubI(Reg, Reg, Reg),
    MulI(Reg, Reg, Reg),
    DivI(Reg, Reg, Reg),
    RemI(Reg, Reg, Reg),
    /// `dst = a + constant` for ints, with overflow checking.
    AddIK(Reg, Reg, i32),
    /// `dst = a <op> constant` for ints.
    ArithIK(Arith, Reg, Reg, i32),
    /// `dst = a <op> constant` for floats.
    ArithFK(Arith, Reg, Reg, f64),
    AddF(Reg, Reg, Reg),
    SubF(Reg, Reg, Reg),
    MulF(Reg, Reg, Reg),
    DivF(Reg, Reg, Reg),
    /// Dispatches on the operand types: generic code, strings, points and vectors.
    Arith(Arith, Reg, Reg, Reg),
    NegI(Reg, Reg),
    NegF(Reg, Reg),
    Neg(Reg, Reg),
    Not(Reg, Reg),
    /// `dst = a <cmp> b` as a bool.
    Compare(Cmp, Reg, Reg, Reg),
    Jump(u32),
    /// Jumps when the bool in the register equals the flag.
    JumpIf(Reg, bool, u32),
    /// Jumps when `a <cmp> b` comes out as the flag.
    BrCmp(Cmp, bool, Reg, Reg, u32),
    /// Int compare; jumps when the comparison is false.
    BrCmpI(Cmp, Reg, Reg, u32),
    /// Int compare with a constant; jumps when the comparison is false.
    BrCmpIK(Cmp, Reg, i32, u32),
    /// Jumps unless the value has variant tag `tag`.
    BrTag(Reg, u32, u32),
    /// Array loop step `(array, index, item, exit)`: exits at the end, else loads the item and advances.
    ForNext(Reg, Reg, Reg, u32),
    /// `(dst, value, ok)`: unwraps Some/Ok into dst and jumps; falls through on None/Err.
    TryOr(Reg, Reg, u32),
    /// `(func, dst, first argument, count)`.
    Call(u32, Reg, Reg, u8),
    /// `(dst, callee, first argument, count)`.
    CallValue(Reg, Reg, Reg, u8),
    Return(Reg),
    /// `(func, dst, first capture, count)`.
    Closure(u32, Reg, Reg, u16),
    /// `(builtin, dst, first argument, count)`.
    Builtin(Builtin, Reg, Reg, u8),
    /// `(method, dst, receiver, first argument, count)`.
    Method(Method, Reg, Reg, Reg, u8),
    /// Like Method, but updates the receiver register in place.
    MethodMut(Method, Reg, Reg, Reg, u8),
    /// `(dst, first item, count)`.
    Array(Reg, Reg, u16),
    /// `(dst, first key, entries)`: keys and values alternate.
    Map(Reg, Reg, u16),
    Record(AdtRef, Reg, Reg, u16),
    /// `(adt, tag, dst, first field, count)`.
    Variant(AdtRef, u32, Reg, Reg, u16),
    Tuple(Reg, Reg, u16),
    /// Three floats to a Point3 (false) or Vec3 (true): `(vec, dst, x, y, z)`.
    P3(bool, Reg, Reg, Reg, Reg),
    /// `(dst, record or point, field)`.
    Field(Reg, Reg, u16),
    /// `(dst, variant or tuple, field)`.
    VField(Reg, Reg, u16),
    BField(Reg, Reg, BField),
    /// `(dst, container, key)`.
    Index(Reg, Reg, Reg),
    /// `(container, field, value)`: writes the field in place.
    PutField(Reg, u16, Reg),
    /// `(dst, container, field)`: moves a field out, leaving unit.
    TakeField(Reg, Reg, u16),
    /// `(dst, container, key)`: moves an element out, leaving unit.
    TakeIndex(Reg, Reg, Reg),
    /// `(container, key, value)`; inserts into maps.
    PutIndex(Reg, Reg, Reg),
    /// `(value?, dst, map, index)`: the key, or with the flag the value, at a position.
    MapAt(bool, Reg, Reg, Reg),
    /// `(array, value)`: appends to the array in a register.
    Append(Reg, Reg),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Cmp {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

impl Cmp {
    /// The comparison that holds exactly when this one fails, for totally ordered values.
    pub fn negate(self) -> Cmp {
        match self {
            Cmp::Eq => Cmp::Ne,
            Cmp::Ne => Cmp::Eq,
            Cmp::Lt => Cmp::Ge,
            Cmp::Le => Cmp::Gt,
            Cmp::Gt => Cmp::Le,
            Cmp::Ge => Cmp::Lt,
        }
    }

    pub fn holds(self, a: i64, b: i64) -> bool {
        match self {
            Cmp::Eq => a == b,
            Cmp::Ne => a != b,
            Cmp::Lt => a < b,
            Cmp::Le => a <= b,
            Cmp::Gt => a > b,
            Cmp::Ge => a >= b,
        }
    }
}

#[derive(Debug, Clone)]
pub struct Function {
    pub name: String,
    pub params: u16,
    /// Registers below this are locals; the rest are temporaries.
    pub locals: u16,
    /// Locals and temporaries: the frame size.
    pub regs: u16,
    /// Slots that receive a closure's captured values, in capture order.
    pub captures: Vec<u16>,
    pub code: Vec<Op>,
    pub spans: Vec<Span>,
}

/// A runtime description of a type: enough to read and print event values.
#[derive(Debug, Clone, PartialEq)]
pub enum TypeDesc {
    Int,
    Float,
    Bool,
    Str,
    Unit,
    Array(Box<TypeDesc>),
    Map(Box<TypeDesc>, Box<TypeDesc>),
    /// A record or enum, including Option (0) and Result (1), with its type arguments.
    Adt(AdtRef, Vec<TypeDesc>),
    /// The i-th type parameter of the enclosing declaration.
    Param(u32),
    Point,
    Vec,
    EntityId,
    LinkId,
    /// A type events cannot carry (functions, spaces, generators): its printed name.
    Other(String),
}

impl TypeDesc {
    pub fn subst(&self, args: &[TypeDesc]) -> TypeDesc {
        match self {
            TypeDesc::Param(i) => args
                .get(*i as usize)
                .cloned()
                .unwrap_or(TypeDesc::Other("?".into())),
            TypeDesc::Array(t) => TypeDesc::Array(Box::new(t.subst(args))),
            TypeDesc::Map(k, v) => TypeDesc::Map(Box::new(k.subst(args)), Box::new(v.subst(args))),
            TypeDesc::Adt(id, a) => TypeDesc::Adt(*id, a.iter().map(|t| t.subst(args)).collect()),
            other => other.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct AdtMeta {
    pub name: String,
    pub fields: Vec<String>,
    pub variants: Vec<(String, Vec<String>)>,
    /// Record field types, in terms of the declaration's own type parameters.
    pub field_types: Vec<TypeDesc>,
    /// Variant payload types, likewise.
    pub variant_types: Vec<Vec<TypeDesc>>,
}

#[derive(Debug, Clone)]
pub struct FlowMeta {
    pub name: String,
    pub module: String,
    pub init: u32,
    pub step: u32,
    pub params: Vec<String>,
    /// Step parameters and whether the host may pass None for them.
    pub step_params: Vec<(String, bool)>,
    pub step_types: Vec<TypeDesc>,
    pub states: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ViewMeta {
    pub name: String,
    pub module: String,
    pub func: u32,
    pub flow: u32,
    pub takes_output: bool,
}

#[derive(Debug, Clone)]
pub struct Program {
    pub funcs: Vec<Function>,
    pub consts: Vec<Value>,
    pub adts: Vec<AdtMeta>,
    pub flows: Vec<FlowMeta>,
    pub views: Vec<ViewMeta>,
    pub sources: SourceMap,
}

impl Program {
    pub fn flow(&self, module: &str, name: &str) -> Option<u32> {
        self.flows
            .iter()
            .position(|f| f.module == module && f.name == name)
            .map(|i| i as u32)
    }

    pub fn view(&self, module: &str, name: &str) -> Option<u32> {
        self.views
            .iter()
            .position(|v| v.module == module && v.name == name)
            .map(|i| i as u32)
    }

    pub fn show(&self, v: &Value) -> String {
        crate::value::show(v, self)
    }
}

impl Names for Program {
    fn adt_name(&self, adt: AdtRef) -> &str {
        &self.adts[adt as usize].name
    }
    fn field_names(&self, adt: AdtRef) -> &[String] {
        &self.adts[adt as usize].fields
    }
    fn variant_name(&self, adt: AdtRef, tag: u32) -> &str {
        &self.adts[adt as usize].variants[tag as usize].0
    }
    fn variant_fields(&self, adt: AdtRef, tag: u32) -> &[String] {
        &self.adts[adt as usize].variants[tag as usize].1
    }
}
