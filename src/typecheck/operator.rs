//! Operators, and the ones that wait until their operands are known.

use std::collections::HashSet;

use super::Checker;
use super::context::{Expected, ReasonKind};
use super::diagnostics::{Code, Diagnostic};
use crate::ast::{BinaryOp, Expr, ExprId, UnaryOp};
use crate::span::Span;
use crate::types::Type;

/// An operator on values that all have one type.
#[derive(Debug, Clone, Copy)]
struct Operator {
    symbol: &'static str,
    takes: Operands,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Operands {
    Numbers,
    NumbersAndStrings,
    /// Primitives, and tuples, structs and enums whose parts are comparable:
    /// the values that `==` compares.
    Comparable,
}

/// An operator whose operand type is not known yet. It is settled at the end
/// of the `fn` or the top-level statement around it.
#[derive(Debug)]
pub(super) struct PendingOperator {
    operator: Operator,
    pub(super) operand: Type,
    /// The operand to mark in a report.
    span: Span,
}

enum Verdict {
    Takes,
    /// The type that the operator does not take, which can be a part of the
    /// operand.
    Refuses(Type),
    Unknown,
    /// The operand has more than [`MAX_COMPARED`] parts of different types.
    TooLarge,
}

/// How many parts of an operand of `==` the checker looks at. Structs can
/// contain each other in many more combinations than a program can write.
const MAX_COMPARED: usize = 10_000;

impl Operands {
    fn describe(self) -> &'static str {
        match self {
            Operands::Numbers => "`i64` or `f64`",
            Operands::NumbersAndStrings => "`i64`, `f64` or `str`",
            Operands::Comparable => {
                "`()`, `bool`, `i64`, `f64`, `str`, or a tuple, struct or enum of them"
            }
        }
    }
}

impl Checker<'_> {
    /// `a + b + c` nests on its left side as deep as it is long, so this walks
    /// down that side instead of calling itself.
    pub(super) fn binary(&mut self, id: ExprId) -> Type {
        let mut chain = vec![];
        let mut left = id;
        while let Expr::Binary {
            op,
            left: next,
            right,
        } = self.expr(left)
        {
            chain.push((left, op, right));
            left = next;
        }
        let mut ty = self.infer(left);
        for (id, op, right) in chain.into_iter().rev() {
            let result = self.binary_step(op, (left, ty), right);
            ty = self.record(id, result);
            left = id;
        }
        ty
    }

    fn binary_step(
        &mut self,
        op: BinaryOp,
        (left, left_ty): (ExprId, Type),
        right: ExprId,
    ) -> Type {
        let takes = match op {
            BinaryOp::And | BinaryOp::Or => {
                self.fit(left, &Expected::plain(Type::Bool), left_ty);
                self.branch(|checker| checker.check(right, &Expected::plain(Type::Bool)));
                return Type::Bool;
            }
            BinaryOp::Add | BinaryOp::Lt | BinaryOp::Le | BinaryOp::Gt | BinaryOp::Ge => {
                Operands::NumbersAndStrings
            }
            BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => Operands::Numbers,
            BinaryOp::Eq | BinaryOp::Ne => Operands::Comparable,
        };
        let operator = Operator {
            symbol: op.symbol(),
            takes,
        };
        let operand = self.operands(operator, (left, left_ty), right);
        match op {
            BinaryOp::Add | BinaryOp::Sub | BinaryOp::Mul | BinaryOp::Div | BinaryOp::Mod => {
                operand
            }
            _ => match operand {
                Type::Error | Type::Never => operand,
                _ => Type::Bool,
            },
        }
    }

    /// The one type of both operands.
    fn operands(
        &mut self,
        operator: Operator,
        (left, left_ty): (ExprId, Type),
        right: ExprId,
    ) -> Type {
        let left_ty = self.solver.resolve(&left_ty);
        if let Verdict::Refuses(part) = self.verdict(operator, &left_ty) {
            self.report_operand(operator, &left_ty, &part, self.span(left));
            self.infer_misplaced(right);
            return Type::Error;
        }
        let right_ty = self.infer(right);
        let right_ty = self.solver.resolve(&right_ty);
        // An operand that leaves decides nothing.
        let (operand, marked) = match (&left_ty, &right_ty) {
            (Type::Never, _) => (right_ty, right),
            (_, Type::Never) => (left_ty, left),
            _ => {
                if let Err(error) = self.solver.unify(&left_ty, &right_ty) {
                    let expected = Expected::because(left_ty, self.span(left), ReasonKind::SameAs);
                    self.report_mismatch(right, &error, expected.reason);
                    return Type::Error;
                }
                let decided_by_right = matches!(left_ty, Type::Var(_));
                let marked = if decided_by_right && !matches!(right_ty, Type::Var(_)) {
                    right
                } else {
                    left
                };
                (left_ty, marked)
            }
        };
        self.apply(operator, operand, self.span(marked))
    }

    pub(super) fn unary(&mut self, op: UnaryOp, operand: ExprId) -> Type {
        let result = match op {
            UnaryOp::Not => {
                self.check(operand, &Expected::plain(Type::Bool));
                return Type::Bool;
            }
            UnaryOp::Neg => None,
            UnaryOp::ToI64 => Some(Type::I64),
            UnaryOp::ToF64 => Some(Type::F64),
        };
        let operator = Operator {
            symbol: op.symbol(),
            takes: Operands::Numbers,
        };
        let ty = self.infer(operand);
        let ty = self.apply(operator, ty, self.span(operand));
        match (result, &ty) {
            (_, Type::Never) => ty,
            (Some(result), _) => result,
            (None, _) => ty,
        }
    }

    /// Checks that `operator` takes values of type `operand`, now or once the
    /// type is known. Returns the operand type.
    fn apply(&mut self, operator: Operator, operand: Type, span: Span) -> Type {
        match self.verdict(operator, &operand) {
            Verdict::Takes => operand,
            Verdict::Refuses(part) => {
                self.report_operand(operator, &operand, &part, span);
                Type::Error
            }
            Verdict::TooLarge => {
                self.report_too_large(span);
                Type::Error
            }
            Verdict::Unknown => {
                self.pending.push(PendingOperator {
                    operator,
                    operand: operand.clone(),
                    span,
                });
                operand
            }
        }
    }

    fn verdict(&mut self, operator: Operator, operand: &Type) -> Verdict {
        match (self.solver.resolve(operand), operator.takes) {
            (Type::Error | Type::Never | Type::I64 | Type::F64, _) => Verdict::Takes,
            (Type::Str, Operands::NumbersAndStrings) => Verdict::Takes,
            (Type::Var(_), _) => Verdict::Unknown,
            (_, Operands::Comparable) => self.compares(operand),
            (refused, Operands::Numbers | Operands::NumbersAndStrings) => Verdict::Refuses(refused),
        }
    }

    /// Whether values of type `ty` have `==`. A type can contain itself, so each
    /// one is looked at once. There are finitely many, because a recursive type
    /// contains itself only with the same type arguments.
    fn compares(&mut self, ty: &Type) -> Verdict {
        let mut seen = HashSet::new();
        let mut looked_at = 0;
        let mut waiting = vec![ty.clone()];
        let mut verdict = Verdict::Takes;
        while let Some(ty) = waiting.pop() {
            looked_at += 1;
            if looked_at > MAX_COMPARED || !self.solver.fits(&ty) {
                return Verdict::TooLarge;
            }
            match self.solver.resolve(&ty) {
                Type::Error
                | Type::Never
                | Type::Unit
                | Type::Bool
                | Type::I64
                | Type::F64
                | Type::Str => {}
                Type::Var(_) => verdict = Verdict::Unknown,
                Type::Tuple(items) => waiting.extend(items.into_iter().rev()),
                Type::Nominal(def, args) => {
                    let ty = self.solver.expand(&Type::Nominal(def, args.clone()));
                    if seen.insert(ty) {
                        let substitution = self.shared_args(def, &args);
                        let def = self.session.declarations.type_def(def);
                        let parts = def.body().component_types().into_iter().rev();
                        waiting.extend(parts.map(|part| part.substitute(&substitution)));
                    }
                }
                refused @ (Type::Vec(_)
                | Type::Map(..)
                | Type::Fiber(_)
                | Type::Fn(_)
                | Type::Handler(_)
                | Type::Param(_)) => return Verdict::Refuses(refused),
            }
        }
        verdict
    }

    /// Settles the operators that wait since there were `from` of them.
    pub(super) fn settle_operators(&mut self, from: usize) {
        for waiting in self.pending.split_off(from) {
            match self.verdict(waiting.operator, &waiting.operand) {
                Verdict::Takes => {}
                Verdict::Refuses(part) => {
                    self.report_operand(waiting.operator, &waiting.operand, &part, waiting.span);
                }
                Verdict::TooLarge => self.report_too_large(waiting.span),
                Verdict::Unknown => {
                    self.report_unknown_operand(waiting.span);
                    self.poison(&waiting.operand);
                }
            }
        }
    }

    /// `part` is what the operator does not take: `operand` or a part of it.
    fn report_operand(&mut self, operator: Operator, operand: &Type, part: &Type, span: Span) {
        let Operator { symbol, takes } = operator;
        let ty = self.show(operand);
        let part = self.show(part);
        let help = if part == ty {
            format!("`{symbol}` takes {}", takes.describe())
        } else {
            format!("`{ty}` contains `{part}`, which has no `{symbol}`")
        };
        self.report(
            Diagnostic::new(
                Code::Operands,
                format!("wrong operand for `{symbol}`"),
                span,
                format!("`{symbol}` does not take `{ty}`"),
            )
            .with_help(help),
        );
    }
}
