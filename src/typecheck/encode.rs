//! A session inside of a snapshot.
//!
//! Every runtime of one version has the same prelude and built-in effects, so
//! only what programs declared is written. Reading trusts nothing, because with
//! a wrong type the checker would panic or accept a wrong program.

use std::collections::{BTreeSet, HashSet};
use std::fmt;

use super::declare::Uses;
use super::map::is_key;
use super::scope::{Binding, BindingKind, Global};
use super::unify::MAX_TYPE_DEPTH;
use super::{Effect, Session};
use crate::arity::Arity;
use crate::env::TopLevelDepth;
use crate::error::{JSError, Result};
use crate::runtime::BuiltinEffect;
use crate::snapshot::{ByteReader, ByteWriter};
use crate::string_pool::{StrId, StringPool};
use crate::type_table::{
    Answer, DeclaredEffect, DeclaredType, FieldShape, PayloadShape, Shape, VariantShape, prelude,
};
use crate::types::{
    EffectDefId, EffectOrigin, EffectRow, Generics, HandlerType, Payload, PayloadField, RowParamId,
    RowTail, Scheme, Signature, StructField, Type, TypeBody, TypeDefId, TypeParamId, Variant,
};

/// How deep a written type can nest. The checker allows [`MAX_TYPE_DEPTH`] in a
/// parameter, and the type of the function is around that.
const MAX_DEPTH: usize = 2 * MAX_TYPE_DEPTH;

impl Session {
    pub(crate) fn write(&self, w: &mut ByteWriter) {
        let declarations = &self.declarations;
        write_list(w, declarations.type_param_names(), |w, name| w.u32(name.0));
        write_list(w, declarations.row_param_names(), |w, name| w.u32(name.0));
        let types = &declarations.types()[prelude::COUNT..];
        let effects = &declarations.effects()[BuiltinEffect::ALL.len()..];
        write_list(w, types, |w, def| {
            w.u32(def.name.0);
            write_list(w, &def.type_params, |w, param| w.u32(param.0));
        });
        write_list(w, effects, |w, def| w.u32(def.name.0));
        for def in types {
            write_body(w, def.body());
        }
        for def in effects {
            let (is_host, signature) = match def.origin() {
                EffectOrigin::User(signature) => (false, signature),
                EffectOrigin::Host(signature) => (true, signature),
                EffectOrigin::BuiltIn(_) => unreachable!("the built-in effects come first"),
            };
            w.bool_(is_host);
            write_list(w, &signature.params, write_type);
            write_type(w, &signature.ret);
        }
        w.u32(self.depth.0);
        write_list(w, &self.globals, write_global);
    }

    /// Reads what [`Session::write`] wrote. Adds the names of the prelude to
    /// `strings`.
    pub(crate) fn read(r: &mut ByteReader, strings: &mut StringPool) -> Result<Self> {
        let session = Self::new(strings);
        let reader = SessionReader {
            r,
            strings,
            session,
        };
        reader.session()
    }
}

fn write_list<T>(w: &mut ByteWriter, items: &[T], write: impl Fn(&mut ByteWriter, &T)) {
    w.u32(items.len() as u32);
    for item in items {
        write(w, item);
    }
}

fn write_body(w: &mut ByteWriter, body: &TypeBody) {
    match body {
        TypeBody::Struct(fields) => {
            w.u8(0);
            write_list(w, fields, |w, field| {
                w.u32(field.name.0);
                w.bool_(field.mutable);
                write_type(w, &field.ty);
            });
        }
        TypeBody::Enum(variants) => {
            w.u8(1);
            write_list(w, variants, |w, variant| {
                w.u32(variant.name.0);
                match &variant.payload {
                    Payload::Unit => w.u8(0),
                    Payload::Tuple(types) => {
                        w.u8(1);
                        write_list(w, types, write_type);
                    }
                    Payload::Named(fields) => {
                        w.u8(2);
                        write_list(w, fields, |w, field| {
                            w.u32(field.name.0);
                            write_type(w, &field.ty);
                        });
                    }
                }
            });
        }
    }
}

fn write_global(w: &mut ByteWriter, global: &Global) {
    w.u32(global.name.0);
    w.u32(global.frame.0);
    w.u8(match global.binding.kind {
        BindingKind::Let => 0,
        BindingKind::LetMut => 1,
        BindingKind::Fn => 2,
        BindingKind::Local => unreachable!("only a statement declares a global"),
    });
    let Scheme { generics, ty } = &global.binding.scheme;
    write_list(w, &generics.types, |w, param| w.u32(param.0));
    write_list(w, &generics.rows, |w, param| w.u32(param.0));
    write_type(w, ty);
}

fn write_type(w: &mut ByteWriter, ty: &Type) {
    match ty {
        Type::Unit => w.u8(0),
        Type::Bool => w.u8(1),
        Type::I64 => w.u8(2),
        Type::F64 => w.u8(3),
        Type::Str => w.u8(4),
        Type::Never => w.u8(5),
        Type::Tuple(items) => {
            w.u8(6);
            write_list(w, items, write_type);
        }
        Type::Vec(item) => {
            w.u8(7);
            write_type(w, item);
        }
        Type::Map(key, value) => {
            w.u8(8);
            write_type(w, key);
            write_type(w, value);
        }
        Type::Fiber(output) => {
            w.u8(9);
            write_type(w, output);
        }
        Type::Nominal(def, args) => {
            w.u8(10);
            w.u32(def.0);
            write_list(w, args, write_type);
        }
        Type::Fn(function) => {
            w.u8(11);
            write_list(w, &function.params, write_type);
            write_type(w, &function.ret);
            write_row(w, &function.effects);
        }
        Type::Handler(handler) => {
            w.u8(12);
            write_type(w, &handler.input);
            write_type(w, &handler.output);
            let handled: Vec<EffectDefId> = handler.handled.iter().copied().collect();
            write_list(w, &handled, |w, effect| w.u32(effect.0));
            write_row(w, &handler.residual);
        }
        Type::Param(param) => {
            w.u8(13);
            w.u32(param.0);
        }
        Type::Var(_) | Type::Error => {
            unreachable!("the types of an accepted program are known: {ty:?}")
        }
    }
}

fn write_row(w: &mut ByteWriter, row: &EffectRow) {
    write_list(w, row.effects(), |w, effect| w.u32(effect.0));
    match row.tail() {
        RowTail::Closed => w.u8(0),
        RowTail::Param(param) => {
            w.u8(1);
            w.u32(param.0);
        }
        RowTail::Var(_) => unreachable!("the rows of an accepted program are known"),
    }
}

fn wrong(what: impl fmt::Display) -> JSError {
    JSError::Message(format!("snapshot: {what}"))
}

struct SessionReader<'a, 'b> {
    r: &'a mut ByteReader<'b>,
    strings: &'a StringPool,
    /// What was read so far.
    session: Session,
}

impl SessionReader<'_, '_> {
    fn session(mut self) -> Result<Session> {
        let known = self.session.declarations.type_param_names().to_vec();
        for name in self.names_after(&known)? {
            self.session.declarations.declare_type_param(name);
        }
        let known = self.session.declarations.row_param_names().to_vec();
        for name in self.names_after(&known)? {
            self.session.declarations.declare_row_param(name);
        }
        let types = self.list(|reader| {
            let name = reader.name()?;
            let params = reader.type_params()?;
            Ok(reader.session.declarations.declare_type(name, params))
        })?;
        let effects = self.list(|reader| {
            let name = reader.name()?;
            Ok(reader.session.declarations.declare_effect(name))
        })?;
        for id in &types {
            self.type_def(*id)?;
        }
        self.check_recursion(&types)?;
        for id in effects {
            self.effect_def(id)?;
        }
        self.globals()?;
        Ok(self.session)
    }

    fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> Result<T>) -> Result<Vec<T>> {
        (0..self.r.u32()?).map(|_| item(self)).collect()
    }

    fn name(&mut self) -> Result<StrId> {
        let name = StrId(self.r.u32()?);
        if self.strings.get(name).is_none() {
            return Err(wrong("a declaration names a missing string"));
        }
        Ok(name)
    }

    /// The names of generic parameters after `known`, which every session has.
    fn names_after(&mut self, known: &[StrId]) -> Result<Vec<StrId>> {
        let mut names = self.list(Self::name)?;
        if !names.starts_with(known) {
            return Err(wrong("the generic parameters of the prelude are missing"));
        }
        Ok(names.split_off(known.len()))
    }

    fn type_params(&mut self) -> Result<Vec<TypeParamId>> {
        let count = self.session.declarations.type_param_names().len();
        let params = self.list(|reader| Ok(TypeParamId(reader.r.u32()?)))?;
        if params.iter().any(|param| param.0 as usize >= count) || has_twins(&params) {
            return Err(wrong("bad type parameters"));
        }
        Ok(params)
    }

    fn row_params(&mut self) -> Result<Vec<RowParamId>> {
        let count = self.session.declarations.row_param_names().len();
        let params = self.list(|reader| Ok(RowParamId(reader.r.u32()?)))?;
        if params.iter().any(|param| param.0 as usize >= count) || has_twins(&params) {
            return Err(wrong("bad effect row parameters"));
        }
        Ok(params)
    }

    fn type_def(&mut self, id: TypeDefId) -> Result<()> {
        let def = self.session.declarations.type_def(id);
        let name = def.name;
        let scope = Generics {
            types: def.type_params.clone(),
            rows: vec![],
        };
        let body = self.body(&scope)?;
        let shape = shape(&body);
        let numbered = self
            .session
            .types
            .insert(self.strings, DeclaredType { name, shape })
            .map_err(|problem| wrong(format_args!("bad declared type name: {problem:?}")))?;
        debug_assert_eq!(numbered, id, "the table numbers the types alike");
        self.session.declarations.define_type(id, body);
        Ok(())
    }

    fn body(&mut self, scope: &Generics) -> Result<TypeBody> {
        let (body, names): (TypeBody, Vec<StrId>) = match self.r.u8()? {
            0 => {
                let fields = self.list(|reader| {
                    Ok(StructField {
                        name: reader.name()?,
                        mutable: reader.r.bool_()?,
                        ty: reader.ty(scope, 1)?,
                    })
                })?;
                let names = fields.iter().map(|field| field.name).collect();
                (TypeBody::Struct(fields), names)
            }
            1 => {
                let variants = self.list(|reader| {
                    Ok(Variant {
                        name: reader.name()?,
                        payload: reader.payload(scope)?,
                    })
                })?;
                let names = variants.iter().map(|variant| variant.name).collect();
                (TypeBody::Enum(variants), names)
            }
            tag => return Err(wrong(format_args!("bad declared type tag {tag}"))),
        };
        if has_twins(&names) {
            return Err(wrong("a declared type repeats a name"));
        }
        Ok(body)
    }

    fn payload(&mut self, scope: &Generics) -> Result<Payload> {
        Ok(match self.r.u8()? {
            0 => Payload::Unit,
            1 => {
                let types = self.list(|reader| reader.ty(scope, 1))?;
                if types.is_empty() {
                    return Err(wrong("a variant with an empty tuple payload"));
                }
                Payload::Tuple(types)
            }
            2 => {
                let fields = self.list(|reader| {
                    Ok(PayloadField {
                        name: reader.name()?,
                        ty: reader.ty(scope, 1)?,
                    })
                })?;
                let names: Vec<StrId> = fields.iter().map(|field| field.name).collect();
                if has_twins(&names) {
                    return Err(wrong("a declared type repeats a name"));
                }
                Payload::Named(fields)
            }
            tag => return Err(wrong(format_args!("bad variant payload tag {tag}"))),
        })
    }

    /// What looks at the parts of a type ends only if a recursive type contains
    /// itself with its own parameters.
    fn check_recursion(&self, types: &[TypeDefId]) -> Result<()> {
        let mut parts = vec![];
        for id in types {
            let body = self.session.declarations.type_def(*id).body();
            let mut waiting = body.component_types();
            while let Some(ty) = waiting.pop() {
                if let Type::Nominal(used, args) = ty {
                    parts.push((*id, *used, args.as_slice()));
                }
                waiting.extend(ty.children());
            }
        }
        let uses = Uses::new(parts.iter().map(|(owner, used, _)| (*owner, *used)));
        let declarations = &self.session.declarations;
        let is_irregular = |(owner, used, args): &(TypeDefId, TypeDefId, &[Type])| {
            uses.is_irregular(declarations, *owner, *used, args)
        };
        if parts.iter().any(is_irregular) {
            return Err(wrong("a recursive type does not keep its type parameters"));
        }
        Ok(())
    }

    fn effect_def(&mut self, id: EffectDefId) -> Result<()> {
        let scope = Generics::default();
        let is_host = self.r.bool_()?;
        let signature = Signature {
            params: self.list(|reader| reader.ty(&scope, 1))?,
            ret: self.ty(&scope, 1)?,
        };
        let declarations = &mut self.session.declarations;
        let name = declarations.effect_def(id).name;
        let declared = DeclaredEffect {
            name,
            arity: Arity::Exactly(signature.params.len()),
            answer: if signature.ret == Type::Never {
                Answer::Never
            } else {
                Answer::Value
            },
        };
        let origin = if is_host {
            // This refuses `!` as the result too.
            for ty in signature.params.iter().chain([&signature.ret]) {
                if declarations.check_host_data(ty).is_err() {
                    return Err(wrong("a host effect with a type that cannot cross"));
                }
            }
            EffectOrigin::Host(signature)
        } else {
            EffectOrigin::User(signature)
        };
        declarations.define_effect(id, origin);
        self.session
            .types
            .insert_effect(self.strings, declared)
            .map_err(|problem| wrong(format_args!("bad declared effect name: {problem:?}")))?;
        self.session.effects.insert(name, Effect::Known(id));
        Ok(())
    }

    fn globals(&mut self) -> Result<()> {
        self.session.depth = TopLevelDepth(self.r.u32()?);
        let mut from = TopLevelDepth::ROOT.next();
        self.session.globals = self.list(|reader| {
            let global = reader.global()?;
            if !(from..=reader.session.depth).contains(&global.frame) {
                return Err(wrong("the frames of the top level are out of order"));
            }
            from = global.frame;
            Ok(global)
        })?;
        Ok(())
    }

    fn global(&mut self) -> Result<Global> {
        let name = self.name()?;
        let frame = TopLevelDepth(self.r.u32()?);
        let kind = match self.r.u8()? {
            0 => BindingKind::Let,
            1 => BindingKind::LetMut,
            2 => BindingKind::Fn,
            tag => return Err(wrong(format_args!("bad binding tag {tag}"))),
        };
        let generics = Generics {
            types: self.type_params()?,
            rows: self.row_params()?,
        };
        if kind == BindingKind::LetMut && generics != Generics::default() {
            return Err(wrong("a `let mut` cannot be generic"));
        }
        let ty = self.ty(&generics, 1)?;
        let scheme = Scheme { generics, ty };
        Ok(Global {
            name,
            binding: Binding::of_earlier_program(scheme, kind),
            frame,
        })
    }

    /// A type at `depth` that can use the parameters in `scope`.
    fn ty(&mut self, scope: &Generics, depth: usize) -> Result<Type> {
        if depth > MAX_DEPTH {
            return Err(wrong("a type is nested too deep"));
        }
        Ok(match self.r.u8()? {
            0 => Type::Unit,
            1 => Type::Bool,
            2 => Type::I64,
            3 => Type::F64,
            4 => Type::Str,
            5 => Type::Never,
            6 => {
                let items = self.list(|reader| reader.ty(scope, depth + 1))?;
                if items.is_empty() {
                    return Err(wrong("an empty tuple type"));
                }
                Type::Tuple(items)
            }
            7 => Type::vec(self.ty(scope, depth + 1)?),
            8 => {
                let key = self.ty(scope, depth + 1)?;
                if !is_key(&key) {
                    return Err(wrong("a map type with a wrong key"));
                }
                Type::map(key, self.ty(scope, depth + 1)?)
            }
            9 => Type::fiber(self.ty(scope, depth + 1)?),
            10 => {
                let id = TypeDefId(self.r.u32()?);
                let args = self.list(|reader| reader.ty(scope, depth + 1))?;
                let def = self.session.declarations.types().get(id.0 as usize);
                if def.is_none_or(|def| def.type_params.len() != args.len()) {
                    return Err(wrong("a type names a missing declaration"));
                }
                Type::Nominal(id, args)
            }
            11 => Type::function(
                self.list(|reader| reader.ty(scope, depth + 1))?,
                self.ty(scope, depth + 1)?,
                self.row(scope)?,
            ),
            12 => Type::Handler(HandlerType {
                input: Box::new(self.ty(scope, depth + 1)?),
                output: Box::new(self.ty(scope, depth + 1)?),
                handled: BTreeSet::from_iter(self.list(Self::effect)?),
                residual: self.row(scope)?,
            }),
            13 => {
                let param = TypeParamId(self.r.u32()?);
                if !scope.types.contains(&param) {
                    return Err(wrong("a type parameter is not in scope"));
                }
                Type::Param(param)
            }
            tag => return Err(wrong(format_args!("bad type tag {tag}"))),
        })
    }

    fn effect(&mut self) -> Result<EffectDefId> {
        let id = EffectDefId(self.r.u32()?);
        if id.0 as usize >= self.session.declarations.effects().len() {
            return Err(wrong("a type names a missing effect"));
        }
        Ok(id)
    }

    fn row(&mut self, scope: &Generics) -> Result<EffectRow> {
        let effects = self.list(Self::effect)?;
        let tail = match self.r.u8()? {
            0 => RowTail::Closed,
            1 => {
                let param = RowParamId(self.r.u32()?);
                if !scope.rows.contains(&param) {
                    return Err(wrong("an effect row parameter is not in scope"));
                }
                RowTail::Param(param)
            }
            tag => return Err(wrong(format_args!("bad effect row tag {tag}"))),
        };
        Ok(EffectRow::new(effects, tail))
    }
}

fn has_twins<T: std::hash::Hash + Eq>(items: &[T]) -> bool {
    let mut seen = HashSet::new();
    !items.iter().all(|item| seen.insert(item))
}

/// What the machine needs to know about a type with `body`.
fn shape(body: &TypeBody) -> Shape {
    match body {
        TypeBody::Struct(fields) => Shape::Struct(
            fields
                .iter()
                .map(|field| FieldShape {
                    name: field.name,
                    mutable: field.mutable,
                })
                .collect(),
        ),
        TypeBody::Enum(variants) => Shape::Enum(
            variants
                .iter()
                .map(|variant| VariantShape {
                    name: variant.name,
                    payload: match &variant.payload {
                        Payload::Unit => PayloadShape::Unit,
                        Payload::Tuple(types) => PayloadShape::Tuple(types.len() as u32),
                        Payload::Named(fields) => {
                            PayloadShape::Struct(fields.iter().map(|field| field.name).collect())
                        }
                    },
                })
                .collect(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::parser::{ParsedProgram, Parser};

    /// A session and the strings that its names are in.
    struct World {
        strings: StringPool,
        session: Session,
    }

    fn parsed(source: &str, strings: StringPool) -> ParsedProgram {
        let parser = Parser::with_strings(source, strings).unwrap();
        parser.parse_program().unwrap()
    }

    fn world(source: &str) -> World {
        let mut strings = StringPool::new();
        let session = Session::new(&mut strings);
        let program = parsed(source, strings);
        let checked = session
            .check(&program)
            .unwrap_or_else(|errors| panic!("{errors:?}"));
        World {
            strings: program.strings,
            session: checked.session,
        }
    }

    impl World {
        fn written(&self) -> Vec<u8> {
            let mut w = ByteWriter::new();
            self.session.write(&mut w);
            w.finish()
        }

        fn read(&self, bytes: &[u8]) -> Result<Session> {
            let mut r = ByteReader::new(bytes);
            Session::read(&mut r, &mut self.strings.clone())
        }

        fn declare(&mut self, name: StrId, params: Vec<TypeParamId>, body: TypeBody) -> TypeDefId {
            let id = self.session.declarations.declare_type(name, params);
            self.session.declarations.define_type(id, body);
            id
        }

        /// A struct `A` with one field.
        fn field(&mut self, ty: Type) {
            let (name, field) = (self.strings.intern("A"), self.strings.intern("b"));
            self.declare(name, vec![], TypeBody::Struct(vec![field_of(field, ty)]));
        }

        fn effect(&mut self, name: StrId, origin: EffectOrigin) {
            let id = self.session.declarations.declare_effect(name);
            self.session.declarations.define_effect(id, origin);
        }

        fn global(&mut self, frame: u32, kind: BindingKind, scheme: Scheme) {
            self.session.globals.push(Global {
                name: self.strings.intern("g"),
                binding: Binding::of_earlier_program(scheme, kind),
                frame: TopLevelDepth(frame),
            });
        }
    }

    fn field_of(name: StrId, ty: Type) -> StructField {
        StructField {
            name,
            ty,
            mutable: false,
        }
    }

    const EVERYTHING: &str = "
        struct Pair<A, B> { first: A, mut second: B }
        enum Tree<T> { Leaf, Node(Tree<T>, T, Tree<T>), Named { name: T } }
        effect Log(line: str); effect Stop() -> !;
        host effect Ask(tree: Tree<i64>) -> Map<str, (i64, Option<f64>)>;
        struct Held {
            run: fn(bool) -> () / {Log},
            logger: Handler<i64, i64, {Log}, {Print}>,
            fiber: Fiber<()>,
        }
        fn apply<T, U, effect E>(f: fn(T) -> U / {Log, ..E}, x: T) -> U / {Log, ..E} { f(x) }
        fn stop() -> ! / {Stop} { perform Stop!() }
        let same = |x| x;
        let mut total = 0;
        let logger = handler { Log!(line, resume) -> resume(()) };
        let pair = Pair { first: 1, second: \"b\" };
    ";

    #[test]
    fn a_session_reads_back_as_it_was() {
        let world = world(EVERYTHING);
        let bytes = world.written();
        let read = world.read(&bytes).unwrap();
        assert_eq!(read.types, world.session.types);
        let mut again = ByteWriter::new();
        read.write(&mut again);
        assert_eq!(again.finish(), bytes);
    }

    #[test]
    fn a_crafted_session_is_rejected() {
        const MISSING: StrId = StrId(u32::MAX);
        let monomorphic = Scheme::monomorphic;
        let host = |params: Vec<Type>, ret| EffectOrigin::Host(Signature { params, ret });
        let thunk = |row| Type::function(vec![], Type::Unit, row);
        let cases: Vec<(&str, Box<dyn Fn(&mut World)>)> = vec![
            (
                "names a missing string",
                Box::new(|w| {
                    w.declare(MISSING, vec![], TypeBody::Enum(vec![]));
                }),
            ),
            (
                "names a missing string",
                Box::new(move |w| w.effect(MISSING, host(vec![], Type::Unit))),
            ),
            (
                "repeats a name",
                Box::new(|w| {
                    let (a, b) = (w.strings.intern("A"), w.strings.intern("b"));
                    let twice = vec![field_of(b, Type::I64), field_of(b, Type::I64)];
                    w.declare(a, vec![], TypeBody::Struct(twice));
                }),
            ),
            (
                "empty tuple payload",
                Box::new(|w| {
                    let name = w.strings.intern("A");
                    let payload = Payload::Tuple(vec![]);
                    w.declare(
                        name,
                        vec![],
                        TypeBody::Enum(vec![Variant { name, payload }]),
                    );
                }),
            ),
            (
                "DuplicateType",
                Box::new(|w| {
                    w.field(Type::I64);
                    w.field(Type::I64);
                }),
            ),
            (
                "BuiltInName",
                Box::new(|w| {
                    let name = w.strings.intern("Vec");
                    w.declare(name, vec![], TypeBody::Struct(vec![]));
                }),
            ),
            (
                "BuiltInEffect",
                Box::new(move |w| {
                    let name = w.strings.intern("Print");
                    w.effect(name, host(vec![], Type::Unit));
                }),
            ),
            (
                "bad type parameters",
                Box::new(|w| {
                    let name = w.strings.intern("A");
                    let param = w.session.declarations.declare_type_param(name);
                    w.declare(name, vec![param, param], TypeBody::Struct(vec![]));
                }),
            ),
            (
                "bad type parameters",
                Box::new(|w| {
                    let name = w.strings.intern("A");
                    let unknown = TypeParamId(u32::MAX);
                    w.declare(name, vec![unknown], TypeBody::Struct(vec![]));
                }),
            ),
            (
                "empty tuple type",
                Box::new(|w| w.field(Type::Tuple(vec![]))),
            ),
            (
                "wrong key",
                Box::new(|w| w.field(Type::map(Type::F64, Type::I64))),
            ),
            (
                "names a missing declaration",
                Box::new(|w| w.field(Type::Nominal(TypeDefId(99), vec![]))),
            ),
            // `Option` without its argument.
            (
                "names a missing declaration",
                Box::new(|w| w.field(Type::Nominal(prelude::OPTION, vec![]))),
            ),
            (
                "type parameter is not in scope",
                Box::new(|w| w.field(Type::Param(TypeParamId(0)))),
            ),
            (
                "names a missing effect",
                Box::new(move |w| w.field(thunk(EffectRow::closed([EffectDefId(99)])))),
            ),
            (
                "row parameter is not in scope",
                Box::new(move |w| {
                    let tail = RowTail::Param(RowParamId(0));
                    w.field(thunk(EffectRow::new([], tail)));
                }),
            ),
            (
                "nested too deep",
                Box::new(|w| {
                    let deep = (0..MAX_DEPTH).fold(Type::I64, |ty, _| Type::vec(ty));
                    w.field(deep);
                }),
            ),
            (
                "does not keep its type parameters",
                Box::new(|w| {
                    let (name, field) = (w.strings.intern("A"), w.strings.intern("b"));
                    let param = w.session.declarations.declare_type_param(name);
                    let id = w.session.declarations.declare_type(name, vec![param]);
                    let inner = Type::Nominal(id, vec![Type::vec(Type::Param(param))]);
                    let body = TypeBody::Struct(vec![field_of(field, inner)]);
                    w.session.declarations.define_type(id, body);
                }),
            ),
            (
                "cannot cross",
                Box::new(move |w| {
                    let name = w.strings.intern("Ask");
                    let function = thunk(EffectRow::pure());
                    w.effect(name, host(vec![function], Type::Unit));
                }),
            ),
            (
                "cannot cross",
                Box::new(move |w| {
                    let name = w.strings.intern("Ask");
                    w.effect(name, host(vec![], Type::Never));
                }),
            ),
            (
                "out of order",
                Box::new(move |w| w.global(1, BindingKind::Let, monomorphic(Type::I64))),
            ),
            (
                "out of order",
                Box::new(move |w| {
                    w.session.depth = TopLevelDepth(2);
                    w.global(2, BindingKind::Let, monomorphic(Type::I64));
                    w.global(1, BindingKind::Let, monomorphic(Type::I64));
                }),
            ),
            (
                "cannot be generic",
                Box::new(|w| {
                    w.session.depth = TopLevelDepth(1);
                    let generics = Generics {
                        types: vec![TypeParamId(0)],
                        rows: vec![],
                    };
                    let ty = Type::Param(TypeParamId(0));
                    w.global(1, BindingKind::LetMut, Scheme { generics, ty });
                }),
            ),
        ];
        for (expected, craft) in cases {
            let mut world = world("0");
            craft(&mut world);
            let error = world.read(&world.written()).unwrap_err().to_string();
            assert!(error.contains(expected), "{expected}: {error}");
        }
    }

    /// No damage makes the reader or the checker after it panic.
    #[test]
    fn a_damaged_session_reads_or_fails() {
        let world = world(EVERYTHING);
        let bytes = world.written();
        let source = "same(total); pair.second = pair.second; stop;
            apply(|n| { perform Log!(\"a\"); n }, pair.first)";
        let program = parsed(source, world.strings.clone());
        let mut accepted = 0;
        for (at, damage) in (0..bytes.len()).flat_map(|at| [(at, 1), (at, 0xff)]) {
            let mut damaged = bytes.clone();
            damaged[at] ^= damage;
            if let Ok(session) = world.read(&damaged) {
                accepted += u32::from(session.check(&program).is_ok());
            }
        }
        assert!(accepted > 0, "a changed name of a type does no harm here");
    }
}
