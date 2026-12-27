//! `Map::new()` and the rule for keys.
//!
//! A key is a `bool`, an `i64` or a `str`. A type that is written is checked where
//! it is written. The key of `Map::new()` may be known only later, so it waits
//! until the program is checked. Until then its variable cannot become generic,
//! because a generic parameter is no key.

use super::diagnostics::{Code, Diagnostic};
use super::{Checker, Unknown, UnknownOrigin};
use crate::ast::ExprId;
use crate::span::Span;
use crate::types::{EffectRow, Type};

/// The key type of one `Map::new()`.
#[derive(Debug)]
pub(super) struct PendingKey {
    pub(super) ty: Type,
    /// The call.
    span: Span,
}

pub(super) fn is_key(ty: &Type) -> bool {
    matches!(ty, Type::Bool | Type::I64 | Type::Str | Type::Never)
}

impl Checker<'_> {
    pub(super) fn new_map(&mut self, id: ExprId, callee: ExprId, args: &[ExprId]) -> Type {
        let (key, value) = (self.solver.fresh_type(), self.solver.fresh_type());
        let ty = Type::map(key.clone(), value);
        let function = Type::function(vec![], ty.clone(), EffectRow::pure());
        self.record(callee, function);
        if !self.arguments(id, "`Map::new`", vec![], args, None) {
            self.poison(&ty);
            return ty;
        }
        let span = self.span(id);
        self.keys.push(PendingKey { ty: key, span });
        self.unknowns.push(Unknown {
            ty: ty.clone(),
            span,
            origin: UnknownOrigin::Entries,
        });
        ty
    }

    /// Checks the keys that waited. Every type is known by now or reported.
    pub(super) fn settle_keys(&mut self) {
        for PendingKey { ty, span } in std::mem::take(&mut self.keys) {
            self.check_key(&ty, span);
        }
    }

    pub(super) fn check_key(&mut self, ty: &Type, span: Span) -> bool {
        match self.solver.resolve(ty) {
            Type::Error => return true,
            Type::Var(_) => unreachable!("only a key that waits can be unknown"),
            key if is_key(&key) => return true,
            _ => {}
        }
        let shown = self.show(ty);
        self.report(
            Diagnostic::new(
                Code::WrongKey,
                format!("`{shown}` is no key"),
                span,
                format!("`{shown}` cannot be the key of a `Map`"),
            )
            .with_help("a key is a `bool`, an `i64` or a `str`"),
        );
        false
    }
}
