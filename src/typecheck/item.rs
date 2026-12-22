//! Statements: `let`, `fn`, and expressions that stand alone.

use std::collections::HashMap;

use super::Checker;
use super::Effect;
use super::context::{Expected, Function, FunctionKind, ReasonKind};
use super::diagnostics::{Code, Diagnostic};
use super::effect::RefusedEffects;
use super::scope::{Binding, BindingKind, GenericName};
use crate::ast::{Expr, ExprId, Stmt, StmtId};
use crate::string_pool::StrId;
use crate::surface::{Declaration, FnSignature, GenericKind, Name, Param, StmtDetail};
use crate::types::{EffectRow, FnType, Generics, RowTail, Scheme, Type};

/// A `fn` whose signature is declared and whose body is still to check.
struct FnItem<'p> {
    name: StrId,
    signature: &'p FnSignature,
    param_names: &'p [StrId],
    params: &'p [Param],
    body: ExprId,
    generics: HashMap<StrId, GenericName>,
    ty: FnType,
}

impl<'p> Checker<'p> {
    /// The `struct`, `enum` and `effect` declarations, which the whole program
    /// sees.
    pub(super) fn declarations(&mut self) {
        for (_, declaration) in self.surface.declarations() {
            let (name, what) = match declaration {
                Declaration::Struct(declared) => {
                    self.reported_types.insert(declared.name.id);
                    (declared.name, "`struct` declarations are")
                }
                Declaration::Enum(declared) => {
                    self.reported_types.insert(declared.name.id);
                    (declared.name, "`enum` declarations are")
                }
                Declaration::Effect(declared) => {
                    let effects = &mut self.session.effects;
                    effects.insert(declared.name.id, Effect::Reported);
                    (declared.name, "`effect` declarations are")
                }
            };
            self.unsupported(name.span, what);
        }
    }

    /// Checks the statements of a block in the innermost scope.
    pub(super) fn statements(&mut self, statements: &'p [StmtId]) {
        for id in statements {
            match (self.stmt(*id), &self.surface.stmt(*id).detail) {
                (Stmt::Let { name, .. }, StmtDetail::Let(binding)) => {
                    self.scopes.announce(name, binding.name);
                }
                (Stmt::Fn { name, .. }, StmtDetail::Fn(signature)) => {
                    self.scopes.announce(name, signature.name);
                }
                _ => {}
            }
        }

        let mut rest = statements;
        while let Some((first, after)) = rest.split_first() {
            rest = after;
            match (self.stmt(*first), &self.surface.stmt(*first).detail) {
                (Stmt::Expr(expr), _) => self.expression_statement(*first, expr),
                (Stmt::Let { name, init }, StmtDetail::Let(binding)) => {
                    let expected = binding.ty.as_ref().map(|ty| {
                        Expected::because(self.lower_type(ty), ty.span, ReasonKind::Annotation)
                    });
                    let scheme = match expected {
                        Some(expected) => {
                            self.check(init, &expected);
                            Scheme::monomorphic(expected.ty)
                        }
                        None => {
                            let ty = self.infer(init);
                            if binding.mutable {
                                Scheme::monomorphic(ty)
                            } else {
                                self.bound_type(init, ty)
                            }
                        }
                    };
                    let kind = if binding.mutable {
                        BindingKind::LetMut
                    } else {
                        BindingKind::Let
                    };
                    self.declare(name, Binding::new(scheme, kind, binding.name));
                }
                (Stmt::Fn { .. }, _) => {
                    let run = statements_of_run(statements, rest, |id| self.stmt(id));
                    rest = &rest[run.len() - 1..];
                    self.functions(run);
                }
                (Stmt::Declaration, _) => {}
                (stmt, detail) => unreachable!("{stmt:?} has the detail {detail:?}"),
            }
            if self.scopes.is_global() {
                self.settle_operators(0);
            }
        }
    }

    fn expression_statement(&mut self, id: StmtId, expr: ExprId) {
        let has_semicolon = self.surface.stmt(id).span.end != self.span(expr).end;
        if has_semicolon {
            self.infer(expr);
        } else {
            let unit = Expected::because(Type::Unit, self.span(expr), ReasonKind::Statement);
            self.check(expr, &unit);
        }
    }

    /// What a name bound to `init` means. It is generic if `init` makes nothing
    /// that two uses of the name could share.
    pub(super) fn bound_type(&mut self, init: ExprId, ty: Type) -> Scheme {
        if self.is_value(init) {
            self.generalize(&ty)
        } else {
            Scheme::monomorphic(ty)
        }
    }

    fn is_value(&self, id: ExprId) -> bool {
        match self.expr(id) {
            Expr::Unit
            | Expr::Bool(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::String(_)
            | Expr::Identifier(_)
            | Expr::Path { .. }
            | Expr::Closure { .. } => true,
            Expr::Tuple {
                elems_start,
                elems_count,
            } => self
                .arena
                .get_expr_list(elems_start, elems_count)
                .iter()
                .all(|elem| self.is_value(*elem)),
            _ => false,
        }
    }

    /// Turns the variables that only `ty` has into generic parameters.
    fn generalize(&mut self, ty: &Type) -> Scheme {
        let mut generics = Generics::default();
        let free = self.solver.free_vars(ty);
        if !free.is_empty() {
            let fixed = self.fixed_vars();
            let unnamed = self.session.unnamed;
            for var in free.types.difference(&fixed.types) {
                let param = self.session.declarations.declare_type_param(unnamed);
                self.solve(&Type::Var(*var), &Type::Param(param));
                generics.types.push(param);
            }
            for var in free.rows.difference(&fixed.rows) {
                let param = self.session.declarations.declare_row_param(unnamed);
                let row = EffectRow::new([], RowTail::Param(param));
                match self.solver.unify_rows(&EffectRow::of_var(*var), &row) {
                    Ok(()) => generics.rows.push(param),
                    // It must end in a parameter of a function around, so it is
                    // that parameter.
                    Err(_) => self.solver.close_row(&EffectRow::of_var(*var)),
                }
            }
        }
        // Not `zonk`: a variable that stays can still get more effects.
        Scheme {
            generics,
            ty: self.solver.expand(ty),
        }
    }

    fn declare(&mut self, name: StrId, binding: Binding) {
        let text = self.text(name);
        let Some(span) = binding.declared else {
            unreachable!("a new binding has a place");
        };
        if text == "_" {
            return;
        }
        let Some(first) = self.scopes.declare(name, binding) else {
            return;
        };
        let diagnostic = match first.declared {
            Some(first) => Diagnostic::new(
                Code::Redeclaration,
                format!("`{text}` is declared twice"),
                span,
                format!("`{text}` is already declared in this block"),
            )
            .with_label(first, "first declared here"),
            None => Diagnostic::new(
                Code::Redeclaration,
                format!("`{text}` is declared twice"),
                span,
                format!("an earlier program already declares `{text}`"),
            ),
        };
        self.report(diagnostic.with_help("pick another name, or declare it in a block of its own"));
    }

    /// Checks `fn` statements that follow each other. They see one another.
    fn functions(&mut self, run: &'p [StmtId]) {
        let items: Vec<FnItem> = run
            .iter()
            .filter_map(
                |id| match (self.stmt(*id), &self.surface.stmt(*id).detail) {
                    (
                        Stmt::Fn {
                            name,
                            params_start,
                            params_count,
                            body,
                        },
                        StmtDetail::Fn(signature),
                    ) => Some(self.declare_function(
                        name,
                        signature,
                        self.arena.get_param_list(params_start, params_count),
                        self.surface.params(params_start, params_count),
                        body,
                    )),
                    _ => None,
                },
            )
            .collect();
        for item in items {
            self.function_body(item);
        }
    }

    fn declare_function(
        &mut self,
        name: StrId,
        signature: &'p FnSignature,
        param_names: &'p [StrId],
        params: &'p [Param],
        body: ExprId,
    ) -> FnItem<'p> {
        let (generics, names) = self.lower_generics(&signature.generics);
        self.generics.push(names);
        let types = param_names
            .iter()
            .zip(params)
            .map(|(name, param)| match &param.ty {
                Some(ty) => self.lower_type(ty),
                None => {
                    let text = self.text(*name);
                    self.report(
                        Diagnostic::new(
                            Code::AnnotationNeeded,
                            "a parameter of a `fn` needs a type",
                            param.name,
                            format!("parameter `{text}` needs a type"),
                        )
                        .with_help(format!("write `{text}: i64`, or the type that it takes")),
                    );
                    Type::Error
                }
            })
            .collect();
        let ret = signature
            .ret
            .as_ref()
            .map_or(Type::Unit, |ret| self.lower_type(ret));
        let effects = self.lower_row(signature.effects.as_ref());
        let names = self.generics.pop().expect("pushed above");

        let ty = FnType {
            params: types,
            ret: Box::new(ret),
            effects,
        };
        let scheme = Scheme {
            generics,
            ty: Type::Fn(ty.clone()),
        };
        let mut binding = Binding::new(scheme, BindingKind::Fn, signature.name);
        binding.params = params
            .iter()
            .map(|param| param.ty.as_ref().map_or(param.name, |ty| ty.span))
            .collect();
        self.declare(name, binding);
        FnItem {
            name,
            signature,
            param_names,
            params,
            body,
            generics: names,
            ty,
        }
    }

    fn function_body(&mut self, mut item: FnItem<'p>) {
        let waiting = self.pending.len();
        let ret = (*item.ty.ret).clone();
        let ret = match &item.signature.ret {
            Some(written) => Expected::because(ret, written.span, ReasonKind::Return),
            None => Expected::because(ret, item.signature.name, ReasonKind::NoReturn),
        };
        self.generics.push(std::mem::take(&mut item.generics));
        self.begin_function(Function {
            kind: FunctionKind::Fn(Name {
                id: item.name,
                span: item.signature.name,
            }),
            ret: ret.clone(),
            ambient: item.ty.effects.clone(),
        });
        for ((name, param), ty) in item
            .param_names
            .iter()
            .zip(item.params)
            .zip(&item.ty.params)
        {
            self.bind_local(*name, param.name, ty.clone());
        }

        self.check(item.body, &ret);
        self.settle_operators(waiting);

        let refused = self.end_function(&[]);
        self.explain_missing_effects(&item, refused);
        self.generics.pop();
    }

    /// Adds the signature that a function needs to each report of an effect
    /// that it misses.
    fn explain_missing_effects(&mut self, item: &FnItem, refused: RefusedEffects) {
        let row = item.ty.effects.with_effects(refused.effects);
        let row = match (refused.param, row.tail()) {
            (Some(param), RowTail::Closed) => {
                EffectRow::new(row.effects().iter().copied(), RowTail::Param(param))
            }
            // No signature has both rows.
            (Some(_), _) => return,
            (None, _) => row,
        };
        let types = item.ty.params.iter().chain([&*item.ty.ret]);
        if refused.reports.is_empty() || types.into_iter().any(super::contains_error) {
            return;
        }
        let help = format!("change the signature to `{}`", self.signature(item, &row));
        for report in refused.reports {
            self.diagnostics[report].help.push(help.clone());
        }
    }

    /// The first line of a `fn`, with `row` for its effects.
    fn signature(&self, item: &FnItem, row: &EffectRow) -> String {
        let names = self.names();
        let generics: Vec<String> = item
            .signature
            .generics
            .iter()
            .map(|param| match param.kind {
                GenericKind::Type => self.text(param.name.id).to_string(),
                GenericKind::Effect => {
                    format!("effect {}", self.text(param.name.id))
                }
            })
            .collect();
        let generics = match generics.as_slice() {
            [] => String::new(),
            generics => format!("<{}>", generics.join(", ")),
        };
        let params: Vec<String> = item
            .param_names
            .iter()
            .zip(&item.ty.params)
            .map(|(name, ty)| format!("{}: {}", self.text(*name), names.of(ty)))
            .collect();
        let ret = match &*item.ty.ret {
            // Without parentheses the row would read as the returned function's.
            ty @ Type::Fn(_) => format!("({})", names.of(ty)),
            ty => names.of(ty).to_string(),
        };
        format!(
            "fn {}{generics}({}) -> {ret} / {}",
            self.text(item.name),
            params.join(", "),
            names.of(row)
        )
    }
}

/// The `fn` statements from the one before `rest` on, up to a statement that
/// runs. A declaration runs nothing.
fn statements_of_run<'p>(
    statements: &'p [StmtId],
    rest: &[StmtId],
    stmt: impl Fn(StmtId) -> Stmt,
) -> &'p [StmtId] {
    let from = &statements[statements.len() - rest.len() - 1..];
    let end = from
        .iter()
        .position(|id| !matches!(stmt(*id), Stmt::Fn { .. } | Stmt::Declaration))
        .unwrap_or(from.len());
    &from[..end]
}
