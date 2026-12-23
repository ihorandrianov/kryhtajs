//! Types, effect rows, and the declarations they refer to.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::fmt;

use crate::string_pool::{StrId, StringPool};

/// A struct or enum declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeDefId(pub u32);

/// An effect declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct EffectDefId(pub u32);

/// A generic type parameter. Ids are unique across all declarations, so the
/// `T` of one item never equals the `T` of another, nested items included.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TypeParamId(pub u32);

/// A generic effect row parameter, unique in the same way as [`TypeParamId`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowParamId(pub u32);

/// A type inference variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct TyVarId(pub u32);

/// An effect row inference variable.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct RowVarId(pub u32);

/// Position of a variant in its enum declaration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct VariantIndex(pub u32);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Type {
    Unit,
    Bool,
    I64,
    F64,
    Str,
    /// `!`, the type of an expression that does not return.
    Never,
    /// Never empty: `()` is [`Type::Unit`].
    Tuple(Vec<Type>),
    Vec(Box<Type>),
    Map(Box<Type>, Box<Type>),
    Fiber(Box<Type>),
    /// A struct or enum applied to its type arguments.
    Nominal(TypeDefId, Vec<Type>),
    Fn(FnType),
    Handler(HandlerType),
    /// A rigid generic parameter inside the item that declares it.
    Param(TypeParamId),
    Var(TyVarId),
    /// Stands for a type that already produced a diagnostic. It agrees with
    /// everything, so one mistake is reported once.
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct FnType {
    pub params: Vec<Type>,
    pub ret: Box<Type>,
    pub effects: EffectRow,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HandlerType {
    pub input: Box<Type>,
    pub output: Box<Type>,
    pub handled: BTreeSet<EffectDefId>,
    pub residual: EffectRow,
}

/// A multiset of effects plus a tail.
///
/// Effects carry no type arguments, so their order means nothing. The
/// constructor sorts them, which makes `==` compare rows as multisets.
/// Duplicates stay: a body under two nested `Read` handlers has two.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct EffectRow {
    effects: Vec<EffectDefId>,
    tail: RowTail,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum RowTail {
    Closed,
    Param(RowParamId),
    Var(RowVarId),
}

/// The parameters an item is generic over.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Generics {
    pub types: Vec<TypeParamId>,
    pub rows: Vec<RowParamId>,
}

/// A type that is generic over `generics`. Other parameters inside `ty` belong
/// to an enclosing item and stay rigid when the scheme is instantiated.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Scheme {
    pub generics: Generics,
    pub ty: Type,
}

/// What replaces each generic parameter at one use of a generic item.
#[derive(Debug, Clone, Default)]
pub struct Substitution {
    types: HashMap<TypeParamId, Type>,
    rows: HashMap<RowParamId, EffectRow>,
}

#[derive(Debug, Clone)]
pub struct TypeDef {
    pub name: StrId,
    pub type_params: Vec<TypeParamId>,
    body: Option<TypeBody>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TypeBody {
    Struct(Vec<StructField>),
    Enum(Vec<Variant>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StructField {
    pub name: StrId,
    pub ty: Type,
    pub mutable: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Variant {
    pub name: StrId,
    pub payload: Payload,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Payload {
    Unit,
    Tuple(Vec<Type>),
    Named(Vec<PayloadField>),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PayloadField {
    pub name: StrId,
    pub ty: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct EffectDef {
    pub name: StrId,
    origin: Option<EffectOrigin>,
}

/// Who declared an effect, with the signature shapes that origin allows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EffectOrigin {
    User(Signature),
    Host(Signature),
    BuiltIn(BuiltInSignature),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Signature {
    pub params: Vec<Type>,
    pub ret: Type,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BuiltInSignature {
    Monomorphic(Signature),
    /// Every `perform` picks fresh arguments for `generics`.
    Generic {
        generics: Generics,
        signature: Signature,
    },
    /// Takes any number of printable arguments.
    Variadic {
        ret: Type,
    },
}

/// Every type, effect, and generic parameter the checker knows by id.
#[derive(Debug, Clone, Default)]
pub struct Declarations {
    types: Vec<TypeDef>,
    effects: Vec<EffectDef>,
    type_params: Vec<StrId>,
    row_params: Vec<StrId>,
}

/// The part of a type that keeps it from crossing the host boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotHostData {
    pub offending: Type,
}

/// Turns ids back into source names for display.
#[derive(Clone, Copy)]
pub struct Names<'a> {
    pub declarations: &'a Declarations,
    pub strings: &'a StringPool,
}

/// `item` in Vuzol syntax. Built by [`Names::of`].
pub struct Named<'a, T: ?Sized> {
    pub(crate) names: Names<'a>,
    pub(crate) item: &'a T,
}

impl Type {
    pub fn vec(item: Type) -> Self {
        Type::Vec(Box::new(item))
    }

    pub fn map(key: Type, value: Type) -> Self {
        Type::Map(Box::new(key), Box::new(value))
    }

    pub fn fiber(output: Type) -> Self {
        Type::Fiber(Box::new(output))
    }

    pub fn function(params: Vec<Type>, ret: Type, effects: EffectRow) -> Self {
        Type::Fn(FnType {
            params,
            ret: Box::new(ret),
            effects,
        })
    }

    /// Replaces generic parameters. Parameters without an entry stay as they are.
    pub fn substitute(&self, substitution: &Substitution) -> Type {
        match self {
            Type::Param(param) => match substitution.types.get(param) {
                Some(ty) => ty.clone(),
                None => self.clone(),
            },
            _ => self.map_children(&|child| child.substitute(substitution), &|row| {
                row.substitute(substitution)
            }),
        }
    }

    pub(crate) fn children(&self) -> Vec<&Type> {
        match self {
            Type::Unit
            | Type::Bool
            | Type::I64
            | Type::F64
            | Type::Str
            | Type::Never
            | Type::Param(_)
            | Type::Var(_)
            | Type::Error => vec![],
            Type::Tuple(items) | Type::Nominal(_, items) => items.iter().collect(),
            Type::Vec(item) | Type::Fiber(item) => vec![item],
            Type::Map(key, value) => vec![key, value],
            Type::Fn(function) => function.params.iter().chain([&*function.ret]).collect(),
            Type::Handler(handler) => vec![&handler.input, &handler.output],
        }
    }

    /// Rebuilds this type from its transformed child types and rows.
    pub(crate) fn map_children(
        &self,
        on_type: &dyn Fn(&Type) -> Type,
        on_row: &dyn Fn(&EffectRow) -> EffectRow,
    ) -> Type {
        let boxed = |ty: &Type| Box::new(on_type(ty));
        let all = |types: &[Type]| types.iter().map(on_type).collect();
        match self {
            Type::Unit
            | Type::Bool
            | Type::I64
            | Type::F64
            | Type::Str
            | Type::Never
            | Type::Param(_)
            | Type::Var(_)
            | Type::Error => self.clone(),
            Type::Tuple(items) => Type::Tuple(all(items)),
            Type::Vec(item) => Type::Vec(boxed(item)),
            Type::Map(key, value) => Type::Map(boxed(key), boxed(value)),
            Type::Fiber(output) => Type::Fiber(boxed(output)),
            Type::Nominal(id, args) => Type::Nominal(*id, all(args)),
            Type::Fn(function) => Type::Fn(FnType {
                params: all(&function.params),
                ret: boxed(&function.ret),
                effects: on_row(&function.effects),
            }),
            Type::Handler(handler) => Type::Handler(HandlerType {
                input: boxed(&handler.input),
                output: boxed(&handler.output),
                handled: handler.handled.clone(),
                residual: on_row(&handler.residual),
            }),
        }
    }
}

impl EffectRow {
    pub fn new(effects: impl IntoIterator<Item = EffectDefId>, tail: RowTail) -> Self {
        let mut effects: Vec<_> = effects.into_iter().collect();
        effects.sort_unstable();
        Self { effects, tail }
    }

    pub fn closed(effects: impl IntoIterator<Item = EffectDefId>) -> Self {
        Self::new(effects, RowTail::Closed)
    }

    pub fn pure() -> Self {
        Self::closed([])
    }

    /// The row that `var` stands for.
    pub fn of_var(var: RowVarId) -> Self {
        Self::new([], RowTail::Var(var))
    }

    pub fn effects(&self) -> &[EffectDefId] {
        &self.effects
    }

    pub fn tail(&self) -> RowTail {
        self.tail
    }

    /// This row with `effects` added, such as the row of a `handle` body.
    pub fn with_effects(&self, effects: impl IntoIterator<Item = EffectDefId>) -> Self {
        Self::new(self.effects.iter().copied().chain(effects), self.tail)
    }

    /// Splices the row that replaces a row parameter into this one:
    /// `{A, ..E}` with `E = {B, ..F}` becomes `{A, B, ..F}`.
    pub fn substitute(&self, substitution: &Substitution) -> Self {
        match self.tail {
            RowTail::Param(param) => match substitution.rows.get(&param) {
                Some(row) => row.with_effects(self.effects.iter().copied()),
                None => self.clone(),
            },
            RowTail::Closed | RowTail::Var(_) => self.clone(),
        }
    }
}

impl Scheme {
    pub fn monomorphic(ty: Type) -> Self {
        Self {
            generics: Generics::default(),
            ty,
        }
    }

    pub fn instantiate(&self, types: Vec<Type>, rows: Vec<EffectRow>) -> Type {
        self.ty
            .substitute(&Substitution::new(&self.generics, types, rows))
    }
}

impl Substitution {
    pub fn new(generics: &Generics, types: Vec<Type>, rows: Vec<EffectRow>) -> Self {
        debug_assert_eq!(generics.types.len(), types.len(), "type argument count");
        debug_assert_eq!(generics.rows.len(), rows.len(), "row argument count");
        Self {
            types: generics.types.iter().copied().zip(types).collect(),
            rows: generics.rows.iter().copied().zip(rows).collect(),
        }
    }
}

impl TypeDef {
    /// Panics between `declare_type` and `define_type`, when only the name and
    /// the parameters are known.
    pub fn body(&self) -> &TypeBody {
        self.body
            .as_ref()
            .expect("a type body is read only after define_type")
    }

    /// Turns field and payload types into their types at `args`.
    pub fn substitution(&self, args: &[Type]) -> Substitution {
        let generics = Generics {
            types: self.type_params.clone(),
            rows: vec![],
        };
        Substitution::new(&generics, args.to_vec(), vec![])
    }
}

impl TypeBody {
    pub(crate) fn types_mut(&mut self) -> Vec<&mut Type> {
        match self {
            TypeBody::Struct(fields) => fields.iter_mut().map(|field| &mut field.ty).collect(),
            TypeBody::Enum(variants) => variants
                .iter_mut()
                .flat_map(|variant| variant.payload.types_mut())
                .collect(),
        }
    }

    pub(crate) fn component_types(&self) -> Vec<&Type> {
        match self {
            TypeBody::Struct(fields) => fields.iter().map(|field| &field.ty).collect(),
            TypeBody::Enum(variants) => variants
                .iter()
                .flat_map(|variant| variant.payload.types())
                .collect(),
        }
    }
}

impl Payload {
    fn types_mut(&mut self) -> Vec<&mut Type> {
        match self {
            Payload::Unit => vec![],
            Payload::Tuple(types) => types.iter_mut().collect(),
            Payload::Named(fields) => fields.iter_mut().map(|field| &mut field.ty).collect(),
        }
    }

    pub fn types(&self) -> Vec<&Type> {
        match self {
            Payload::Unit => vec![],
            Payload::Tuple(types) => types.iter().collect(),
            Payload::Named(fields) => fields.iter().map(|field| &field.ty).collect(),
        }
    }
}

impl Signature {
    pub fn substitute(&self, substitution: &Substitution) -> Signature {
        Signature {
            params: self
                .params
                .iter()
                .map(|param| param.substitute(substitution))
                .collect(),
            ret: self.ret.substitute(substitution),
        }
    }
}

impl EffectDef {
    /// Panics between `declare_effect` and `define_effect`, when only the name
    /// is known.
    pub fn origin(&self) -> &EffectOrigin {
        self.origin
            .as_ref()
            .expect("a signature is read only after define_effect")
    }

    /// The signature a user `handle` clause must follow. `None` for built-ins
    /// that are generic or variadic, which user code cannot handle.
    pub fn handler_signature(&self) -> Option<&Signature> {
        match self.origin() {
            EffectOrigin::User(signature)
            | EffectOrigin::Host(signature)
            | EffectOrigin::BuiltIn(BuiltInSignature::Monomorphic(signature)) => Some(signature),
            EffectOrigin::BuiltIn(
                BuiltInSignature::Generic { .. } | BuiltInSignature::Variadic { .. },
            ) => None,
        }
    }

    /// Whether a program can handle this effect. Unlike the signature this is known
    /// from `declare_effect` on, because a program can handle all that a program
    /// declares.
    pub fn can_be_handled(&self) -> bool {
        self.origin.is_none() || self.handler_signature().is_some()
    }

    /// Whether the runtime handles this effect when no `handle` does. A forked
    /// fiber may perform only such effects.
    pub fn runs_at_root(&self) -> bool {
        match self.origin() {
            EffectOrigin::User(_) => false,
            EffectOrigin::Host(_) | EffectOrigin::BuiltIn(_) => true,
        }
    }
}

impl Declarations {
    pub fn declare_type_param(&mut self, name: StrId) -> TypeParamId {
        let id = TypeParamId(next_index(&self.type_params));
        self.type_params.push(name);
        id
    }

    pub fn type_param_name(&self, id: TypeParamId) -> StrId {
        self.type_params[id.0 as usize]
    }

    pub fn row_param_name(&self, id: RowParamId) -> StrId {
        self.row_params[id.0 as usize]
    }

    pub fn declare_row_param(&mut self, name: StrId) -> RowParamId {
        let id = RowParamId(next_index(&self.row_params));
        self.row_params.push(name);
        id
    }

    /// Reserves an id, so that bodies can refer to types declared later and to
    /// themselves. Follow with [`Declarations::define_type`].
    pub fn declare_type(&mut self, name: StrId, type_params: Vec<TypeParamId>) -> TypeDefId {
        let id = TypeDefId(next_index(&self.types));
        self.types.push(TypeDef {
            name,
            type_params,
            body: None,
        });
        id
    }

    pub fn define_type(&mut self, id: TypeDefId, body: TypeBody) {
        let previous = self.types[id.0 as usize].body.replace(body);
        debug_assert!(previous.is_none(), "a type is defined once");
    }

    /// Reserves an id, because the types in a signature can name effects too.
    /// Follow with [`Declarations::define_effect`].
    pub fn declare_effect(&mut self, name: StrId) -> EffectDefId {
        let id = EffectDefId(next_index(&self.effects));
        self.effects.push(EffectDef { name, origin: None });
        id
    }

    pub fn define_effect(&mut self, id: EffectDefId, origin: EffectOrigin) {
        let previous = self.effects[id.0 as usize].origin.replace(origin);
        debug_assert!(previous.is_none(), "an effect is defined once");
    }

    pub(crate) fn types(&self) -> &[TypeDef] {
        &self.types
    }

    pub(crate) fn effects(&self) -> &[EffectDef] {
        &self.effects
    }

    pub(crate) fn type_param_names(&self) -> &[StrId] {
        &self.type_params
    }

    pub(crate) fn row_param_names(&self) -> &[StrId] {
        &self.row_params
    }

    pub fn type_def(&self, id: TypeDefId) -> &TypeDef {
        &self.types[id.0 as usize]
    }

    pub fn effect_def(&self, id: EffectDefId) -> &EffectDef {
        &self.effects[id.0 as usize]
    }

    /// Checks that values of `ty` can cross the host boundary.
    ///
    /// `!` is not host data, and neither is a type that is not known yet: an
    /// inference variable or a rigid parameter. [`Type::Error`] passes, because
    /// it was already reported.
    pub fn check_host_data(&self, ty: &Type) -> Result<(), NotHostData> {
        match self.find_non_host_data(ty) {
            None => Ok(()),
            Some(offending) => Err(NotHostData {
                offending: offending.clone(),
            }),
        }
    }

    /// Checks each definition once with its own parameters assumed fine, and
    /// each argument where it is written. Expanding definitions at their
    /// arguments would not terminate for `enum Nest<T> { Deep(Nest<Vec<T>>) }`.
    /// An argument therefore counts even if the definition never stores it.
    ///
    /// Definitions can refer to each other in a chain of any length, so this does
    /// not call itself.
    fn find_non_host_data<'a>(&'a self, ty: &'a Type) -> Option<&'a Type> {
        let mut checked = HashSet::new();
        // The next type is the last one. Each has the parameters of the
        // definition that it is written in.
        let mut waiting: Vec<(&Type, &[TypeParamId])> = vec![(ty, &[])];
        while let Some((ty, assumed)) = waiting.pop() {
            match ty {
                Type::Unit | Type::Bool | Type::I64 | Type::F64 | Type::Str | Type::Error => {}
                Type::Param(param) if assumed.contains(param) => {}
                Type::Never
                | Type::Fn(_)
                | Type::Handler(_)
                | Type::Fiber(_)
                | Type::Param(_)
                | Type::Var(_) => return Some(ty),
                Type::Tuple(_) | Type::Vec(_) | Type::Map(..) => {
                    let children = ty.children().into_iter().rev();
                    waiting.extend(children.map(|child| (child, assumed)));
                }
                Type::Nominal(id, args) => {
                    if checked.insert(*id) {
                        let def = self.type_def(*id);
                        let parts = def.body().component_types().into_iter().rev();
                        waiting.extend(parts.map(|part| (part, &*def.type_params)));
                    }
                    waiting.extend(args.iter().rev().map(|arg| (arg, assumed)));
                }
            }
        }
        None
    }
}

fn next_index<T>(items: &[T]) -> u32 {
    u32::try_from(items.len()).expect("fewer than 2^32 declarations")
}

impl<'a> Names<'a> {
    pub fn of<T: ?Sized>(self, item: &'a T) -> Named<'a, T> {
        Named { names: self, item }
    }

    pub(crate) fn resolve(self, name: StrId) -> &'a str {
        self.strings
            .get(name)
            .expect("declared names are interned and never freed")
    }
}

impl fmt::Display for Named<'_, Type> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let names = self.names;
        match self.item {
            Type::Unit => f.write_str("()"),
            Type::Bool => f.write_str("bool"),
            Type::I64 => f.write_str("i64"),
            Type::F64 => f.write_str("f64"),
            Type::Str => f.write_str("str"),
            Type::Never => f.write_str("!"),
            Type::Tuple(items) => match items.as_slice() {
                [only] => write!(f, "({},)", names.of(only)),
                items => write!(f, "({})", names.of(items)),
            },
            Type::Vec(item) => write!(f, "Vec<{}>", names.of(&**item)),
            Type::Map(key, value) => {
                write!(f, "Map<{}, {}>", names.of(&**key), names.of(&**value))
            }
            Type::Fiber(output) => write!(f, "Fiber<{}>", names.of(&**output)),
            Type::Nominal(id, args) => {
                f.write_str(names.resolve(names.declarations.type_def(*id).name))?;
                match args.as_slice() {
                    [] => Ok(()),
                    args => write!(f, "<{}>", names.of(args)),
                }
            }
            Type::Fn(function) => names.of(function).fmt(f),
            Type::Handler(handler) => write!(
                f,
                "Handler<{}, {}, {}, {}>",
                names.of(&*handler.input),
                names.of(&*handler.output),
                names.of(&EffectRow::closed(handler.handled.iter().copied())),
                names.of(&handler.residual),
            ),
            Type::Param(id) => {
                f.write_str(names.resolve(names.declarations.type_params[id.0 as usize]))
            }
            Type::Var(_) => f.write_str("_"),
            Type::Error => f.write_str("<error>"),
        }
    }
}

impl fmt::Display for Named<'_, [Type]> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (index, ty) in self.item.iter().enumerate() {
            if index > 0 {
                f.write_str(", ")?;
            }
            self.names.of(ty).fmt(f)?;
        }
        Ok(())
    }
}

impl fmt::Display for Named<'_, FnType> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let FnType {
            params,
            ret,
            effects,
        } = self.item;
        write!(f, "fn({}) -> ", self.names.of(params.as_slice()))?;
        let ret_name = self.names.of(&**ret);
        if *effects == EffectRow::pure() {
            return ret_name.fmt(f);
        }
        // Without parentheses the row would read as the returned function's.
        if matches!(**ret, Type::Fn(_)) {
            write!(f, "({ret_name})")?;
        } else {
            ret_name.fmt(f)?;
        }
        write!(f, " / {}", self.names.of(effects))
    }
}

impl fmt::Display for Named<'_, EffectRow> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let declarations = self.names.declarations;
        let tail = match self.item.tail {
            RowTail::Closed => None,
            RowTail::Param(id) => Some(self.names.resolve(declarations.row_params[id.0 as usize])),
            RowTail::Var(_) => Some("_"),
        };
        let mut entries: Vec<String> = self
            .item
            .effects
            .iter()
            .map(|id| self.names.of(id).to_string())
            .collect();
        match tail {
            Some(tail) if entries.is_empty() => return f.write_str(tail),
            Some(tail) => entries.push(format!("..{tail}")),
            None => {}
        }
        write!(f, "{{{}}}", entries.join(", "))
    }
}

impl fmt::Display for Named<'_, EffectDefId> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(
            self.names
                .resolve(self.names.declarations.effect_def(*self.item).name),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct World {
        strings: StringPool,
        declarations: Declarations,
    }

    impl World {
        fn name(&mut self, name: &str) -> StrId {
            self.strings.intern(name)
        }

        fn type_param(&mut self, name: &str) -> TypeParamId {
            let name = self.name(name);
            self.declarations.declare_type_param(name)
        }

        fn row_param(&mut self, name: &str) -> RowParamId {
            let name = self.name(name);
            self.declarations.declare_row_param(name)
        }

        fn declare(&mut self, name: &str, type_params: &[TypeParamId]) -> TypeDefId {
            let name = self.name(name);
            self.declarations.declare_type(name, type_params.to_vec())
        }

        fn define_struct(&mut self, id: TypeDefId, fields: Vec<(&str, Type)>) {
            let fields = fields
                .into_iter()
                .map(|(name, ty)| StructField {
                    name: self.name(name),
                    ty,
                    mutable: false,
                })
                .collect();
            self.declarations.define_type(id, TypeBody::Struct(fields));
        }

        fn define_enum(&mut self, id: TypeDefId, variants: Vec<(&str, Payload)>) {
            let variants = variants
                .into_iter()
                .map(|(name, payload)| Variant {
                    name: self.name(name),
                    payload,
                })
                .collect();
            self.declarations.define_type(id, TypeBody::Enum(variants));
        }

        fn effect(&mut self, name: &str) -> EffectDefId {
            let name = self.name(name);
            let id = self.declarations.declare_effect(name);
            let signature = Signature {
                params: vec![],
                ret: Type::Unit,
            };
            let origin = EffectOrigin::User(signature);
            self.declarations.define_effect(id, origin);
            id
        }

        fn show<T: ?Sized>(&self, item: &T) -> String
        where
            for<'a> Named<'a, T>: fmt::Display,
        {
            Names {
                declarations: &self.declarations,
                strings: &self.strings,
            }
            .of(item)
            .to_string()
        }

        fn host_data(&self, ty: &Type) -> Result<(), Type> {
            self.declarations
                .check_host_data(ty)
                .map_err(|error| error.offending)
        }
    }

    fn thunk() -> Type {
        Type::function(vec![], Type::Unit, EffectRow::pure())
    }

    #[test]
    fn rows_compare_as_multisets() {
        let (read, print) = (EffectDefId(0), EffectDefId(1));
        assert_eq!(
            EffectRow::closed([print, read]),
            EffectRow::closed([read, print])
        );
        assert_ne!(EffectRow::closed([read, read]), EffectRow::closed([read]));
        assert_eq!(
            EffectRow::closed([print]).with_effects([read, print]),
            EffectRow::closed([read, print, print])
        );
    }

    #[test]
    fn instantiation_replaces_only_the_quantified_parameters() {
        let mut world = World::default();
        let outer = world.type_param("Outer");
        let (t, u) = (world.type_param("T"), world.type_param("U"));
        let e = world.row_param("E");
        let (print, read) = (world.effect("Print"), world.effect("Read"));
        let map = |t: Type, u: Type, callback: EffectRow, effects: EffectRow| {
            Type::function(
                vec![
                    Type::vec(t.clone()),
                    Type::function(vec![t], u.clone(), callback),
                    Type::Param(outer),
                ],
                Type::vec(u),
                effects,
            )
        };
        let scheme = Scheme {
            generics: Generics {
                types: vec![t, u],
                rows: vec![e],
            },
            ty: map(
                Type::Param(t),
                Type::Param(u),
                EffectRow::new([], RowTail::Param(e)),
                EffectRow::new([print], RowTail::Param(e)),
            ),
        };

        let open = RowTail::Var(RowVarId(7));
        assert_eq!(
            scheme.instantiate(
                vec![Type::I64, Type::Str],
                vec![EffectRow::new([read], open)]
            ),
            map(
                Type::I64,
                Type::Str,
                EffectRow::new([read], open),
                EffectRow::new([print, read], open),
            )
        );
    }

    #[test]
    fn instantiation_does_not_substitute_into_its_own_arguments() {
        let mut world = World::default();
        let (t, u) = (world.type_param("T"), world.type_param("U"));
        let scheme = Scheme {
            generics: Generics {
                types: vec![t, u],
                rows: vec![],
            },
            ty: Type::Tuple(vec![Type::Param(t), Type::Param(u)]),
        };
        assert_eq!(
            scheme.instantiate(vec![Type::vec(Type::Param(u)), Type::Param(t)], vec![]),
            Type::Tuple(vec![Type::vec(Type::Param(u)), Type::Param(t)])
        );
    }

    #[test]
    fn a_generic_struct_yields_its_field_types_at_given_arguments() {
        let mut world = World::default();
        let t = world.type_param("T");
        let boxed = world.declare("Boxed", &[t]);
        world.define_struct(boxed, vec![("items", Type::vec(Type::Param(t)))]);

        let def = world.declarations.type_def(boxed);
        let TypeBody::Struct(fields) = def.body() else {
            panic!("Boxed is a struct");
        };
        assert_eq!(
            fields[0].ty.substitute(&def.substitution(&[Type::Bool])),
            Type::vec(Type::Bool)
        );
    }

    #[test]
    fn types_display_in_source_syntax() {
        let mut world = World::default();
        let t = world.type_param("T");
        let e = world.row_param("E");
        let result = world.declare("Result", &[]);
        let (print, read) = (world.effect("Print"), world.effect("Read"));
        let unary = |ret: Type, effects: EffectRow| Type::function(vec![Type::I64], ret, effects);
        let printing = || EffectRow::closed([print]);

        let cases = [
            (Type::Unit, "()"),
            (Type::Never, "!"),
            (Type::Tuple(vec![Type::I64, Type::F64]), "(i64, f64)"),
            (Type::Tuple(vec![Type::Bool]), "(bool,)"),
            (
                Type::map(Type::Str, Type::vec(Type::I64)),
                "Map<str, Vec<i64>>",
            ),
            (
                Type::Nominal(
                    result,
                    vec![Type::fiber(Type::Param(t)), Type::Var(TyVarId(3))],
                ),
                "Result<Fiber<T>, _>",
            ),
            (Type::Nominal(result, vec![]), "Result"),
            (unary(Type::Bool, EffectRow::pure()), "fn(i64) -> bool"),
            (
                unary(Type::Bool, EffectRow::new([read, print], RowTail::Param(e))),
                "fn(i64) -> bool / {Print, Read, ..E}",
            ),
            (
                unary(Type::Bool, EffectRow::new([], RowTail::Param(e))),
                "fn(i64) -> bool / E",
            ),
            (
                unary(
                    Type::Bool,
                    EffectRow::new([print], RowTail::Var(RowVarId(0))),
                ),
                "fn(i64) -> bool / {Print, .._}",
            ),
            (
                unary(unary(Type::Bool, printing()), EffectRow::pure()),
                "fn(i64) -> fn(i64) -> bool / {Print}",
            ),
            (
                unary(unary(Type::Bool, EffectRow::pure()), printing()),
                "fn(i64) -> (fn(i64) -> bool) / {Print}",
            ),
            (
                Type::Handler(HandlerType {
                    input: Box::new(Type::I64),
                    output: Box::new(Type::Str),
                    handled: BTreeSet::from([read]),
                    residual: EffectRow::pure(),
                }),
                "Handler<i64, str, {Read}, {}>",
            ),
        ];
        for (ty, expected) in cases {
            assert_eq!(world.show(&ty), expected);
        }
    }

    #[test]
    fn plain_data_is_host_data_and_code_is_not() {
        let world = World::default();
        let handler = Type::Handler(HandlerType {
            input: Box::new(Type::Unit),
            output: Box::new(Type::Unit),
            handled: BTreeSet::new(),
            residual: EffectRow::pure(),
        });

        let nested = |leaf: Type| {
            Type::map(
                Type::Str,
                Type::vec(Type::Tuple(vec![Type::I64, Type::F64, leaf])),
            )
        };
        for ty in [Type::Unit, Type::Bool, Type::Str, nested(Type::Bool)] {
            assert_eq!(world.host_data(&ty), Ok(()));
        }
        for ty in [thunk(), handler, Type::fiber(Type::I64), Type::Never] {
            assert_eq!(world.host_data(&nested(ty.clone())), Err(ty));
        }
    }

    #[test]
    fn unknown_types_are_not_host_data_but_reported_ones_stay_silent() {
        let mut world = World::default();
        let t = Type::Param(world.type_param("T"));
        let var = Type::Var(TyVarId(0));
        assert_eq!(world.host_data(&t), Err(t));
        assert_eq!(world.host_data(&var), Err(var));
        assert_eq!(world.host_data(&Type::vec(Type::Error)), Ok(()));
    }

    #[test]
    fn host_data_looks_through_fields_payloads_and_arguments() {
        let mut world = World::default();
        let t = world.type_param("T");
        let option = world.declare("Option", &[t]);
        world.define_enum(
            option,
            vec![
                ("Some", Payload::Tuple(vec![Type::Param(t)])),
                ("None", Payload::Unit),
            ],
        );
        let job = world.declare("Job", &[]);
        world.define_struct(job, vec![("id", Type::Str), ("run", thunk())]);
        let event = world.declare("Event", &[]);
        let job_name = world.name("job");
        world.define_enum(
            event,
            vec![(
                "Queued",
                Payload::Named(vec![PayloadField {
                    name: job_name,
                    ty: Type::Nominal(job, vec![]),
                }]),
            )],
        );

        let option_of = |ty: Type| Type::Nominal(option, vec![ty]);
        assert_eq!(world.host_data(&option_of(Type::I64)), Ok(()));
        assert_eq!(world.host_data(&option_of(thunk())), Err(thunk()));
        assert_eq!(world.host_data(&Type::Nominal(event, vec![])), Err(thunk()));
    }

    #[test]
    fn host_data_terminates_on_recursive_types() {
        let mut world = World::default();
        let json = world.declare("Json", &[]);
        world.define_enum(
            json,
            vec![
                ("Null", Payload::Unit),
                (
                    "List",
                    Payload::Tuple(vec![Type::vec(Type::Nominal(json, vec![]))]),
                ),
            ],
        );
        assert_eq!(world.host_data(&Type::Nominal(json, vec![])), Ok(()));

        // Each level of Nest has a larger argument than the one above, so its
        // instantiations never repeat.
        let t = world.type_param("T");
        let nest = world.declare("Nest", &[t]);
        let deeper = Type::Nominal(nest, vec![Type::vec(Type::Param(t))]);
        world.define_enum(
            nest,
            vec![
                ("Leaf", Payload::Tuple(vec![Type::Param(t)])),
                ("Deep", Payload::Tuple(vec![deeper])),
            ],
        );
        let nest_of = |ty: Type| Type::Nominal(nest, vec![ty]);
        assert_eq!(world.host_data(&nest_of(Type::I64)), Ok(()));
        assert_eq!(world.host_data(&nest_of(thunk())), Err(thunk()));
    }

    #[test]
    fn host_data_finds_code_inside_mutually_recursive_types() {
        let mut world = World::default();
        let tree = world.declare("Tree", &[]);
        let forest = world.declare("Forest", &[]);
        world.define_struct(tree, vec![("children", Type::Nominal(forest, vec![]))]);
        world.define_struct(
            forest,
            vec![
                ("trees", Type::vec(Type::Nominal(tree, vec![]))),
                ("visit", thunk()),
            ],
        );
        assert_eq!(world.host_data(&Type::Nominal(tree, vec![])), Err(thunk()));
    }

    #[test]
    fn only_effects_with_one_fixed_signature_can_be_handled() {
        let mut world = World::default();
        let t = world.type_param("T");
        let name = world.name("effect");
        let signature = |ty: Type| Signature {
            params: vec![ty],
            ret: Type::Unit,
        };
        let effect = |origin| EffectDef {
            name,
            origin: Some(origin),
        };

        let fixed = signature(Type::Str);
        let user = effect(EffectOrigin::User(fixed.clone()));
        let host = effect(EffectOrigin::Host(fixed.clone()));
        let snapshot = effect(EffectOrigin::BuiltIn(BuiltInSignature::Monomorphic(
            fixed.clone(),
        )));
        let print = effect(EffectOrigin::BuiltIn(BuiltInSignature::Variadic {
            ret: Type::Unit,
        }));
        let join = effect(EffectOrigin::BuiltIn(BuiltInSignature::Generic {
            generics: Generics {
                types: vec![t],
                rows: vec![],
            },
            signature: signature(Type::fiber(Type::Param(t))),
        }));

        for handled in [&user, &host, &snapshot] {
            assert_eq!(handled.handler_signature(), Some(&fixed));
            assert!(handled.can_be_handled());
        }
        for unhandled in [&print, &join] {
            assert_eq!(unhandled.handler_signature(), None);
            assert!(!unhandled.can_be_handled());
        }
        assert!(!user.runs_at_root());
        for root in [&host, &snapshot, &print, &join] {
            assert!(root.runs_at_root());
        }
    }
}
