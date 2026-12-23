//! WebAssembly bindings for Vuzol
//!
//! Provides a simple evaluate(code) -> result API for browser usage.

use wasm_bindgen::prelude::*;

use crate::runtime::Runtime;

#[wasm_bindgen]
pub fn evaluate(source: &str) -> String {
    let mut runtime = Runtime::new();
    match runtime.eval(source) {
        Ok(val) => runtime.interpreter.to_string(val),
        Err(e) => format!("Error: {}", e),
    }
}

#[cfg(test)]
mod tests {
    use super::evaluate;

    #[test]
    fn evaluate_checks_the_program_first() {
        assert_eq!(evaluate("[1, 2].len()"), "2");
        let refused = evaluate("1 / 0;\n1 + true");
        assert!(refused.starts_with("Error: error[E0308]"), "{refused}");
        assert!(refused.contains("<program>:2:5"), "{refused}");
    }
}
