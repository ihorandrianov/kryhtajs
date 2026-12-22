//! `match` and its patterns.

use std::collections::HashMap;

use super::Checker;
use super::context::Expected;
use super::diagnostics::{Code, Diagnostic};
use super::exhaustiveness::{self, Arm, Literal, check_match};
use super::expr::Join;
use super::report::list;
use super::scope::{Binding, BindingKind};
use crate::ast::{Expr, ExprId, MatchArm, Pattern, PatternId};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::types::{Scheme, Type};

/// The names that one pattern binds so far.
type Bound = HashMap<StrId, Span>;

impl Checker<'_> {
    pub(super) fn match_on(
        &mut self,
        scrutinee: ExprId,
        arms: &[MatchArm],
        expected: Option<&Expected>,
    ) -> Type {
        let subject = self.infer(scrutinee);
        let mut join = Join::new(expected);
        let mut all_leave = true;
        // `None` once a pattern does not fit. The others are then no base for
        // saying what is missing.
        let mut checked = Some(vec![]);
        for arm in arms {
            let ((), leaves) = self.branch(|checker| {
                checker.scopes.push(checker.depth());
                let pattern = checker.pattern(arm.pattern, &subject, &mut Bound::new());
                if let Some(guard) = arm.guard {
                    checker.check(guard, &Expected::plain(Type::Bool));
                }
                checker.join(&mut join, arm.body);
                checker.scopes.pop();
                match (pattern, &mut checked) {
                    (Some(pattern), Some(arms)) => arms.push(Arm {
                        pattern,
                        guarded: arm.guard.is_some(),
                    }),
                    _ => checked = None,
                }
            });
            all_leave &= leaves;
        }
        self.body_mut().diverges |= all_leave;

        let subject = self.solver.zonk(&subject);
        if !super::contains_error(&subject)
            && subject != Type::Never
            && let Some(checked) = checked
        {
            self.check_coverage(scrutinee, arms, &checked);
        }
        self.joined(join)
    }

    fn check_coverage(&mut self, scrutinee: ExprId, arms: &[MatchArm], checked: &[Arm]) {
        let report = check_match(&self.session.declarations, checked);
        if !report.missing.is_empty() {
            let missing: Vec<String> = report
                .missing
                .iter()
                .map(|pattern| format!("`{}`", self.names().of(pattern)))
                .collect();
            let verb = if missing.len() == 1 { "is" } else { "are" };
            self.report(
                Diagnostic::new(
                    Code::MissingPattern,
                    "this `match` does not cover every value",
                    self.span(scrutinee),
                    format!("{} {verb} not covered", list(&missing)),
                )
                .with_help("add an arm for it, or an arm `_ => ..` for all the rest"),
            );
        }
        for index in report.unreachable {
            self.report(Diagnostic::new(
                Code::UnreachableArm,
                "unreachable arm",
                self.surface.pattern(arms[index.0].pattern),
                "the arms above match every value that this one does",
            ));
        }
    }

    /// Checks a pattern against values of type `subject` and declares its names.
    /// Returns `None` if it does not fit.
    fn pattern(
        &mut self,
        id: PatternId,
        subject: &Type,
        bound: &mut Bound,
    ) -> Option<exhaustiveness::Pattern> {
        let span = self.surface.pattern(id);
        let pattern = self
            .arena
            .get_pattern(id)
            .expect("the parser allocates every id that it hands out");
        match pattern {
            Pattern::Wildcard => Some(exhaustiveness::Pattern::Wildcard),
            Pattern::Var(name) => {
                self.bind(name, span, subject, bound);
                Some(exhaustiveness::Pattern::Wildcard)
            }
            Pattern::Literal(literal) => {
                let ty = self.infer(literal);
                self.fit_pattern(span, subject, &ty).then(|| {
                    exhaustiveness::Pattern::Literal(match self.expr(literal) {
                        Expr::Unit => Literal::Unit,
                        Expr::Bool(value) => Literal::Bool(value),
                        Expr::Int(value) => Literal::I64(value),
                        Expr::Float(value) => Literal::F64(value),
                        Expr::String(value) => Literal::Str(value),
                        other => unreachable!("the parser puts no {other:?} in a pattern"),
                    })
                })
            }
            Pattern::Tuple {
                elems_start,
                elems_count,
            } => {
                let elems = self.arena.get_pattern_list(elems_start, elems_count);
                let items = elems.iter().map(|_| self.solver.fresh_type()).collect();
                let tuple = Type::Tuple(items);
                let fits = self.fit_pattern(span, subject, &tuple);
                let Type::Tuple(items) = tuple else {
                    unreachable!("made above");
                };
                let elems = self.elements(elems, |index| items[index].clone(), fits, bound)?;
                Some(exhaustiveness::Pattern::Tuple(elems))
            }
            Pattern::Array {
                elems_start,
                elems_count,
            } => {
                let elems = self.arena.get_pattern_list(elems_start, elems_count);
                let item = self.solver.fresh_type();
                let fits = self.fit_pattern(span, subject, &Type::vec(item.clone()));
                let elems = self.elements(elems, |_| item.clone(), fits, bound)?;
                Some(exhaustiveness::Pattern::Array(elems))
            }
            Pattern::Object {
                fields_start,
                fields_count,
            } => {
                if self.solver.resolve(subject) != Type::Error {
                    self.unsupported(span, "object patterns are");
                }
                for field in self
                    .arena
                    .get_pattern_field_list(fields_start, fields_count)
                {
                    self.pattern(field.pattern, &Type::Error, bound);
                }
                None
            }
            Pattern::Struct {
                fields_start,
                fields_count,
                ..
            } => {
                self.unsupported(span, "struct patterns are");
                for field in self
                    .arena
                    .get_pattern_field_list(fields_start, fields_count)
                {
                    self.pattern(field.pattern, &Type::Error, bound);
                }
                None
            }
            Pattern::Variant {
                elems_start,
                elems_count,
                ..
            } => {
                self.unsupported(span, "enum patterns are");
                let elems = self.arena.get_pattern_list(elems_start, elems_count);
                self.elements(elems, |_| Type::Error, false, bound);
                None
            }
        }
    }

    /// Checks every element, so that all their names are declared. `None` if one
    /// of them or the whole does not fit.
    fn elements(
        &mut self,
        elems: &[PatternId],
        ty: impl Fn(usize) -> Type,
        fits: bool,
        bound: &mut Bound,
    ) -> Option<Vec<exhaustiveness::Pattern>> {
        let checked: Vec<_> = elems
            .iter()
            .enumerate()
            .map(|(index, elem)| {
                let ty = if fits { ty(index) } else { Type::Error };
                self.pattern(*elem, &ty, bound)
            })
            .collect();
        checked
            .into_iter()
            .collect::<Option<Vec<_>>>()
            .filter(|_| fits)
    }

    /// Whether a pattern of type `found` can match values of type `subject`.
    fn fit_pattern(&mut self, span: Span, subject: &Type, found: &Type) -> bool {
        // No value reaches the pattern, or a mistake is reported already.
        if matches!(self.solver.resolve(subject), Type::Never | Type::Error) {
            return false;
        }
        match self.solver.unify(subject, found) {
            Ok(()) => true,
            Err(error) => {
                self.report_mismatch_at(span, &error, None, None);
                false
            }
        }
    }

    fn bind(&mut self, name: StrId, span: Span, ty: &Type, bound: &mut Bound) {
        if let Some(first) = bound.get(&name) {
            let text = self.text(name);
            self.report(
                Diagnostic::new(
                    Code::DuplicateInPattern,
                    format!("a pattern binds `{text}` twice"),
                    span,
                    format!("this pattern already binds `{text}`"),
                )
                .with_label(*first, "first bound here"),
            );
            return;
        }
        bound.insert(name, span);
        let scheme = Scheme::monomorphic(ty.clone());
        self.scopes
            .declare(name, Binding::new(scheme, BindingKind::Local, span));
    }
}
