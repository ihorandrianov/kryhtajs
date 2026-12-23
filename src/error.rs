//! Error types

use std::borrow::Cow;
use std::fmt;

use crate::span::LineCol;
use crate::typecheck::diagnostics::Rejection;

pub type Result<T> = std::result::Result<T, JSError>;

#[derive(Debug, Clone)]
pub enum JSError {
    SyntaxError(SyntaxError),
    /// The checker refused the program, so none of it ran.
    Rejected(Box<Rejection>),
    TypeError(TypeError),
    ReferenceError(ReferenceError),
    RangeError(RangeError),
    InternalError(&'static str),
    /// Owned-message error: snapshot failures, restored fiber errors, and
    /// faults that name an identifier.
    Message(String),
    /// A failure whose cause a program can tell apart.
    Fault { kind: FaultKind, message: String },
    OutOfMemory,
    StackOverflow,
}

/// The causes of a failure that a program can tell apart. Everything else is
/// `Internal`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FaultKind {
    OutOfFuel,
    OutOfMemory,
    IndexOutOfBounds,
    DivisionByZero,
    Overflow,
    InvalidCast,
    NoMatch,
    /// The host could not do what the program asked for.
    HostError,
    Internal,
}

#[derive(Debug, Clone)]
pub struct SyntaxError {
    pub message: Cow<'static, str>,
    pub line: u32,
    pub column: u32,
}

#[derive(Debug, Clone)]
pub struct TypeError {
    pub message: &'static str,
}

#[derive(Debug, Clone)]
pub struct ReferenceError {
    pub name: &'static str,
}

#[derive(Debug, Clone)]
pub struct RangeError {
    pub message: &'static str,
}

impl JSError {
    pub fn syntax(message: impl Into<Cow<'static, str>>, at: LineCol) -> Self {
        JSError::SyntaxError(SyntaxError {
            message: message.into(),
            line: at.line,
            column: at.column,
        })
    }

    /// SyntaxError without location info
    pub fn syntax_error(message: &'static str) -> Self {
        JSError::SyntaxError(SyntaxError {
            message: Cow::Borrowed(message),
            line: 0,
            column: 0,
        })
    }

    pub fn type_error(message: &'static str) -> Self {
        JSError::TypeError(TypeError { message })
    }

    pub fn reference_error(name: &'static str) -> Self {
        JSError::ReferenceError(ReferenceError { name })
    }

    pub fn range_error(message: &'static str) -> Self {
        JSError::RangeError(RangeError { message })
    }

    pub fn runtime_error(message: &'static str) -> Self {
        JSError::InternalError(message)
    }

    pub(crate) fn fault(kind: FaultKind, message: impl Into<String>) -> Self {
        JSError::Fault {
            kind,
            message: message.into(),
        }
    }

    pub fn fault_kind(&self) -> FaultKind {
        match self {
            JSError::Fault { kind, .. } => *kind,
            JSError::OutOfMemory => FaultKind::OutOfMemory,
            JSError::SyntaxError(_)
            | JSError::Rejected(_)
            | JSError::TypeError(_)
            | JSError::ReferenceError(_)
            | JSError::RangeError(_)
            | JSError::InternalError(_)
            | JSError::Message(_)
            | JSError::StackOverflow => FaultKind::Internal,
        }
    }

    /// Shorthand: JSError::SyntaxError("message")
    #[allow(non_snake_case)]
    pub fn SyntaxError(message: &'static str) -> Self {
        Self::syntax_error(message)
    }

    /// Shorthand: JSError::TypeError("message")
    #[allow(non_snake_case)]
    pub fn TypeError(message: &'static str) -> Self {
        Self::type_error(message)
    }
}

impl fmt::Display for JSError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            JSError::SyntaxError(e) => {
                if e.line > 0 {
                    write!(f, "SyntaxError: {} at {}:{}", e.message, e.line, e.column)
                } else {
                    write!(f, "SyntaxError: {}", e.message)
                }
            }
            JSError::Rejected(rejection) => rejection.fmt(f),
            JSError::TypeError(e) => write!(f, "TypeError: {}", e.message),
            JSError::ReferenceError(e) => write!(f, "ReferenceError: {} is not defined", e.name),
            JSError::RangeError(e) => write!(f, "RangeError: {}", e.message),
            JSError::InternalError(msg) => write!(f, "InternalError: {}", msg),
            JSError::Message(msg) | JSError::Fault { message: msg, .. } => write!(f, "{}", msg),
            JSError::OutOfMemory => write!(f, "OutOfMemory"),
            JSError::StackOverflow => write!(f, "StackOverflow"),
        }
    }
}

// Convenience constructors for CEKH
impl From<&'static str> for JSError {
    fn from(msg: &'static str) -> Self {
        JSError::InternalError(msg)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn message_variant_displays_its_string() {
        let e = JSError::Message("snapshot: bad magic".to_string());
        assert_eq!(e.to_string(), "snapshot: bad magic");
    }
}
