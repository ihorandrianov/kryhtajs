//! What surrounds the expression that is checked.

use std::rc::Rc;

use super::Checker;
use super::effect::Performed;
use super::unify::FreeVars;
use crate::ast::ExprId;
use crate::span::Span;
use crate::surface::Name;
use crate::types::{EffectDefId, EffectRow, Type};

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
    /// The field or the part of a payload that a value is for.
    Field,
    /// The span is the `if`.
    NoElse,
    /// The span is the `while` or the `for`.
    LoopBody,
    /// The handler that takes the value of a `handle` body.
    Handler,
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

/// The code around the current place that leaving cannot cross.
#[derive(Debug)]
pub(super) struct Body {
    pub(super) owner: Owner,
    /// Whether each loop around the current place has a `break`.
    pub(super) loops: Vec<LoopExit>,
    /// Whether the current place cannot be reached.
    pub(super) diverges: bool,
    pub(super) performed: Vec<Performed>,
}

#[derive(Debug)]
pub(super) enum Owner {
    Program,
    Function(Function),
    Handle(Rc<HandlePart>),
}

/// The body of a `handle`, or a clause. It is part of the function around it,
/// but runs under a row of its own.
#[derive(Debug, Clone)]
pub(super) struct HandlePart {
    pub(super) handle: ExprId,
    /// What the handler catches here: its effects in the body, nothing in a
    /// clause.
    pub(super) handled: Vec<EffectDefId>,
    /// What the `handle` leaves to the code around it.
    pub(super) rest: EffectRow,
    /// The type of the `handle`, which is what `resume` returns.
    pub(super) output: Type,
    /// How many parts are around this one in the same function.
    pub(super) depth: usize,
    /// Why the row is what it is, if the place of a `handler` decides that.
    pub(super) reason: Option<Reason>,
}

#[derive(Debug)]
pub(super) struct Function {
    pub(super) kind: FunctionKind,
    /// What `return` takes.
    pub(super) ret: Expected,
    /// The effects that the function may perform.
    pub(super) ambient: EffectRow,
}

#[derive(Debug, Clone, Copy)]
pub(super) enum FunctionKind {
    Fn(Name),
    /// Why its row is what it is, if its place decides that.
    Closure(Option<Reason>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum LoopExit {
    HasBreak,
    OnlyItsTest,
}

impl Body {
    pub(super) fn new(owner: Owner) -> Self {
        Self {
            owner,
            loops: vec![],
            diverges: false,
            performed: vec![],
        }
    }

    pub(super) fn part(&self) -> Option<&Rc<HandlePart>> {
        match &self.owner {
            Owner::Handle(part) => Some(part),
            Owner::Program | Owner::Function(_) => None,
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

    /// Starts the innermost function and the scope of its parameters.
    pub(super) fn begin_function(&mut self, function: Function) {
        self.bodies.push(Body::new(Owner::Function(function)));
        self.scopes.push();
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
            let (value, row) = match &body.owner {
                Owner::Program => (None, None),
                Owner::Function(function) => (Some(&function.ret.ty), Some(&function.ambient)),
                Owner::Handle(part) => (Some(&part.output), Some(&part.rest)),
            };
            if let (Some(value), Some(row)) = (value, row) {
                self.solver.add_free_vars(value, &mut fixed);
                self.solver.add_free_row_vars(row, &mut fixed);
            }
            for row in body.performed.iter().flat_map(Performed::open_rows) {
                self.solver.add_free_row_vars(row, &mut fixed);
            }
        }
        for operator in &self.pending {
            self.solver.add_free_vars(&operator.operand, &mut fixed);
        }
        for key in &self.keys {
            self.solver.add_free_vars(&key.ty, &mut fixed);
        }
        for fork in &self.forks {
            self.solver.add_free_row_vars(&fork.row, &mut fixed);
        }
        fixed
    }
}
