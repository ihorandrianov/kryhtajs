//! Logical heap accounting: deterministic, platform-independent cost model.
//! See docs/superpowers/specs/2026-07-17-memory-budgets-design.md.

pub const OBJECT_BASE: u64 = 64;
pub const ENV_BASE: u64 = 32;
pub const CONT_BASE: u64 = 64;
pub const HANDLER_BASE: u64 = 64;
/// Per property, array element, env binding, cont done-vec element, bound arg.
pub const PER_ENTRY: u64 = 16;
/// Plus the string's UTF-8 byte length.
pub const STRING_BASE: u64 = 16;
