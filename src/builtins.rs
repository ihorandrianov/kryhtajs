//! Built-in JavaScript functions for CEKH machine
//!
//! Native functions are implemented via the NativeFn enum.
//! The call_native function dispatches to the appropriate implementation.

use crate::error::{JSError, Result};
use crate::object::NativeFn;
use crate::value::JSValue;

/// Helper to return a numeric result (Int or Float)
fn num_result(n: f64) -> JSValue {
    if n.fract() == 0.0 && n >= i32::MIN as f64 && n <= i32::MAX as f64 {
        JSValue::Int(i64::from(n as i32))
    } else {
        JSValue::Float(n)
    }
}

/// Call a native function. The caller has checked `args` against its arity.
pub fn call_native(native_fn: &NativeFn, args: &[JSValue]) -> Result<JSValue> {
    debug_assert!(native_fn.arity().check(args.len(), String::new).is_ok());
    let mut numbers = [0.0; 2];
    debug_assert!(
        args.len() <= numbers.len(),
        "Math functions take at most 2 arguments"
    );
    for (number, arg) in numbers.iter_mut().zip(args) {
        *number = arg.as_float().ok_or_else(|| {
            JSError::Message(format!(
                "`Math.{}` takes numbers, got {}",
                native_fn.name(),
                arg.kind()
            ))
        })?;
    }
    let [n0, n1] = numbers;

    Ok(match native_fn {
        NativeFn::MathFloor => num_result(n0.floor()),
        NativeFn::MathCeil => num_result(n0.ceil()),
        NativeFn::MathRound => num_result((n0 + 0.5).floor()),
        NativeFn::MathAbs => num_result(n0.abs()),
        NativeFn::MathSqrt => num_result(n0.sqrt()),
        NativeFn::MathPow => num_result(n0.powf(n1)),
        NativeFn::MathMin => {
            if n0.is_nan() || n1.is_nan() {
                JSValue::Float(f64::NAN)
            } else {
                num_result(n0.min(n1))
            }
        }
        NativeFn::MathMax => {
            if n0.is_nan() || n1.is_nan() {
                JSValue::Float(f64::NAN)
            } else {
                num_result(n0.max(n1))
            }
        }
        NativeFn::MathSin => num_result(n0.sin()),
        NativeFn::MathCos => num_result(n0.cos()),
        NativeFn::MathLog => num_result(n0.ln()),
        NativeFn::MathExp => num_result(n0.exp()),
        NativeFn::MathTrunc => num_result(n0.trunc()),
        NativeFn::MathSign => {
            if n0.is_nan() {
                JSValue::Float(f64::NAN)
            } else if n0 == 0.0 {
                JSValue::Int(0)
            } else if n0 > 0.0 {
                JSValue::Int(1)
            } else {
                JSValue::Int(-1)
            }
        }
    })
}
