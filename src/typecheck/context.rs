//! What surrounds the expression that is checked.

use super::Checker;
use super::scope::FnDepth;
use super::unify::FreeVars;
use crate::span::Span;
use crate::surface::Name;
use crate::types::{EffectDefId, EffectRow, RowParamId, Type};

/// A type that an expression must have.
#[derive(Debug, Clone)]
pub(super) struct Expected {
    pub(super) ty: Type,
    pub(super) reason: Option<Reason>,
}

/// The place that makes a type expected.
#[derive(Debug, Clone, Copy)]
pub(super) struct Reason {
    pub(super) span: Span,
    pub(super) kind: ReasonKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ReasonKind {
    Annotation,
    Return,
    /// The function has no return type. The span is its name.
    NoReturn,
    Parameter,
    Variable,
    /// Another value that must have the same type.
    SameAs,
    /// The span is the `if`.
    NoElse,
    /// The span is the `while` or the `for`.
    LoopBody,
    /// A block without a `;` in the place of a statement.
    Statement,
}

impl Expected {
    pub(super) fn plain(ty: Type) -> Self {
        Self { ty, reason: None }
    }

    pub(super) fn because(ty: Type, span: Span, kind: ReasonKind) -> Self {
        Self {
            ty,
            reason: Some(Reason { span, kind }),
        }
    }
}

/// The program, or the function around the current place.
#[derive(Debug)]
pub(super) struct Body {
    pub(super) kind: BodyKind,
    /// What `return` takes. `None` for the program, which has no `return`.
    pub(super) ret: Option<Expected>,
    /// The effects that the body may perform.
    pub(super) ambient: EffectRow,
    /// Whether each loop around the current place has a `break`.
    pub(super) loops: Vec<LoopExit>,
    /// Whether the current place cannot be reached.
    pub(super) diverges: bool,
    pub(super) refused: RefusedEffects,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum BodyKind {
    Program,
    Fn(Name),
    /// Why its row is what it is, if its use decides that.
    Closure(Option<Reason>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopExit {
    HasBreak,
    OnlyItsTest,
}

/// Effects that a body performs and its row does not allow. Each is reported
/// where it comes first.
#[derive(Debug, Default)]
pub(super) struct RefusedEffects {
    pub(super) effects: Vec<EffectDefId>,
    pub(super) param: Option<RowParamId>,
    /// Indices of the diagnostics. The help waits for the end of the function,
    /// when all the effects are known.
    pub(super) reports: Vec<usize>,
}

impl Body {
    pub(super) fn program(ambient: EffectRow) -> Self {
        Self::new(BodyKind::Program, None, ambient)
    }

    pub(super) fn function(kind: BodyKind, ret: Expected, ambient: EffectRow) -> Self {
        Self::new(kind, Some(ret), ambient)
    }

    fn new(kind: BodyKind, ret: Option<Expected>, ambient: EffectRow) -> Self {
        Self {
            kind,
            ret,
            ambient,
            loops: vec![],
            diverges: false,
            refused: RefusedEffects::default(),
        }
    }
}

impl Checker<'_> {
    pub(super) fn body(&self) -> &Body {
        self.bodies.last().expect("the program is always around")
    }

    pub(super) fn body_mut(&mut self) -> &mut Body {
        self.bodies
            .last_mut()
            .expect("the program is always around")
    }

    pub(super) fn depth(&self) -> FnDepth {
        FnDepth(self.bodies.len())
    }

    /// Runs `check` for code that may be skipped, so that leaving inside of it
    /// does not count for what follows. Returns whether that code leaves.
    pub(super) fn branch<T>(&mut self, check: impl FnOnce(&mut Self) -> T) -> (T, bool) {
        let before = self.body().diverges;
        let result = check(self);
        let leaves = std::mem::replace(&mut self.body_mut().diverges, before);
        (result, leaves)
    }

    /// The variables that something around the current place refers to. They
    /// cannot become generic, because their type is one type.
    pub(super) fn fixed_vars(&self) -> FreeVars {
        let mut fixed = FreeVars::default();
        for binding in self.scopes.bindings() {
            // What an earlier program declared has no variables.
            if binding.declared.is_some() {
                self.solver.add_free_vars(&binding.scheme.ty, &mut fixed);
            }
        }
        for body in &self.bodies {
            if let Some(ret) = &body.ret {
                self.solver.add_free_vars(&ret.ty, &mut fixed);
            }
            self.solver.add_free_row_vars(&body.ambient, &mut fixed);
        }
        for operator in &self.pending {
            self.solver.add_free_vars(&operator.operand, &mut fixed);
        }
        fixed
    }
}
