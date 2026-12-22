//! Value representation

use std::fmt;

use crate::arena::ArenaId;
use crate::object::{NativeFn, Object};
use crate::string_pool::StrId;
use crate::{ContId, EnvId, HandlerId};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct ObjId(pub u32);

impl ObjId {
    pub const NULL: ObjId = ObjId(u32::MAX);

    pub fn index(self) -> usize {
        self.0 as usize
    }

    /// Convert to ArenaId for object arena access
    pub fn into_arena_id(self) -> ArenaId<Object> {
        ArenaId::new(self.0)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum JSValue {
    /// The unit value, written `()`.
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(StrId),
    Object(ObjId),
    Function(ObjId),
    /// A builtin function, such as `Math::floor`.
    Native(NativeFn),
    Array(ObjId),
    Tuple(ObjId),
    Struct(ObjId),
    Enum(ObjId),
    Map(ObjId),
    Handler(HandlerId),
    /// Captured stack, its environment, and the HandlerK that caught the
    /// effect. Resume rebuilds the stack up to and including that handler.
    Continuation(ContId, EnvId, ContId),
}

/// What the operators tell apart.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Unit,
    Boolean,
    I64,
    F64,
    String,
    Object,
    Array,
    Tuple,
    Struct,
    Enum,
    Map,
    Function,
    Handler,
    Continuation,
}

impl Kind {
    /// Whether `==` compares values of this kind by content.
    pub(crate) fn is_primitive(self) -> bool {
        match self {
            Kind::Unit | Kind::Boolean | Kind::I64 | Kind::F64 | Kind::String => true,
            Kind::Object
            | Kind::Array
            | Kind::Tuple
            | Kind::Struct
            | Kind::Enum
            | Kind::Map
            | Kind::Function
            | Kind::Handler
            | Kind::Continuation => false,
        }
    }
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Unit => "unit",
            Kind::Boolean => "boolean",
            Kind::I64 => "i64",
            Kind::F64 => "f64",
            Kind::String => "string",
            Kind::Object => "object",
            Kind::Array => "array",
            Kind::Tuple => "tuple",
            Kind::Struct => "struct",
            Kind::Enum => "enum",
            Kind::Map => "map",
            Kind::Function => "function",
            Kind::Handler => "handler",
            Kind::Continuation => "continuation",
        })
    }
}

impl JSValue {
    pub(crate) fn kind(&self) -> Kind {
        match self {
            JSValue::Unit => Kind::Unit,
            JSValue::Bool(_) => Kind::Boolean,
            JSValue::Int(_) => Kind::I64,
            JSValue::Float(_) => Kind::F64,
            JSValue::String(_) => Kind::String,
            JSValue::Object(_) => Kind::Object,
            JSValue::Array(_) => Kind::Array,
            JSValue::Tuple(_) => Kind::Tuple,
            JSValue::Struct(_) => Kind::Struct,
            JSValue::Enum(_) => Kind::Enum,
            JSValue::Map(_) => Kind::Map,
            JSValue::Function(_) | JSValue::Native(_) => Kind::Function,
            JSValue::Handler(_) => Kind::Handler,
            JSValue::Continuation(..) => Kind::Continuation,
        }
    }

    pub fn as_object(&self) -> Option<ObjId> {
        match self {
            JSValue::Object(id)
            | JSValue::Array(id)
            | JSValue::Tuple(id)
            | JSValue::Struct(id)
            | JSValue::Enum(id)
            | JSValue::Map(id)
            | JSValue::Function(id) => Some(*id),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i64> {
        match self {
            JSValue::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            JSValue::Float(f) => Some(*f),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            JSValue::Bool(b) => Some(*b),
            _ => None,
        }
    }
}

impl From<bool> for JSValue {
    fn from(b: bool) -> Self {
        JSValue::Bool(b)
    }
}

impl From<i64> for JSValue {
    fn from(n: i64) -> Self {
        JSValue::Int(n)
    }
}

/// The text of an `f64`, which always has a point or an exponent, so that it
/// never reads as an `i64`. `{}` would print `2.0` as `2`.
pub(crate) fn float_text(f: f64) -> String {
    if f.is_infinite() {
        let sign = if f < 0.0 { "-" } else { "" };
        format!("{sign}Infinity")
    } else {
        format!("{f:?}")
    }
}

impl From<f64> for JSValue {
    fn from(f: f64) -> Self {
        JSValue::Float(f)
    }
}
