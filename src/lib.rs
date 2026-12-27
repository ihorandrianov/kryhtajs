//! Vuzol: an effects-first language and durable workflow runtime
//!
//! вузол (vuzol) — Ukrainian for "knot" or "node"
//!
//! This engine uses a CEKH machine (Control, Environment, Kontinuation, Handlers)
//! for evaluation. The H component provides infrastructure for algebraic effects.

#[cfg(feature = "wasm")]
pub mod wasm;

pub mod arena;
pub(crate) mod arity;
pub mod ast;
pub mod builtins;
pub mod cekh;
pub mod cont;
mod display;
#[cfg(test)]
mod guard_tests;
pub mod env;
pub mod error;
pub mod fuel;
pub mod gc;
pub mod handler;
pub mod heap;
pub mod host;
pub mod lexer;
pub mod map;
pub mod object;
pub mod parser;
pub mod replay;
pub mod runtime;
pub mod snapshot;
pub mod span;
pub mod storage;
pub mod string_pool;
pub mod surface;
pub mod type_table;
pub mod typecheck;
pub mod types;
pub mod value;

pub use arena::{Arena, ArenaId};
pub use ast::{AstArena, Expr, ExprId, Stmt, StmtId};
pub use cekh::{CEKH, Control};
pub use cont::{ContArena, ContId, Kont};
pub use env::{Env, EnvArena, EnvId};
pub use error::{JSError, Result};
pub use handler::{Handler, HandlerArena, HandlerId};
pub use host::{CallId, HostKey, HostPayload, HostValue, PendingCall, RunOutcome};
pub use runtime::{BuiltinEffect, EffectKind, PauseHandle, ProgramSnapshots, Runtime};
pub use storage::{DurableStorage, FileSystemStorage, StorageError, StorageRef};
pub use string_pool::{StrId, StringPool};
pub use value::{JSValue, ObjId};