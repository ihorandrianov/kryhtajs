//! Solves type and effect row variables.
//!
//! [`Solver::unify`] makes two types equal. [`Solver::coerce`] is the weaker rule
//! for checking positions: arguments, annotated bindings, returns, and fields.
//! [`Solver::include_row`] is the rule for calls and performs.
//!
//! A call that fails solves nothing. Each call logs the variables it solves
//! and undoes them on error. It may leave behind fresh variables that nothing
//! refers to.
//!
//! `unify` does not treat `!` specially: `!` equals only itself, so `Vec<!>` is
//! not a `Vec<i64>`. Only `coerce` lets `!` stand for any type.

use crate::types::{
    EffectDefId, EffectRow, FnType, Generics, RowParamId, RowTail, RowVarId, Scheme, Substitution,
    TyVarId, Type,
};

/// Two types that do not fit, as they were before the failed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifyError {
    pub expected: Type,
    pub found: Type,
    pub cause: Cause,
}

/// The innermost disagreement, with the variables solved up to that point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    Mismatch {
        expected: Type,
        found: Type,
    },
    /// `var` would have to contain itself.
    Infinite {
        var: TyVarId,
        ty: Type,
    },
    Row(RowError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowError {
    /// The rows had to be equal. `missing` is what only `expected` has, and
    /// `extra` is what only `found` has.
    NotEqual {
        expected: EffectRow,
        found: EffectRow,
        missing: RowPart,
        extra: RowPart,
    },
    /// `callee` performs `missing`, which `ambient` does not allow.
    NotIncluded {
        callee: EffectRow,
        ambient: EffectRow,
        missing: RowPart,
    },
}

/// Effects taken from a row, and its rigid parameter if that is part of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowPart {
    pub effects: Vec<EffectDefId>,
    pub param: Option<RowParamId>,
}

#[derive(Debug, Clone, Default)]
pub struct Solver {}

impl Solver {
    pub fn fresh_type(&mut self) -> Type {
        todo!()
    }

    pub fn fresh_row(&mut self) -> EffectRow {
        todo!()
    }

    pub fn instantiate(&mut self, scheme: &Scheme) -> Type {
        todo!()
    }

    pub fn unify(&mut self, expected: &Type, found: &Type) -> Result<(), UnifyError> {
        todo!()
    }

    pub fn coerce(&mut self, expected: &Type, found: &Type) -> Result<(), UnifyError> {
        todo!()
    }

    pub fn unify_rows(&mut self, expected: &EffectRow, found: &EffectRow) -> Result<(), RowError> {
        todo!()
    }

    pub fn include_row(&mut self, callee: &EffectRow, ambient: &EffectRow) -> Result<(), RowError> {
        todo!()
    }

    pub fn zonk(&self, ty: &Type) -> Type {
        todo!()
    }

    pub fn zonk_row(&self, row: &EffectRow) -> EffectRow {
        todo!()
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;

    use super::*;
    use crate::types::{HandlerType, TypeDefId, TypeParamId};

    const PRINT: EffectDefId = EffectDefId(0);
    const READ: EffectDefId = EffectDefId(1);
    const WRITE: EffectDefId = EffectDefId(2);
    const E: RowTail = RowTail::Param(RowParamId(0));
    const F: RowTail = RowTail::Param(RowParamId(1));

    fn row<const N: usize>(effects: [EffectDefId; N], tail: RowTail) -> EffectRow {
        EffectRow::new(effects, tail)
    }

    fn closed<const N: usize>(effects: [EffectDefId; N]) -> EffectRow {
        EffectRow::closed(effects)
    }

    fn part<const N: usize>(effects: [EffectDefId; N], tail: RowTail) -> RowPart {
        RowPart {
            effects: effects.to_vec(),
            param: match tail {
                RowTail::Param(param) => Some(param),
                RowTail::Closed => None,
                RowTail::Var(_) => panic!("a row part has no variable"),
            },
        }
    }

    fn thunk(effects: EffectRow) -> Type {
        Type::function(vec![], Type::Unit, effects)
    }

    fn pair(left: Type, right: Type) -> Type {
        Type::Tuple(vec![left, right])
    }

    fn mismatch(expected: Type, found: Type) -> Cause {
        Cause::Mismatch { expected, found }
    }

    fn missing(result: Result<(), RowError>) -> RowPart {
        match result {
            Err(RowError::NotIncluded { missing, .. }) => missing,
            other => panic!("expected an inclusion error, got {other:?}"),
        }
    }

    /// (missing, extra)
    fn difference(result: Result<(), RowError>) -> (RowPart, RowPart) {
        match result {
            Err(RowError::NotEqual { missing, extra, .. }) => (missing, extra),
            other => panic!("expected unequal rows, got {other:?}"),
        }
    }

    fn row_cause(result: Result<(), UnifyError>) -> Result<(), RowError> {
        match result {
            Err(UnifyError {
                cause: Cause::Row(error),
                ..
            }) => Err(error),
            other => panic!("expected a row error, got {other:?}"),
        }
    }

    // Types

    #[test]
    fn a_variable_takes_the_type_on_the_other_side() {
        for flipped in [false, true] {
            let mut solver = Solver::default();
            let (a, b) = (solver.fresh_type(), solver.fresh_type());
            let open = Type::map(a.clone(), Type::vec(b.clone()));
            let known = Type::map(Type::Str, Type::vec(Type::I64));
            let result = if flipped {
                solver.unify(&known, &open)
            } else {
                solver.unify(&open, &known)
            };
            assert_eq!(result, Ok(()));
            assert_eq!(solver.zonk(&a), Type::Str);
            assert_eq!(solver.zonk(&b), Type::I64);
        }
    }

    #[test]
    fn linked_variables_share_one_solution() {
        let mut solver = Solver::default();
        let (a, b, c) = (
            solver.fresh_type(),
            solver.fresh_type(),
            solver.fresh_type(),
        );
        solver.unify(&a, &b).unwrap();
        solver.unify(&c, &b).unwrap();
        solver.unify(&a, &a).unwrap();
        solver.unify(&c, &Type::Bool).unwrap();
        assert_eq!(solver.zonk(&a), Type::Bool);
    }

    #[test]
    fn a_mismatch_reports_the_whole_types_and_the_innermost_pair() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        let expected = pair(a.clone(), Type::vec(a.clone()));
        let found = pair(Type::I64, Type::vec(Type::Str));
        assert_eq!(
            solver.unify(&expected, &found),
            Err(UnifyError {
                expected: expected.clone(),
                found: found.clone(),
                cause: mismatch(Type::I64, Type::Str),
            })
        );
        assert_eq!(
            solver.unify(&found, &expected),
            Err(UnifyError {
                expected: found,
                found: expected,
                cause: mismatch(Type::Str, Type::I64),
            })
        );
    }

    #[test]
    fn types_with_different_shapes_do_not_unify() {
        let list = |arg: Type| Type::Nominal(TypeDefId(0), vec![arg]);
        let function = |params: Vec<Type>| Type::function(params, Type::Unit, EffectRow::pure());
        let cases = [
            (Type::I64, Type::F64),
            (Type::vec(Type::I64), Type::fiber(Type::I64)),
            (
                pair(Type::I64, Type::I64),
                Type::Tuple(vec![Type::I64, Type::I64, Type::I64]),
            ),
            (function(vec![Type::I64]), function(vec![])),
            (
                Type::Nominal(TypeDefId(0), vec![]),
                Type::Nominal(TypeDefId(1), vec![]),
            ),
            (Type::Param(TypeParamId(0)), Type::Param(TypeParamId(1))),
            (Type::Param(TypeParamId(0)), Type::I64),
        ];
        for (expected, found) in cases {
            let error = Solver::default().unify(&expected, &found).unwrap_err();
            assert_eq!(error.cause, mismatch(expected, found));
        }
        let error = Solver::default()
            .unify(&list(Type::I64), &list(Type::Str))
            .unwrap_err();
        assert_eq!(error.cause, mismatch(Type::I64, Type::Str));
    }

    #[test]
    fn a_type_cannot_contain_itself() {
        let mut solver = Solver::default();
        let (a, b) = (solver.fresh_type(), solver.fresh_type());
        let takes_itself = Type::function(vec![a.clone()], Type::Unit, EffectRow::pure());
        let Type::Var(var) = a else {
            panic!("a fresh type is a variable");
        };
        assert_eq!(
            solver.unify(&a, &takes_itself).unwrap_err().cause,
            Cause::Infinite {
                var,
                ty: takes_itself
            }
        );

        solver.unify(&b, &Type::vec(a.clone())).unwrap();
        assert!(matches!(
            solver.unify(&b, &a).unwrap_err().cause,
            Cause::Infinite { .. }
        ));
    }

    #[test]
    fn never_equals_only_itself() {
        let mut solver = Solver::default();
        solver.unify(&Type::Never, &Type::Never).unwrap();
        assert_eq!(
            solver
                .unify(&Type::vec(Type::I64), &Type::vec(Type::Never))
                .unwrap_err()
                .cause,
            mismatch(Type::I64, Type::Never)
        );
    }

    #[test]
    fn a_reported_type_unifies_silently() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        solver.unify(&Type::Error, &Type::I64).unwrap();
        solver
            .unify(&pair(Type::Str, a.clone()), &pair(Type::Error, Type::Error))
            .unwrap();
        solver.unify(&a, &Type::I64).unwrap();
        solver.unify(&a, &Type::Str).unwrap();
        assert_eq!(solver.zonk(&a), Type::Error);
    }

    #[test]
    fn a_failed_call_solves_nothing() {
        let mut solver = Solver::default();
        let (a, b) = (solver.fresh_type(), solver.fresh_type());
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        let expected = Type::Tuple(vec![
            a.clone(),
            thunk(r.clone()),
            thunk(row([PRINT], s.tail())),
            b.clone(),
            Type::I64,
        ]);
        let found = Type::Tuple(vec![
            Type::Bool,
            thunk(row([READ], E)),
            thunk(row([READ], r.tail())),
            a.clone(),
            Type::Str,
        ]);
        solver.unify(&expected, &found).unwrap_err();

        for ty in [&a, &b] {
            assert_eq!(solver.zonk(ty), *ty);
        }
        for row in [&r, &s] {
            assert_eq!(solver.zonk_row(row), *row);
        }
        solver.unify_rows(&r, &closed([WRITE])).unwrap();
        solver.unify_rows(&s, &EffectRow::pure()).unwrap();
    }

    #[test]
    fn handlers_unify_part_by_part() {
        let handler = |handled: &[EffectDefId], residual: EffectRow| {
            Type::Handler(HandlerType {
                input: Box::new(Type::I64),
                output: Box::new(Type::I64),
                handled: handled.iter().copied().collect::<BTreeSet<_>>(),
                residual,
            })
        };
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver
            .unify(
                &handler(&[READ, WRITE], r.clone()),
                &handler(&[WRITE, READ], closed([PRINT])),
            )
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([PRINT]));

        let result = solver.unify(&handler(&[READ], r.clone()), &handler(&[WRITE], r));
        assert_eq!(
            difference(row_cause(result)),
            (
                part([READ], RowTail::Closed),
                part([WRITE], RowTail::Closed)
            )
        );
    }

    #[test]
    fn each_use_of_a_scheme_is_independent() {
        let (t, e) = (TypeParamId(0), RowParamId(0));
        let apply = Scheme {
            generics: Generics {
                types: vec![t],
                rows: vec![e],
            },
            ty: Type::function(vec![Type::Param(t)], Type::Param(t), row([], E)),
        };
        let at = |ty: Type, effects: EffectRow| Type::function(vec![ty.clone()], ty, effects);
        let mut solver = Solver::default();
        let (first, second) = (solver.instantiate(&apply), solver.instantiate(&apply));
        solver
            .unify(&first, &at(Type::I64, closed([PRINT])))
            .unwrap();
        solver
            .unify(&second, &at(Type::Str, closed([READ])))
            .unwrap();
        assert_eq!(solver.zonk(&first), at(Type::I64, closed([PRINT])));
    }

    // Row equality

    #[test]
    fn rows_unify_in_any_order() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver
            .unify_rows(&row([READ, PRINT], r.tail()), &closed([WRITE, PRINT, READ]))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([WRITE]));
    }

    #[test]
    fn two_open_rows_take_each_others_effects_and_stay_open() {
        let mut solver = Solver::default();
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        let (left, right) = (row([PRINT], r.tail()), row([READ], s.tail()));
        solver.unify_rows(&left, &right).unwrap();
        assert_eq!(solver.zonk_row(&left), solver.zonk_row(&right));
        solver
            .unify_rows(&left, &closed([PRINT, READ, WRITE]))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([READ, WRITE]));
        assert_eq!(solver.zonk_row(&s), closed([PRINT, WRITE]));
    }

    #[test]
    fn duplicate_effects_match_one_for_one() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver
            .unify_rows(&row([READ], r.tail()), &closed([READ, READ]))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([READ]));
        assert_eq!(
            difference(solver.unify_rows(&closed([READ, READ]), &closed([READ]))),
            (part([READ], RowTail::Closed), RowPart::default())
        );
    }

    #[test]
    fn unequal_closed_rows_name_the_missing_and_extra_effects() {
        let mut solver = Solver::default();
        let (expected, found) = (closed([PRINT, READ]), closed([PRINT, WRITE]));
        assert_eq!(
            solver.unify_rows(&expected, &found),
            Err(RowError::NotEqual {
                expected,
                found,
                missing: part([READ], RowTail::Closed),
                extra: part([WRITE], RowTail::Closed),
            })
        );
    }

    #[test]
    fn a_rigid_tail_equals_only_itself() {
        let mut solver = Solver::default();
        solver
            .unify_rows(&row([PRINT], E), &row([PRINT], E))
            .unwrap();
        assert_eq!(
            difference(solver.unify_rows(&row([], E), &row([], F))),
            (part([], E), part([], F))
        );
        assert_eq!(
            difference(solver.unify_rows(&row([PRINT], E), &closed([PRINT]))),
            (part([], E), RowPart::default())
        );
        let r = solver.fresh_row();
        solver.unify_rows(&r, &row([PRINT], E)).unwrap();
        assert_eq!(solver.zonk_row(&r), row([PRINT], E));
    }

    #[test]
    fn one_tail_cannot_have_two_different_heads() {
        let mut solver = Solver::default();
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        assert_eq!(
            difference(solver.unify_rows(&row([PRINT], r.tail()), &row([READ], r.tail()))),
            (
                part([PRINT], RowTail::Closed),
                part([READ], RowTail::Closed)
            )
        );

        // The shared tail is inside function types.
        let result = solver.unify(&thunk(r.clone()), &thunk(row([PRINT], r.tail())));
        assert_eq!(
            difference(row_cause(result)),
            (RowPart::default(), part([PRINT], RowTail::Closed))
        );

        // The shared tail appears only once r is solved in terms of s.
        solver.unify_rows(&r, &row([PRINT], s.tail())).unwrap();
        assert_eq!(
            difference(solver.unify_rows(&s, &row([READ], r.tail()))),
            (RowPart::default(), part([PRINT, READ], RowTail::Closed))
        );
    }

    // Row inclusion

    #[test]
    fn a_pure_callee_fits_every_ambient_row() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        for ambient in [closed([]), closed([PRINT]), row([READ], E), r.clone()] {
            solver.include_row(&EffectRow::pure(), &ambient).unwrap();
        }
        assert_eq!(solver.zonk_row(&r), r);
    }

    #[test]
    fn a_callee_effect_must_be_in_the_ambient_row() {
        let mut solver = Solver::default();
        solver
            .include_row(&closed([PRINT]), &closed([READ, PRINT]))
            .unwrap();
        let (callee, ambient) = (closed([PRINT, READ]), closed([PRINT]));
        assert_eq!(
            solver.include_row(&callee, &ambient),
            Err(RowError::NotIncluded {
                callee,
                ambient,
                missing: part([READ], RowTail::Closed),
            })
        );
        assert_eq!(
            missing(solver.include_row(&closed([READ, READ]), &row([READ], E))),
            part([READ], RowTail::Closed)
        );
    }

    #[test]
    fn a_rigid_tail_fits_under_the_extra_effects_of_a_handler() {
        let mut solver = Solver::default();
        let outer = row([PRINT], E);
        let body = outer.with_effects([READ]);
        solver.include_row(&row([], E), &body).unwrap();
        solver.include_row(&row([PRINT], E), &body).unwrap();
        assert_eq!(
            missing(solver.include_row(&row([WRITE], F), &body)),
            part([WRITE], F)
        );
        assert_eq!(
            missing(solver.include_row(&row([], E), &closed([PRINT]))),
            part([], E)
        );
    }

    #[test]
    fn an_inferred_ambient_row_collects_what_its_callees_need() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&closed([PRINT]), &ambient).unwrap();
        solver.include_row(&closed([READ, READ]), &ambient).unwrap();
        solver
            .include_row(&closed([PRINT, READ]), &ambient)
            .unwrap();
        solver
            .unify_rows(&ambient, &closed([PRINT, READ, READ]))
            .unwrap();
    }

    #[test]
    fn an_inferred_ambient_row_takes_a_rigid_tail_in_any_order() {
        for calls in [[row([], E), closed([PRINT])], [closed([PRINT]), row([], E)]] {
            let mut solver = Solver::default();
            let ambient = solver.fresh_row();
            for callee in &calls {
                solver.include_row(callee, &ambient).unwrap();
            }
            assert_eq!(solver.zonk_row(&ambient), row([PRINT], E));
        }
    }

    #[test]
    fn a_row_that_took_a_rigid_tail_keeps_it() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&row([], E), &ambient).unwrap();

        assert_eq!(
            missing(solver.include_row(&row([PRINT], F), &ambient)),
            part([], F)
        );
        assert_eq!(
            difference(solver.unify_rows(&ambient, &closed([PRINT]))),
            (part([], E), RowPart::default())
        );
        assert_eq!(
            missing(solver.include_row(&ambient, &closed([PRINT]))),
            part([], E)
        );

        let other = solver.fresh_row();
        solver.unify_rows(&other, &ambient).unwrap();
        solver.include_row(&other, &row([PRINT], E)).unwrap();
        assert_eq!(solver.zonk_row(&ambient), row([PRINT], E));
    }

    #[test]
    fn an_open_callee_row_becomes_the_rest_of_the_ambient_row() {
        let mut solver = Solver::default();
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        solver
            .include_row(&row([PRINT], r.tail()), &row([PRINT, READ], E))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), row([READ], E));

        let ambient = solver.fresh_row();
        solver
            .include_row(&row([PRINT], s.tail()), &ambient.with_effects([READ]))
            .unwrap();
        solver.unify_rows(&ambient, &closed([PRINT])).unwrap();
        assert_eq!(solver.zonk_row(&s), closed([READ]));
    }

    #[test]
    fn a_row_fits_inside_itself_with_more_effects_but_not_fewer() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver.include_row(&r, &r.with_effects([READ])).unwrap();
        assert_eq!(solver.zonk_row(&r), r);
        assert_eq!(
            missing(solver.include_row(&r.with_effects([READ]), &r)),
            part([READ], RowTail::Closed)
        );
    }

    // Checking positions

    #[test]
    fn a_function_may_have_fewer_effects_than_expected() {
        let mut solver = Solver::default();
        let (pure, printing) = (thunk(EffectRow::pure()), thunk(closed([PRINT])));
        solver.coerce(&printing, &pure).unwrap();
        solver.unify(&printing, &pure).unwrap_err();

        let result = solver.coerce(&pure, &printing);
        assert_eq!(missing(row_cause(result)), part([PRINT], RowTail::Closed));
    }

    #[test]
    fn effects_inside_a_type_must_match_exactly() {
        let mut solver = Solver::default();
        let (pure, printing) = (thunk(EffectRow::pure()), thunk(closed([PRINT])));
        let takes = |ty: &Type| Type::function(vec![ty.clone()], Type::Unit, EffectRow::pure());
        let returns = |ty: &Type| Type::function(vec![], ty.clone(), EffectRow::pure());
        for (expected, found) in [
            (takes(&printing), takes(&pure)),
            (takes(&pure), takes(&printing)),
            (returns(&printing), returns(&pure)),
            (Type::vec(printing.clone()), Type::vec(pure.clone())),
        ] {
            difference(row_cause(solver.coerce(&expected, &found)));
        }
    }

    #[test]
    fn coerce_solves_parameters_before_it_compares_effects() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        let calls = |callback: EffectRow, effects: EffectRow| {
            Type::function(vec![thunk(callback)], Type::Unit, effects)
        };
        solver
            .coerce(
                &calls(closed([PRINT]), closed([PRINT, READ])),
                &calls(r.clone(), r.clone()),
            )
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([PRINT]));
    }

    #[test]
    fn never_coerces_to_any_type_without_deciding_it() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        solver.coerce(&Type::Str, &Type::Never).unwrap();
        solver.coerce(&a, &Type::Never).unwrap();
        solver.coerce(&a, &Type::I64).unwrap();
        assert_eq!(solver.zonk(&a), Type::I64);
        assert_eq!(
            solver.coerce(&Type::Never, &Type::I64).unwrap_err().cause,
            mismatch(Type::Never, Type::I64)
        );
    }

    // Comparison with a brute-force search over small rows

    /// Counts of PRINT and READ, and a tail that is not a variable.
    type Ground = ([usize; 2], RowTail);

    fn small_rows(tails: &[RowTail]) -> Vec<EffectRow> {
        let heads: [&[EffectDefId]; 6] = [
            &[],
            &[PRINT],
            &[READ],
            &[PRINT, PRINT],
            &[PRINT, READ],
            &[READ, READ],
        ];
        tails
            .iter()
            .flat_map(|tail| heads.map(|head| EffectRow::new(head.iter().copied(), *tail)))
            .collect()
    }

    fn ground(row: &EffectRow, variables: &dyn Fn(RowVarId) -> Ground) -> Ground {
        let count = |effect| row.effects().iter().filter(|e| **e == effect).count();
        let ([print, read], tail) = match row.tail() {
            RowTail::Var(var) => variables(var),
            tail => ([0, 0], tail),
        };
        ([print + count(PRINT), read + count(READ)], tail)
    }

    fn fits((callee, callee_tail): Ground, (ambient, ambient_tail): Ground) -> bool {
        callee[0] <= ambient[0]
            && callee[1] <= ambient[1]
            && (callee_tail == RowTail::Closed || callee_tail == ambient_tail)
    }

    #[test]
    fn rows_solve_exactly_when_a_brute_force_search_finds_a_solution() {
        let mut setup = Solver::default();
        let (r, s) = (setup.fresh_row().tail(), setup.fresh_row().tail());
        let rows = small_rows(&[RowTail::Closed, E, F, r, s]);
        let mut grounds: Vec<Ground> = vec![];
        for tail in [RowTail::Closed, E, F] {
            for print in 0..=2 {
                grounds.extend((0..=2).map(|read| ([print, read], tail)));
            }
        }

        type Rule = fn(&mut Solver, &EffectRow, &EffectRow) -> Result<(), RowError>;
        type Holds = fn(Ground, Ground) -> bool;
        let rules: [(Rule, Holds); 2] = [
            (Solver::unify_rows, |left, right| left == right),
            (Solver::include_row, fits),
        ];
        for (rule, holds) in rules {
            for left in &rows {
                for right in &rows {
                    let solvable = grounds.iter().any(|for_r| {
                        grounds.iter().any(|for_s| {
                            let pick = |var| {
                                if RowTail::Var(var) == r {
                                    *for_r
                                } else {
                                    *for_s
                                }
                            };
                            holds(ground(left, &pick), ground(right, &pick))
                        })
                    });
                    let mut solver = setup.clone();
                    let result = rule(&mut solver, left, right);
                    assert_eq!(
                        result.is_ok(),
                        solvable,
                        "{left:?} and {right:?}: {result:?}"
                    );
                    if result.is_ok() {
                        let (left, right) = (solver.zonk_row(left), solver.zonk_row(right));
                        for unsolved in &grounds {
                            let pick = |_| *unsolved;
                            assert!(
                                holds(ground(&left, &pick), ground(&right, &pick)),
                                "{left:?} and {right:?} with {unsolved:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn callee_order_does_not_change_an_inferred_ambient_row() {
        let callees = small_rows(&[RowTail::Closed, E, F]);
        let none = |_| unreachable!("callees are closed or rigid");
        for a in &callees {
            for b in &callees {
                for c in &callees {
                    let mut solver = Solver::default();
                    let ambient = solver.fresh_row();
                    let accepted = [a, b, c]
                        .iter()
                        .all(|callee| solver.include_row(callee, &ambient).is_ok());

                    let grounds = [a, b, c].map(|callee| ground(callee, &none));
                    let most = |index: usize| {
                        grounds
                            .map(|(counts, _)| counts[index])
                            .into_iter()
                            .max()
                            .unwrap()
                    };
                    let tails: Vec<RowTail> = [E, F]
                        .into_iter()
                        .filter(|param| grounds.iter().any(|(_, tail)| tail == param))
                        .collect();
                    assert_eq!(accepted, tails.len() < 2, "{a:?}, {b:?}, {c:?}");
                    if accepted {
                        let solved = solver.zonk_row(&ambient);
                        let (counts, tail) = ground(&solved, &|_| ([0, 0], RowTail::Closed));
                        assert_eq!(counts, [most(0), most(1)]);
                        assert_eq!(tail, tails.first().copied().unwrap_or(RowTail::Closed));
                    }
                }
            }
        }
    }
}
