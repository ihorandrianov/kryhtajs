//! Structs and enums: how a program names them, builds them and reads them.

use super::context::{Expected, Reason, ReasonKind};
use super::diagnostics::{Code, Diagnostic};
use super::report::list;
use super::{Checker, Unknown, UnknownOrigin, contains_error};
use crate::ast::{Expr, ExprId};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::surface::Name;
use crate::type_table::{PayloadShape, RecordId, VariantId, field_slots, is_built_in};
use crate::types::{EffectRow, StructField, Substitution, Type, TypeBody, TypeDefId};

/// What names the fields of a struct or a variant.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum FieldNames {
    /// Every field once.
    Literal,
    /// With `rest` it ends in `..` and can leave fields out.
    Pattern { rest: bool },
}

/// Where a variant is written in a form that it does not have.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum VariantUse {
    /// Alone, as if it were a value.
    Value,
    Constructor,
    Pattern,
}

/// The field that each given name means.
pub(super) struct FieldSlots {
    /// `None` for a name that was reported.
    pub(super) slots: Vec<Option<usize>>,
    pub(super) all_fit: bool,
}

impl Checker<'_> {
    // Names

    pub(super) fn type_name(&self, def: TypeDefId) -> &str {
        self.text(self.session.declarations.type_def(def).name)
    }

    /// `Point` or `Shape::Rect`
    pub(super) fn record_name(&self, record: RecordId) -> String {
        let name = self.type_name(record.def());
        match record {
            RecordId::Struct(_) => name.to_string(),
            RecordId::Variant(id) => {
                let variant = self.session.types.variant(id);
                let variant = variant.expect("the id is of this table").name;
                format!("{name}::{}", self.text(variant))
            }
        }
    }

    pub(super) fn payload_shape(&self, variant: VariantId) -> &PayloadShape {
        let variant = self.session.types.variant(variant);
        &variant.expect("the id is of this table").payload
    }

    /// The struct `name`. Reports it if there is none.
    pub(super) fn find_struct(&mut self, name: Name) -> Option<TypeDefId> {
        if self.reported_types.contains(&name.id) {
            return None;
        }
        let text = self.text(name.id);
        let found = self.session.types.find(name.id);
        let mut help = None;
        let label = match found {
            _ if self.is_generic(name.id) || is_built_in(text) => {
                format!("`{text}` is not a struct")
            }
            None => {
                self.report_unknown_type(name);
                return None;
            }
            Some(def) => {
                let Some(variants) = self.session.types.variants(def) else {
                    return Some(def);
                };
                help = (!variants.is_empty()).then(|| {
                    let first = RecordId::Variant(VariantId::nth(def, 0));
                    format!("name a variant, as in `{}`", self.record_name(first))
                });
                format!("`{text}` is an enum, not a struct")
            }
        };
        let mut diagnostic =
            Diagnostic::new(Code::NotAStruct, "expected a struct", name.span, label);
        diagnostic.help.extend(help);
        self.report(diagnostic);
        None
    }

    /// The variant `scope::name`, which is written at `path`. Reports it if there
    /// is none.
    pub(super) fn find_variant(
        &mut self,
        scope: StrId,
        name: Name,
        path: Span,
    ) -> Option<VariantId> {
        if self.reported_types.contains(&scope) {
            return None;
        }
        let (scope_text, text) = (self.text(scope), self.text(name.id));
        let Some(def) = self.session.types.find(scope) else {
            let unknown = format!("unknown name `{scope_text}::{text}`");
            self.report(Diagnostic::new(
                Code::UnknownName,
                unknown.clone(),
                path,
                unknown,
            ));
            return None;
        };
        let found = self.session.types.find_variant(def, name.id);
        if found.is_some() {
            return found;
        }
        let missing = format!("`{scope_text}` has no variant `{text}`");
        let mut diagnostic =
            Diagnostic::new(Code::UnknownMember, missing.clone(), name.span, missing);
        match self.session.types.variants(def) {
            None => {
                diagnostic.primary.span = path;
                diagnostic.primary.text =
                    format!("`{scope_text}` is a struct, so it has no variants");
            }
            Some([]) => {}
            Some(variants) => {
                let names = variants.iter().map(|variant| variant.name);
                diagnostic = diagnostic.with_help(self.having(scope_text, "variant", names));
            }
        }
        self.report(diagnostic);
        None
    }

    /// "`P` has the fields `x` and `y`"
    fn having(&self, owner: &str, what: &str, names: impl Iterator<Item = StrId>) -> String {
        let names: Vec<String> = names.map(|name| format!("`{}`", self.text(name))).collect();
        let plural = if names.len() == 1 { "" } else { "s" };
        format!("`{owner}` has the {what}{plural} {}", list(&names))
    }

    /// How a program writes a variant.
    fn variant_form(&self, variant: VariantId) -> String {
        let name = self.record_name(RecordId::Variant(variant));
        match self.payload_shape(variant) {
            PayloadShape::Unit => name,
            PayloadShape::Tuple(_) => format!("{name}(..)"),
            PayloadShape::Struct(fields) if fields.is_empty() => format!("{name} {{}}"),
            PayloadShape::Struct(fields) => {
                let fields: Vec<&str> = fields.iter().map(|field| self.text(*field)).collect();
                format!("{name} {{ {} }}", fields.join(", "))
            }
        }
    }

    pub(super) fn report_variant_form(&mut self, variant: VariantId, span: Span, used: VariantUse) {
        let name = self.record_name(RecordId::Variant(variant));
        let shape = self.payload_shape(variant);
        let form = match shape {
            PayloadShape::Unit => "no payload",
            PayloadShape::Tuple(_) => "a payload in parentheses",
            PayloadShape::Struct(_) => "named fields",
        };
        let mut help = format!("write `{}`", self.variant_form(variant));
        if let (VariantUse::Value, PayloadShape::Tuple(count)) = (used, shape) {
            let params: Vec<String> = ('a'..='z')
                .take(*count as usize)
                .map(String::from)
                .collect();
            let params = params.join(", ");
            help.push_str(&format!(
                ", or `|{params}| {name}({params})` for a function"
            ));
        }
        let code = match used {
            VariantUse::Value | VariantUse::Constructor => Code::VariantForm,
            VariantUse::Pattern => Code::VariantPattern,
        };
        let message = match used {
            VariantUse::Value => format!("`{name}` is not a value"),
            VariantUse::Constructor | VariantUse::Pattern => {
                format!("wrong form of the variant `{name}`")
            }
        };
        let label = format!("`{name}` has {form}");
        self.report(Diagnostic::new(code, message, span, label).with_help(help));
    }

    // Parts

    /// The types of the fields or the payload of `record`, in a type with the
    /// type arguments `args`.
    pub(super) fn parts(&mut self, record: RecordId, args: &[Type]) -> Vec<Type> {
        let substitution = self.shared_args(record.def(), args);
        let def = self.session.declarations.type_def(record.def());
        let types: Vec<&Type> = match (record, def.body()) {
            (RecordId::Struct(_), TypeBody::Struct(fields)) => {
                fields.iter().map(|field| &field.ty).collect()
            }
            (RecordId::Variant(id), TypeBody::Enum(variants)) => {
                variants[id.index.0 as usize].payload.types()
            }
            _ => unreachable!("the declarations have the shape of the table"),
        };
        let types = types.into_iter();
        types.map(|ty| ty.substitute(&substitution)).collect()
    }

    /// Puts `args` in place of the parameters of `def`. Its parts share them, so
    /// a part that has a parameter many times stays small.
    pub(super) fn shared_args(&mut self, def: TypeDefId, args: &[Type]) -> Substitution {
        let args: Vec<Type> = args.iter().map(|arg| self.solver.share(arg)).collect();
        self.session.declarations.type_def(def).substitution(&args)
    }

    /// [`Checker::parts`] for the place of each part in a literal.
    fn expected_parts(&mut self, record: RecordId, args: &[Type]) -> Vec<Expected> {
        let parts = self.parts(record, args).into_iter().enumerate();
        let places = self.places.get(&record);
        parts
            .map(|(slot, ty)| Expected {
                ty,
                reason: places.map(|places| Reason {
                    span: places[slot].ty,
                    kind: ReasonKind::Field,
                }),
            })
            .collect()
    }

    /// Finds the field for each name of a literal or a pattern, and reports the
    /// names that do not fit. `head` is where to report a field that is missing.
    pub(super) fn field_slots(
        &mut self,
        record: RecordId,
        given: &[Name],
        head: Span,
        names: FieldNames,
    ) -> FieldSlots {
        let fields = self.session.types.field_names(record);
        let fields = fields.expect("the caller has a record with named fields");
        let (unknown, twice, missing, rest) = match names {
            FieldNames::Literal => (
                Code::UnknownField,
                Code::FieldGivenTwice,
                Code::MissingField,
                false,
            ),
            FieldNames::Pattern { rest } => (
                Code::UnknownPatternField,
                Code::PatternFieldTwice,
                Code::MissingPatternField,
                rest,
            ),
        };

        let mut taken: Vec<Option<Span>> = vec![None; fields.len()];
        let mut slots = vec![];
        for name in given {
            let text = self.text(name.id);
            let Some(slot) = fields.iter().position(|field| *field == name.id) else {
                let owner = self.record_name(record);
                let message = format!("`{owner}` has no field `{text}`");
                let mut diagnostic = Diagnostic::new(unknown, message.clone(), name.span, message);
                if !fields.is_empty() {
                    let help = self.having(&owner, "field", fields.iter().copied());
                    diagnostic = diagnostic.with_help(help);
                }
                self.report(diagnostic);
                slots.push(None);
                continue;
            };
            if let Some(first) = taken[slot] {
                let message = format!("`{text}` is given twice");
                self.report(
                    Diagnostic::new(twice, message.clone(), name.span, message)
                        .with_label(first, "first given here"),
                );
                slots.push(None);
                continue;
            }
            taken[slot] = Some(name.span);
            slots.push(Some(slot));
        }

        let absent: Vec<&str> = fields
            .iter()
            .zip(&taken)
            .filter(|(_, taken)| taken.is_none())
            .map(|(field, _)| self.text(*field))
            .collect();
        // A name that does not fit may be the one that is missing.
        let all_given = rest || absent.is_empty() || slots.contains(&None);
        if !all_given {
            let quoted: Vec<String> = absent.iter().map(|name| format!("`{name}`")).collect();
            let plural = if absent.len() == 1 { "" } else { "s" };
            let message = format!("missing field{plural} {}", list(&quoted));
            let help = match names {
                FieldNames::Literal => {
                    let added: Vec<String> =
                        absent.iter().map(|name| format!("{name}: ..")).collect();
                    format!("add `{}`", added.join(", "))
                }
                FieldNames::Pattern { .. } => {
                    let them = if absent.len() == 1 { "it" } else { "them" };
                    format!("name {them}, or end the pattern with `..`")
                }
            };
            self.report(Diagnostic::new(missing, message.clone(), head, message).with_help(help));
        }

        let all_fit = all_given && !slots.contains(&None);
        debug_assert_eq!(
            all_fit,
            field_slots(&fields, given.iter().map(|name| name.id), rest).is_ok(),
            "the machine must take the same fields"
        );
        FieldSlots { slots, all_fit }
    }

    // Values

    /// The type that `id` builds, if it is a literal or a constructor call.
    pub(super) fn built_type(&self, id: ExprId) -> Option<TypeDefId> {
        let (Expr::Struct { head: name, .. } | Expr::Call { callee: name, .. }) = self.expr(id)
        else {
            return None;
        };
        match (self.expr(id), self.expr(name)) {
            (_, Expr::Path { scope, .. }) => self.session.types.find(scope),
            (Expr::Struct { .. }, Expr::Identifier(name)) => self.session.types.find(name),
            _ => None,
        }
    }

    /// The type arguments of a value that is built at `span`.
    fn built_args(&mut self, def: TypeDefId, span: Span, wanted: Option<&[Type]>) -> Vec<Type> {
        if let Some(wanted) = wanted {
            return wanted.to_vec();
        }
        let args = self.open_args(def);
        let params = self.session.declarations.type_def(def).type_params.iter();
        for (param, ty) in params.zip(&args) {
            self.unknowns.push(Unknown {
                ty: ty.clone(),
                span,
                origin: UnknownOrigin::Generic(self.session.declarations.type_param_name(*param)),
            });
        }
        args
    }

    /// Type arguments that are not known yet.
    pub(super) fn open_args(&mut self, def: TypeDefId) -> Vec<Type> {
        let def = self.session.declarations.type_def(def);
        let count = def.type_params.len();
        // A part that was reported cannot tell what an argument is.
        if def.body().component_types().into_iter().any(contains_error) {
            return vec![Type::Error; count];
        }
        (0..count).map(|_| self.solver.fresh_type()).collect()
    }

    /// `Shape::Dot`, a path that is not called.
    pub(super) fn unit_variant(&mut self, variant: VariantId, span: Span) -> Type {
        if *self.payload_shape(variant) != PayloadShape::Unit {
            self.report_variant_form(variant, span, VariantUse::Value);
            return Type::Error;
        }
        Type::Nominal(variant.def, self.built_args(variant.def, span, None))
    }

    /// `Shape::Circle(1)`. `wanted` are the type arguments that its place wants.
    pub(super) fn variant_call(
        &mut self,
        id: ExprId,
        callee: ExprId,
        args: &[ExprId],
        wanted: Option<&[Type]>,
    ) -> Type {
        let Some(variant) = self.path_variant(callee) else {
            self.infer_all_misplaced(args);
            return Type::Error;
        };
        if !matches!(self.payload_shape(variant), PayloadShape::Tuple(_)) {
            self.report_variant_form(variant, self.span(callee), VariantUse::Constructor);
            self.infer_all_misplaced(args);
            return Type::Error;
        }
        let record = RecordId::Variant(variant);
        let type_args = self.built_args(variant.def, self.span(id), wanted);
        let parts = self.expected_parts(record, &type_args);
        let ty = Type::Nominal(variant.def, type_args);
        let params = parts.iter().map(|part| part.ty.clone()).collect();
        let function = Type::function(params, ty.clone(), EffectRow::pure());
        self.record(callee, function);
        let name = format!("`{}`", self.record_name(record));
        if !self.arguments(id, &name, parts, args, None) {
            self.poison(&ty);
        }
        ty
    }

    /// `Point { x: 1 }` or `Shape::Rect { w, h }`. `wanted` are the type arguments
    /// that its place wants.
    pub(super) fn struct_literal(&mut self, id: ExprId, wanted: Option<&[Type]>) -> Type {
        let Expr::Struct {
            head,
            props_start,
            props_count,
        } = self.expr(id)
        else {
            unreachable!("the caller has a struct literal");
        };
        let entries = self.arena.get_prop_list(props_start, props_count);
        let Some(record) = self.literal_record(head) else {
            for entry in entries {
                self.infer_misplaced(entry.value);
            }
            return Type::Error;
        };
        let args = self.built_args(record.def(), self.span(id), wanted);
        let ty = Type::Nominal(record.def(), args.clone());
        self.record(head, ty.clone());

        let given: Vec<Name> = entries
            .iter()
            .zip(props_start..)
            .map(|(entry, index)| Name {
                id: entry.key,
                span: self.surface.prop_key(index),
            })
            .collect();
        let FieldSlots { slots, all_fit } =
            self.field_slots(record, &given, self.span(head), FieldNames::Literal);
        let parts = self.expected_parts(record, &args);
        let mut values = vec![];
        let mut misplaced = vec![];
        for (entry, slot) in entries.iter().zip(slots) {
            match slot {
                Some(slot) => values.push((entry.value, parts[slot].clone())),
                None => misplaced.push(entry.value),
            }
        }
        self.check_all(values, None);
        self.infer_all_misplaced(&misplaced);
        if !all_fit {
            self.poison(&ty);
        }
        ty
    }

    fn literal_record(&mut self, head: ExprId) -> Option<RecordId> {
        let span = self.span(head);
        if let Expr::Identifier(id) = self.expr(head) {
            return self.find_struct(Name { id, span }).map(RecordId::Struct);
        }
        let variant = self.path_variant(head)?;
        if let PayloadShape::Struct(_) = self.payload_shape(variant) {
            return Some(RecordId::Variant(variant));
        }
        self.report_variant_form(variant, span, VariantUse::Constructor);
        None
    }

    /// The variant that the path `id` names.
    fn path_variant(&mut self, id: ExprId) -> Option<VariantId> {
        let Expr::Path { scope, name } = self.expr(id) else {
            unreachable!("only a path names a variant");
        };
        let name = Name {
            id: name,
            span: self.name_span(id),
        };
        self.find_variant(scope, name, self.span(id))
    }

    /// Whether `id` builds a struct with a field that can be assigned. Two uses
    /// of it share that field.
    pub(super) fn builds_mutable(&self, id: ExprId) -> bool {
        let Expr::Struct { head, .. } = self.expr(id) else {
            return false;
        };
        let Expr::Identifier(name) = self.expr(head) else {
            return false;
        };
        let types = &self.session.types;
        let fields = types.find(name).and_then(|def| types.fields(def));
        fields.is_some_and(|fields| fields.iter().any(|field| field.mutable))
    }

    // Fields

    /// The field `name` of a struct type, with its place in the declaration.
    pub(super) fn struct_field(&mut self, ty: &Type, name: StrId) -> Option<(usize, StructField)> {
        let Type::Nominal(def, args) = ty else {
            return None;
        };
        let substitution = self.shared_args(*def, args);
        let def = self.session.declarations.type_def(*def);
        let TypeBody::Struct(fields) = def.body() else {
            return None;
        };
        let slot = fields.iter().position(|field| field.name == name)?;
        let field = &fields[slot];
        let ty = field.ty.substitute(&substitution);
        Some((slot, StructField { ty, ..*field }))
    }

    /// What `ty` has instead of the member that a program asked it for.
    pub(super) fn member_help(&self, ty: &Type) -> Option<String> {
        let Type::Nominal(def, _) = ty else {
            return None;
        };
        match self.session.types.fields(*def) {
            None => Some("a `match` reads the payload of an enum".to_string()),
            Some([]) => None,
            Some(fields) => {
                let names = fields.iter().map(|field| field.name);
                Some(self.having(self.type_name(*def), "field", names))
            }
        }
    }

    /// Checks the target of `object.name = ..`. Returns what the field takes.
    pub(super) fn assigned_field(
        &mut self,
        target: ExprId,
        object: ExprId,
        name: StrId,
    ) -> Expected {
        let ty = self.infer(object);
        let ty = self.solver.resolve(&ty);
        let read = self.field(target, object, &ty, name);
        self.record(target, read);
        let (Some((slot, field)), Type::Nominal(def, _)) = (self.struct_field(&ty, name), &ty)
        else {
            return Expected::plain(Type::Error);
        };
        let places = self.places.get(&RecordId::Struct(*def));
        let place = places.map(|places| places[slot]);
        if field.mutable {
            return Expected {
                ty: field.ty,
                reason: place.map(|place| Reason {
                    span: place.ty,
                    kind: ReasonKind::Field,
                }),
            };
        }
        let text = self.text(name);
        let mut diagnostic = Diagnostic::new(
            Code::ImmutableAssignment,
            format!("cannot assign to `{text}`"),
            self.name_span(target),
            format!("the field `{text}` is not mutable"),
        );
        if let Some(place) = place {
            diagnostic = diagnostic.with_label(place.name, "declared here");
        }
        self.report(diagnostic.with_help(format!("declare it as `mut {text}`")));
        // The value is still checked for mistakes of its own.
        Expected::plain(Type::Error)
    }
}
