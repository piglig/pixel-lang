//! Built-in names, fields and methods.

use crate::types::Ty;

pub const BUILTIN_TYPES: [&str; 14] = [
    "int", "float64", "bool", "string", "Option", "Result", "Space", "Entity", "Link", "EntityId",
    "LinkId", "Point3", "Vec3", "Rng",
];

pub const BUILTIN_FNS: [&str; 26] = [
    "len",
    "string",
    "int",
    "float64",
    "abs",
    "min",
    "max",
    "clamp",
    "sqrt",
    "sin",
    "cos",
    "atan2",
    "exp",
    "ln",
    "floor",
    "ceil",
    "round",
    "range",
    "assert",
    "log",
    "inputText",
    "split",
    "trim",
    "parseInt",
    "parseFloat",
    "seed",
];

pub struct Method {
    pub params: Vec<Ty>,
    pub ret: Ty,
    /// Updates the receiver in place; the receiver must be a `var` place.
    pub mutating: bool,
}

fn m(params: Vec<Ty>, ret: Ty) -> Option<Method> {
    Some(Method {
        params,
        ret,
        mutating: false,
    })
}

fn mutating(params: Vec<Ty>, ret: Ty) -> Option<Method> {
    Some(Method {
        params,
        ret,
        mutating: true,
    })
}

/// Method on a built-in receiver type (already resolved one level).
pub fn method(recv: &Ty, name: &str) -> Option<Method> {
    use Ty::*;
    match recv {
        Array(t) => match name {
            "append" => mutating(vec![(**t).clone()], Unit),
            _ => None,
        },
        Map(k, v) => {
            let (k, v) = ((**k).clone(), (**v).clone());
            match name {
                "get" => m(vec![k], Ty::option(v)),
                "has" => m(vec![k], Bool),
                "keys" => m(vec![], Ty::array(k)),
                "values" => m(vec![], Ty::array(v)),
                "remove" => mutating(vec![k], Unit),
                _ => None,
            }
        }
        Space(t, l) => {
            let me = recv.clone();
            let (t, l) = ((**t).clone(), (**l).clone());
            let entity = Entity(Box::new(t.clone()));
            let link = Link(Box::new(l.clone()));
            match name {
                "insert" => m(vec![Str, Point3, t], me),
                "entityId" => m(vec![Str], EntityId),
                "linkId" => m(vec![Str], LinkId),
                "get" => m(vec![EntityId], Ty::option(entity)),
                "require" => m(vec![EntityId], entity),
                "getLink" => m(vec![LinkId], Ty::option(link)),
                "requireLink" => m(vec![LinkId], link),
                "move" => m(vec![EntityId, Point3], me),
                "setPayload" => m(vec![EntityId, t], me),
                "remove" => m(vec![EntityId], me),
                "connect" => m(vec![Str, EntityId, EntityId, l], me),
                "disconnect" => m(vec![LinkId], me),
                "setLinkPayload" => m(vec![LinkId, l], me),
                "neighbors" => m(vec![EntityId, Float], Ty::array(entity)),
                "outgoing" | "incoming" => m(vec![EntityId], Ty::array(link)),
                "entities" => m(vec![], Ty::array(entity)),
                "links" => m(vec![], Ty::array(link)),
                "size" | "linkCount" => m(vec![], Int),
                _ => None,
            }
        }
        Point3 => match name {
            "distance" => m(vec![Point3], Float),
            _ => None,
        },
        Vec3 => match name {
            "dot" => m(vec![Vec3], Float),
            "length" => m(vec![], Float),
            "normalized" => m(vec![], Vec3),
            _ => None,
        },
        Rng => match name {
            "int" => mutating(vec![Int, Int], Int),
            "float" => mutating(vec![], Float),
            _ => None,
        },
        _ => None,
    }
}

/// Fields of built-in value types.
pub fn field(recv: &Ty, name: &str) -> Option<Ty> {
    use Ty::*;
    match (recv, name) {
        (Entity(_), "id") => Some(EntityId),
        (Entity(_), "position") => Some(Point3),
        (Entity(t), "payload") => Some((**t).clone()),
        (Link(_), "id") => Some(LinkId),
        (Link(_), "source" | "target") => Some(EntityId),
        (Link(l), "payload") => Some((**l).clone()),
        (EntityId | LinkId, "key") => Some(Str),
        (Point3 | Vec3, "x" | "y" | "z") => Some(Float),
        _ => None,
    }
}

/// Field lists of built-in record-like types that support `T{...}` and `with`.
pub fn builtin_record_fields(ty: &Ty) -> Option<[&'static str; 3]> {
    matches!(ty, Ty::Point3 | Ty::Vec3).then_some(["x", "y", "z"])
}
