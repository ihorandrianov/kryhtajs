//! How the checker words what it reports.

use super::context::{Function, FunctionKind, HandlePart, Reason, ReasonKind};
use super::diagnostics::{Code, Diagnostic};
use super::effect::{Fork, OneOf, RefusedEffects};
use super::scope::UnknownName;
use super::unify::{Cause, MAX_TYPE_DEPTH, MAX_TYPE_SIZE, RowError, RowPart, UnifyError};
use super::{Checker, Unknown, UnknownOrigin};
use crate::ast::{Block, Expr, ExprId, Stmt, StmtId};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::type_table::RecordId;
use crate::types::{EffectDefId, HandlerType, Names, RowParamId, RowTail, Type};

impl Checker<'_> {
    pub(super) fn report(&mut self, diagnostic: Diagnostic) {
        self.diagnostics.push(diagnostic);
    }

    pub(super) fn names(&self) -> Names<'_> {
        Names {
            declarations: &self.session.declarations,
            strings: self.strings,
        }
    }

    pub(super) fn show(&self, ty: &Type) -> String {
        self.names().of(&self.solver.zonk(ty)).to_string()
    }

    /// Reports a type that is too large. One report is enough: what is built from
    /// that type is too large as well.
    pub(super) fn report_too_large(&mut self, span: Span) {
        let is_too_large = |diagnostic: &Diagnostic| diagnostic.code == Code::TooLarge;
        if self.diagnostics.iter().any(is_too_large) {
            return;
        }
        self.report(
            Diagnostic::new(
                Code::TooLarge,
                "a type is too large",
                span,
                format!(
                    "a type has at most {MAX_TYPE_SIZE} parts, inside of each other at most \
                     {MAX_TYPE_DEPTH} deep"
                ),
            )
            .with_help("a `struct` or `enum` counts as one part, however much is in it"),
        );
    }

    /// The expression that gives `id` its value: the last one of a block.
    pub(super) fn value_of(&self, id: ExprId) -> ExprId {
        let mut id = id;
        while let Expr::Block(Block {
            value: Some(value), ..
        }) = self.expr(id)
        {
            id = value;
        }
        id
    }

    pub(super) fn report_mismatch(
        &mut self,
        id: ExprId,
        error: &UnifyError,
        reason: Option<Reason>,
    ) {
        let value = self.value_of(id);
        let help = match (self.expr(value), &error.expected, &error.found) {
            (Expr::Int(number), Type::F64, Type::I64) => Some(format!("write `{number}.0`")),
            (_, Type::F64, Type::I64) => Some("convert it with `as f64`".to_string()),
            (_, Type::I64, Type::F64) => Some("convert it with `as i64`".to_string()),
            _ => None,
        };
        self.report_mismatch_at(self.span(value), error, reason, help);
    }

    pub(super) fn report_mismatch_at(
        &mut self,
        span: Span,
        error: &UnifyError,
        reason: Option<Reason>,
        help: Option<String>,
    ) {
        if error.cause == Cause::TooLarge {
            self.report_too_large(span);
            return self.poison(&error.found);
        }
        let names = self.names();
        let expected = names.of(&error.expected).to_string();
        let found = names.of(&error.found).to_string();
        let mut diagnostic = match &error.cause {
            Cause::Infinite { .. } => Diagnostic::new(
                Code::InfiniteType,
                "a type cannot contain itself",
                span,
                "this needs a type that contains itself",
            ),
            // Two parameters can have one name.
            _ if expected == found => Diagnostic::new(
                Code::TypeMismatch,
                "mismatched types",
                span,
                format!("expected `{expected}`, found another `{found}`"),
            ),
            _ => Diagnostic::new(
                Code::TypeMismatch,
                "mismatched types",
                span,
                format!("expected `{expected}`, found `{found}`"),
            ),
        };
        if let Some(Reason { span, kind }) = reason
            && let Some(text) = explain(kind)
        {
            diagnostic = diagnostic.with_label(span, text);
        }
        if let Some(help) = help.or_else(|| self.mismatch_help(error, reason)) {
            diagnostic = diagnostic.with_help(help);
        }
        self.report(diagnostic);
        // What the wrong value left open is part of this mistake.
        if let Cause::Infinite { var, .. } = &error.cause {
            self.poison(&Type::Var(*var));
        }
        self.poison(&error.found);
    }

    fn mismatch_help(&self, error: &UnifyError, reason: Option<Reason>) -> Option<String> {
        let kind = reason.map(|reason| reason.kind);
        let found = self.names().of(&error.found).to_string();
        if let Cause::Row(RowError::NotIncluded { missing, .. }) = &error.cause
            && matches!(
                kind,
                Some(
                    ReasonKind::Annotation
                        | ReasonKind::Return
                        | ReasonKind::Parameter
                        | ReasonKind::Field
                )
            )
        {
            let missing = list(&self.effect_names(&missing.effects, missing.param));
            return Some(format!(
                "the function performs {missing}, so the expected type must be `{found}`"
            ));
        }
        match kind? {
            ReasonKind::NoReturn => Some(format!("declare the return type with `-> {found}`")),
            ReasonKind::Statement => {
                Some("write a `;` after the block to drop its value".to_string())
            }
            _ => None,
        }
    }

    /// The help for a block without a value whose last statement had the value
    /// that is missing.
    pub(super) fn dropped_value(&self, last: Option<&StmtId>, wanted: &Type) -> Option<String> {
        let Stmt::Expr(expr) = self.stmt(*last?) else {
            return None;
        };
        let dropped = self.solver.zonk(self.types.of(expr)?);
        (dropped == self.solver.zonk(wanted))
            .then(|| "remove the last `;` to give the block that value".to_string())
    }

    pub(super) fn unknown_name(&self, name: StrId, span: Span, found: &UnknownName) -> Diagnostic {
        let text = self.text(name);
        let unknown = format!("unknown name `{text}`");
        match found.later {
            Some(later) if later.start > span.start => Diagnostic::new(
                Code::UnknownName,
                unknown,
                span,
                format!("`{text}` is declared later"),
            )
            .with_label(later, "declared here")
            .with_help("move the declaration up"),
            // The name can be the one that the `let` around `span` declares.
            _ => {
                let mut diagnostic =
                    Diagnostic::new(Code::UnknownName, unknown.clone(), span, unknown);
                if let Some(variant) = self.session.types.variants_named(name).next() {
                    let path = self.record_name(RecordId::Variant(variant));
                    diagnostic = diagnostic.with_help(format!("write `{path}`"));
                }
                diagnostic
            }
        }
    }

    pub(super) fn report_unknown_effect(&mut self, name: StrId, span: Span) {
        let unknown = format!("unknown effect `{}`", self.text(name));
        self.report(Diagnostic::new(
            Code::UnknownEffect,
            unknown.clone(),
            span,
            unknown,
        ));
    }

    pub(super) fn report_unknown(&mut self, unknown: &Unknown) {
        let (label, help) = match unknown.origin {
            UnknownOrigin::Elements => (
                "cannot tell the type of the elements".to_string(),
                "write the type, as in `let xs: Vec<i64> = [];`".to_string(),
            ),
            UnknownOrigin::Entries => (
                "cannot tell the types of the keys and the values".to_string(),
                "write the type, as in `let m: Map<str, i64> = Map::new();`".to_string(),
            ),
            UnknownOrigin::Parameter(name) => {
                let name = self.text(name);
                (
                    format!("cannot tell the type of `{name}`"),
                    format!("write the type, as in `|{name}: i64|`"),
                )
            }
            UnknownOrigin::Handler => (
                "cannot tell what this handler takes and returns".to_string(),
                "write its type, as in `let h: Handler<i64, i64, {Get}, {}> = ..`".to_string(),
            ),
            UnknownOrigin::Generic(name) if name == self.session.unnamed => (
                "cannot tell the full type of this".to_string(),
                "bind it with `let` and write its type".to_string(),
            ),
            UnknownOrigin::Generic(name) => (
                format!("cannot tell what `{}` is", self.text(name)),
                "bind the result with `let` and write its type".to_string(),
            ),
        };
        self.report(
            Diagnostic::new(
                Code::AnnotationNeeded,
                "a type annotation is needed",
                unknown.span,
                label,
            )
            .with_help(help),
        );
    }

    pub(super) fn report_unknown_operand(&mut self, span: Span) {
        self.report(
            Diagnostic::new(
                Code::AnnotationNeeded,
                "a type annotation is needed",
                span,
                "cannot tell the type of this operand",
            )
            .with_help("write its type where it is declared, as in `|a: i64, b: i64|`"),
        );
    }

    /// For a method or an index on a value whose type is not known.
    pub(super) fn report_unknown_receiver(&mut self, receiver: ExprId, ty: &Type) {
        self.report(
            Diagnostic::new(
                Code::AnnotationNeeded,
                "a type annotation is needed",
                self.span(receiver),
                "the type must be known here",
            )
            .with_help("write its type where it is declared"),
        );
        self.poison(ty);
    }

    pub(super) fn effect_names(
        &self,
        effects: &[EffectDefId],
        param: Option<RowParamId>,
    ) -> Vec<String> {
        let names = self.names();
        effects
            .iter()
            .map(|effect| format!("`{}`", names.of(effect)))
            .chain(param.map(|param| {
                let name = self.session.declarations.row_param_name(param);
                format!("`..{}`", self.text(name))
            }))
            .collect()
    }

    /// Reports effects that the program performs at `span` outside of a handler.
    pub(super) fn report_unhandled(&mut self, effects: &[EffectDefId], span: Span) {
        let shown = list(&self.effect_names(effects, None));
        let (plural, them) = if effects.len() == 1 {
            ("", "it")
        } else {
            ("s", "them")
        };
        let clauses: Vec<String> = effects
            .iter()
            .map(|effect| format!("{} -> ..", self.clause_head(*effect)))
            .collect();
        self.report(
            Diagnostic::new(
                Code::UnhandledEffect,
                format!("unhandled effect{plural} {shown}"),
                span,
                format!("this performs {shown}, and nothing handles {them}"),
            )
            .with_help(format!(
                "handle {them}, as in `handle {{ .. }} with {{ {} }}`",
                clauses.join(", ")
            )),
        );
    }

    /// Reports what a fiber performs at `span` and the runtime cannot handle.
    pub(super) fn report_fiber_effect(&mut self, fork: &Fork, one: OneOf, span: Span) {
        let (shown, why, help) = match one {
            OneOf::Effect(effect) => (
                self.effect_names(&[effect], None),
                "and nothing in it handles it",
                "a `handle` around the `Fork` does not count, so write the `handle` inside of the \
                 function",
            ),
            OneOf::Param(param) => (
                self.effect_names(&[], Some(param)),
                "which may need a `handle`",
                "write the effects out, as in `fn() -> i64 / {Print}`",
            ),
        };
        let shown = list(&shown);
        let mut diagnostic = Diagnostic::new(
            Code::UnhandledEffect,
            format!("a fiber cannot perform {shown}"),
            span,
            format!("the fiber performs {shown}, {why}"),
        );
        if span != fork.name {
            diagnostic = diagnostic.with_label(fork.name, "the fiber starts here");
        }
        self.report(diagnostic.with_help(help));
    }

    /// `Ask!(_, resume)`, how a clause for `effect` starts.
    pub(super) fn clause_head(&self, effect: EffectDefId) -> String {
        let def = self.session.declarations.effect_def(effect);
        let signature = def
            .handler_signature()
            .expect("the program can handle this effect");
        let mut params = vec!["_"; signature.params.len()];
        if signature.ret != Type::Never {
            params.push("resume");
        }
        format!("{}!({})", self.text(def.name), params.join(", "))
    }

    /// Reports the effects that `function` performs at `span` and may not.
    pub(super) fn report_missing_effects(
        &mut self,
        missing: &RowPart,
        function: &Function,
        span: Span,
        refused: &mut RefusedEffects,
    ) {
        let new = refused.add(missing);
        if new.is_empty() {
            return;
        }
        let RowPart { effects, param } = new;

        let shown = self.effect_names(&effects, param);
        let plural = if shown.len() == 1 { "" } else { "s" };
        let shown = list(&shown);
        let missing = |label: String| {
            let message = format!("missing effect{plural} {shown}");
            Diagnostic::new(Code::MissingEffect, message, span, label)
        };
        let ambient = self.solver.resolve_row(&function.ambient);
        let diagnostic = match (function.kind, ambient.tail()) {
            // An open row takes every effect, but only one parameter.
            (_, RowTail::Var(_)) => {
                let RowTail::Param(own) = self.solver.zonk_row(&ambient).tail() else {
                    unreachable!("an open row refuses only a second parameter");
                };
                let own = list(&self.effect_names(&[], Some(own)));
                missing(format!(
                    "this closure already performs {own}, and a row has one such part"
                ))
            }
            (FunctionKind::Fn(name), _) => {
                let text = self.text(name.id);
                missing(format!("`{text}` does not declare {shown}"))
                    .with_label(name.span, "declared here")
            }
            (FunctionKind::Closure(reason), _) => {
                let diagnostic = missing(format!("this closure must not perform {shown}"));
                self.with_reason(diagnostic, reason)
            }
        };
        refused.reports.push(self.diagnostics.len());
        self.report(diagnostic);
    }

    /// Reports what `part` of a `handle` performs at `span` although a function
    /// that `resume` is used as does not.
    pub(super) fn report_missing_in_handle(
        &mut self,
        missing: &RowPart,
        part: &HandlePart,
        span: Span,
        refused: &mut RefusedEffects,
    ) {
        let missing = refused.add(missing);
        if missing.is_empty() {
            return;
        }
        let shown = self.effect_names(&missing.effects, missing.param);
        let plural = if shown.len() == 1 { "" } else { "s" };
        let shown = list(&shown);
        let report = |label: String| {
            let message = format!("missing effect{plural} {shown}");
            Diagnostic::new(Code::MissingEffect, message, span, label)
        };
        let diagnostic = match self.expr(part.handle) {
            Expr::HandleWith { handler, .. } => {
                let mut diagnostic = report(format!("the handler does not allow {shown} here"));
                let ty = self.types.of(handler).map(|ty| self.solver.zonk(ty));
                if let Some(Type::Handler(ty)) = ty {
                    let names = self.names();
                    let found = names.of(&Type::Handler(ty.clone())).to_string();
                    diagnostic =
                        diagnostic.with_label(self.span(handler), format!("this is a `{found}`"));
                    if let Some(residual) = missing.added_to(&ty.residual) {
                        let wanted = Type::Handler(HandlerType { residual, ..ty });
                        diagnostic = diagnostic.with_help(format!(
                            "`resume` runs this body, so the type of the handler must be `{}`",
                            names.of(&wanted)
                        ));
                    }
                }
                diagnostic
            }
            Expr::Handler { .. } => {
                let diagnostic = report(format!("this handler must not perform {shown}"));
                self.with_reason(diagnostic, part.reason)
            }
            _ => {
                let allowed = self.solver.zonk_row(&part.rest);
                let allowed = self.names().of(&allowed).to_string();
                report(format!(
                    "`resume` is used as a function that does not perform {shown}"
                ))
                .with_help(format!(
                    "`resume` performs what the `handle` performs, but its type here says `{allowed}`"
                ))
            }
        };
        self.report(diagnostic);
    }

    fn with_reason(&self, diagnostic: Diagnostic, reason: Option<Reason>) -> Diagnostic {
        match reason.and_then(|reason| Some((reason.span, explain(reason.kind)?))) {
            Some((span, text)) => diagnostic.with_label(span, text),
            None => diagnostic,
        }
    }
}

/// What a label at the reason of an expected type says.
fn explain(kind: ReasonKind) -> Option<&'static str> {
    Some(match kind {
        ReasonKind::Annotation => "expected because of this type",
        ReasonKind::Return => "expected because of this return type",
        ReasonKind::NoReturn => "expected because this function declares no return type",
        ReasonKind::Parameter => "expected because of this parameter",
        ReasonKind::Variable => "expected because of this variable",
        ReasonKind::Field => "expected because of this field",
        ReasonKind::SameAs => "expected because of this value",
        ReasonKind::NoElse => "expected because this `if` has no `else`",
        ReasonKind::Handler => "expected because of this handler",
        ReasonKind::LoopBody => "expected because the body of a loop has no value",
        ReasonKind::Statement => return None,
    })
}

/// "1 argument", "2 arguments"
pub(super) fn count(number: usize, noun: &str) -> String {
    let plural = if number == 1 { "" } else { "s" };
    format!("{number} {noun}{plural}")
}

/// "a", "a and b", "a, b and c"
pub(super) fn list(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [only] => only.clone(),
        [first @ .., last] => format!("{} and {last}", first.join(", ")),
    }
}
