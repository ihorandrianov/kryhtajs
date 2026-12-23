//! Which effects a function performs, and whether its row allows them.
//!
//! The calls and performs of a body are collected while it is checked, and
//! compared with its row at the end. A call that passes on the effects of an
//! argument may have an open row. By the end that row is solved as far as the
//! body solves it, so the order of the calls makes no difference.

use std::collections::BTreeSet;

use super::Checker;
use super::context::Function;
use super::unify::FreeVars;
use crate::span::Span;
use crate::types::{EffectDefId, EffectRow, RowParamId, RowTail, Type};

/// The effects of one call or perform.
#[derive(Debug)]
pub(super) struct Performed {
    pub(super) row: EffectRow,
    span: Span,
}

/// Effects that a function performs and its row does not allow. Each is
/// reported where it comes first.
#[derive(Debug, Default)]
pub(super) struct RefusedEffects {
    pub(super) effects: Vec<EffectDefId>,
    pub(super) param: Option<RowParamId>,
    /// Indices of the diagnostics.
    pub(super) reports: Vec<usize>,
}

impl Checker<'_> {
    pub(super) fn perform_row(&mut self, row: EffectRow, span: Span) {
        if row != EffectRow::pure() {
            self.body_mut().performed.push(Performed { row, span });
        }
    }

    /// Ends the innermost function and its scope. `given` are types that the
    /// place of a closure gave to it, so their variables are not its own.
    pub(super) fn end_function(&mut self, given: &[&Type]) -> RefusedEffects {
        self.scopes.pop();
        let body = self.bodies.pop().expect("the program is always around");
        let function = body.function.expect("only the end of the program ends it");
        let mut refused = RefusedEffects::default();

        // An open row must have all the effects before a tail is solved to it.
        let mut open = vec![];
        for Performed { row, span } in body.performed {
            let row = self.solver.resolve_row(&row);
            let named = EffectRow::closed(row.effects().iter().copied());
            if self.solver.include_row(&named, &function.ambient).is_err() {
                self.include(&row, &function, span, &mut refused);
            } else if row.tail() != RowTail::Closed {
                open.push((row, span));
            }
        }
        let (rigid, open): (Vec<_>, Vec<_>) = open
            .into_iter()
            .partition(|(row, _)| matches!(row.tail(), RowTail::Param(_)));
        for (row, span) in rigid {
            self.include(&row, &function, span, &mut refused);
        }
        if open.is_empty() {
            return refused;
        }

        let mut shared = self.fixed_vars();
        for ty in given {
            self.solver.add_free_vars(ty, &mut shared);
        }
        self.solver
            .add_free_row_vars(&function.ambient, &mut shared);
        let (mut open, own): (Vec<_>, Vec<_>) = open
            .into_iter()
            .partition(|(row, _)| self.shares_tail(row, &shared));
        // Nothing asks for more effects in a tail that only this body has.
        for (row, _) in &own {
            self.solver.close_row(row);
        }
        // `{Print, ..e}` says more about `e` than `{..e}` does.
        open.sort_by_key(|(row, _)| std::cmp::Reverse(row.effects().len()));
        for (row, span) in open {
            self.include(&row, &function, span, &mut refused);
        }
        refused
    }

    fn include(
        &mut self,
        row: &EffectRow,
        function: &Function,
        span: Span,
        refused: &mut RefusedEffects,
    ) {
        if let Err(error) = self.solver.include_row(row, &function.ambient) {
            self.report_missing_effects(&error, function, span, refused);
        }
    }

    fn shares_tail(&self, row: &EffectRow, shared: &FreeVars) -> bool {
        let mut own = FreeVars::default();
        self.solver.add_free_row_vars(row, &mut own);
        !own.rows.is_disjoint(&shared.rows)
    }

    /// Closes the row of a closure whose body is checked. Without this, a call
    /// under more effects would add them to the closure. A tail that a parameter
    /// or something around the closure shares is not the closure's to close.
    pub(super) fn close_closure_row(&mut self, params: &[Type], row: &EffectRow) {
        let mut shared = self.fixed_vars();
        for param in params {
            self.solver.add_free_vars(param, &mut shared);
        }
        if !self.shares_tail(row, &shared) {
            self.solver.close_row(row);
        }
    }

    /// The effects of the program, each once. Reports those that only a
    /// `handle` can handle, where the program first performs them.
    pub(super) fn program_effects(&mut self) -> EffectRow {
        let performed = std::mem::take(&mut self.body_mut().performed);
        let mut effects = BTreeSet::new();
        for Performed { row, span } in performed {
            self.solver.close_row(&row);
            let row = self.solver.zonk_row(&row);
            let mut unhandled = vec![];
            for effect in row.effects() {
                let def = self.session.declarations.effect_def(*effect);
                if effects.insert(*effect) && !def.runs_at_root() {
                    unhandled.push(*effect);
                }
            }
            if !unhandled.is_empty() {
                self.report_unhandled(&unhandled, span);
            }
        }
        EffectRow::closed(effects)
    }
}
