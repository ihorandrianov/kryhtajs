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
    pub origin: EffectOrigin,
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

    pub fn substitute(&self, substitution: &Substitution) -> Type {
        todo!()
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
}

impl Scheme {
    pub fn monomorphic(ty: Type) -> Self {
        Self {
            generics: Generics::default(),
            ty,
        }
    }

    pub fn instantiate(&self, types: Vec<Type>, rows: Vec<EffectRow>) -> Type {
        todo!()
    }
}

impl TypeDef {
    pub fn body(&self) -> &TypeBody {
        todo!()
    }

    pub fn substitution(&self, args: &[Type]) -> Substitution {
        todo!()
    }
}

impl EffectDef {
    pub fn handler_signature(&self) -> Option<&Signature> {
        todo!()
    }

    pub fn runs_at_root(&self) -> bool {
        todo!()
    }
}

impl Declarations {
    pub fn declare_type_param(&mut self, name: StrId) -> TypeParamId {
        todo!()
    }

    pub fn declare_row_param(&mut self, name: StrId) -> RowParamId {
        todo!()
    }

    pub fn declare_type(&mut self, name: StrId, type_params: Vec<TypeParamId>) -> TypeDefId {
        todo!()
    }

    pub fn define_type(&mut self, id: TypeDefId, body: TypeBody) {
        todo!()
    }

    pub fn declare_effect(&mut self, effect: EffectDef) -> EffectDefId {
        todo!()
    }

    pub fn type_def(&self, id: TypeDefId) -> &TypeDef {
        todo!()
    }

    pub fn check_host_data(&self, ty: &Type) -> Result<(), NotHostData> {
        todo!()
    }
}

impl<'a> Names<'a> {
    pub fn of<T: ?Sized>(self, item: &'a T) -> Named<'a, T> {
        Named { names: self, item }
    }
}

impl fmt::Display for Named<'_, Type> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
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
            self.declarations.declare_effect(EffectDef {
                name,
                origin: EffectOrigin::User(Signature {
                    params: vec![],
                    ret: Type::Unit,
                }),
            })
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
        let effect = |origin| EffectDef { name, origin };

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
        }
        for unhandled in [&print, &join] {
            assert_eq!(unhandled.handler_signature(), None);
        }
        assert!(!user.runs_at_root());
        for root in [&host, &snapshot, &print, &join] {
            assert!(root.runs_at_root());
        }
    }
}
