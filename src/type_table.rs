//! The structs, enums and effects of a program as the machine sees them: names
//! and shapes, no types.
//!
//! The checker makes this table along with its own declarations, so a
//! `TypeDefId` means the same type to both.

use std::collections::HashMap;

use crate::arity::Arity;
use crate::error::FaultKind;
use crate::parser::{ParsedProgram, Parser};
use crate::runtime::BuiltinEffect;
use crate::span::Span;
use crate::string_pool::{StrId, StringPool};
use crate::surface::{Declaration, EffectDecl, FieldDecl, Name, Payload, Surface, TypeKind};
use crate::types::{TypeDefId, VariantIndex};

/// The types that every program has. `prelude` names their places.
const PRELUDE: &str = "
    enum Option<T> { Some(T), None }
    enum Result<T, E> { Ok(T), Err(E) }
    enum SnapshotState { Saved, Restored }
    enum Fault {
        OutOfFuel,
        OutOfMemory,
        IndexOutOfBounds,
        DivisionByZero,
        Overflow,
        InvalidCast,
        NoMatch,
        HostError(str),
        Internal(str),
    }
    struct ForkOptions { fuel: Option<i64> }
";

/// Names that a program cannot declare, because the language gives them a
/// meaning without a declaration.
const BUILT_IN_NAMES: [&str; 9] = [
    "i64", "f64", "bool", "str", "Vec", "Map", "Fiber", "Handler", "Math",
];

/// One variant of one enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct VariantId {
    pub def: TypeDefId,
    pub index: VariantIndex,
}

impl VariantId {
    pub(crate) const fn nth(def: TypeDefId, index: u32) -> Self {
        Self {
            def,
            index: VariantIndex(index),
        }
    }
}

/// What a value is built as: a struct, or one variant of an enum.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RecordId {
    Struct(TypeDefId),
    Variant(VariantId),
}

impl RecordId {
    pub fn def(self) -> TypeDefId {
        match self {
            RecordId::Struct(def) => def,
            RecordId::Variant(variant) => variant.def,
        }
    }
}

/// Why the names in a literal or a pattern are not the fields of its record.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FieldMismatch {
    Unknown(StrId),
    Repeated(StrId),
    Missing(StrId),
}

pub mod prelude {
    use super::{FaultKind, TypeDefId, VariantId};

    pub const OPTION: TypeDefId = TypeDefId(0);
    pub const RESULT: TypeDefId = TypeDefId(1);
    pub const SNAPSHOT_STATE: TypeDefId = TypeDefId(2);
    pub const FAULT: TypeDefId = TypeDefId(3);
    pub const FORK_OPTIONS: TypeDefId = TypeDefId(4);
    pub(crate) const COUNT: usize = 5;

    pub const SOME: VariantId = VariantId::nth(OPTION, 0);
    pub const NONE: VariantId = VariantId::nth(OPTION, 1);
    pub const OK: VariantId = VariantId::nth(RESULT, 0);
    pub const ERR: VariantId = VariantId::nth(RESULT, 1);
    pub const SAVED: VariantId = VariantId::nth(SNAPSHOT_STATE, 0);
    pub const RESTORED: VariantId = VariantId::nth(SNAPSHOT_STATE, 1);

    /// The variant of `Fault` for `kind`.
    pub fn fault(kind: FaultKind) -> VariantId {
        let index = match kind {
            FaultKind::OutOfFuel => 0,
            FaultKind::OutOfMemory => 1,
            FaultKind::IndexOutOfBounds => 2,
            FaultKind::DivisionByZero => 3,
            FaultKind::Overflow => 4,
            FaultKind::InvalidCast => 5,
            FaultKind::NoMatch => 6,
            FaultKind::HostError => 7,
            FaultKind::Internal => 8,
        };
        VariantId::nth(FAULT, index)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeclaredType {
    pub name: StrId,
    pub shape: Shape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Shape {
    /// The fields in declaration order.
    Struct(Vec<FieldShape>),
    Enum(Vec<VariantShape>),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FieldShape {
    pub name: StrId,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VariantShape {
    pub name: StrId,
    pub payload: PayloadShape,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PayloadShape {
    Unit,
    /// Never 0: the parser refuses `A()`.
    Tuple(u32),
    /// The fields in declaration order.
    Struct(Vec<StrId>),
}

impl PayloadShape {
    /// How many values the payload holds.
    pub fn len(&self) -> usize {
        match self {
            PayloadShape::Unit => 0,
            PayloadShape::Tuple(count) => *count as usize,
            PayloadShape::Struct(fields) => fields.len(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclaredEffect {
    pub name: StrId,
    pub arity: Arity,
    pub answer: Answer,
}

/// What a `perform` of an effect gets back.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Answer {
    Value,
    /// Nothing: the effect returns `!`. A clause for it has no `resume`.
    Never,
}

/// Why a declaration, or a part of it, was left out of the table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Problem {
    /// The name of a built-in type, or `Math`.
    BuiltInName,
    /// `_` marks a binding that nothing uses. It names nothing.
    Underscore,
    DuplicateType,
    DuplicateField,
    DuplicateVariant,
    MutablePayload,
    BuiltInEffect,
    DuplicateEffect,
    /// A `host effect` with the result `!`, which stands at `result`.
    HostNeverAnswers {
        result: Span,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct DeclarationError {
    pub problem: Problem,
    pub name: Name,
    /// The declaration that has the name already, if this parse made it.
    pub first: Option<Span>,
}

impl DeclarationError {
    /// The place that is wrong.
    pub fn span(&self) -> Span {
        match self.problem {
            Problem::HostNeverAnswers { result } => result,
            _ => self.name.span,
        }
    }

    pub fn message(&self, strings: &StringPool) -> String {
        let name = strings.get(self.name.id).unwrap_or("?");
        match self.problem {
            Problem::BuiltInName => format!("`{name}` is a built-in name"),
            Problem::Underscore => {
                "`_` cannot name a type, an effect, a variant or a field".to_string()
            }
            Problem::DuplicateType => format!("the type `{name}` is already declared"),
            Problem::DuplicateField => format!("the field `{name}` is already declared"),
            Problem::DuplicateVariant => format!("the variant `{name}` is already declared"),
            Problem::MutablePayload => {
                format!("the field `{name}` of an enum variant cannot be `mut`")
            }
            Problem::BuiltInEffect => format!("`{name}` is a built-in effect"),
            Problem::DuplicateEffect => format!("the effect `{name}` is already declared"),
            Problem::HostNeverAnswers { .. } => {
                format!("the host always answers, so `{name}` cannot return `!`")
            }
        }
    }
}

/// What `TypeTable::declare` did.
pub struct Declared<'a> {
    /// The types that are in the table now, in source order.
    pub types: Vec<(TypeDefId, &'a Declaration)>,
    pub effects: Vec<&'a EffectDecl>,
    pub errors: Vec<DeclarationError>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TypeTable {
    types: Vec<DeclaredType>,
    by_name: HashMap<StrId, TypeDefId>,
    /// The built-in effects and then those that programs declared.
    effects: Vec<DeclaredEffect>,
    /// The place of each effect in `effects`.
    effects_by_name: HashMap<StrId, usize>,
}

pub(crate) fn is_built_in(name: &str) -> bool {
    BUILT_IN_NAMES.contains(&name)
}

/// Parses the declarations of the prelude. The program has `strings` with
/// their names added.
pub(crate) fn parse_prelude(strings: StringPool) -> ParsedProgram {
    Parser::with_strings(PRELUDE, strings)
        .and_then(Parser::parse_program)
        .expect("the prelude parses")
}

impl TypeTable {
    #[cfg(test)]
    pub(crate) fn with_prelude(strings: &mut StringPool) -> Self {
        let mut table = Self::without_prelude(strings);
        let program = parse_prelude(std::mem::replace(strings, StringPool::new()));
        let declared = table.declare(&program.strings, &program.surface);
        debug_assert!(declared.errors.is_empty(), "{:?}", declared.errors);
        debug_assert_eq!(table.types.len(), prelude::COUNT);
        *strings = program.strings;
        table
    }

    /// For a caller that declares the prelude from its own parse of it. The
    /// built-in effects are there already.
    pub(crate) fn without_prelude(strings: &mut StringPool) -> Self {
        let effects = BuiltinEffect::ALL.map(|effect| DeclaredEffect {
            name: strings.intern(effect.name()),
            arity: effect.arity(),
            answer: Answer::Value,
        });
        let places = effects.iter().enumerate();
        Self {
            types: Vec::new(),
            by_name: HashMap::new(),
            effects_by_name: places.map(|(place, effect)| (effect.name, place)).collect(),
            effects: effects.into(),
        }
    }

    /// Adds the structs, enums and effects of one parse. A declaration with an error
    /// goes in without its wrong parts, so that the checker can go on. The table
    /// must not reach the machine when there is any error.
    pub fn declare<'a>(&mut self, strings: &StringPool, surface: &'a Surface) -> Declared<'a> {
        let mut types = Vec::new();
        let mut effects = Vec::new();
        let mut errors = Vec::new();
        let mut spans: HashMap<StrId, Span> = HashMap::new();
        let mut effect_spans: HashMap<StrId, Span> = HashMap::new();
        for (_, declaration) in surface.declarations() {
            let (name, shape) = match declaration {
                Declaration::Struct(decl) => {
                    let mut names = UniqueNames::new(strings, Problem::DuplicateField);
                    let fields = decl.fields.iter();
                    let fields = fields.filter(|field| names.add(field.name, &mut errors));
                    let shape = Shape::Struct(
                        fields
                            .map(|field| FieldShape {
                                name: field.name.id,
                                mutable: field.mutable,
                            })
                            .collect(),
                    );
                    (decl.name, shape)
                }
                Declaration::Enum(decl) => {
                    let mut names = UniqueNames::new(strings, Problem::DuplicateVariant);
                    let mut variants = Vec::new();
                    for variant in &decl.variants {
                        let payload = payload_shape(strings, &variant.payload, &mut errors);
                        if names.add(variant.name, &mut errors) {
                            variants.push(VariantShape {
                                name: variant.name.id,
                                payload,
                            });
                        }
                    }
                    (decl.name, Shape::Enum(variants))
                }
                Declaration::Effect(decl) => {
                    let name = decl.name;
                    match self.declare_effect(strings, decl) {
                        Ok(()) => {
                            effect_spans.insert(name.id, name.span);
                            effects.push(decl);
                        }
                        Err(problem) => errors.push(DeclarationError {
                            problem,
                            name,
                            first: effect_spans.get(&name.id).copied(),
                        }),
                    }
                    continue;
                }
            };
            match self.insert(
                strings,
                DeclaredType {
                    name: name.id,
                    shape,
                },
            ) {
                Ok(id) => {
                    spans.insert(name.id, name.span);
                    types.push((id, declaration));
                }
                Err(problem) => errors.push(DeclarationError {
                    problem,
                    name,
                    first: spans.get(&name.id).copied(),
                }),
            }
        }
        Declared {
            types,
            effects,
            errors,
        }
    }

    fn declare_effect(&mut self, strings: &StringPool, decl: &EffectDecl) -> Result<(), Problem> {
        let answer = match &decl.ret {
            Some(ty) if ty.kind == TypeKind::Never => {
                if decl.is_host {
                    return Err(Problem::HostNeverAnswers { result: ty.span });
                }
                Answer::Never
            }
            _ => Answer::Value,
        };
        self.insert_effect(
            strings,
            DeclaredEffect {
                name: decl.name.id,
                arity: Arity::Exactly(decl.params.len()),
                answer,
            },
        )
    }

    /// Adds an effect under a name that is still free.
    pub(crate) fn insert_effect(
        &mut self,
        strings: &StringPool,
        effect: DeclaredEffect,
    ) -> Result<(), Problem> {
        if strings.get(effect.name) == Some("_") {
            return Err(Problem::Underscore);
        }
        match self.effects_by_name.get(&effect.name) {
            Some(place) if *place < BuiltinEffect::ALL.len() => Err(Problem::BuiltInEffect),
            Some(_) => Err(Problem::DuplicateEffect),
            None => {
                self.effects_by_name.insert(effect.name, self.effects.len());
                self.effects.push(effect);
                Ok(())
            }
        }
    }

    pub fn find_effect(&self, name: StrId) -> Option<&DeclaredEffect> {
        self.effects.get(*self.effects_by_name.get(&name)?)
    }

    /// The effects that programs declared, without the built-in ones.
    pub fn user_effects(&self) -> &[DeclaredEffect] {
        &self.effects[BuiltinEffect::ALL.len()..]
    }

    /// Adds a type under a name that is still free. Names inside `shape` are
    /// the caller's to check.
    pub(crate) fn insert(
        &mut self,
        strings: &StringPool,
        declared: DeclaredType,
    ) -> Result<TypeDefId, Problem> {
        match strings.get(declared.name) {
            Some("_") => return Err(Problem::Underscore),
            Some(name) if is_built_in(name) => return Err(Problem::BuiltInName),
            _ => {}
        }
        if self.by_name.contains_key(&declared.name) {
            return Err(Problem::DuplicateType);
        }
        let id = TypeDefId(self.types.len() as u32);
        self.by_name.insert(declared.name, id);
        self.types.push(declared);
        Ok(id)
    }

    pub fn find(&self, name: StrId) -> Option<TypeDefId> {
        self.by_name.get(&name).copied()
    }

    pub fn get(&self, id: TypeDefId) -> Option<&DeclaredType> {
        self.types.get(id.0 as usize)
    }

    /// The fields of a struct.
    pub fn fields(&self, id: TypeDefId) -> Option<&[FieldShape]> {
        match &self.get(id)?.shape {
            Shape::Struct(fields) => Some(fields),
            Shape::Enum(_) => None,
        }
    }

    /// The variants of an enum.
    pub fn variants(&self, id: TypeDefId) -> Option<&[VariantShape]> {
        match &self.get(id)?.shape {
            Shape::Enum(variants) => Some(variants),
            Shape::Struct(_) => None,
        }
    }

    pub fn variant(&self, id: VariantId) -> Option<&VariantShape> {
        self.variants(id.def)?.get(id.index.0 as usize)
    }

    pub fn find_variant(&self, def: TypeDefId, name: StrId) -> Option<VariantId> {
        let index = self
            .variants(def)?
            .iter()
            .position(|variant| variant.name == name)?;
        Some(VariantId {
            def,
            index: VariantIndex(index as u32),
        })
    }

    /// The variants called `name`, of any enum.
    pub(crate) fn variants_named(&self, name: StrId) -> impl Iterator<Item = VariantId> + '_ {
        (0..self.types.len()).filter_map(move |id| self.find_variant(TypeDefId(id as u32), name))
    }

    pub fn is_prelude(&self, id: TypeDefId) -> bool {
        (id.0 as usize) < prelude::COUNT
    }

    /// The names of the fields of `id`, in declaration order. `None` if it has
    /// no named fields.
    pub fn field_names(&self, id: RecordId) -> Option<Vec<StrId>> {
        match id {
            RecordId::Struct(def) => {
                Some(self.fields(def)?.iter().map(|field| field.name).collect())
            }
            RecordId::Variant(variant) => match &self.variant(variant)?.payload {
                PayloadShape::Struct(fields) => Some(fields.clone()),
                PayloadShape::Unit | PayloadShape::Tuple(_) => None,
            },
        }
    }

    /// The types that programs declared, without the prelude.
    pub fn user_types(&self) -> &[DeclaredType] {
        &self.types[prelude::COUNT..]
    }

    /// Every name the table holds. Nothing else keeps them alive.
    pub(crate) fn names(&self) -> impl Iterator<Item = StrId> + '_ {
        let effects = self.effects.iter().map(|effect| effect.name);
        effects.chain(self.types.iter().flat_map(|declared| {
            let mut names = vec![declared.name];
            match &declared.shape {
                Shape::Struct(fields) => names.extend(fields.iter().map(|field| field.name)),
                Shape::Enum(variants) => {
                    for variant in variants {
                        names.push(variant.name);
                        if let PayloadShape::Struct(fields) = &variant.payload {
                            names.extend(fields);
                        }
                    }
                }
            }
            names
        }))
    }
}

/// The place in `fields` of each name in `given`, which must have every field
/// once. With `rest` it can leave fields out.
pub fn field_slots(
    fields: &[StrId],
    given: impl IntoIterator<Item = StrId>,
    rest: bool,
) -> Result<Vec<usize>, FieldMismatch> {
    let mut taken = vec![false; fields.len()];
    let mut slots = Vec::with_capacity(fields.len());
    for name in given {
        let slot = fields
            .iter()
            .position(|field| *field == name)
            .ok_or(FieldMismatch::Unknown(name))?;
        if std::mem::replace(&mut taken[slot], true) {
            return Err(FieldMismatch::Repeated(name));
        }
        slots.push(slot);
    }
    match taken.iter().position(|taken| !taken) {
        Some(slot) if !rest => Err(FieldMismatch::Missing(fields[slot])),
        _ => Ok(slots),
    }
}

fn payload_shape(
    strings: &StringPool,
    payload: &Payload,
    errors: &mut Vec<DeclarationError>,
) -> PayloadShape {
    match payload {
        Payload::Unit => PayloadShape::Unit,
        Payload::Tuple(types) => PayloadShape::Tuple(types.len() as u32),
        Payload::Struct(fields) => {
            let mut names = UniqueNames::new(strings, Problem::DuplicateField);
            let mut kept = Vec::new();
            for FieldDecl { name, mutable, .. } in fields {
                if *mutable {
                    errors.push(DeclarationError {
                        problem: Problem::MutablePayload,
                        name: *name,
                        first: None,
                    });
                }
                if names.add(*name, errors) {
                    kept.push(name.id);
                }
            }
            PayloadShape::Struct(kept)
        }
    }
}

/// The names of one list, where a name can stand once.
struct UniqueNames<'a> {
    strings: &'a StringPool,
    duplicate: Problem,
    seen: HashMap<StrId, Span>,
}

impl<'a> UniqueNames<'a> {
    fn new(strings: &'a StringPool, duplicate: Problem) -> Self {
        Self {
            strings,
            duplicate,
            seen: HashMap::new(),
        }
    }

    /// Whether `name` can go in the list. If not, says why.
    fn add(&mut self, name: Name, errors: &mut Vec<DeclarationError>) -> bool {
        let first = self.seen.get(&name.id).copied();
        let problem = if self.strings.get(name.id) == Some("_") {
            Problem::Underscore
        } else if first.is_some() {
            self.duplicate
        } else {
            self.seen.insert(name.id, name.span);
            return true;
        };
        errors.push(DeclarationError {
            problem,
            name,
            first,
        });
        false
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_prelude_is_where_its_constants_say() {
        let mut strings = StringPool::new();
        let table = TypeTable::with_prelude(&mut strings);
        let type_name = |id| strings.get(table.get(id).unwrap().name).unwrap();
        assert_eq!(
            [
                prelude::OPTION,
                prelude::RESULT,
                prelude::SNAPSHOT_STATE,
                prelude::FAULT,
                prelude::FORK_OPTIONS
            ]
            .map(type_name),
            ["Option", "Result", "SnapshotState", "Fault", "ForkOptions"]
        );
        let variant_name = |id| {
            let variant = table.variant(id).unwrap();
            (strings.get(variant.name).unwrap(), variant.payload.len())
        };
        assert_eq!(
            [
                prelude::SOME,
                prelude::NONE,
                prelude::OK,
                prelude::ERR,
                prelude::SAVED,
                prelude::RESTORED
            ]
            .map(variant_name),
            [
                ("Some", 1),
                ("None", 0),
                ("Ok", 1),
                ("Err", 1),
                ("Saved", 0),
                ("Restored", 0)
            ]
        );
        for (kind, len) in [
            (FaultKind::OutOfFuel, 0),
            (FaultKind::OutOfMemory, 0),
            (FaultKind::IndexOutOfBounds, 0),
            (FaultKind::DivisionByZero, 0),
            (FaultKind::Overflow, 0),
            (FaultKind::InvalidCast, 0),
            (FaultKind::NoMatch, 0),
            (FaultKind::HostError, 1),
            (FaultKind::Internal, 1),
        ] {
            let name = format!("{kind:?}");
            assert_eq!(variant_name(prelude::fault(kind)), (name.as_str(), len));
        }
        assert!(table.user_types().is_empty());
    }
}
