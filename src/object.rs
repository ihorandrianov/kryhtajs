//! Object representation

use std::collections::HashMap;

use crate::arity::Arity;
use crate::ast::ExprId;
use crate::env::EnvId;
use crate::map::MapData;
use crate::string_pool::StrId;
use crate::type_table::VariantId;
use crate::types::TypeDefId;
use crate::value::{JSValue, ObjId};

pub struct Object {
    pub properties: HashMap<StrId, Property>,
    pub prototype: Option<ObjId>,
    pub kind: ObjectKind,
}

#[derive(Clone, Copy, Debug)]
pub struct Property {
    pub value: JSValue,
    pub writable: bool,
    pub enumerable: bool,
    pub configurable: bool,
}

impl Property {
    pub fn value(val: JSValue) -> Self {
        Self {
            value: val,
            writable: true,
            enumerable: true,
            configurable: true,
        }
    }

    pub fn readonly(val: JSValue) -> Self {
        Self {
            value: val,
            writable: false,
            enumerable: true,
            configurable: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum NativeFn {
    MathFloor,
    MathCeil,
    MathRound,
    MathAbs,
    MathSqrt,
    MathPow,
    MathMin,
    MathMax,
    MathSin,
    MathCos,
    MathLog,
    MathExp,
    MathTrunc,
    MathSign,
}

impl NativeFn {
    const ALL: [NativeFn; 14] = [
        NativeFn::MathFloor,
        NativeFn::MathCeil,
        NativeFn::MathRound,
        NativeFn::MathAbs,
        NativeFn::MathSqrt,
        NativeFn::MathPow,
        NativeFn::MathMin,
        NativeFn::MathMax,
        NativeFn::MathSin,
        NativeFn::MathCos,
        NativeFn::MathLog,
        NativeFn::MathExp,
        NativeFn::MathTrunc,
        NativeFn::MathSign,
    ];

    pub(crate) fn from_name(name: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|native| native.name() == name)
    }

    /// The name after `Math::`.
    pub(crate) fn name(self) -> &'static str {
        match self {
            NativeFn::MathFloor => "floor",
            NativeFn::MathCeil => "ceil",
            NativeFn::MathRound => "round",
            NativeFn::MathAbs => "abs",
            NativeFn::MathSqrt => "sqrt",
            NativeFn::MathPow => "pow",
            NativeFn::MathMin => "min",
            NativeFn::MathMax => "max",
            NativeFn::MathSin => "sin",
            NativeFn::MathCos => "cos",
            NativeFn::MathLog => "log",
            NativeFn::MathExp => "exp",
            NativeFn::MathTrunc => "trunc",
            NativeFn::MathSign => "sign",
        }
    }

    pub(crate) fn arity(self) -> Arity {
        match self {
            NativeFn::MathPow | NativeFn::MathMin | NativeFn::MathMax => Arity::Exactly(2),
            NativeFn::MathFloor
            | NativeFn::MathCeil
            | NativeFn::MathRound
            | NativeFn::MathAbs
            | NativeFn::MathSqrt
            | NativeFn::MathSin
            | NativeFn::MathCos
            | NativeFn::MathLog
            | NativeFn::MathExp
            | NativeFn::MathTrunc
            | NativeFn::MathSign => Arity::Exactly(1),
        }
    }
}

#[derive(Clone)]
pub enum ObjectKind {
    Ordinary,
    Array(ArrayData),
    /// Never empty: `()` is `JSValue::Unit`.
    Tuple(Box<[JSValue]>),
    Struct(StructData),
    Enum(EnumData),
    Map(MapData),
    Function(FunctionData),
    BoundFunction(BoundFunctionData),
}

#[derive(Clone, Debug)]
pub struct StructData {
    pub def: TypeDefId,
    /// In declaration order, one for each field of `def`.
    pub fields: Box<[JSValue]>,
}

#[derive(Clone, Debug)]
pub struct EnumData {
    pub variant: VariantId,
    /// In declaration order, one for each value that `variant` holds.
    pub payload: Box<[JSValue]>,
}

impl Default for ObjectKind {
    fn default() -> Self {
        ObjectKind::Ordinary
    }
}

#[derive(Clone, Default)]
pub struct ArrayData {
    pub elements: Vec<JSValue>,
}

/// Function data for CEKH machine (AST-based closures)
#[derive(Clone, Copy)]
pub struct FunctionData {
    /// Start index into AstArena.param_lists
    pub params_start: u32,
    /// Number of parameters
    pub params_count: u16,
    pub body: ExprId,
    /// Captured environment (closure!)
    pub env: EnvId,
    /// `None` for a closure.
    pub name: Option<StrId>,
}

#[derive(Clone)]
pub struct BoundFunctionData {
    pub target: ObjId,
    pub this_arg: JSValue,
    pub bound_args: Vec<JSValue>,
}

impl Object {
    pub fn new() -> Self {
        Self {
            properties: HashMap::new(),
            prototype: None,
            kind: ObjectKind::Ordinary,
        }
    }

    pub fn array() -> Self {
        Self {
            properties: HashMap::new(),
            prototype: None,
            kind: ObjectKind::Array(ArrayData::default()),
        }
    }

    pub fn tuple(elements: Vec<JSValue>) -> Self {
        debug_assert!(!elements.is_empty(), "the empty tuple is the unit value");
        Self {
            properties: HashMap::new(),
            prototype: None,
            kind: ObjectKind::Tuple(elements.into_boxed_slice()),
        }
    }

    pub fn structure(def: TypeDefId, fields: Vec<JSValue>) -> Self {
        Self::of_kind(ObjectKind::Struct(StructData {
            def,
            fields: fields.into_boxed_slice(),
        }))
    }

    pub fn variant(variant: VariantId, payload: Vec<JSValue>) -> Self {
        Self::of_kind(ObjectKind::Enum(EnumData {
            variant,
            payload: payload.into_boxed_slice(),
        }))
    }

    pub fn map(data: MapData) -> Self {
        Self::of_kind(ObjectKind::Map(data))
    }

    fn of_kind(kind: ObjectKind) -> Self {
        Self {
            properties: HashMap::new(),
            prototype: None,
            kind,
        }
    }

    pub fn closure(func_data: FunctionData) -> Self {
        Self {
            properties: HashMap::new(),
            prototype: None,
            kind: ObjectKind::Function(func_data),
        }
    }

    pub fn get(&self, key: StrId) -> Option<JSValue> {
        self.properties.get(&key).map(|p| p.value)
    }

    pub fn set(&mut self, key: StrId, value: JSValue) {
        self.properties.insert(key, Property::value(value));
    }

    pub fn is_array(&self) -> bool {
        matches!(self.kind, ObjectKind::Array(_))
    }

    pub fn is_function(&self) -> bool {
        matches!(self.kind, ObjectKind::Function(_))
    }

    pub fn as_array(&self) -> Option<&ArrayData> {
        match &self.kind {
            ObjectKind::Array(data) => Some(data),
            _ => None,
        }
    }

    pub fn as_array_mut(&mut self) -> Option<&mut ArrayData> {
        match &mut self.kind {
            ObjectKind::Array(data) => Some(data),
            _ => None,
        }
    }

    pub fn as_function(&self) -> Option<&FunctionData> {
        match &self.kind {
            ObjectKind::Function(data) => Some(data),
            _ => None,
        }
    }

    pub fn as_function_mut(&mut self) -> Option<&mut FunctionData> {
        match &mut self.kind {
            ObjectKind::Function(data) => Some(data),
            _ => None,
        }
    }
}

impl Default for Object {
    fn default() -> Self {
        Self::new()
    }
}
