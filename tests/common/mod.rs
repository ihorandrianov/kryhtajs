//! What several test suites need.

use vuzol::{JSError, Runtime};

/// What the checker says about the first mistake in `source`, the next program
/// of `runtime`.
pub fn rejection(runtime: &mut Runtime, source: &str) -> String {
    match runtime.eval(source) {
        Err(JSError::Rejected(rejection)) => rejection.diagnostics()[0].primary.text.clone(),
        other => panic!("{source}: expected a rejection, got {other:?}"),
    }
}
