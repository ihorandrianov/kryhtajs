//! JavaScript value representation

use std::fmt;

use crate::arena::ArenaId;
use crate::object::Object;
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
    Undefined,
    Null,
    Bool(bool),
    Int(i32),
    Float(f64),
    String(StrId),
    Object(ObjId),
    Function(ObjId),
    Array(ObjId),
    Handler(HandlerId),
    /// Captured stack, its environment, and the HandlerK that caught the
    /// effect. Resume rebuilds the stack up to and including that handler.
    Continuation(ContId, EnvId, ContId),
}

/// What the operators tell apart. `Int` and `Float` are one kind, `number`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Kind {
    Undefined,
    Null,
    Boolean,
    Number,
    String,
    Object,
    Array,
    Function,
    Handler,
    Continuation,
}

impl fmt::Display for Kind {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Kind::Undefined => "undefined",
            Kind::Null => "null",
            Kind::Boolean => "boolean",
            Kind::Number => "number",
            Kind::String => "string",
            Kind::Object => "object",
            Kind::Array => "array",
            Kind::Function => "function",
            Kind::Handler => "handler",
            Kind::Continuation => "continuation",
        })
    }
}

impl JSValue {
    pub fn is_nullish(&self) -> bool {
        matches!(self, JSValue::Undefined | JSValue::Null)
    }

    pub(crate) fn kind(&self) -> Kind {
        match self {
            JSValue::Undefined => Kind::Undefined,
            JSValue::Null => Kind::Null,
            JSValue::Bool(_) => Kind::Boolean,
            JSValue::Int(_) | JSValue::Float(_) => Kind::Number,
            JSValue::String(_) => Kind::String,
            JSValue::Object(_) => Kind::Object,
            JSValue::Array(_) => Kind::Array,
            JSValue::Function(_) => Kind::Function,
            JSValue::Handler(_) => Kind::Handler,
            JSValue::Continuation(..) => Kind::Continuation,
        }
    }

    pub fn as_object(&self) -> Option<ObjId> {
        match self {
            JSValue::Object(id) | JSValue::Array(id) | JSValue::Function(id) => Some(*id),
            _ => None,
        }
    }

    pub fn as_int(&self) -> Option<i32> {
        match self {
            JSValue::Int(n) => Some(*n),
            _ => None,
        }
    }

    pub fn as_float(&self) -> Option<f64> {
        match self {
            JSValue::Float(f) => Some(*f),
            JSValue::Int(n) => Some(*n as f64),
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

impl Default for JSValue {
    fn default() -> Self {
        JSValue::Undefined
    }
}

impl From<bool> for JSValue {
    fn from(b: bool) -> Self {
        JSValue::Bool(b)
    }
}

impl From<i32> for JSValue {
    fn from(n: i32) -> Self {
        JSValue::Int(n)
    }
}

impl From<f64> for JSValue {
    fn from(f: f64) -> Self {
        if f.fract() == 0.0 && f >= i32::MIN as f64 && f <= i32::MAX as f64 {
            JSValue::Int(f as i32)
        } else {
            JSValue::Float(f)
        }
    }
}
