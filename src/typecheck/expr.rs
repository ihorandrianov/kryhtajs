//! The types and effects of expressions.
//!
//! [`Checker::check`] is for an expression whose place wants a type. It hands
//! that type down, so a closure learns its parameters and a mistake is reported
//! where it is. [`Checker::infer`] finds the type of any other expression.

use super::context::{Expected, Function, FunctionKind, LoopExit, Owner, Reason, ReasonKind};
use super::diagnostics::{Code, Diagnostic};
use super::effect::Fork;
use super::scope::{Binding, BindingKind};
use super::{Checker, Effect, Unknown, UnknownOrigin};
use crate::arity::Arity;
use crate::ast::{Block, Expr, ExprId};
use crate::builtins::{Method, is_map_new, lookup_path};
use crate::span::{BytePos, Span};
use crate::string_pool::StrId;
use crate::surface::{ExprDetail, Name};
use crate::type_table::prelude;
use crate::types::{
    BuiltInSignature, EffectOrigin, EffectRow, FnType, Generics, Scheme, Signature, Substitution,
    Type,
};
use crate::value::{JSValue, Kind};

/// Where the code of a value is written that takes types from its place.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CodeIn {
    Nothing,
    /// The value is a call, and a closure or a handler is in its arguments.
    Arguments,
    /// The value is a closure or a handler.
    Itself,
}

/// The one type of several branches.
pub(super) enum Join<'a> {
    Checked {
        expected: &'a Expected,
        /// Whether some branch has a value, and does not leave instead.
        has_value: bool,
    },
    /// The first branch that has a value decides.
    Inferred(Option<Expected>),
}

impl<'a> Join<'a> {
    pub(super) fn new(expected: Option<&'a Expected>) -> Self {
        match expected {
            Some(expected) => Join::Checked {
                expected,
                has_value: false,
            },
            None => Join::Inferred(None),
        }
    }
}

impl<'p> Checker<'p> {
    pub(super) fn infer(&mut self, id: ExprId) -> Type {
        let ty = self.infer_node(id);
        self.record(id, ty)
    }

    pub(super) fn record(&mut self, id: ExprId, ty: Type) -> Type {
        let ty = if self.solver.fits(&ty) {
            ty
        } else {
            self.report_too_large(self.span(id));
            Type::Error
        };
        if self.solver.resolve(&ty) == Type::Never {
            self.body_mut().diverges = true;
        }
        self.types.set(id, ty.clone());
        ty
    }

    /// Checks an expression in a place that wants `expected`. Returns `!` if it
    /// leaves, and else the expected type.
    pub(super) fn check(&mut self, id: ExprId, expected: &Expected) -> Type {
        let wanted = self.solver.resolve(&expected.ty);
        if matches!(wanted, Type::Var(_) | Type::Error) {
            let found = self.infer(id);
            return self.fit(id, expected, found);
        }
        let ty = match (self.expr(id), wanted) {
            (Expr::Block(block), _) => self.block(id, block, Some(expected)),
            (
                Expr::If {
                    test,
                    consequent,
                    alternate,
                },
                _,
            ) => self.if_else(id, test, consequent, alternate, Some(expected)),
            (
                Expr::Match {
                    scrutinee,
                    arms_start,
                    arms_count,
                },
                _,
            ) => {
                let arms = self.arena.get_arm_list(arms_start, arms_count);
                self.match_on(scrutinee, arms, Some(expected))
            }
            (Expr::Handle { body, .. }, _) => self.handle(id, body, Some(expected)),
            (Expr::Handler { .. }, Type::Handler(handler)) if self.handles_same(id, &handler) => {
                self.handler(id, Some((&handler, expected.reason)))
            }
            (
                Expr::Closure {
                    params_start,
                    params_count,
                    body,
                },
                Type::Fn(function),
            ) if function.params.len() == params_count as usize => {
                let names = self.arena.get_param_list(params_start, params_count);
                let wanted = (&function, expected.reason);
                self.closure(id, names, params_start, body, Some(wanted))
            }
            (
                Expr::Array {
                    elems_start,
                    elems_count,
                },
                Type::Vec(item),
            ) => {
                let item = Expected {
                    ty: *item,
                    reason: expected.reason,
                };
                for elem in self.arena.get_expr_list(elems_start, elems_count) {
                    self.check(*elem, &item);
                }
                Type::vec(item.ty)
            }
            (
                Expr::Tuple {
                    elems_start,
                    elems_count,
                },
                Type::Tuple(items),
            ) if items.len() == elems_count as usize => {
                let elems = self.arena.get_expr_list(elems_start, elems_count);
                for (elem, ty) in elems.iter().zip(&items) {
                    let item = Expected {
                        ty: ty.clone(),
                        reason: expected.reason,
                    };
                    self.check(*elem, &item);
                }
                Type::Tuple(items)
            }
            (Expr::Struct { .. }, Type::Nominal(def, args)) if self.built_type(id) == Some(def) => {
                self.struct_literal(id, Some(&args))
            }
            (
                Expr::Call {
                    callee,
                    args_start,
                    args_count,
                },
                Type::Nominal(def, wanted),
            ) if self.built_type(id) == Some(def) => {
                let args = self.arena.get_expr_list(args_start, args_count);
                self.variant_call(id, callee, args, Some(&wanted))
            }
            (
                Expr::Call {
                    callee,
                    args_start,
                    args_count,
                },
                _,
            ) => {
                let args = self.arena.get_expr_list(args_start, args_count);
                let found = self.call(id, callee, args, Some(&expected.ty));
                let found = self.record(id, found);
                return self.fit(id, expected, found);
            }
            (
                Expr::Perform {
                    effect,
                    args_start,
                    args_count,
                },
                _,
            ) => {
                let args = self.arena.get_expr_list(args_start, args_count);
                let found = self.perform(id, effect, args, Some(&expected.ty));
                let found = self.record(id, found);
                return self.fit(id, expected, found);
            }
            _ => {
                let found = self.infer(id);
                return self.fit(id, expected, found);
            }
        };
        self.record(id, ty)
    }

    /// Checks that an expression of type `found` fits its place.
    pub(super) fn fit(&mut self, id: ExprId, expected: &Expected, found: Type) -> Type {
        if self.solver.resolve(&found) == Type::Never {
            self.met_never.push(expected.ty.clone());
            return Type::Never;
        }
        match self.solver.coerce(&expected.ty, &found) {
            Ok(()) => expected.ty.clone(),
            Err(error) => {
                self.report_mismatch(id, &error, expected.reason);
                // What this value had to decide is part of the mistake.
                self.poison(&expected.ty);
                Type::Error
            }
        }
    }

    /// Checks an expression whose place is part of a reported mistake. What it
    /// leaves open is part of that mistake too.
    pub(super) fn infer_misplaced(&mut self, id: ExprId) {
        let ty = self.infer(id);
        self.poison(&ty);
    }

    pub(super) fn infer_all_misplaced(&mut self, ids: &[ExprId]) {
        for id in ids {
            self.infer_misplaced(*id);
        }
    }

    fn infer_node(&mut self, id: ExprId) -> Type {
        match self.expr(id) {
            Expr::Unit => Type::Unit,
            Expr::Bool(_) => Type::Bool,
            Expr::Int(_) => Type::I64,
            Expr::Float(_) => Type::F64,
            Expr::String(_) => Type::Str,
            Expr::Identifier(name) => self.read(name, self.span(id)),
            Expr::Path { scope, name } => self.path(id, scope, name),
            Expr::Binary { .. } => self.binary(id),
            Expr::Unary { op, operand } => self.unary(op, operand),
            Expr::Call {
                callee,
                args_start,
                args_count,
            } => {
                let args = self.arena.get_expr_list(args_start, args_count);
                self.call(id, callee, args, None)
            }
            Expr::Member { object, field } => {
                let ty = self.infer(object);
                self.field(id, object, &ty, field)
            }
            Expr::Index { object, index } => self.index(object, index),
            Expr::Assign { target, value } => self.assign(target, value),
            Expr::Array {
                elems_start,
                elems_count,
            } => {
                let elems = self.arena.get_expr_list(elems_start, elems_count);
                self.array(id, elems)
            }
            Expr::Tuple {
                elems_start,
                elems_count,
            } => {
                let elems = self.arena.get_expr_list(elems_start, elems_count);
                Type::Tuple(elems.iter().map(|elem| self.infer(*elem)).collect())
            }
            Expr::Struct { .. } => self.struct_literal(id, None),
            Expr::Closure {
                params_start,
                params_count,
                body,
            } => {
                let names = self.arena.get_param_list(params_start, params_count);
                self.closure(id, names, params_start, body, None)
            }
            Expr::Handler { .. } => self.handler(id, None),
            Expr::Block(block) => self.block(id, block, None),
            Expr::If {
                test,
                consequent,
                alternate,
            } => self.if_else(id, test, consequent, alternate, None),
            Expr::While { test, body } => self.while_loop(id, test, body),
            Expr::ForIn { name, iter, body } => {
                let item = self.solver.fresh_type();
                self.check(iter, &Expected::plain(Type::vec(item.clone())));
                self.for_loop(id, name, item, body)
            }
            Expr::ForRange {
                name,
                start,
                end,
                body,
            } => {
                self.check(start, &Expected::plain(Type::I64));
                self.check(end, &Expected::plain(Type::I64));
                self.for_loop(id, name, Type::I64, body)
            }
            Expr::Return(value) => self.leave_function(id, value),
            Expr::Break => {
                if let Some(exit) = self.innermost_loop(id, "break") {
                    *exit = LoopExit::HasBreak;
                }
                Type::Never
            }
            Expr::Continue => {
                self.innermost_loop(id, "continue");
                Type::Never
            }
            Expr::Match {
                scrutinee,
                arms_start,
                arms_count,
            } => {
                let arms = self.arena.get_arm_list(arms_start, arms_count);
                self.match_on(scrutinee, arms, None)
            }
            Expr::Perform {
                effect,
                args_start,
                args_count,
            } => {
                let args = self.arena.get_expr_list(args_start, args_count);
                self.perform(id, effect, args, None)
            }
            Expr::Handle { body, .. } => self.handle(id, body, None),
            Expr::HandleWith { body, handler } => self.handle_with(id, body, handler),
        }
    }

    // Names

    fn read(&mut self, name: StrId, span: Span) -> Type {
        let scheme = match self.scopes.lookup(name) {
            Ok(binding) => binding.scheme.clone(),
            Err(unknown) => {
                let report = self.unknown_name(name, span, &unknown);
                self.report(report);
                return Type::Error;
            }
        };
        if scheme.generics.types.is_empty() && scheme.generics.rows.is_empty() {
            return scheme.ty;
        }
        let substitution = self.solver.fresh_substitution(&scheme.generics);
        for param in &scheme.generics.types {
            self.unknowns.push(Unknown {
                ty: Type::Param(*param).substitute(&substitution),
                span,
                origin: UnknownOrigin::Generic(self.session.declarations.type_param_name(*param)),
            });
        }
        scheme.ty.substitute(&substitution)
    }

    fn path(&mut self, id: ExprId, scope: StrId, name: StrId) -> Type {
        if self.reported_types.contains(&scope) {
            return Type::Error;
        }
        match lookup_path(self.text(scope), self.text(name)) {
            Some(JSValue::Float(_)) => Type::F64,
            Some(JSValue::Native(function)) => {
                let Arity::Exactly(count) = function.arity() else {
                    unreachable!("a native function has a fixed number of parameters");
                };
                Type::function(vec![Type::F64; count], Type::F64, EffectRow::pure())
            }
            Some(other) => unreachable!("no builtin is a {}", other.kind()),
            None if is_map_new(self.text(scope), self.text(name)) => {
                self.report(
                    Diagnostic::new(
                        Code::VariantForm,
                        "`Map::new` is not a value",
                        self.span(id),
                        "`Map::new` is not a value",
                    )
                    .with_help("write `Map::new()`, or `|| Map::new()` for a function"),
                );
                Type::Error
            }
            None => {
                let span = self.span(id);
                let name = Name {
                    id: name,
                    span: self.name_span(id),
                };
                match self.find_variant(scope, name, span) {
                    Some(variant) => self.unit_variant(variant, span),
                    None => Type::Error,
                }
            }
        }
    }

    // Data

    fn array(&mut self, id: ExprId, elems: &[ExprId]) -> Type {
        let mut join = Join::new(None);
        for elem in elems {
            self.join(&mut join, *elem);
        }
        let item = match join {
            Join::Inferred(Some(first)) => first.ty,
            _ => {
                let item = self.solver.fresh_type();
                self.unknowns.push(Unknown {
                    ty: item.clone(),
                    span: self.span(id),
                    origin: UnknownOrigin::Elements,
                });
                // Elements that all leave say as little as no elements, but the
                // program is fine: no value ever gets here.
                if !elems.is_empty() {
                    self.met_never.push(item.clone());
                }
                item
            }
        };
        Type::vec(item)
    }

    fn index(&mut self, object: ExprId, index: ExprId) -> Type {
        let ty = self.infer(object);
        let item = match self.solver.resolve(&ty) {
            Type::Vec(item) => *item,
            known @ (Type::Error | Type::Never) => {
                self.infer_misplaced(index);
                return known;
            }
            Type::Var(_) => {
                self.report_unknown_receiver(object, &ty);
                self.infer_misplaced(index);
                return Type::Error;
            }
            other => {
                let shown = self.show(&other);
                let mut diagnostic = Diagnostic::new(
                    Code::NotIndexable,
                    format!("cannot index `{shown}`"),
                    self.span(object),
                    format!("`{shown}` has no index"),
                );
                let help = match other {
                    Type::Tuple(_) => {
                        Some("a pattern reads a tuple, as in `match pair { (a, b) => a }`")
                    }
                    Type::Map(..) => Some("write `.get(key)`, which answers an `Option`"),
                    _ => None,
                };
                diagnostic.help.extend(help.map(String::from));
                self.report(diagnostic);
                self.infer_misplaced(index);
                return Type::Error;
            }
        };
        self.check(index, &Expected::plain(Type::I64));
        item
    }

    /// `object.field` without a call.
    pub(super) fn field(&mut self, id: ExprId, object: ExprId, ty: &Type, field: StrId) -> Type {
        let ty = self.solver.resolve(ty);
        if let Some((_, field)) = self.struct_field(&ty, field) {
            return field.ty;
        }
        let name = self.text(field);
        let span = self.name_span(id);
        match &ty {
            Type::Error | Type::Never => ty,
            Type::Var(_) => {
                self.report_unknown_receiver(object, &ty);
                Type::Error
            }
            _ if method(&ty, name).is_some() => {
                self.report(
                    Diagnostic::new(
                        Code::UnknownMember,
                        format!("`{name}` is not a field"),
                        span,
                        format!("`{name}` is a method, so a call needs `()`"),
                    )
                    .with_help(format!("write `.{name}(..)`")),
                );
                Type::Error
            }
            _ => {
                self.report_member(&ty, "field", name, span);
                Type::Error
            }
        }
    }

    fn report_member(&mut self, ty: &Type, what: &str, name: &str, span: Span) {
        let shown = self.show(ty);
        let missing = format!("`{shown}` has no {what} `{name}`");
        let mut diagnostic = Diagnostic::new(Code::UnknownMember, missing.clone(), span, missing);
        let methods = match ty {
            Type::Vec(_) => Some("`push` and `len`"),
            Type::Str => Some("`len`"),
            Type::Map(..) => Some("`insert`, `get`, `remove`, `contains_key`, `len` and `keys`"),
            _ => None,
        };
        if let Some(methods) = methods {
            let help = if name == "length" {
                "write `.len()`".to_string()
            } else {
                format!("`{shown}` has the methods {methods}")
            };
            diagnostic = diagnostic.with_help(help);
        }
        diagnostic.help.extend(self.member_help(ty));
        self.report(diagnostic);
    }

    fn assign(&mut self, target: ExprId, value: ExprId) -> Type {
        let expected = match self.expr(target) {
            Expr::Identifier(name) => {
                let expected = self.assigned_variable(name, self.span(target));
                self.record(target, expected.ty.clone());
                expected
            }
            Expr::Index { .. } => Expected::plain(self.infer(target)),
            Expr::Member { object, field } => self.assigned_field(target, object, field),
            other => unreachable!("the parser takes no {other:?} as a target"),
        };
        self.check(value, &expected);
        Type::Unit
    }

    fn assigned_variable(&mut self, name: StrId, span: Span) -> Expected {
        let (binding, text) = match self.scopes.lookup(name) {
            Ok(binding) => (binding.clone(), self.text(name)),
            Err(unknown) => {
                let report = self.unknown_name(name, span, &unknown);
                self.report(report);
                return Expected::plain(Type::Error);
            }
        };
        if binding.kind != BindingKind::LetMut {
            let mut diagnostic = Diagnostic::new(
                Code::ImmutableAssignment,
                format!("cannot assign to `{text}`"),
                span,
                format!("`{text}` is not mutable"),
            );
            if let Some(declared) = binding.declared {
                diagnostic = diagnostic.with_label(declared, "declared here");
            }
            diagnostic = match binding.kind {
                BindingKind::Let => diagnostic.with_help(format!("declare it as `let mut {text}`")),
                BindingKind::Local => {
                    diagnostic.with_help(format!("copy it first, as in `let mut {text} = {text};`"))
                }
                BindingKind::Fn | BindingKind::LetMut => diagnostic,
            };
            self.report(diagnostic);
            // The value is still checked for mistakes of its own.
            return Expected::plain(Type::Error);
        }
        Expected {
            ty: binding.scheme.ty,
            reason: binding.declared.map(|span| Reason {
                span,
                kind: ReasonKind::Variable,
            }),
        }
    }

    // Blocks and branches

    pub(super) fn block(&mut self, id: ExprId, block: Block, expected: Option<&Expected>) -> Type {
        self.scopes.push();
        let statements = self
            .arena
            .get_stmt_list(block.stmts_start, block.stmts_count);
        self.statements(statements);
        let ty = match (block.value, expected) {
            (Some(value), Some(expected)) => self.check(value, expected),
            (Some(value), None) => self.infer(value),
            (None, _) if self.body().diverges => Type::Never,
            (None, Some(expected)) => match self.solver.coerce(&expected.ty, &Type::Unit) {
                Ok(()) => Type::Unit,
                Err(error) => {
                    let end = self.span(id).end;
                    let brace = Span::new(BytePos(end.0 - 1), end);
                    let help = self.dropped_value(statements.last(), &expected.ty);
                    self.report_mismatch_at(brace, &error, expected.reason, help);
                    Type::Error
                }
            },
            (None, None) => Type::Unit,
        };
        self.scopes.pop();
        ty
    }

    pub(super) fn join(&mut self, join: &mut Join, branch: ExprId) {
        match join {
            Join::Checked {
                expected,
                has_value,
            } => {
                let ty = self.check(branch, expected);
                *has_value |= ty != Type::Never;
            }
            Join::Inferred(first) => {
                let ty = self.infer(branch);
                if self.solver.resolve(&ty) == Type::Never {
                    return;
                }
                match first {
                    None => {
                        let span = self.span(self.value_of(branch));
                        *first = Some(Expected::because(ty, span, ReasonKind::SameAs));
                    }
                    Some(expected) => {
                        if let Err(error) = self.solver.unify(&expected.ty, &ty) {
                            let reason = expected.reason;
                            expected.ty = Type::Error;
                            self.report_mismatch(branch, &error, reason);
                        }
                    }
                }
            }
        }
    }

    pub(super) fn joined(&mut self, join: Join) -> Type {
        match join {
            Join::Checked {
                expected,
                has_value: true,
            } => expected.ty.clone(),
            Join::Inferred(Some(first)) => first.ty,
            Join::Checked { .. } | Join::Inferred(None) => Type::Never,
        }
    }

    fn if_else(
        &mut self,
        id: ExprId,
        test: ExprId,
        consequent: ExprId,
        alternate: Option<ExprId>,
        expected: Option<&Expected>,
    ) -> Type {
        self.check(test, &Expected::plain(Type::Bool));
        let Some(alternate) = alternate else {
            return self.if_only(id, consequent, expected);
        };
        let mut join = Join::new(expected);
        let ((), left) = self.branch(|checker| checker.join(&mut join, consequent));
        let ((), right) = self.branch(|checker| checker.join(&mut join, alternate));
        self.body_mut().diverges |= left && right;
        self.joined(join)
    }

    fn if_only(&mut self, id: ExprId, consequent: ExprId, expected: Option<&Expected>) -> Type {
        if let Some(expected) = expected
            && let Err(error) = self.solver.coerce(&expected.ty, &Type::Unit)
        {
            let help = "an `if` without `else` has the value `()`, so add an `else`";
            self.report_mismatch_at(
                self.span(id),
                &error,
                expected.reason,
                Some(help.to_string()),
            );
            self.branch(|checker| checker.infer_misplaced(consequent));
            return Type::Error;
        }
        let unit = Expected::because(Type::Unit, self.keyword(id, "if"), ReasonKind::NoElse);
        self.branch(|checker| checker.check(consequent, &unit));
        Type::Unit
    }

    /// The span of the word that an expression starts with.
    pub(super) fn keyword(&self, id: ExprId, word: &str) -> Span {
        let start = self.span(id).start;
        Span::new(start, BytePos(start.0 + word.len() as u32))
    }

    // Loops and leaving

    fn while_loop(&mut self, id: ExprId, test: ExprId, body: ExprId) -> Type {
        self.check(test, &Expected::plain(Type::Bool));
        let exit = self.loop_body(body, self.keyword(id, "while"));
        match (self.expr(test), exit) {
            (Expr::Bool(true), LoopExit::OnlyItsTest) => Type::Never,
            _ => Type::Unit,
        }
    }

    fn for_loop(&mut self, id: ExprId, name: StrId, item: Type, body: ExprId) -> Type {
        self.scopes.push();
        self.bind_local(name, self.name_span(id), item);
        self.loop_body(body, self.keyword(id, "for"));
        self.scopes.pop();
        Type::Unit
    }

    fn loop_body(&mut self, body: ExprId, keyword: Span) -> LoopExit {
        self.body_mut().loops.push(LoopExit::OnlyItsTest);
        let unit = Expected::because(Type::Unit, keyword, ReasonKind::LoopBody);
        self.branch(|checker| checker.check(body, &unit));
        let exit = self.body_mut().loops.pop();
        exit.expect("pushed above")
    }

    /// The loop that `word` is for, or `None` if a `handle` is in between.
    fn innermost_loop(&mut self, id: ExprId, word: &str) -> Option<&mut LoopExit> {
        if self.body().loops.is_empty() {
            let reported = self.leaves_handle(id, word);
            debug_assert!(reported, "the parser puts `{word}` only in a loop");
        }
        self.body_mut().loops.last_mut()
    }

    fn leave_function(&mut self, id: ExprId, value: Option<ExprId>) -> Type {
        let Owner::Function(Function { ret, .. }) = &self.body().owner else {
            if let Some(value) = value {
                self.infer_misplaced(value);
            }
            if self.leaves_handle(id, "return") {
                return Type::Never;
            }
            self.report(
                Diagnostic::new(
                    Code::ReturnOutsideFunction,
                    "`return` outside of a function",
                    self.span(id),
                    "`return` is outside of a function",
                )
                .with_help("the program has the value of its last expression"),
            );
            return Type::Never;
        };
        let expected = ret.clone();
        match value {
            Some(value) => {
                self.check(value, &expected);
            }
            None => {
                if let Err(error) = self.solver.coerce(&expected.ty, &Type::Unit) {
                    let help = Some("write the value after `return`".to_string());
                    self.report_mismatch_at(self.span(id), &error, expected.reason, help);
                }
            }
        }
        Type::Never
    }

    // Functions

    pub(super) fn bind_local(&mut self, name: StrId, span: Span, ty: Type) {
        if self.text(name) == "_" {
            return;
        }
        let binding = Binding::new(Scheme::monomorphic(ty), BindingKind::Local, span);
        let previous = self.scopes.declare(name, binding);
        debug_assert!(
            previous.is_none(),
            "the parser refuses two parameters of one name"
        );
    }

    /// `wanted` is the function type that the place of the closure wants, with
    /// as many parameters as the closure has.
    fn closure(
        &mut self,
        id: ExprId,
        names: &[StrId],
        params_start: u32,
        body: ExprId,
        wanted: Option<(&FnType, Option<Reason>)>,
    ) -> Type {
        let written = self.surface.params(params_start, names.len() as u16);
        let ExprDetail::Closure { ret: written_ret } = &self.surface.expr(id).detail else {
            unreachable!("the parser notes the return type of every closure");
        };

        let mut params = vec![];
        for (index, (name, param)) in names.iter().zip(written).enumerate() {
            let from_use = wanted.map(|(function, _)| function.params[index].clone());
            params.push(match (&param.ty, from_use) {
                (Some(written), Some(from_use)) => {
                    let ty = self.lower_type(written);
                    if let Err(error) = self.solver.unify(&from_use, &ty) {
                        let reason = wanted.and_then(|(_, reason)| reason);
                        self.report_mismatch_at(written.span, &error, reason, None);
                    }
                    ty
                }
                (Some(written), None) => self.lower_type(written),
                (None, Some(from_use)) => from_use,
                (None, None) => {
                    let ty = self.solver.fresh_type();
                    self.unknowns.push(Unknown {
                        ty: ty.clone(),
                        span: param.name,
                        origin: UnknownOrigin::Parameter(*name),
                    });
                    ty
                }
            });
        }

        let ret_from_use = wanted.map(|(function, reason)| Expected {
            ty: (*function.ret).clone(),
            reason,
        });
        let ret = match (written_ret, ret_from_use) {
            (Some(written), from_use) => {
                let ty = self.lower_type(written);
                if let Some(from_use) = from_use
                    && let Err(error) = self.solver.unify(&from_use.ty, &ty)
                {
                    self.report_mismatch_at(written.span, &error, from_use.reason, None);
                }
                Expected::because(ty, written.span, ReasonKind::Return)
            }
            (None, Some(from_use)) => from_use,
            (None, None) => Expected::plain(self.solver.fresh_type()),
        };

        let row = match wanted {
            Some((function, _)) => function.effects.clone(),
            None => self.solver.fresh_row(),
        };
        self.begin_function(Function {
            kind: FunctionKind::Closure(wanted.and_then(|(_, reason)| reason)),
            ret: ret.clone(),
            ambient: row.clone(),
        });
        for ((name, param), ty) in names.iter().zip(written).zip(&params) {
            self.bind_local(*name, param.name, ty.clone());
        }
        self.check(body, &ret);
        let mut given: Vec<&Type> = params.iter().collect();
        if wanted.is_some() {
            given.push(&ret.ty);
        }
        let (_, performed) = self.end_function(&given);
        if let Some(kept) = self.forked_closures.get_mut(&id) {
            *kept = performed;
        }

        if wanted.is_none() {
            self.close_own_row(&row, &params.iter().collect::<Vec<_>>());
        }
        Type::function(params, ret.ty, row)
    }

    /// `wanted` is the type that the place of the call wants.
    fn call(&mut self, id: ExprId, callee: ExprId, args: &[ExprId], wanted: Option<&Type>) -> Type {
        match self.expr(callee) {
            Expr::Member { object, field } => {
                return self.method_call(id, callee, object, field, args, wanted);
            }
            Expr::Path { scope, name } if is_map_new(self.text(scope), self.text(name)) => {
                return self.new_map(id, callee, args);
            }
            Expr::Path { .. } if self.built_type(id).is_some() => {
                return self.variant_call(id, callee, args, None);
            }
            _ => {}
        }
        let ty = self.infer(callee);
        self.call_value(id, callee, &ty, args, wanted)
    }

    /// Calls the value of `callee`, which has the type `ty`.
    fn call_value(
        &mut self,
        id: ExprId,
        callee: ExprId,
        ty: &Type,
        args: &[ExprId],
        wanted: Option<&Type>,
    ) -> Type {
        let function = match self.solver.resolve(ty) {
            Type::Fn(function) => function,
            var @ Type::Var(_) => {
                let function = FnType {
                    params: args.iter().map(|_| self.solver.fresh_type()).collect(),
                    ret: Box::new(self.solver.fresh_type()),
                    effects: self.solver.fresh_row(),
                };
                self.solve(&var, &Type::Fn(function.clone()));
                function
            }
            known @ (Type::Error | Type::Never) => {
                self.infer_all_misplaced(args);
                return known;
            }
            other => {
                let shown = self.show(&other);
                self.report(Diagnostic::new(
                    Code::NotCallable,
                    format!("cannot call `{shown}`"),
                    self.span(callee),
                    format!("`{shown}` is not a function"),
                ));
                self.infer_all_misplaced(args);
                return Type::Error;
            }
        };
        let (name, places) = self.describe_callee(callee);
        let params = function.params.into_iter().enumerate();
        let params = params.map(|(index, ty)| Expected {
            ty,
            reason: places.get(index).map(|span| Reason {
                span: *span,
                kind: ReasonKind::Parameter,
            }),
        });
        let result = wanted.map(|wanted| (wanted, &*function.ret));
        self.arguments(id, &name, params.collect(), args, result);
        self.perform_row(function.effects, self.span(id));
        *function.ret
    }

    /// How to call the callee in a report, and where its parameter types are.
    fn describe_callee(&self, callee: ExprId) -> (String, Vec<Span>) {
        match self.expr(callee) {
            Expr::Identifier(name) => {
                let places = match self.scopes.lookup(name) {
                    Ok(binding) => binding.params.clone(),
                    Err(_) => vec![],
                };
                (format!("`{}`", self.text(name)), places)
            }
            Expr::Path { scope, name } => (
                format!("`{}::{}`", self.text(scope), self.text(name)),
                vec![],
            ),
            Expr::Member { field, .. } => (format!("`{}`", self.text(field)), vec![]),
            _ => ("this function".to_string(), vec![]),
        }
    }

    /// Checks the arguments of the call or perform `id`. Returns whether there
    /// are as many as `params`. `result` is as for `check_all`.
    pub(super) fn arguments(
        &mut self,
        id: ExprId,
        callee: &str,
        params: Vec<Expected>,
        args: &[ExprId],
        result: Option<(&Type, &Type)>,
    ) -> bool {
        if params.len() != args.len() {
            self.report(Diagnostic::new(
                Code::ArgumentCount,
                "wrong number of arguments",
                self.span(id),
                format!(
                    "{callee} takes {}, got {}",
                    Arity::Exactly(params.len()),
                    args.len()
                ),
            ));
            self.infer_all_misplaced(args);
            return false;
        }
        self.check_all(args.iter().copied().zip(params).collect(), result);
        true
    }

    /// Checks the arguments of a call or the fields of a literal, closures and
    /// handlers last, because the others can tell what those take. So can the
    /// place of a call: `result` is the type that it wants and the one that the
    /// call has.
    pub(super) fn check_all(
        &mut self,
        mut values: Vec<(ExprId, Expected)>,
        result: Option<(&Type, &Type)>,
    ) {
        values.sort_by_key(|(id, _)| self.code_in(*id));
        let plain = values.partition_point(|(id, _)| self.code_in(*id) == CodeIn::Nothing);
        let mut with_code = values.split_off(plain);
        for (id, expected) in values {
            self.check(id, &expected);
        }
        let mut open = None;
        if let Some((wanted, found)) = result
            && !with_code.is_empty()
        {
            let types = with_code.iter().map(|(_, expected)| &expected.ty);
            let unknown: Vec<_> = types.map(|ty| self.solver.free_vars(ty)).collect();
            open = self.solver.foresee(wanted, found);
            for ((_, expected), unknown) in with_code.iter_mut().zip(unknown) {
                if self.solver.free_vars(&expected.ty).types != unknown.types {
                    // The parameter is not what decided the type.
                    expected.reason = None;
                }
            }
        }
        for (id, expected) in with_code {
            self.check(id, &expected);
        }
        if let Some(row) = open {
            self.close_own_row(&row, &[]);
        }
    }

    fn code_in(&self, id: ExprId) -> CodeIn {
        let args = match self.expr(id) {
            Expr::Closure { .. } | Expr::Handler { .. } => return CodeIn::Itself,
            Expr::Call {
                args_start,
                args_count,
                ..
            }
            | Expr::Perform {
                args_start,
                args_count,
                ..
            } => self.arena.get_expr_list(args_start, args_count),
            _ => return CodeIn::Nothing,
        };
        match args.iter().any(|arg| self.code_in(*arg) != CodeIn::Nothing) {
            true => CodeIn::Arguments,
            false => CodeIn::Nothing,
        }
    }

    fn method_call(
        &mut self,
        id: ExprId,
        callee: ExprId,
        object: ExprId,
        field: StrId,
        args: &[ExprId],
        wanted: Option<&Type>,
    ) -> Type {
        let receiver = self.infer(object);
        let receiver = self.solver.resolve(&receiver);
        let name = self.text(field);
        let known = match &receiver {
            Type::Error | Type::Never => receiver.clone(),
            Type::Var(_) => {
                self.report_unknown_receiver(object, &receiver);
                Type::Error
            }
            _ => {
                if let Some((_, field)) = self.struct_field(&receiver, field) {
                    self.record(callee, field.ty.clone());
                    return self.call_value(id, callee, &field.ty, args, wanted);
                }
                if let Some(method) = method(&receiver, name) {
                    let params = method.params.iter().cloned().map(Expected::plain);
                    self.arguments(id, &format!("`{name}`"), params.collect(), args, None);
                    let ret = (*method.ret).clone();
                    self.record(callee, Type::Fn(method));
                    return ret;
                }
                let what = match &receiver {
                    Type::Nominal(..) => "field",
                    _ => "method",
                };
                self.report_member(&receiver, what, name, self.name_span(callee));
                Type::Error
            }
        };
        self.infer_all_misplaced(args);
        known
    }

    // Effects

    /// `wanted` is the type that the place of the `perform` wants.
    fn perform(
        &mut self,
        id: ExprId,
        effect: StrId,
        args: &[ExprId],
        wanted: Option<&Type>,
    ) -> Type {
        let span = self.span(id);
        let text = self.text(effect);
        let def = match self.session.effects.get(&effect) {
            Some(Effect::Known(def)) => *def,
            Some(Effect::Reported) => {
                self.infer_all_misplaced(args);
                return Type::Error;
            }
            None => {
                self.report_unknown_effect(effect, self.name_span(id));
                self.infer_all_misplaced(args);
                return Type::Error;
            }
        };
        let ret = match self.session.declarations.effect_def(def).origin().clone() {
            EffectOrigin::User(signature)
            | EffectOrigin::Host(signature)
            | EffectOrigin::BuiltIn(BuiltInSignature::Monomorphic(signature)) => {
                let params = signature.params.into_iter().map(Expected::plain);
                self.arguments(id, &format!("`{text}!`"), params.collect(), args, None);
                signature.ret
            }
            EffectOrigin::BuiltIn(BuiltInSignature::Variadic { ret }) => {
                for arg in args {
                    self.infer(*arg);
                }
                ret
            }
            EffectOrigin::BuiltIn(BuiltInSignature::Generic {
                generics,
                signature,
            }) => {
                let signature = self.perform_generic(id, &generics, &signature, args);
                let params = signature.params.into_iter().map(Expected::plain);
                let result = wanted.map(|wanted| (wanted, &signature.ret));
                if !self.arguments(id, &format!("`{text}!`"), params.collect(), args, result) {
                    self.poison(&signature.ret);
                }
                signature.ret
            }
        };
        self.perform_row(EffectRow::closed([def]), span);
        ret
    }

    /// The signature of a built-in effect at one `perform`. Only a fork has a row,
    /// which is what its fiber performs.
    fn perform_generic(
        &mut self,
        id: ExprId,
        generics: &Generics,
        signature: &Signature,
        args: &[ExprId],
    ) -> Signature {
        let types: Vec<Type> = generics
            .types
            .iter()
            .map(|_| self.solver.fresh_type())
            .collect();
        for (param, ty) in generics.types.iter().zip(&types) {
            self.unknowns.push(Unknown {
                ty: ty.clone(),
                span: self.span(id),
                origin: UnknownOrigin::Generic(self.session.declarations.type_param_name(*param)),
            });
        }
        // A `handle` around a call of the same function must not add an effect.
        let rows: Vec<EffectRow> = generics
            .rows
            .iter()
            .map(|_| self.solver.fresh_least_row())
            .collect();
        for row in &rows {
            let function = args.first().copied();
            if let Some(function) = function
                && let Expr::Closure { .. } = self.expr(function)
            {
                self.forked_closures.insert(function, vec![]);
            }
            self.forks.push(Fork {
                row: row.clone(),
                name: self.name_span(id),
                function,
            });
        }
        signature.substitute(&Substitution::new(generics, types, rows))
    }

    /// The place of the name that is part of an expression.
    pub(super) fn name_span(&self, id: ExprId) -> Span {
        match self.surface.expr(id).detail {
            ExprDetail::Name(span) => span,
            _ => unreachable!("the parser notes the name in a {:?}", self.expr(id)),
        }
    }
}

/// The type of a method, if values of type `receiver` have it.
fn method(receiver: &Type, name: &str) -> Option<FnType> {
    let option = |ty: &Type| Type::Nominal(prelude::OPTION, vec![ty.clone()]);
    let (kind, key, value) = match receiver {
        Type::Vec(item) => (Kind::Array, &Type::I64, &**item),
        Type::Str => (Kind::String, &Type::I64, &Type::Str),
        Type::Map(key, value) => (Kind::Map, &**key, &**value),
        _ => return None,
    };
    let method = Method::lookup(kind, name)?;
    let (params, ret) = match method {
        Method::Push => (vec![value.clone()], Type::Unit),
        Method::Len => (vec![], Type::I64),
        Method::Insert => (vec![key.clone(), value.clone()], option(value)),
        Method::Get | Method::Remove => (vec![key.clone()], option(value)),
        Method::ContainsKey => (vec![key.clone()], Type::Bool),
        Method::Keys => (vec![], Type::vec(key.clone())),
    };
    debug_assert_eq!(method.arity(), Arity::Exactly(params.len()));
    Some(FnType {
        params,
        ret: Box::new(ret),
        effects: EffectRow::pure(),
    })
}
