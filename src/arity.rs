//! How many arguments a callable accepts.

use std::fmt;

use crate::error::{JSError, Result};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Arity {
    Exactly(usize),
    /// Inclusive bounds, `min < max`.
    Between(usize, usize),
    Variadic,
}

impl Arity {
    /// Faults unless `got` arguments fit. `callee` names the callable in
    /// the message and only runs on a mismatch.
    pub(crate) fn check(self, got: usize, callee: impl FnOnce() -> String) -> Result<()> {
        let fits = match self {
            Arity::Exactly(n) => got == n,
            Arity::Between(min, max) => {
                debug_assert!(min < max, "Arity::Between({min}, {max}) is not a range");
                (min..=max).contains(&got)
            }
            Arity::Variadic => true,
        };
        if fits {
            return Ok(());
        }
        Err(JSError::Message(format!(
            "{} takes {self}, got {got}",
            callee()
        )))
    }
}

impl fmt::Display for Arity {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match *self {
            Arity::Exactly(1) => write!(f, "1 argument"),
            Arity::Exactly(n) => write!(f, "{n} arguments"),
            Arity::Between(min, max) => write!(f, "{min} to {max} arguments"),
            Arity::Variadic => write!(f, "any number of arguments"),
        }
    }
}
