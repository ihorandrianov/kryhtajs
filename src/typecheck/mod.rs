//! Static checking of types, effects, and patterns.

pub mod diagnostics;
pub mod exhaustiveness;
pub mod unify;

use crate::ast::ExprId;
use crate::parser::ParsedProgram;
use crate::string_pool::StringPool;
use crate::types::{Declarations, EffectRow, Scheme, Type};
use diagnostics::Diagnostic;

/// What the programs so far declared, for checking the next one.
#[derive(Debug, Clone)]
pub struct Session {
    declarations: Declarations,
}

/// The result of checking a program that has no errors.
#[derive(Debug, Clone)]
pub struct Checked {
    /// The session for the next program.
    pub session: Session,
    pub types: ExprTypes,
    /// The type of the program's value.
    pub value: Scheme,
    /// What the program may perform when it runs.
    pub effects: EffectRow,
    pub warnings: Vec<Diagnostic>,
}

/// The type of each expression that one parse made.
#[derive(Debug, Clone)]
pub struct ExprTypes {}

impl ExprTypes {
    pub fn of(&self, _id: ExprId) -> Option<&Type> {
        todo!()
    }
}

impl Session {
    pub fn new(_strings: &mut StringPool) -> Self {
        Self {
            declarations: Declarations::default(),
        }
    }

    pub fn declarations(&self) -> &Declarations {
        &self.declarations
    }

    /// Checks a program without changing this session.
    pub fn check(&self, _program: &ParsedProgram) -> Result<Checked, Vec<Diagnostic>> {
        todo!()
    }
}
