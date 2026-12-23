//! `struct`, `enum` and `effect` declarations.

use std::collections::{HashMap, HashSet};

use super::diagnostics::{Code, Diagnostic};
use super::{Checker, Effect, contains_error};
use crate::span::Span;
use crate::string_pool::StrId;
use crate::surface::{
    self, Declaration, EffectDecl, EnumDecl, FieldDecl, GenericKind, GenericParam, TypeExpr,
};
use crate::type_table::{
    DeclarationError, FieldShape, PayloadShape, Problem, RecordId, Shape, VariantId, VariantShape,
};
use crate::types::{
    Declarations, EffectDefId, EffectOrigin, NotHostData, Payload, PayloadField, Signature,
    StructField, Type, TypeBody, TypeDefId, Variant, VariantIndex,
};

/// Where this program declares a field or a part of a payload.
#[derive(Debug, Clone, Copy)]
pub(super) struct Place {
    /// The name of a field. A part without a name has its type here.
    pub(super) name: Span,
    pub(super) ty: Span,
}

/// A struct or enum in a type that the program writes.
#[derive(Debug)]
pub(super) struct NominalUse {
    pub(super) def: TypeDefId,
    pub(super) args: Vec<Type>,
    pub(super) span: Span,
}

impl<'p> Checker<'p> {
    /// The declarations of the program, which all of it sees.
    pub(super) fn declarations(&mut self) {
        let surface = self.surface;
        let declared = self.session.types.declare(self.strings, surface);
        for error in &declared.errors {
            self.report_declaration(error);
        }
        // Signatures and fields can name each other's types and effects.
        let effects = self.name_effects(&declared.effects);
        self.define_types(&declared.types);
        for (id, decl) in effects {
            self.define_effect(id, decl);
        }
    }

    fn name_effects(&mut self, declared: &[&'p EffectDecl]) -> Vec<(EffectDefId, &'p EffectDecl)> {
        let mut ids = vec![];
        for decl in declared {
            let name = decl.name.id;
            let id = self.session.declarations.declare_effect(name);
            let previous = self.session.effects.insert(name, Effect::Known(id));
            debug_assert!(previous.is_none(), "the table has each effect once");
            ids.push((id, *decl));
        }
        for (_, declaration) in self.surface.declarations() {
            if let Declaration::Effect(decl) = declaration {
                let left_out = self.session.effects.entry(decl.name.id);
                left_out.or_insert(Effect::Reported);
            }
        }
        ids
    }

    fn define_effect(&mut self, id: EffectDefId, decl: &EffectDecl) {
        let written: Vec<&TypeExpr> = decl.params.iter().map(|param| &param.ty).collect();
        let params: Vec<Type> = written.iter().map(|ty| self.lower_type(ty)).collect();
        let ret = decl.ret.as_ref();
        let signature = Signature {
            params,
            ret: ret.map_or(Type::Unit, |ret| self.lower_type(ret)),
        };
        let origin = if decl.is_host {
            for (ty, written) in signature.params.iter().zip(written) {
                self.check_host_data(ty, written.span);
            }
            if let Some(ret) = ret {
                self.check_host_data(&signature.ret, ret.span);
            }
            EffectOrigin::Host(signature)
        } else {
            EffectOrigin::User(signature)
        };
        self.session.declarations.define_effect(id, origin);
    }

    fn check_host_data(&mut self, ty: &Type, span: Span) {
        let Err(NotHostData { offending }) = self.session.declarations.check_host_data(ty) else {
            return;
        };
        let (whole, part) = (self.show(ty), self.show(&offending));
        let label = if *ty == offending {
            format!("only the program can use a `{whole}`")
        } else {
            format!("`{whole}` contains `{part}`, which only the program can use")
        };
        self.report(
            Diagnostic::new(
                Code::NotHostData,
                format!("a `{whole}` cannot go to the host or come from it"),
                span,
                label,
            )
            .with_help("a host effect takes data, such as numbers, strings and structs of them"),
        );
    }

    fn define_types(&mut self, declared: &[(TypeDefId, &'p Declaration)]) {
        let mut generics = vec![];
        for (id, declaration) in declared {
            let (name, params) = match declaration {
                Declaration::Struct(decl) => (decl.name, &decl.generics),
                Declaration::Enum(decl) => (decl.name, &decl.generics),
                Declaration::Effect(_) => unreachable!("an effect is no type"),
            };
            self.report_rows(params);
            let (params, names) = self.lower_generics(params, "type");
            let declarations = &mut self.session.declarations;
            let numbered = declarations.declare_type(name.id, params.types);
            debug_assert_eq!(numbered, *id, "the table numbers the types alike");
            generics.push(names);
        }

        let mut bodies = vec![];
        let mut uses = vec![];
        for ((id, declaration), names) in declared.iter().zip(generics) {
            self.nominal_uses.clear();
            self.generics.push(names);
            bodies.push((*id, self.type_body(*id, declaration)));
            self.generics.pop();
            let used = std::mem::take(&mut self.nominal_uses);
            uses.extend(used.into_iter().map(|used| (*id, used)));
        }

        let irregular = self.irregular_types(&uses);
        for (id, mut body) in bodies {
            if irregular.contains(&id) {
                for ty in body.types_mut() {
                    *ty = Type::Error;
                }
            }
            self.session.declarations.define_type(id, body);
        }
    }

    /// A type takes no effect rows. The fields can still name them, so that the
    /// mistake is reported once.
    fn report_rows(&mut self, params: &[GenericParam]) {
        for param in params {
            if param.kind == GenericKind::Effect {
                self.report(
                    Diagnostic::new(
                        Code::WrongDeclaration,
                        "a type takes no effect row",
                        param.name.span,
                        "a `struct` or `enum` takes no effect row",
                    )
                    .with_help("write the effects in the field, as in `fn() / {Print}`"),
                );
            }
        }
    }

    /// The types of what the table kept of `declaration`.
    fn type_body(&mut self, id: TypeDefId, declaration: &Declaration) -> TypeBody {
        let declared = self.session.types.get(id).expect("the table has it now");
        match (declaration, declared.shape.clone()) {
            (Declaration::Struct(decl), Shape::Struct(shapes)) => {
                let mut places = vec![];
                let mut fields = vec![];
                for FieldShape { name, mutable } in shapes {
                    let field = first_of(&decl.fields, name);
                    places.push(Place::of(field));
                    let ty = self.lower_type(&field.ty);
                    fields.push(StructField { name, ty, mutable });
                }
                self.places.insert(RecordId::Struct(id), places);
                TypeBody::Struct(fields)
            }
            (Declaration::Enum(decl), Shape::Enum(shapes)) => {
                let variants = shapes.into_iter().zip(0..).map(|(shape, index)| {
                    let index = VariantIndex(index);
                    self.variant_body(VariantId { def: id, index }, decl, shape)
                });
                TypeBody::Enum(variants.collect())
            }
            _ => unreachable!("the table has the shape of the declaration"),
        }
    }

    fn variant_body(&mut self, id: VariantId, decl: &EnumDecl, shape: VariantShape) -> Variant {
        let mut variants = decl.variants.iter();
        let variant = variants
            .find(|variant| variant.name.id == shape.name)
            .expect("the table has the variants of the declaration");
        let mut places = vec![];
        let payload = match (&variant.payload, shape.payload) {
            (surface::Payload::Unit, PayloadShape::Unit) => Payload::Unit,
            (surface::Payload::Tuple(types), PayloadShape::Tuple(_)) => {
                places.extend(types.iter().map(|ty| Place {
                    name: ty.span,
                    ty: ty.span,
                }));
                Payload::Tuple(types.iter().map(|ty| self.lower_type(ty)).collect())
            }
            (surface::Payload::Struct(fields), PayloadShape::Struct(names)) => {
                let named = names.into_iter().map(|name| {
                    let field = first_of(fields, name);
                    places.push(Place::of(field));
                    let ty = self.lower_type(&field.ty);
                    PayloadField { name, ty }
                });
                Payload::Named(named.collect())
            }
            _ => unreachable!("the table has the shape of the declaration"),
        };
        self.places.insert(RecordId::Variant(id), places);
        Variant {
            name: shape.name,
            payload,
        }
    }

    /// Reports the types that [`Uses::is_irregular`] finds, and returns them.
    fn irregular_types(&mut self, uses: &[(TypeDefId, NominalUse)]) -> HashSet<TypeDefId> {
        let all = Uses::new(uses.iter().map(|(owner, used)| (*owner, used.def)));
        let mut irregular = HashSet::new();
        for (owner, used) in uses {
            let declarations = &self.session.declarations;
            if irregular.contains(owner)
                || !all.is_irregular(declarations, *owner, used.def, &used.args)
            {
                continue;
            }
            let own = own_params(declarations, *owner);
            // The other type is part of the same mistake.
            irregular.extend([*owner, used.def]);
            if !used.args.iter().any(contains_error) {
                self.report_irregular(*owner, used, own);
            }
        }
        irregular
    }

    fn report_irregular(&mut self, owner: TypeDefId, used: &NominalUse, own: Vec<Type>) {
        let owner = self.type_name(owner);
        let name = self.type_name(used.def);
        let must = if used.args.len() == own.len() {
            let wanted = self.show(&Type::Nominal(used.def, own));
            format!("so this must be `{wanted}`")
        } else {
            format!("so `{name}` must have the same type parameters")
        };
        self.report(Diagnostic::new(
            Code::IrregularRecursion,
            "a recursive type must keep its type parameters",
            used.span,
            format!("`{owner}` contains itself here, {must}"),
        ));
    }

    fn report_declaration(&mut self, error: &DeclarationError) {
        let name = error.name.id;
        let text = self.text(name);
        let message = error.message(self.strings);
        let mut diagnostic = Diagnostic::new(
            match error.problem {
                Problem::BuiltInName | Problem::Underscore | Problem::BuiltInEffect => {
                    Code::ReservedName
                }
                Problem::DuplicateType | Problem::DuplicateVariant | Problem::DuplicateEffect => {
                    Code::Redeclaration
                }
                Problem::DuplicateField => Code::DuplicateField,
                Problem::MutablePayload | Problem::HostNeverAnswers { .. } => {
                    Code::WrongDeclaration
                }
            },
            message.clone(),
            error.span(),
            message,
        );
        if let Some(first) = error.first {
            diagnostic = diagnostic.with_label(first, "first declared here");
        }
        match error.problem {
            Problem::BuiltInName | Problem::Underscore | Problem::DuplicateType => {
                diagnostic = diagnostic.with_help("pick another name");
                self.reported_types.insert(name);
            }
            Problem::MutablePayload => {
                diagnostic =
                    diagnostic.with_help("put a struct with a `mut` field in the variant instead");
            }
            Problem::BuiltInEffect | Problem::DuplicateEffect => {
                diagnostic = diagnostic.with_help("pick another name");
            }
            Problem::HostNeverAnswers { .. } => {
                diagnostic = diagnostic
                    .with_help("leave out `host` for an effect that the program itself handles");
            }
            Problem::DuplicateField | Problem::DuplicateVariant => {}
        }
        if error.problem == Problem::DuplicateType && error.first.is_none() {
            let known = self.session.types.find(name);
            diagnostic.primary.text = if known.is_some_and(|id| self.session.types.is_prelude(id)) {
                format!("every program has the type `{text}`")
            } else {
                format!("an earlier program already declares `{text}`")
            };
        }
        if error.problem == Problem::DuplicateEffect && error.first.is_none() {
            diagnostic.primary.text = format!("an earlier program already declares `{text}`");
        }
        self.report(diagnostic);
    }
}

impl Place {
    fn of(field: &FieldDecl) -> Self {
        Self {
            name: field.name.span,
            ty: field.ty.span,
        }
    }
}

/// The table keeps the first field of each name.
fn first_of(fields: &[FieldDecl], name: StrId) -> &FieldDecl {
    fields
        .iter()
        .find(|field| field.name.id == name)
        .expect("the table has the fields of the declaration")
}

/// The parameters of `id` as types.
fn own_params(declarations: &Declarations, id: TypeDefId) -> Vec<Type> {
    let params = &declarations.type_def(id).type_params;
    params.iter().copied().map(Type::Param).collect()
}

/// The types that the body of each type names.
pub(super) struct Uses(HashMap<TypeDefId, Vec<TypeDefId>>);

impl Uses {
    /// Each item is a type and one that its body names.
    pub(super) fn new(uses: impl IntoIterator<Item = (TypeDefId, TypeDefId)>) -> Self {
        let mut used_by: HashMap<TypeDefId, Vec<TypeDefId>> = HashMap::new();
        for (owner, used) in uses {
            used_by.entry(owner).or_default().push(used);
        }
        Self(used_by)
    }

    /// Whether `owner` contains itself with other arguments than its own
    /// parameters because its body names `used` with `args`.
    /// `enum Nest<T> { Deep(Nest<Vec<T>>) }` contains a `Nest<Vec<T>>`, that a
    /// `Nest<Vec<Vec<T>>>`, and so on, so nothing that looks at the parts of a
    /// type would end.
    pub(super) fn is_irregular(
        &self,
        declarations: &Declarations,
        owner: TypeDefId,
        used: TypeDefId,
        args: &[Type],
    ) -> bool {
        args != own_params(declarations, owner) && self.reaches(used, owner)
    }

    fn reaches(&self, from: TypeDefId, to: TypeDefId) -> bool {
        let mut seen = HashSet::from([from]);
        let mut waiting = vec![from];
        while let Some(id) = waiting.pop() {
            if id == to {
                return true;
            }
            let next = self.0.get(&id).into_iter().flatten();
            waiting.extend(next.filter(|id| seen.insert(**id)));
        }
        false
    }
}
