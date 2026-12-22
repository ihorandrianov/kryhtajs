//! Builtin functions and constants, named by paths such as `Math::floor`.

use crate::arity::Arity;
use crate::error::{JSError, Result};
use crate::object::NativeFn;
use crate::value::{JSValue, Kind};

/// A builtin that is called on a value, as in `xs.push(1)`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Method {
    Push,
    Len,
    Insert,
    Get,
    Remove,
    ContainsKey,
    Keys,
}

impl Method {
    /// The method that a value of kind `receiver` has under `name`.
    pub(crate) fn lookup(receiver: Kind, name: &str) -> Option<Self> {
        match (receiver, name) {
            (Kind::Array, "push") => Some(Method::Push),
            (Kind::Array | Kind::String | Kind::Map, "len") => Some(Method::Len),
            (Kind::Map, "insert") => Some(Method::Insert),
            (Kind::Map, "get") => Some(Method::Get),
            (Kind::Map, "remove") => Some(Method::Remove),
            (Kind::Map, "contains_key") => Some(Method::ContainsKey),
            (Kind::Map, "keys") => Some(Method::Keys),
            _ => None,
        }
    }

    pub(crate) fn name(self) -> &'static str {
        match self {
            Method::Push => "push",
            Method::Len => "len",
            Method::Insert => "insert",
            Method::Get => "get",
            Method::Remove => "remove",
            Method::ContainsKey => "contains_key",
            Method::Keys => "keys",
        }
    }

    pub(crate) fn arity(self) -> Arity {
        match self {
            Method::Insert => Arity::Exactly(2),
            Method::Push | Method::Get | Method::Remove | Method::ContainsKey => Arity::Exactly(1),
            Method::Len | Method::Keys => Arity::Exactly(0),
        }
    }
}

/// Whether `scope::name` makes a map. It has no value of its own, so a program
/// can only call it.
pub(crate) fn is_map_new(scope: &str, name: &str) -> bool {
    (scope, name) == ("Map", "new")
}

/// The builtin that `scope::name` stands for.
pub(crate) fn lookup_path(scope: &str, name: &str) -> Option<JSValue> {
    match (scope, name) {
        ("Math", "PI") => Some(JSValue::Float(std::f64::consts::PI)),
        ("Math", "E") => Some(JSValue::Float(std::f64::consts::E)),
        ("Math", name) => NativeFn::from_name(name).map(JSValue::Native),
        _ => None,
    }
}

/// Call a native function. The caller has checked `args` against its arity.
pub fn call_native(native_fn: NativeFn, args: &[JSValue]) -> Result<JSValue> {
    debug_assert!(native_fn.arity().check(args.len(), String::new).is_ok());
    let mut numbers = [0.0; 2];
    debug_assert!(
        args.len() <= numbers.len(),
        "Math functions take at most 2 arguments"
    );
    for (number, arg) in numbers.iter_mut().zip(args) {
        *number = arg.as_float().ok_or_else(|| {
            JSError::Message(format!(
                "`Math::{}` takes f64 arguments, got {}",
                native_fn.name(),
                arg.kind()
            ))
        })?;
    }
    let [n0, n1] = numbers;

    Ok(JSValue::Float(match native_fn {
        NativeFn::MathFloor => n0.floor(),
        NativeFn::MathCeil => n0.ceil(),
        // Halves go up, so -2.5 rounds to -2. Adding 0.5 first would round
        // the sum itself and lift 0.49999999999999994 to 1.
        NativeFn::MathRound => {
            let floor = n0.floor();
            if n0 - floor >= 0.5 { floor + 1.0 } else { floor }
        }
        NativeFn::MathAbs => n0.abs(),
        NativeFn::MathSqrt => n0.sqrt(),
        NativeFn::MathPow => n0.powf(n1),
        // f64::min and f64::max drop a NaN operand.
        NativeFn::MathMin | NativeFn::MathMax if n0.is_nan() || n1.is_nan() => f64::NAN,
        NativeFn::MathMin => n0.min(n1),
        NativeFn::MathMax => n0.max(n1),
        NativeFn::MathSin => n0.sin(),
        NativeFn::MathCos => n0.cos(),
        NativeFn::MathLog => n0.ln(),
        NativeFn::MathExp => n0.exp(),
        NativeFn::MathTrunc => n0.trunc(),
        // f64::signum maps 0.0 to 1.0.
        NativeFn::MathSign if n0 == 0.0 => n0,
        NativeFn::MathSign => n0.signum(),
    }))
}
