//! Which effects the code performs, and whether the row around it allows them.
//!
//! The calls and performs of a function are collected while it is checked, and
//! compared with its row at the end. A call that passes on the effects of an
//! argument may have an open row. By the end that row is solved as far as the
//! body solves it, so the order of the calls makes no difference.
//!
//! The parts of a `handle` belong to the function around it and are collected
//! with it. Each runs under a row of its own, and what that row has in the end
//! is performed by the part around the `handle`.

use std::cmp::Reverse;
use std::collections::{BTreeSet, HashMap};
use std::rc::Rc;

use super::context::{Function, HandlePart, Owner};
use super::unify::{FreeVars, RowError, RowPart};
use super::{Checker, HostUse};
use crate::ast::ExprId;
use crate::span::Span;
use crate::types::{EffectDefId, EffectOrigin, EffectRow, RowParamId, RowTail, Type};

/// The effects of one call, one `perform` or one `handle`.
#[derive(Debug)]
pub(super) struct Performed {
    row: EffectRow,
    span: Span,
    /// `None` for what the function or the program performs itself.
    part: Option<Rc<HandlePart>>,
    /// The `handle` that leaves `row`. Its parts are earlier in the list.
    left_by: Option<ExprId>,
    /// Whether the row was compared with the one around it. It stays in the list
    /// to tell where an effect comes from.
    settled: bool,
}

/// One `perform` of `Fork` or `ForkWith`. The fiber starts outside of every
/// `handle`, so what it performs is checked on its own. Another call can still
/// add to that, so this waits until the program ends.
#[derive(Debug)]
pub(super) struct Fork {
    pub(super) row: EffectRow,
    /// The name of the effect.
    pub(super) name: Span,
    /// `None` if the argument is missing.
    pub(super) function: Option<ExprId>,
}

/// Effects that a function performs and its row does not allow. Each is
/// reported where it comes first.
#[derive(Debug, Default)]
pub(super) struct RefusedEffects {
    pub(super) missing: RowPart,
    /// Indices of the diagnostics.
    pub(super) reports: Vec<usize>,
}

/// One part of a row.
#[derive(Clone, Copy)]
pub(super) enum OneOf {
    Effect(EffectDefId),
    Param(RowParamId),
}

/// An entry of a list of [`Performed`] and what its surroundings do not allow.
struct Refusal {
    index: usize,
    missing: RowPart,
}

impl RefusedEffects {
    /// Returns what of `missing` was not refused before.
    pub(super) fn add(&mut self, missing: &RowPart) -> RowPart {
        let all = &mut self.missing;
        let mut new = missing.clone();
        new.effects.dedup();
        new.effects.retain(|effect| !all.effects.contains(effect));
        new.param = new.param.filter(|param| all.param != Some(*param));
        all.effects.extend(&new.effects);
        all.param = all.param.or(new.param);
        new
    }
}

impl Performed {
    /// The rows that can still change.
    pub(super) fn open_rows(&self) -> impl Iterator<Item = &EffectRow> {
        let around = self.part.as_ref().map(|part| &part.rest);
        let rows = [Some(&self.row), around].into_iter().flatten();
        rows.filter(|_| !self.settled)
    }

    /// The row that this runs under, if `own` is the row of the function. The
    /// program has none.
    fn around(&self, own: Option<&EffectRow>) -> Option<EffectRow> {
        match &self.part {
            Some(part) => Some(part.rest.with_effects(part.handled.iter().copied())),
            None => own.cloned(),
        }
    }

    fn depth(&self) -> usize {
        self.part.as_ref().map_or(0, |part| part.depth + 1)
    }
}

impl Checker<'_> {
    pub(super) fn perform_row(&mut self, row: EffectRow, span: Span) {
        self.perform_left(row, span, None);
    }

    fn perform_left(&mut self, row: EffectRow, span: Span, left_by: Option<ExprId>) {
        if row == EffectRow::pure() {
            return;
        }
        let part = self.body().part().cloned();
        self.body_mut().performed.push(Performed {
            row,
            span,
            part,
            left_by,
            settled: false,
        });
    }

    /// Ends the innermost function and its scope. `given` are types that the
    /// place of a closure gave to it, so their variables are not its own.
    pub(super) fn end_function(&mut self, given: &[&Type]) -> (RefusedEffects, Vec<Performed>) {
        self.scopes.pop();
        let body = self.bodies.pop().expect("the program is always around");
        let Owner::Function(function) = body.owner else {
            unreachable!("only the end of a function ends it");
        };
        let refusals = self.settle(&body.performed, Some(&function.ambient), given);
        let refused = self.report_refusals(&body.performed, refusals, Some(&function));
        (refused, body.performed)
    }

    /// Ends a `handle` whose parts performed what the function has from `start`
    /// on. `given` is the type that the place of the `handle` wants.
    pub(super) fn end_handle(
        &mut self,
        id: ExprId,
        start: usize,
        rest: EffectRow,
        given: Option<&Type>,
    ) {
        let mut inside = self.body_mut().performed.split_off(start);
        let given: Vec<&Type> = given.into_iter().collect();
        // The rest of the function can still say more about a row that is not
        // only of this `handle`.
        if !self.waits(&inside, &given) {
            let refusals = self.settle(&inside, None, &given);
            self.report_refusals(&inside, refusals, None);
            for performed in &mut inside {
                performed.settled = true;
            }
            self.close_own_row(&rest, &given);
        }
        self.body_mut().performed.extend(inside);
        self.perform_left(rest, self.span(id), Some(id));
    }

    /// Ends a `handler`, whose clauses performed what the function has from
    /// `start` on. Its row stays open, unlike that of a closure. A `resume` has
    /// the same row, and it runs the body of a `handle` that comes later.
    pub(super) fn end_handler(&mut self, start: usize, given: &[&Type]) {
        let clauses = self.body_mut().performed.split_off(start);
        let refusals = self.settle(&clauses, None, given);
        self.report_refusals(&clauses, refusals, None);
    }

    fn waits(&self, performed: &[Performed], given: &[&Type]) -> bool {
        let mut shared = None;
        performed.iter().filter(|it| !it.settled).any(|it| {
            let row = self.solver.resolve_row(&it.row);
            let around = it.around(None).map(|row| self.solver.resolve_row(&row));
            matches!(row.tail(), RowTail::Var(_))
                && around.is_none_or(|around| around.tail() != row.tail())
                && self.shares_tail(&row, shared.get_or_insert_with(|| self.shared_vars(given)))
        })
    }

    /// Solves the open rows of `performed` and returns what does not fit.
    /// `own` is the row of the function that ends here, if one does.
    fn settle(
        &mut self,
        performed: &[Performed],
        own: Option<&EffectRow>,
        given: &[&Type],
    ) -> Vec<Refusal> {
        // An open row must have all the effects before a tail is solved to it.
        self.pass_on(performed, own);
        self.solve_tails(performed, own, given);

        // Nothing above reports a row that does not fit. This decides alone what
        // is accepted.
        let mut refusals = vec![];
        for (index, it) in performed.iter().enumerate() {
            let Some(around) = it.around(own).filter(|_| !it.settled) else {
                continue;
            };
            if let Err(error) = self.solver.include_row(&it.row, &around) {
                let RowError::NotIncluded { missing, .. } = *error else {
                    unreachable!("this checks inclusion");
                };
                refusals.push(Refusal { index, missing });
            }
        }
        refusals
    }

    /// Adds the effects that each entry surely performs to the open row around
    /// it, until the rows around those have them too.
    pub(super) fn pass_on(&mut self, performed: &[Performed], own: Option<&EffectRow>) {
        // The inner rows come first, so one round is enough unless a stored
        // `resume` ties an earlier row to a later one.
        for _ in 0..=performed.len() {
            let mut changed = false;
            for it in performed.iter().filter(|it| !it.settled) {
                let Some(around) = it.around(own) else {
                    continue;
                };
                let row = self.solver.zonk_row(&it.row);
                let tail = match row.tail() {
                    RowTail::Var(_) => RowTail::Closed,
                    tail => tail,
                };
                let known = EffectRow::new(row.effects().iter().copied(), tail);
                let before = self.solver.zonk_row(&around);
                // What is refused here is reported at the end.
                let _refused = self.solver.include_row(&known, &around);
                changed |= self.solver.zonk_row(&around) != before;
            }
            if !changed {
                return;
            }
        }
    }

    fn solve_tails(&mut self, performed: &[Performed], own: Option<&EffectRow>, given: &[&Type]) {
        let mut open: Vec<(&Performed, EffectRow)> = vec![];
        for it in performed.iter().filter(|it| !it.settled) {
            let is_open = matches!(self.solver.resolve_row(&it.row).tail(), RowTail::Var(_));
            if let Some(around) = it.around(own).filter(|_| is_open) {
                open.push((it, around));
            }
        }
        if open.is_empty() {
            return;
        }
        let mut shared = self.shared_vars(given);
        if let Some(own) = own {
            self.solver.add_free_row_vars(own, &mut shared);
        }
        // Inner rows first, because they decide what the outer ones contain.
        // Then `{Print, ..e}` says more about `e` than `{..e}` does.
        open.sort_by_key(|(it, _)| {
            let effects = self.solver.resolve_row(&it.row).effects().len();
            (Reverse(it.depth()), Reverse(effects))
        });
        for (it, around) in open {
            let row = self.solver.resolve_row(&it.row);
            let around = self.solver.resolve_row(&around);
            if row.tail() == around.tail() {
                continue;
            }
            if self.shares_tail(&row, &shared) {
                let _refused = self.solver.include_row(&row, &around);
                self.solver.add_free_row_vars(&around, &mut shared);
            } else {
                // Nothing asks for more effects in a tail that is only here.
                self.solver.close_row(&row);
            }
        }
    }

    /// The variables that something outside of the code that ends here refers to.
    fn shared_vars(&self, given: &[&Type]) -> FreeVars {
        let mut shared = self.fixed_vars();
        for ty in given {
            self.solver.add_free_vars(ty, &mut shared);
        }
        shared
    }

    fn shares_tail(&self, row: &EffectRow, shared: &FreeVars) -> bool {
        let mut own = FreeVars::default();
        self.solver.add_free_row_vars(row, &mut own);
        !own.rows.is_disjoint(&shared.rows)
    }

    /// Closes the row of a closure or a `handle` that is checked. Without this, a
    /// call under more effects would add them to the closure. A tail that a
    /// parameter or something around it shares is not its own to close.
    pub(super) fn close_own_row(&mut self, row: &EffectRow, given: &[&Type]) {
        if !self.shares_tail(row, &self.shared_vars(given)) {
            self.solver.close_row(row);
        }
    }

    /// The effects of the program, each once, and the host effects that it or a
    /// fiber needs. Reports those that only a `handle` can handle, where the
    /// program first performs them.
    pub(super) fn program_effects(&mut self) -> (EffectRow, Vec<HostUse>) {
        let performed = std::mem::take(&mut self.body_mut().performed);
        let refusals = self.settle(&performed, None, &[]);
        self.report_refusals(&performed, refusals, None);

        let mut effects = BTreeSet::new();
        let mut uses = vec![];
        for (index, it) in performed.iter().enumerate() {
            if it.part.is_some() {
                continue;
            }
            self.solver.close_row(&it.row);
            let row = self.solver.zonk_row(&it.row);
            let mut unhandled = RowPart::default();
            for effect in row.effects() {
                if !effects.insert(*effect) {
                    continue;
                }
                match self.session.declarations.effect_def(*effect).origin() {
                    EffectOrigin::User(_) => unhandled.effects.push(*effect),
                    EffectOrigin::Host(_) => uses.push(HostUse {
                        effect: *effect,
                        span: self.source(&performed, index, OneOf::Effect(*effect)),
                    }),
                    EffectOrigin::BuiltIn(_) => {}
                }
            }
            for (span, unhandled) in self.sources(&performed, index, &unhandled) {
                self.report_unhandled(&unhandled.effects, span);
            }
        }
        self.settle_forks(&mut uses);
        uses.sort_by_key(|used| used.span.start);
        let mut known = BTreeSet::new();
        uses.retain(|used| known.insert(used.effect));
        (EffectRow::closed(effects), uses)
    }

    /// Checks that the runtime can handle all that the fibers perform, and adds
    /// the host effects to `uses`.
    fn settle_forks(&mut self, uses: &mut Vec<HostUse>) {
        for fork in std::mem::take(&mut self.forks) {
            // Nothing adds an effect to an unsolved tail after this: `finish` closes it.
            let row = self.solver.zonk_row(&fork.row);
            let mut refused = vec![];
            let mut known = BTreeSet::new();
            for effect in row.effects().iter().filter(|effect| known.insert(**effect)) {
                let one = OneOf::Effect(*effect);
                let span = self.place_in_fiber(&fork, one);
                match self.session.declarations.effect_def(*effect).origin() {
                    EffectOrigin::User(_) => refused.push((span, one)),
                    EffectOrigin::Host(_) => uses.push(HostUse {
                        effect: *effect,
                        span,
                    }),
                    EffectOrigin::BuiltIn(_) => {}
                }
            }
            if let RowTail::Param(param) = row.tail() {
                let one = OneOf::Param(param);
                refused.push((self.place_in_fiber(&fork, one), one));
            }
            for (span, one) in refused {
                self.report_fiber_effect(&fork, one, span);
            }
        }
    }

    /// Where the fiber performs `one`, if its function is written at the fork.
    fn place_in_fiber(&self, fork: &Fork, one: OneOf) -> Span {
        let closure = fork.function.and_then(|id| self.forked_closures.get(&id));
        let performed: &[Performed] = closure.map_or(&[], Vec::as_slice);
        let own = performed
            .iter()
            .position(|it| it.part.is_none() && self.has(&it.row, one));
        own.map_or(fork.name, |index| self.source(performed, index, one))
    }

    fn report_refusals(
        &mut self,
        performed: &[Performed],
        refusals: Vec<Refusal>,
        function: Option<&Function>,
    ) -> RefusedEffects {
        let mut refused = RefusedEffects::default();
        let mut refused_inside: HashMap<ExprId, RefusedEffects> = HashMap::new();
        for Refusal { index, missing } in refusals {
            for (span, missing) in self.sources(performed, index, &missing) {
                match (&performed[index].part, function) {
                    (Some(part), _) => {
                        let refused = refused_inside.entry(part.handle).or_default();
                        self.report_missing_in_handle(&missing, part, span, refused);
                    }
                    (None, Some(function)) => {
                        self.report_missing_effects(&missing, function, span, &mut refused);
                    }
                    (None, None) => unreachable!("the program may perform anything"),
                }
            }
        }
        refused
    }

    /// The places that `part` of the row of an entry comes from.
    fn sources(
        &self,
        performed: &[Performed],
        index: usize,
        part: &RowPart,
    ) -> Vec<(Span, RowPart)> {
        let mut sources: Vec<(Span, RowPart)> = vec![];
        let effects = part.effects.iter().copied().map(OneOf::Effect);
        for one in effects.chain(part.param.map(OneOf::Param)) {
            let span = self.source(performed, index, one);
            let known = sources.iter().position(|(place, _)| *place == span);
            let place = known.unwrap_or_else(|| {
                sources.push((span, RowPart::default()));
                sources.len() - 1
            });
            match one {
                OneOf::Effect(effect) => sources[place].1.effects.push(effect),
                OneOf::Param(param) => sources[place].1.param = Some(param),
            }
        }
        sources
    }

    /// The place that `one` in the row of an entry comes from. For what a
    /// `handle` leaves, that is inside of the `handle`.
    fn source(&self, performed: &[Performed], index: usize, one: OneOf) -> Span {
        let Performed { span, left_by, .. } = &performed[index];
        let inside = performed[..index].iter().enumerate();
        let sources = inside.filter_map(|(index, it)| {
            let part = it.part.as_ref()?;
            let is_source = Some(part.handle) == *left_by && self.leaves(it, part, one);
            is_source.then_some((index, it.row == part.rest))
        });
        // A `resume` performs all that the `handle` leaves, so it is the last to
        // blame.
        match sources.min_by_key(|(_, is_resume)| *is_resume) {
            Some((inner, _)) => self.source(performed, inner, one),
            None => *span,
        }
    }

    /// Whether `one` goes from an entry through `part`, which it is in.
    fn leaves(&self, it: &Performed, part: &HandlePart, one: OneOf) -> bool {
        let is_handled = matches!(one, OneOf::Effect(effect) if part.handled.contains(&effect));
        !is_handled && self.has(&it.row, one)
    }

    fn has(&self, row: &EffectRow, one: OneOf) -> bool {
        let row = self.solver.zonk_row(row);
        match one {
            OneOf::Effect(effect) => row.effects().contains(&effect),
            OneOf::Param(param) => row.tail() == RowTail::Param(param),
        }
    }
}
