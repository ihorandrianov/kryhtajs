//! Operators, and the ones that wait until their operands are known.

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
    /// Primitives and tuples of them, the values that `==` compares.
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
    Refuses,
    Unknown,
}

impl Operands {
    fn describe(self) -> &'static str {
        match self {
            Operands::Numbers => "`i64` or `f64`",
            Operands::NumbersAndStrings => "`i64`, `f64` or `str`",
            Operands::Comparable => "`()`, `bool`, `i64`, `f64`, `str` or a tuple of them",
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
        if let Verdict::Refuses = self.verdict(operator, &left_ty) {
            self.report_operand(operator, &left_ty, self.span(left));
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
            Verdict::Refuses => {
                self.report_operand(operator, &operand, span);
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

    fn verdict(&self, operator: Operator, operand: &Type) -> Verdict {
        match (self.solver.resolve(operand), operator.takes) {
            (Type::Error | Type::Never, _) => Verdict::Takes,
            (Type::Var(_), _) => Verdict::Unknown,
            (Type::I64 | Type::F64, _) => Verdict::Takes,
            (Type::Str, Operands::NumbersAndStrings | Operands::Comparable) => Verdict::Takes,
            (Type::Unit | Type::Bool, Operands::Comparable) => Verdict::Takes,
            (Type::Tuple(items), Operands::Comparable) => {
                let mut result = Verdict::Takes;
                for item in &items {
                    match self.verdict(operator, item) {
                        Verdict::Takes => {}
                        Verdict::Refuses => return Verdict::Refuses,
                        Verdict::Unknown => result = Verdict::Unknown,
                    }
                }
                result
            }
            _ => Verdict::Refuses,
        }
    }

    /// Settles the operators that wait since there were `from` of them.
    pub(super) fn settle_operators(&mut self, from: usize) {
        for waiting in self.pending.split_off(from) {
            match self.verdict(waiting.operator, &waiting.operand) {
                Verdict::Takes => {}
                Verdict::Refuses => {
                    self.report_operand(waiting.operator, &waiting.operand, waiting.span);
                }
                Verdict::Unknown => {
                    self.report_unknown_operand(waiting.span);
                    self.poison(&waiting.operand);
                }
            }
        }
    }

    fn report_operand(&mut self, operator: Operator, operand: &Type, span: Span) {
        let Operator { symbol, takes } = operator;
        let ty = self.show(operand);
        self.report(
            Diagnostic::new(
                Code::Operands,
                format!("wrong operand for `{symbol}`"),
                span,
                format!("`{symbol}` does not take `{ty}`"),
            )
            .with_help(format!("`{symbol}` takes {}", takes.describe())),
        );
    }
}
