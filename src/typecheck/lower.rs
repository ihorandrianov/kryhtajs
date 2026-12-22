//! Turns the types and effect rows that a program writes into checker types.

use std::collections::HashMap;

use super::diagnostics::{Code, Diagnostic};
use super::report::count;
use super::scope::GenericName;
use super::{Checker, Effect};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::surface::{GenericKind, GenericParam, Name, RowExpr, TypeExpr, TypeKind};
use crate::types::{EffectRow, Generics, RowTail, Type};

impl Checker<'_> {
    /// Declares the generic parameters of one `fn`.
    pub(super) fn lower_generics(
        &mut self,
        params: &[GenericParam],
    ) -> (Generics, HashMap<StrId, GenericName>) {
        let mut generics = Generics::default();
        let mut names = HashMap::new();
        let mut places: HashMap<StrId, Span> = HashMap::new();
        for GenericParam { kind, name } in params {
            if let Some(first) = places.get(&name.id) {
                let text = self.text(name.id);
                self.report(
                    Diagnostic::new(
                        Code::DuplicateGeneric,
                        format!("duplicate generic parameter `{text}`"),
                        name.span,
                        format!("`{text}` is already a parameter of this function"),
                    )
                    .with_label(*first, "first declared here"),
                );
                continue;
            }
            places.insert(name.id, name.span);
            let declarations = &mut self.session.declarations;
            let entry = match kind {
                GenericKind::Type => {
                    let id = declarations.declare_type_param(name.id);
                    generics.types.push(id);
                    GenericName::Type(id)
                }
                GenericKind::Effect => {
                    let id = declarations.declare_row_param(name.id);
                    generics.rows.push(id);
                    GenericName::Row(id)
                }
            };
            names.insert(name.id, entry);
        }
        (generics, names)
    }

    fn generic(&self, name: StrId) -> Option<GenericName> {
        self.generics
            .iter()
            .rev()
            .find_map(|names| names.get(&name))
            .copied()
    }

    pub(super) fn lower_type(&mut self, ty: &TypeExpr) -> Type {
        match &ty.kind {
            TypeKind::Unit => Type::Unit,
            TypeKind::Never => Type::Never,
            TypeKind::Named { name, args } => self.lower_named(*name, args, ty.span),
            TypeKind::Tuple(items) => {
                Type::Tuple(items.iter().map(|item| self.lower_type(item)).collect())
            }
            TypeKind::Fn {
                params,
                ret,
                effects,
            } => {
                let params = params.iter().map(|param| self.lower_type(param)).collect();
                let ret = ret.as_ref().map_or(Type::Unit, |ret| self.lower_type(ret));
                let effects = self.lower_row(effects.as_ref());
                Type::function(params, ret, effects)
            }
            TypeKind::Handler { .. } => self.unsupported(ty.span, "`Handler` types are"),
        }
    }

    fn lower_named(&mut self, name: Name, args: &[TypeExpr], span: Span) -> Type {
        let text = self.text(name.id);
        let takes = |checker: &mut Self, wanted: usize, ty: fn(Vec<Type>) -> Type| {
            let lowered: Vec<Type> = args.iter().map(|arg| checker.lower_type(arg)).collect();
            if lowered.len() == wanted {
                return ty(lowered);
            }
            checker.report(Diagnostic::new(
                Code::WrongTypeArguments,
                format!("wrong number of type arguments for `{text}`"),
                span,
                format!(
                    "`{text}` takes {}, got {}",
                    count(wanted, "type argument"),
                    args.len()
                ),
            ));
            Type::Error
        };

        if self.reported_types.contains(&name.id) {
            return Type::Error;
        }
        match self.generic(name.id) {
            Some(GenericName::Type(id)) => {
                return match takes(self, 0, |_| Type::Unit) {
                    Type::Error => Type::Error,
                    _ => Type::Param(id),
                };
            }
            Some(GenericName::Row(_)) => {
                self.report(
                    Diagnostic::new(
                        Code::UnknownType,
                        "expected a type",
                        span,
                        format!("`{text}` is an effect row, not a type"),
                    )
                    .with_help(format!(
                        "an effect row stands after a `/`, as in `fn() / {text}`"
                    )),
                );
                return Type::Error;
            }
            None => {}
        }
        match text {
            "bool" => takes(self, 0, |_| Type::Bool),
            "i64" => takes(self, 0, |_| Type::I64),
            "f64" => takes(self, 0, |_| Type::F64),
            "str" => takes(self, 0, |_| Type::Str),
            "Vec" => takes(self, 1, |mut args| Type::vec(args.remove(0))),
            "Map" | "Fiber" => self.unsupported(span, &format!("`{text}` types are")),
            _ => {
                let mut diagnostic = Diagnostic::new(
                    Code::UnknownType,
                    format!("unknown type `{text}`"),
                    name.span,
                    format!("unknown type `{text}`"),
                );
                if let Some(similar) = similar_type(text) {
                    diagnostic = diagnostic.with_help(format!("did you mean `{similar}`?"));
                }
                self.report(diagnostic);
                Type::Error
            }
        }
    }

    /// No row means that a function is pure.
    pub(super) fn lower_row(&mut self, row: Option<&RowExpr>) -> EffectRow {
        let Some(row) = row else {
            return EffectRow::pure();
        };
        let effects: Vec<_> = row
            .effects
            .iter()
            .filter_map(|name| match self.session.effects.get(&name.id) {
                Some(Effect::Known(id)) => Some(*id),
                Some(Effect::Reported) => None,
                Some(Effect::NotSupported) => {
                    let text = self.text(name.id);
                    self.unsupported(name.span, &format!("the effect `{text}` is"));
                    None
                }
                None => {
                    self.report_unknown_effect(name.id, name.span);
                    None
                }
            })
            .collect();
        let tail = row
            .tail
            .and_then(|tail| self.lower_tail(tail))
            .unwrap_or(RowTail::Closed);
        EffectRow::new(effects, tail)
    }

    fn lower_tail(&mut self, name: Name) -> Option<RowTail> {
        let text = self.text(name.id);
        let known_type = matches!(text, "bool" | "i64" | "f64" | "str" | "Vec");
        let (label, help) = match self.generic(name.id) {
            Some(GenericName::Row(id)) => return Some(RowTail::Param(id)),
            Some(GenericName::Type(_)) => (
                format!("`{text}` is a type, not an effect row"),
                format!("declare it as `effect {text}` to use it as a row"),
            ),
            None if known_type => (
                format!("`{text}` is a type, not an effect row"),
                "a row is a list of effects, as in `{Print}`".to_string(),
            ),
            None if self.session.effects.contains_key(&name.id) => (
                format!("`{text}` is one effect, not a row"),
                format!("write `{{{text}}}`"),
            ),
            None => (
                format!("unknown effect row `{text}`"),
                format!("declare it as a parameter of the function, as in `<effect {text}>`"),
            ),
        };
        self.report(
            Diagnostic::new(
                Code::UnknownType,
                "expected an effect row",
                name.span,
                label,
            )
            .with_help(help),
        );
        None
    }
}

/// What a name from another language is called here.
fn similar_type(name: &str) -> Option<&'static str> {
    Some(match name {
        "int" | "Int" | "integer" | "number" | "long" | "i8" | "i16" | "i32" | "i128" | "isize"
        | "u8" | "u16" | "u32" | "u64" | "u128" | "usize" => "i64",
        "float" | "Float" | "double" | "f32" => "f64",
        "string" | "String" | "Str" => "str",
        "boolean" | "Bool" | "Boolean" => "bool",
        "unit" | "Unit" | "void" => "()",
        "never" | "Never" => "!",
        "Array" | "List" | "array" | "list" | "vec" => "Vec",
        _ => return None,
    })
}
