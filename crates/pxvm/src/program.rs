//! Bytecode: a stack machine. Locals live in the frame's slots on the value stack.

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

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Op {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Const(u32),
    Load(u16),
    Store(u16),
    /// Moves a local onto the stack, leaving unit behind, so the value stays unshared.
    Take(u16),
    Pop,
    Swap,
    AddI,
    SubI,
    MulI,
    DivI,
    RemI,
    NegI,
    AddF,
    SubF,
    MulF,
    DivF,
    NegF,
    /// Dispatches on the operand types: generic code, strings, points and vectors.
    Arith(Arith),
    Neg,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    Not,
    Jump(u32),
    JumpIfFalse(u32),
    JumpIfTrue(u32),
    Call(u32, u8),
    /// Callee is on top of the stack, above its arguments.
    CallValue(u8),
    Return,
    Closure(u32, u16),
    Builtin(Builtin, u8),
    /// Receiver below its arguments; leaves the result.
    Method(Method, u8),
    /// Receiver below its arguments; leaves the updated receiver and then the result.
    MethodMut(Method, u8),
    Array(u32),
    Map(u32),
    Record(AdtRef, u16),
    Variant(AdtRef, u32, u16),
    Tuple(u16),
    /// Three floats to a Point3 (false) or Vec3 (true).
    P3(bool),
    Field(u16),
    /// `[record, value] -> record with field i replaced`.
    SetField(u16),
    VariantField(u16),
    TupleField(u16),
    BuiltinField(BField),
    Index,
    /// `[container] -> [container, child]`, leaving unit in the container's slot.
    TakeField(u16),
    /// `[container, child] -> [container]`.
    PutField(u16),
    /// `[container, key] -> [container, key, child]`.
    TakeIndex,
    /// `[container, key, child] -> [container]`; inserts into maps.
    PutIndex,
    MapKeyAt,
    MapValueAt,
    /// Unwraps Some/Ok and jumps; leaves None/Err for the following Return.
    TryOr(u32),
    /// Fused int compare of two locals; jumps when the comparison is false.
    BrCmpLL(Cmp, u16, u16, u32),
    /// Fused int compare of a local with a constant; jumps when the comparison is false.
    BrCmpLI(Cmp, u16, i32, u32),
    /// `local += constant` for ints, with overflow checking.
    AddLocalI(u16, i32),
    /// Array loop step `(array, index, item, exit)`: exits at the end, else loads the item and advances.
    ForNext(u16, u16, u16, u32),
    /// Pops a value and appends it to the array in a local.
    AppendLocal(u16),
    /// Field `i` of the record (or Point3/Vec3) in a local, without copying the record.
    LoadField(u16, u16),
    /// Payload field `i` of the variant (or tuple) in a local.
    LoadVariantField(u16, u16),
    /// A built-in field of the entity, link, id or point in a local.
    LoadBField(u16, BField),
    /// Jumps unless the value in a local has variant tag `tag` (fused `match` arm test).
    BrTagL(u16, u32, u32),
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
    pub locals: u16,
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
