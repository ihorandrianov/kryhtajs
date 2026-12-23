//! `handle` and the clauses of a handler.
//!
//! The body and the clauses run under one new row besides the effects that the
//! body can leave to the clauses. `resume` has that row too. It runs the rest of
//! the body, and the clauses for what that performs, so it performs whatever
//! they do. A program can store it and call it after the `handle` has ended, so
//! a row that says less would hide an effect.

use std::collections::BTreeSet;
use std::rc::Rc;

use super::context::{Body, Expected, HandlePart, Owner, Reason, ReasonKind};
use super::diagnostics::{Code, Diagnostic};
use super::report::count;
use super::{Checker, Effect, Unknown, UnknownOrigin};
use crate::ast::{EffectClause, Expr, ExprId};
use crate::span::Span;
use crate::surface::Name;
use crate::types::{EffectDefId, FnType, HandlerType, Signature, Type};

/// The clauses of a `handle` or a `handler`.
struct Clauses<'p> {
    /// The place of the first one in `AstArena::effect_clauses`.
    start: u32,
    effects: &'p [EffectClause],
    returns: Option<(Name, ExprId)>,
}

/// What a `handle` evaluates to.
struct Output {
    expected: Expected,
    /// Whether some way through the `handle` ends with a value.
    has_value: bool,
}

impl<'p> Checker<'p> {
    fn clauses(&self, id: ExprId) -> Clauses<'p> {
        let (Expr::Handle {
            clauses_start,
            clauses_count,
            return_param,
            return_body,
            ..
        }
        | Expr::Handler {
            clauses_start,
            clauses_count,
            return_param,
            return_body,
        }) = self.expr(id)
        else {
            unreachable!("only a handler has clauses");
        };
        let effects = self
            .arena
            .get_effect_clause_list(clauses_start, clauses_count);
        let returns = return_body.is_some().then(|| {
            let name = Name {
                id: return_param,
                span: self.name_span(id),
            };
            (name, return_body)
        });
        Clauses {
            start: clauses_start,
            effects,
            returns,
        }
    }

    pub(super) fn handle(&mut self, id: ExprId, body: ExprId, expected: Option<&Expected>) -> Type {
        let clauses = &self.clauses(id);
        let start = self.body().performed.len();
        let mut output = Output {
            expected: expected
                .cloned()
                .unwrap_or_else(|| Expected::plain(self.solver.fresh_type())),
            has_value: false,
        };
        let effects = self.clause_effects(clauses);
        let clause = HandlePart {
            handle: id,
            handled: vec![],
            rest: self.solver.fresh_least_row(),
            output: output.expected.ty.clone(),
            depth: self.depth_inside(),
            reason: None,
        };
        let inside = HandlePart {
            handled: handled(&effects),
            ..clause.clone()
        };

        match clauses.returns {
            None => self.part(inside, |checker| checker.outcome(body, &mut output)),
            Some(returns) => {
                let input = self.part(inside, |checker| checker.infer(body));
                let ends = self.solver.resolve(&input) != Type::Never;
                let input = if ends {
                    input
                } else {
                    let unknown = self.solver.fresh_type();
                    self.met_never.push(unknown.clone());
                    unknown
                };
                self.return_clause(returns, input, clause.clone(), &mut output);
                // It runs only when the body ends.
                output.has_value &= ends;
            }
        }
        self.effect_clauses(clauses, &effects, &clause, &mut output);

        let given = expected.map(|expected| &expected.ty);
        self.end_handle(id, start, clause.rest, given);
        if output.has_value {
            output.expected.ty
        } else {
            Type::Never
        }
    }

    /// `handle body with handler`. The body runs under exactly the row of the
    /// handler and not under the row around it.
    pub(super) fn handle_with(&mut self, id: ExprId, body: ExprId, handler: ExprId) -> Type {
        let ty = self.infer(handler);
        let found = match self.solver.resolve(&ty) {
            Type::Handler(found) => found,
            other => {
                match other {
                    Type::Error | Type::Never => {}
                    Type::Var(_) => self.report_unknown_receiver(handler, &ty),
                    _ => self.report_no_handler(handler, &ty),
                }
                self.infer_misplaced(body);
                return if other == Type::Never {
                    Type::Never
                } else {
                    Type::Error
                };
            }
        };
        let start = self.body().performed.len();
        let part = HandlePart {
            handle: id,
            handled: found.handled.into_iter().collect(),
            rest: found.residual.clone(),
            output: (*found.output).clone(),
            depth: self.depth_inside(),
            reason: None,
        };
        let input = Expected::because(*found.input, self.span(handler), ReasonKind::Handler);
        self.part(part, |checker| checker.check(body, &input));
        self.end_handle(id, start, found.residual, None);
        *found.output
    }

    /// Whether the clauses of `id` are for the effects of `wanted`, so that its
    /// types help to check them.
    pub(super) fn handles_same(&self, id: ExprId, wanted: &HandlerType) -> bool {
        let effects = self.clauses(id).effects.iter();
        let effects = effects.map(|clause| match self.session.effects.get(&clause.effect) {
            Some(Effect::Known(effect)) => Some(*effect),
            _ => None,
        });
        effects.collect::<Option<BTreeSet<_>>>().as_ref() == Some(&wanted.handled)
    }

    /// `wanted` is the handler type that the place of the `handler` wants, for
    /// the same effects.
    pub(super) fn handler(
        &mut self,
        id: ExprId,
        wanted: Option<(&HandlerType, Option<Reason>)>,
    ) -> Type {
        let clauses = &self.clauses(id);
        let start = self.body().performed.len();
        let effects = self.clause_effects(clauses);
        let reason = wanted.and_then(|(_, reason)| reason);
        let mut ty = match wanted {
            Some((wanted, _)) => wanted.clone(),
            None => {
                let input = self.solver.fresh_type();
                let output = self.solver.fresh_type();
                HandlerType {
                    input: Box::new(input),
                    output: Box::new(output),
                    handled: effects.iter().flatten().copied().collect(),
                    residual: self.solver.fresh_least_row(),
                }
            }
        };
        if clauses.returns.is_none() {
            self.returns_its_input(id, &mut ty, reason);
        }
        if wanted.is_none() {
            self.unknowns.push(Unknown {
                ty: Type::Handler(ty.clone()),
                span: self.span(id),
                origin: UnknownOrigin::Handler,
            });
        }

        let mut output = Output {
            expected: Expected {
                ty: (*ty.output).clone(),
                reason,
            },
            has_value: false,
        };
        let part = HandlePart {
            handle: id,
            handled: vec![],
            rest: ty.residual.clone(),
            output: (*ty.output).clone(),
            depth: self.depth_inside(),
            reason,
        };
        if let Some(returns) = clauses.returns {
            self.return_clause(returns, (*ty.input).clone(), part.clone(), &mut output);
        }
        self.effect_clauses(clauses, &effects, &part, &mut output);

        let mut given = vec![&*ty.input];
        if wanted.is_some() {
            given.push(&ty.output);
        }
        self.end_handler(start, &given);
        Type::Handler(ty)
    }

    /// Without a `return` clause the value of the body is the value of the
    /// `handle`.
    fn returns_its_input(&mut self, id: ExprId, ty: &mut HandlerType, reason: Option<Reason>) {
        let found = HandlerType {
            output: ty.input.clone(),
            ..ty.clone()
        };
        let wanted = Type::Handler(ty.clone());
        if let Err(error) = self.solver.unify(&wanted, &Type::Handler(found)) {
            let output = self.show(&ty.output);
            let help = format!("add a clause that makes the `{output}`, as in `return(x) -> ..`");
            self.report_mismatch_at(self.span(id), &error, reason, Some(help));
            *ty.output = Type::Error;
        }
    }

    fn report_no_handler(&mut self, handler: ExprId, ty: &Type) {
        let shown = self.show(ty);
        self.report(Diagnostic::new(
            Code::TypeMismatch,
            "mismatched types",
            self.span(handler),
            format!("expected a handler, found `{shown}`"),
        ));
    }

    /// The depth of a part of a `handle` that starts here.
    fn depth_inside(&self) -> usize {
        self.body().part().map_or(0, |part| part.depth + 1)
    }

    fn return_clause(
        &mut self,
        (name, body): (Name, ExprId),
        input: Type,
        part: HandlePart,
        output: &mut Output,
    ) {
        self.part(part, |checker| {
            checker.bind_local(name.id, name.span, input);
            checker.outcome(body, output);
        });
    }

    fn effect_clauses(
        &mut self,
        clauses: &Clauses,
        effects: &[Option<EffectDefId>],
        part: &HandlePart,
        output: &mut Output,
    ) {
        for ((clause, effect), index) in clauses.effects.iter().zip(effects).zip(clauses.start..) {
            let names = self
                .arena
                .get_param_list(clause.params_start, clause.params_count);
            let places = self
                .surface
                .params(clause.params_start, clause.params_count);
            let types = effect.and_then(|effect| {
                let types = self.clause_params(effect, part);
                if types.len() == names.len() {
                    return Some(types);
                }
                self.report_clause_params(effect, index, names.len());
                None
            });
            let types = types.unwrap_or_else(|| vec![Type::Error; names.len()]);
            self.part(part.clone(), |checker| {
                for ((name, place), ty) in names.iter().zip(places).zip(types) {
                    checker.bind_local(*name, place.name, ty);
                }
                checker.outcome(clause.body, output);
            });
        }
    }

    /// Checks a part of a `handle` in a scope of its own.
    fn part<T>(&mut self, part: HandlePart, check: impl FnOnce(&mut Self) -> T) -> T {
        self.bodies.push(Body::new(Owner::Handle(Rc::new(part))));
        self.scopes.push();
        let result = check(self);
        self.scopes.pop();
        let part = self.bodies.pop().expect("pushed above");
        // The next part can call `resume`, so its row must say what is known.
        self.pass_on(&part.performed, None);
        self.body_mut().performed.extend(part.performed);
        result
    }

    /// Checks an expression whose value is the value of the `handle`.
    fn outcome(&mut self, id: ExprId, output: &mut Output) {
        let wanted = self.solver.resolve(&output.expected.ty);
        let ty = if matches!(wanted, Type::Var(_)) {
            let found = self.infer(id);
            let found = self.with_open_row(&found);
            self.fit(id, &output.expected, found)
        } else {
            self.check(id, &output.expected)
        };
        if ty == Type::Never {
            return;
        }
        output.has_value = true;
        if output.expected.reason.is_none() {
            let span = self.span(self.value_of(id));
            let ty = output.expected.ty.clone();
            output.expected = Expected::because(ty, span, ReasonKind::SameAs);
        }
    }

    /// The first function that a `handle` can evaluate to does not decide what
    /// the others perform. `return(x) -> |s| x` performs nothing, but the
    /// `|s| resume(s)(s)` next to it performs what the body does.
    fn with_open_row(&mut self, ty: &Type) -> Type {
        let Type::Fn(function) = self.solver.resolve(ty) else {
            return ty.clone();
        };
        let effects = self.solver.fresh_row();
        let included = self.solver.include_row(&function.effects, &effects);
        debug_assert!(included.is_ok(), "an open row takes any other");
        Type::Fn(FnType {
            effects,
            ..function
        })
    }

    /// The effect of each clause. A clause without one has a reported mistake.
    fn clause_effects(&mut self, clauses: &Clauses) -> Vec<Option<EffectDefId>> {
        let mut effects: Vec<Option<EffectDefId>> = vec![];
        for (clause, index) in clauses.effects.iter().zip(clauses.start..) {
            let span = self.surface.clause_effect(index);
            let name = Name {
                id: clause.effect,
                span,
            };
            let effect = self.handled_effect(name);
            let first = effects.iter().position(|earlier| *earlier == effect);
            if let (Some(_), Some(first)) = (effect, first) {
                let first = self.surface.clause_effect(clauses.start + first as u32);
                self.report_second_clause(name, first);
            }
            effects.push(effect);
        }
        effects
    }

    /// The effect that `name` stands for, if a program can handle it.
    pub(super) fn handled_effect(&mut self, name: Name) -> Option<EffectDefId> {
        match self.session.effects.get(&name.id) {
            Some(Effect::Known(id)) => {
                let id = *id;
                if self.session.declarations.effect_def(id).can_be_handled() {
                    return Some(id);
                }
                self.report_cannot_handle(name);
            }
            Some(Effect::NotSupported) => self.report_cannot_handle(name),
            Some(Effect::Reported) => {}
            None => self.report_unknown_effect(name.id, name.span),
        }
        None
    }

    fn signature_to_handle(&self, effect: EffectDefId) -> &Signature {
        let def = self.session.declarations.effect_def(effect);
        def.handler_signature()
            .expect("a clause is for an effect that a program can handle")
    }

    /// The types of the parameters of a clause: those of the effect, and then
    /// `resume` if there is something to resume.
    fn clause_params(&self, effect: EffectDefId, part: &HandlePart) -> Vec<Type> {
        let Signature { params, ret } = self.signature_to_handle(effect);
        let mut params = params.clone();
        if *ret != Type::Never {
            let (output, rest) = (part.output.clone(), part.rest.clone());
            params.push(Type::function(vec![ret.clone()], output, rest));
        }
        params
    }

    fn report_clause_params(&mut self, effect: EffectDefId, clause: u32, found: usize) {
        let signature = self.signature_to_handle(effect);
        let resumes = signature.ret != Type::Never;
        let wanted = signature.params.len() + usize::from(resumes);
        let name = self.text(self.session.declarations.effect_def(effect).name);
        let head = self.clause_head(effect);
        self.report(
            Diagnostic::new(
                Code::ClauseParameters,
                "wrong number of parameters",
                self.surface.clause_effect(clause),
                format!(
                    "a clause for `{name}` takes {}, got {found}",
                    count(wanted, "parameter")
                ),
            )
            .with_help(if resumes {
                format!("write `{head} -> ..`")
            } else {
                format!("write `{head} -> ..`, because `{name}` returns `!` and nothing resumes it")
            }),
        );
    }

    fn report_second_clause(&mut self, name: Name, first: Span) {
        let text = self.text(name.id);
        self.report(
            Diagnostic::new(
                Code::DuplicateClause,
                format!("a handler has two clauses for `{text}`"),
                name.span,
                format!("a second clause for `{text}`"),
            )
            .with_label(first, "the first clause"),
        );
    }

    fn report_cannot_handle(&mut self, name: Name) {
        let text = self.text(name.id);
        self.report(
            Diagnostic::new(
                Code::CannotHandle,
                format!("a program cannot handle `{text}`"),
                name.span,
                format!("only the runtime handles `{text}`"),
            )
            .with_help(
                "declare an effect for this, as in `effect Log(line: str);`, and handle that",
            ),
        );
    }

    /// Reports `word`, which leaves the code around it, if that is a part of a
    /// `handle`. A `resume` that is called later runs the same code when the loop
    /// or the function around the `handle` has ended.
    pub(super) fn leaves_handle(&mut self, id: ExprId, word: &str) -> bool {
        let Some(part) = self.body().part() else {
            return false;
        };
        let around = match self.expr(part.handle) {
            Expr::Handler { .. } => "handler",
            _ => "handle",
        };
        let place = self.keyword(part.handle, around);
        self.report(
            Diagnostic::new(
                Code::LeavesHandle,
                format!("`{word}` cannot leave a `{around}`"),
                self.span(id),
                format!("this would leave the `{around}`"),
            )
            .with_label(place, format!("this `{around}`"))
            .with_help(format!(
                "a `resume` can run this when the code around the `{around}` has ended, so end with a value instead"
            )),
        );
        true
    }
}

fn handled(effects: &[Option<EffectDefId>]) -> Vec<EffectDefId> {
    let mut handled: Vec<EffectDefId> = effects.iter().flatten().copied().collect();
    handled.sort_unstable();
    handled.dedup();
    handled
}
