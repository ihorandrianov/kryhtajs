//! `match` and its patterns.

use std::collections::HashMap;

use super::context::Expected;
use super::diagnostics::{Code, Diagnostic};
use super::exhaustiveness::{self, Arm, Literal, MAX_WITNESSES, check_match};
use super::expr::Join;
use super::nominal::{FieldNames, VariantUse};
use super::report::{count as counted, list};
use super::scope::{Binding, BindingKind};
use super::{Checker, contains_error};
use crate::ast::{Expr, ExprId, MatchArm, Pattern, PatternId};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::surface::Name;
use crate::type_table::{PayloadShape, RecordId, VariantId};
use crate::types::{Scheme, Type, VariantIndex};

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
                checker.scopes.push();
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
        if !contains_error(&subject)
            && subject != Type::Never
            && let Some(checked) = checked
        {
            if arms.is_empty() {
                self.check_no_arms(scrutinee, &subject);
            } else {
                self.check_coverage(scrutinee, arms, &checked);
            }
        }
        self.joined(join)
    }

    /// `match x {}` covers every value of an enum without variants.
    fn check_no_arms(&mut self, scrutinee: ExprId, subject: &Type) {
        let missing = match subject {
            Type::Var(_) => return self.report_unknown_receiver(scrutinee, subject),
            Type::Nominal(def, _) => self.session.types.variants(*def).map(|variants| {
                let all = variants.iter().zip(0..).map(|(variant, index)| {
                    let any = vec![exhaustiveness::Pattern::Wildcard; variant.payload.len()];
                    exhaustiveness::Pattern::Variant(*def, VariantIndex(index), any)
                });
                all.take(MAX_WITNESSES).collect()
            }),
            _ => None,
        };
        self.report_missing(
            scrutinee,
            &missing.unwrap_or_else(|| vec![exhaustiveness::Pattern::Wildcard]),
        );
    }

    fn report_missing(&mut self, scrutinee: ExprId, missing: &[exhaustiveness::Pattern]) {
        if !missing.is_empty() {
            let missing: Vec<String> = missing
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
    }

    fn check_coverage(&mut self, scrutinee: ExprId, arms: &[MatchArm], checked: &[Arm]) {
        let Ok(report) = check_match(&self.session.declarations, checked) else {
            return self.report(
                Diagnostic::new(
                    Code::TooLarge,
                    "a `match` is too large",
                    self.span(scrutinee),
                    "the patterns of this `match` have too many combinations",
                )
                .with_help("match one part first, and the others in its arms"),
            );
        };
        self.report_missing(scrutinee, &report.missing);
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
                match self.variant_called(name, subject) {
                    Some(variant) => {
                        self.report_bound_variant(variant, name, span);
                        None
                    }
                    None => Some(exhaustiveness::Pattern::Wildcard),
                }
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
            Pattern::Struct {
                scope,
                name,
                fields_start,
                fields_count,
                rest,
            } => {
                let given: Vec<Name> = self
                    .arena
                    .get_pattern_field_list(fields_start, fields_count)
                    .iter()
                    .zip(fields_start..)
                    .map(|(field, index)| Name {
                        id: field.key,
                        span: self.surface.pattern_key(index),
                    })
                    .collect();
                let head = self.surface.pattern_head(id);
                let name = Name {
                    id: name,
                    span: head.name,
                };
                let record = match scope {
                    None => self.find_struct(name).map(RecordId::Struct),
                    Some(scope) => self
                        .find_variant(scope, name, head.path)
                        .and_then(|variant| self.fields_variant(variant, span)),
                };
                let (slots, all_fit) = match record {
                    Some(record) => {
                        let names = FieldNames::Pattern { rest };
                        let found = self.field_slots(record, &given, span, names);
                        (found.slots, found.all_fit)
                    }
                    None => (vec![None; given.len()], false),
                };
                let types = record.and_then(|record| self.fit_record(span, subject, record));
                let mut columns =
                    vec![exhaustiveness::Pattern::Wildcard; types.as_ref().map_or(0, Vec::len)];
                let mut fits = all_fit && types.is_some();
                let fields = self
                    .arena
                    .get_pattern_field_list(fields_start, fields_count);
                for (field, slot) in fields.iter().zip(slots) {
                    let place = slot.zip(types.as_ref());
                    let ty = place.map_or(Type::Error, |(slot, types)| types[slot].clone());
                    match (self.pattern(field.pattern, &ty, bound), place) {
                        (Some(pattern), Some((slot, _))) => columns[slot] = pattern,
                        _ => fits = false,
                    }
                }
                record
                    .filter(|_| fits)
                    .map(|record| built_by(record, columns))
            }
            Pattern::Variant {
                scope,
                name,
                elems_start,
                elems_count,
            } => {
                let elems = self.arena.get_pattern_list(elems_start, elems_count);
                let head = self.surface.pattern_head(id);
                let name = Name {
                    id: name,
                    span: head.name,
                };
                let record = self
                    .find_variant(scope, name, head.path)
                    .and_then(|variant| self.tuple_variant(variant, elems.len(), span));
                let types = record.and_then(|record| self.fit_record(span, subject, record));
                let fits = types.is_some();
                let types = types.unwrap_or_default();
                let elems = self.elements(elems, |index| types[index].clone(), fits, bound)?;
                record.map(|record| built_by(record, elems))
            }
        }
    }

    /// The types of the parts of `record` in values of type `subject`. Reports
    /// it if there are no such values.
    fn fit_record(&mut self, span: Span, subject: &Type, record: RecordId) -> Option<Vec<Type>> {
        let args = self.open_args(record.def());
        let ty = Type::Nominal(record.def(), args.clone());
        self.fit_pattern(span, subject, &ty)
            .then(|| self.parts(record, &args))
    }

    /// `variant`, if it has named fields as the pattern at `span` says.
    fn fields_variant(&mut self, variant: VariantId, span: Span) -> Option<RecordId> {
        if let PayloadShape::Struct(_) = self.payload_shape(variant) {
            return Some(RecordId::Variant(variant));
        }
        self.report_variant_form(variant, span, VariantUse::Pattern);
        None
    }

    /// `variant`, if it holds `count` values without names as the pattern at
    /// `span` says.
    fn tuple_variant(&mut self, variant: VariantId, count: usize, span: Span) -> Option<RecordId> {
        let record = RecordId::Variant(variant);
        match (self.payload_shape(variant), count) {
            (PayloadShape::Unit, 0) => Some(record),
            (PayloadShape::Tuple(size), 1..) => {
                let size = *size as usize;
                if size == count {
                    return Some(record);
                }
                let name = self.record_name(record);
                self.report(Diagnostic::new(
                    Code::VariantPatternArity,
                    "wrong number of values in a pattern",
                    span,
                    format!("`{name}` holds {}, got {count}", counted(size, "value")),
                ));
                None
            }
            _ => {
                self.report_variant_form(variant, span, VariantUse::Pattern);
                None
            }
        }
    }

    /// A variant with the name that a pattern binds. The enum that is matched
    /// goes before others.
    fn variant_called(&self, name: StrId, subject: &Type) -> Option<VariantId> {
        let types = &self.session.types;
        let matched = match self.solver.resolve(subject) {
            Type::Nominal(def, _) => types.find_variant(def, name),
            _ => None,
        };
        matched.or_else(|| types.variants_named(name).next())
    }

    fn report_bound_variant(&mut self, variant: VariantId, name: StrId, span: Span) {
        let text = self.text(name);
        let path = self.record_name(RecordId::Variant(variant));
        self.report(
            Diagnostic::new(
                Code::VariantAsBinding,
                format!("`{text}` names a variant, but this pattern binds it"),
                span,
                "this matches every value",
            )
            .with_help(format!(
                "write `{path}` to match the variant, or pick another name"
            )),
        );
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

fn built_by(record: RecordId, parts: Vec<exhaustiveness::Pattern>) -> exhaustiveness::Pattern {
    match record {
        RecordId::Struct(def) => exhaustiveness::Pattern::Struct(def, parts),
        RecordId::Variant(id) => exhaustiveness::Pattern::Variant(id.def, id.index, parts),
    }
}
