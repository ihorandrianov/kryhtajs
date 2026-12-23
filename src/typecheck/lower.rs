//! Turns the types and effect rows that a program writes into checker types.

use std::collections::{BTreeSet, HashMap};

use super::declare::NominalUse;
use super::diagnostics::{Code, Diagnostic};
use super::report::count;
use super::scope::GenericName;
use super::{Checker, Effect};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::surface::{GenericKind, GenericParam, Name, RowExpr, TypeExpr, TypeKind};
use crate::type_table::is_built_in;
use crate::types::{EffectDefId, EffectRow, Generics, HandlerType, RowTail, Type};

impl Checker<'_> {
    /// Declares the generic parameters of one `owner`, a function or a type.
    pub(super) fn lower_generics(
        &mut self,
        params: &[GenericParam],
        owner: &str,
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
                        format!("`{text}` is already a parameter of this {owner}"),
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

    pub(super) fn is_generic(&self, name: StrId) -> bool {
        self.generic(name).is_some()
    }

    pub(super) fn lower_type(&mut self, ty: &TypeExpr) -> Type {
        let lowered = self.lower_part(ty);
        if self.solver.fits(&lowered) {
            return lowered;
        }
        self.report_too_large(ty.span);
        Type::Error
    }

    fn lower_part(&mut self, ty: &TypeExpr) -> Type {
        match &ty.kind {
            TypeKind::Unit => Type::Unit,
            TypeKind::Never => Type::Never,
            TypeKind::Named { name, args } => self.lower_named(*name, args, ty.span),
            TypeKind::Tuple(items) => {
                Type::Tuple(items.iter().map(|item| self.lower_part(item)).collect())
            }
            TypeKind::Fn {
                params,
                ret,
                effects,
            } => {
                let params = params.iter().map(|param| self.lower_part(param)).collect();
                let ret = ret.as_ref().map_or(Type::Unit, |ret| self.lower_part(ret));
                let effects = self.lower_row(effects.as_ref());
                Type::function(params, ret, effects)
            }
            TypeKind::Handler {
                input,
                output,
                handled,
                residual,
            } => Type::Handler(HandlerType {
                input: Box::new(self.lower_part(input)),
                output: Box::new(self.lower_part(output)),
                handled: self.lower_handled(&handled.effects),
                residual: self.lower_row(Some(residual)),
            }),
        }
    }

    fn lower_handled(&mut self, names: &[Name]) -> BTreeSet<EffectDefId> {
        let mut handled = BTreeSet::new();
        for name in names {
            let Some(effect) = self.handled_effect(*name) else {
                continue;
            };
            if !handled.insert(effect) {
                let text = self.text(name.id);
                self.report(Diagnostic::new(
                    Code::DuplicateClause,
                    format!("a handler handles `{text}` once"),
                    name.span,
                    format!("a second `{text}`"),
                ));
            }
        }
        handled
    }

    fn lower_named(&mut self, name: Name, args: &[TypeExpr], span: Span) -> Type {
        if self.reported_types.contains(&name.id) {
            return Type::Error;
        }
        let text = self.text(name.id);
        match self.generic(name.id) {
            Some(GenericName::Type(id)) => {
                let args = self.type_args(name, args, 0, span);
                return args.map_or(Type::Error, |_| Type::Param(id));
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
        let def = self.session.types.find(name.id);
        let wanted = match (text, def) {
            ("bool" | "i64" | "f64" | "str", _) => 0,
            ("Vec", _) => 1,
            ("Map", _) => 2,
            ("Fiber", _) => return self.unsupported(span, "`Fiber` types are"),
            (_, Some(def)) => {
                let def = self.session.declarations.type_def(def);
                def.type_params.len()
            }
            (_, None) => {
                self.report_unknown_type(name);
                return Type::Error;
            }
        };
        let Some(mut lowered) = self.type_args(name, args, wanted, span) else {
            return Type::Error;
        };
        match (text, def) {
            ("bool", _) => Type::Bool,
            ("i64", _) => Type::I64,
            ("f64", _) => Type::F64,
            ("str", _) => Type::Str,
            ("Vec", _) => Type::vec(lowered.remove(0)),
            ("Map", _) => {
                let value = lowered.remove(1);
                let key = lowered.remove(0);
                if self.check_key(&key, args[0].span) {
                    Type::map(key, value)
                } else {
                    Type::Error
                }
            }
            (_, Some(def)) => {
                self.nominal_uses.push(NominalUse {
                    def,
                    args: lowered.clone(),
                    span,
                });
                Type::Nominal(def, lowered)
            }
            (_, None) => unreachable!("reported above"),
        }
    }

    /// The type arguments of `name`, which takes `wanted` of them.
    fn type_args(
        &mut self,
        name: Name,
        args: &[TypeExpr],
        wanted: usize,
        span: Span,
    ) -> Option<Vec<Type>> {
        let lowered: Vec<Type> = args.iter().map(|arg| self.lower_part(arg)).collect();
        if lowered.len() == wanted {
            return Some(lowered);
        }
        let text = self.text(name.id);
        self.report(Diagnostic::new(
            Code::WrongTypeArguments,
            format!("wrong number of type arguments for `{text}`"),
            span,
            format!(
                "`{text}` takes {}, got {}",
                count(wanted, "type argument"),
                args.len()
            ),
        ));
        None
    }

    pub(super) fn report_unknown_type(&mut self, name: Name) {
        let text = self.text(name.id);
        let unknown = format!("unknown type `{text}`");
        let mut diagnostic =
            Diagnostic::new(Code::UnknownType, unknown.clone(), name.span, unknown);
        if let Some(similar) = similar_type(text) {
            diagnostic = diagnostic.with_help(format!("did you mean `{similar}`?"));
        }
        self.report(diagnostic);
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
        let known_type = is_built_in(text) || self.session.types.find(name.id).is_some();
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
                format!("a `fn` can declare it, as in `fn f<effect {text}>(..)`"),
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
        "HashMap" | "BTreeMap" | "Dict" | "Object" | "dict" | "object" | "map" => "Map",
        "Maybe" | "Optional" | "option" => "Option",
        _ => return None,
    })
}
