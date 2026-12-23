//! The host boundary: self-contained values that cross between the runtime
//! and a Rust embedder in both directions. The host never touches arena ids.

use crate::arity::Arity;
use crate::cekh::CEKH;
use crate::error::{JSError, Result};
use crate::map::{MapData, MapKey};
use crate::object::{Object, ObjectKind};
use crate::runtime::FiberId;
use crate::string_pool::StrId;
use crate::type_table::{PayloadShape, RecordId, VariantId};
use crate::types::{Names, Type, TypeBody, TypeDefId, TypeParamId};
use crate::value::{JSValue, ObjId};
use std::collections::HashSet;

/// Identifies one pending host call. It is the blocked fiber's id —
/// fiber ids are monotonic and never reused, and a fiber has at most
/// one pending effect, so no separate counter exists.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct CallId(pub(crate) FiberId);

#[derive(Debug, Clone)]
pub struct PendingCall {
    pub id: CallId,
    pub effect: String,
    pub args: Vec<HostValue>,
}

#[derive(Debug, Clone)]
pub enum RunOutcome {
    Done(JSValue),
    Pending(Vec<PendingCall>),
    /// The root fuel budget ran dry. The run is paused, snapshottable,
    /// and resumable: `add_fuel` then `run_hosted_continue`.
    OutOfFuel { spent: u64 },
    /// The live heap exceeded the memory limit even after a forced GC.
    /// The run is parked between steps: raise_memory_limit + continue,
    /// store a snapshot, or drop the runtime.
    OutOfMemory { live: u64, limit: u64 },
    /// The host asked for a pause, and the run stopped between two slices:
    /// `resume_paused` goes on, here or in a restored runtime.
    Paused,
}

#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    /// `()`. The runtime has no null. A host whose data holds a JSON null
    /// decides what to send: `Unit` when the null only means "nothing",
    /// or `Option::None` when the value is absent.
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<HostValue>),
    /// The empty tuple is `()`, so the runtime reads it as `Unit`.
    Tuple(Vec<HostValue>),
    /// The fields can come in any order. The runtime sends them in declaration
    /// order.
    Struct {
        name: String,
        fields: Vec<(String, HostValue)>,
    },
    /// `Option::Some(1)` has the name `Option` and the variant `Some`.
    Enum {
        name: String,
        variant: String,
        payload: HostPayload,
    },
    /// In insertion order.
    Map(Vec<(HostKey, HostValue)>),
}

/// What a variant holds.
#[derive(Debug, Clone, PartialEq)]
pub enum HostPayload {
    Unit,
    Tuple(Vec<HostValue>),
    Struct(Vec<(String, HostValue)>),
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HostKey {
    Bool(bool),
    Int(i64),
    Str(String),
}

/// How deep values can nest at the boundary. Snapshots and logs refuse to read
/// a deeper one.
pub(crate) const MAX_DEPTH: u32 = 256;

fn fault(message: impl std::fmt::Display) -> JSError {
    JSError::Message(format!("host boundary: {message}"))
}

fn wrong(message: String) -> JSError {
    JSError::Message(message)
}

fn check_depth(depth: usize) -> Result<()> {
    if depth > MAX_DEPTH as usize {
        return Err(wrong(format!(
            "a value nested deeper than {MAX_DEPTH} cannot cross"
        )));
    }
    Ok(())
}

/// Deep-convert a runtime value into a self-contained host value.
/// Functions, handlers, and continuations cannot cross the boundary;
/// cycles are an error rather than a hang.
pub fn to_host_value(interp: &CEKH, v: JSValue) -> Result<HostValue> {
    convert_out(interp, v, &mut HashSet::new())
}

/// `visiting` has the objects that `v` is inside of.
fn convert_out(interp: &CEKH, v: JSValue, visiting: &mut HashSet<ObjId>) -> Result<HostValue> {
    check_depth(visiting.len()).map_err(fault)?;
    let id = match v {
        JSValue::Unit => return Ok(HostValue::Unit),
        JSValue::Bool(b) => return Ok(HostValue::Bool(b)),
        JSValue::Int(i) => return Ok(HostValue::Int(i)),
        JSValue::Float(f) => return Ok(HostValue::Float(f)),
        JSValue::String(id) => {
            return Ok(HostValue::Str(
                interp.strings.get(id).unwrap_or("").to_string(),
            ));
        }
        JSValue::Array(id)
        | JSValue::Tuple(id)
        | JSValue::Struct(id)
        | JSValue::Enum(id)
        | JSValue::Map(id) => id,
        JSValue::Function(_)
        | JSValue::Native(_)
        | JSValue::Handler(_)
        | JSValue::Continuation(..) => {
            return Err(fault(
                "cannot convert code (function/handler/continuation) to a host value",
            ));
        }
    };
    if !visiting.insert(id) {
        return Err(fault("a value inside itself (cyclic) cannot cross"));
    }
    let obj = interp
        .objects
        .get(id.into_arena_id())
        .ok_or(JSError::InternalError("host boundary: dangling object id"))?;
    let out = match &obj.kind {
        ObjectKind::Array(data) => {
            HostValue::Array(convert_all_out(interp, &data.elements, visiting)?)
        }
        ObjectKind::Tuple(elements) => {
            HostValue::Tuple(convert_all_out(interp, elements, visiting)?)
        }
        ObjectKind::Struct(data) => HostValue::Struct {
            name: interp.type_name(data.def).to_string(),
            fields: convert_fields_out(
                interp,
                RecordId::Struct(data.def),
                &data.fields,
                visiting,
            )?,
        },
        ObjectKind::Enum(data) => {
            let shape = interp
                .types()
                .variant(data.variant)
                .ok_or(JSError::InternalError("host boundary: unknown variant"))?;
            let payload = match &shape.payload {
                PayloadShape::Unit => HostPayload::Unit,
                PayloadShape::Tuple(_) => {
                    HostPayload::Tuple(convert_all_out(interp, &data.payload, visiting)?)
                }
                PayloadShape::Struct(_) => HostPayload::Struct(convert_fields_out(
                    interp,
                    RecordId::Variant(data.variant),
                    &data.payload,
                    visiting,
                )?),
            };
            HostValue::Enum {
                name: interp.type_name(data.variant.def).to_string(),
                variant: interp.name_text(shape.name).to_string(),
                payload,
            }
        }
        ObjectKind::Map(data) => HostValue::Map(
            data.iter()
                .map(|(key, value)| {
                    let key = match key {
                        MapKey::Bool(b) => HostKey::Bool(b),
                        MapKey::Int(n) => HostKey::Int(n),
                        MapKey::Str(id) => HostKey::Str(interp.name_text(id).to_string()),
                    };
                    Ok((key, convert_out(interp, value, visiting)?))
                })
                .collect::<Result<_>>()?,
        ),
        ObjectKind::Function(_) => {
            return Err(fault("cannot convert a function to a host value"));
        }
    };
    visiting.remove(&id);
    Ok(out)
}

fn convert_all_out(
    interp: &CEKH,
    values: &[JSValue],
    visiting: &mut HashSet<ObjId>,
) -> Result<Vec<HostValue>> {
    values
        .iter()
        .map(|value| convert_out(interp, *value, visiting))
        .collect()
}

fn convert_fields_out(
    interp: &CEKH,
    record: RecordId,
    values: &[JSValue],
    visiting: &mut HashSet<ObjId>,
) -> Result<Vec<(String, HostValue)>> {
    let names = interp
        .types()
        .field_names(record)
        .ok_or(JSError::InternalError("host boundary: unknown type"))?;
    names
        .into_iter()
        .zip(values)
        .map(|(name, value)| {
            let name = interp.name_text(name).to_string();
            Ok((name, convert_out(interp, *value, visiting)?))
        })
        .collect()
}

/// Checks an answer of the host against the declared result type of `effect`.
/// Changes nothing, so that a wrong answer never gets into the replay log.
pub(crate) fn check_answer(interp: &CEKH, effect: StrId, answer: &HostValue) -> Result<()> {
    let signature = interp.session.host_signature(effect);
    let signature = signature.ok_or(JSError::InternalError(
        "the program waits for an effect that no host has",
    ))?;
    let expected = TypeIn {
        ty: &signature.ret,
        scope: None,
    };
    check_type(interp, expected, answer, 0).map_err(|Misfit { path, message }| {
        let rest = if path.len() > MAX_SHOWN_STEPS { ".." } else { "" };
        let shown = path.into_iter().rev().take(MAX_SHOWN_STEPS);
        let path: String = shown.collect();
        let place = if path.is_empty() {
            path
        } else {
            format!("at `{path}{rest}`: ")
        };
        let effect = interp.name_text(effect);
        JSError::Message(format!("host answer to `{effect}!`: {place}{message}"))
    })
}

/// Why a value does not have the type that its place needs.
struct Misfit {
    /// The steps to the value, from the innermost one out.
    path: Vec<String>,
    message: String,
}

impl Misfit {
    fn new(message: String) -> Self {
        Self {
            path: vec![],
            message,
        }
    }
}

impl From<JSError> for Misfit {
    fn from(error: JSError) -> Self {
        Self::new(error.to_string())
    }
}

/// Adds the way to the value that contains the wrong one.
fn at(step: impl FnOnce() -> String) -> impl FnOnce(Misfit) -> Misfit {
    |mut misfit| {
        misfit.path.push(step());
        misfit
    }
}

/// A type whose generic parameters stand for the arguments in `scope`. The
/// arguments are not put into the type, because a chain of declarations can
/// double it at each step.
#[derive(Clone, Copy)]
struct TypeIn<'a> {
    ty: &'a Type,
    scope: Option<&'a Scope<'a>>,
}

/// The arguments of one struct or enum. They are types in the scope around it.
struct Scope<'a> {
    params: &'a [TypeParamId],
    args: &'a [Type],
    outer: Option<&'a Scope<'a>>,
}

impl<'a> TypeIn<'a> {
    fn inside(self, ty: &'a Type) -> Self {
        Self { ty, ..self }
    }

    /// Replaces a parameter by what it stands for.
    fn known(mut self) -> Self {
        while let (Type::Param(param), Some(scope)) = (self.ty, self.scope) {
            let place = scope.params.iter().position(|known| known == param);
            let Some(place) = place else {
                debug_assert!(false, "a declaration uses only its own parameters");
                break;
            };
            self = Self {
                ty: &scope.args[place],
                scope: scope.outer,
            };
        }
        self
    }

    /// The type with its arguments, unless it has more parts than `left`.
    fn written(self, left: &mut usize) -> Option<Type> {
        *left = left.checked_sub(1)?;
        let known = self.known();
        let mut part = |ty: &'a Type| known.inside(ty).written(left);
        Some(match known.ty {
            Type::Tuple(items) => Type::Tuple(items.iter().map(part).collect::<Option<_>>()?),
            Type::Nominal(def, args) => {
                Type::Nominal(*def, args.iter().map(part).collect::<Option<_>>()?)
            }
            Type::Vec(item) => Type::vec(part(item)?),
            Type::Map(key, value) => Type::map(part(key)?, part(value)?),
            // No other type that can cross has parts.
            ty => ty.clone(),
        })
    }
}

fn check_type(
    interp: &CEKH,
    expected: TypeIn,
    value: &HostValue,
    depth: usize,
) -> std::result::Result<(), Misfit> {
    check_depth(depth)?;
    let expected = expected.known();
    let check = |ty, value| check_type(interp, expected.inside(ty), value, depth + 1);
    match (expected.ty, value) {
        (Type::Unit, HostValue::Unit)
        | (Type::Bool, HostValue::Bool(_))
        | (Type::I64, HostValue::Int(_))
        | (Type::F64, HostValue::Float(_))
        | (Type::Str, HostValue::Str(_)) => Ok(()),
        (Type::Unit, HostValue::Tuple(items)) if items.is_empty() => Ok(()),
        (Type::Tuple(types), HostValue::Tuple(items)) if types.len() == items.len() => {
            for (place, (ty, item)) in types.iter().zip(items).enumerate() {
                check(ty, item).map_err(at(|| format!(".{place}")))?;
            }
            Ok(())
        }
        (Type::Vec(ty), HostValue::Array(items)) => {
            for (place, item) in items.iter().enumerate() {
                check(ty, item).map_err(at(|| format!("[{place}]")))?;
            }
            Ok(())
        }
        (Type::Map(key_type, ty), HostValue::Map(entries)) => {
            let mut seen = HashSet::with_capacity(entries.len());
            for (key, value) in entries {
                if !key.is_a(key_type) {
                    let key = format!("the key {}", key.shown());
                    return Err(misfit(interp, expected, &key));
                }
                if !seen.insert(key) {
                    return Err(Misfit::new(repeated_key(key)));
                }
                check(ty, value).map_err(at(|| format!("[{}]", key.shown())))?;
            }
            Ok(())
        }
        (Type::Nominal(def, args), value) => {
            let declared = interp.session.declarations().type_def(*def);
            let name = interp.name_text(declared.name);
            let (record, types, values): (_, Vec<&Type>, _) = match (declared.body(), value) {
                (
                    TypeBody::Struct(fields),
                    HostValue::Struct {
                        name: found,
                        fields: values,
                    },
                ) if found == name => {
                    let record = RecordId::Struct(*def);
                    let values = in_declaration_order(interp, record, values)?;
                    (record, fields.iter().map(|field| &field.ty).collect(), values)
                }
                (
                    TypeBody::Enum(variants),
                    HostValue::Enum {
                        name: found,
                        variant,
                        payload,
                    },
                ) if found == name => {
                    let (id, values) = find_payload(interp, name, variant, payload)?;
                    let types = variants[id.index.0 as usize].payload.types();
                    (RecordId::Variant(id), types, values)
                }
                _ => return Err(misfit(interp, expected, &value.shown())),
            };
            let scope = Scope {
                params: &declared.type_params,
                args,
                outer: expected.scope,
            };
            debug_assert_eq!(types.len(), values.len(), "the values are in order");
            for (place, (ty, value)) in types.into_iter().zip(values).enumerate() {
                let part = TypeIn {
                    ty,
                    scope: Some(&scope),
                };
                check_type(interp, part, value, depth + 1)
                    .map_err(at(|| step_into(interp, record, place)))?;
            }
            Ok(())
        }
        _ => Err(misfit(interp, expected, &value.shown())),
    }
}

/// The way from a struct or an enum to its part at `place`.
fn step_into(interp: &CEKH, record: RecordId, place: usize) -> String {
    let part = match interp.types().field_names(record) {
        Some(fields) => interp.name_text(fields[place]).to_string(),
        None => place.to_string(),
    };
    match record {
        RecordId::Struct(_) => format!(".{part}"),
        RecordId::Variant(id) => {
            let variant = interp.types().variant(id);
            let name = variant.map_or("?", |variant| interp.name_text(variant.name));
            format!(".{name}.{part}")
        }
    }
}

/// How many parts of a type a message shows.
const MAX_SHOWN_PARTS: usize = 100;
/// How many steps of the way to a wrong value a message shows.
const MAX_SHOWN_STEPS: usize = 10;

fn misfit(interp: &CEKH, expected: TypeIn, found: &str) -> Misfit {
    let names = Names {
        declarations: interp.session.declarations(),
        strings: &interp.strings,
    };
    let mut left = MAX_SHOWN_PARTS;
    let written = expected.written(&mut left);
    let expected = names.of(written.as_ref().unwrap_or(expected.ty));
    Misfit::new(format!("expected `{expected}`, found {found}"))
}

impl HostValue {
    /// What a message calls it.
    fn shown(&self) -> String {
        match self {
            HostValue::Unit => "`()`".to_string(),
            HostValue::Bool(_) => "a bool".to_string(),
            HostValue::Int(_) => "an i64".to_string(),
            HostValue::Float(_) => "an f64".to_string(),
            HostValue::Str(_) => "a str".to_string(),
            HostValue::Array(_) => "a Vec".to_string(),
            HostValue::Tuple(items) => format!("a tuple of {}", items.len()),
            HostValue::Struct { name, .. } => format!("the struct `{name}`"),
            HostValue::Enum { name, .. } => format!("the enum `{name}`"),
            HostValue::Map(_) => "a Map".to_string(),
        }
    }
}

impl HostKey {
    fn is_a(&self, ty: &Type) -> bool {
        matches!(
            (ty, self),
            (Type::Bool, HostKey::Bool(_))
                | (Type::I64, HostKey::Int(_))
                | (Type::Str, HostKey::Str(_))
        )
    }

    fn shown(&self) -> String {
        match self {
            HostKey::Bool(b) => b.to_string(),
            HostKey::Int(n) => n.to_string(),
            HostKey::Str(s) => format!("{s:?}"),
        }
    }
}

fn repeated_key(key: &HostKey) -> String {
    format!("a map has the key {} twice", key.shown())
}

fn find_type(interp: &CEKH, name: &str) -> Result<StrId> {
    interp
        .strings
        .find(name)
        .filter(|name| interp.types().find(*name).is_some())
        .ok_or_else(|| wrong(format!("unknown type `{name}`")))
}

/// The struct `name`, and its values in declaration order.
fn find_struct<'a>(
    interp: &CEKH,
    name: &str,
    fields: &'a [(String, HostValue)],
) -> Result<(TypeDefId, Vec<&'a HostValue>)> {
    let id = find_type(interp, name)?;
    let RecordId::Struct(def) = interp.find_record(None, id)? else {
        return Err(wrong(format!("`{name}` is no struct")));
    };
    let values = in_declaration_order(interp, RecordId::Struct(def), fields)?;
    Ok((def, values))
}

/// The variant `name::variant`, and its values in declaration order.
fn find_payload<'a>(
    interp: &CEKH,
    name: &str,
    variant: &str,
    payload: &'a HostPayload,
) -> Result<(VariantId, Vec<&'a HostValue>)> {
    let scope = find_type(interp, name)?;
    // A text that the program does not have names no variant either.
    let id = interp
        .strings
        .find(variant)
        .ok_or_else(|| wrong(format!("`{name}` has no variant `{variant}`")))?;
    let variant = interp
        .find_variant(scope, id)?
        .ok_or_else(|| wrong(format!("`{name}` is no enum")))?;
    let values = match (interp.payload_shape(variant), payload) {
        (Some(PayloadShape::Unit), HostPayload::Unit) => Vec::new(),
        (Some(PayloadShape::Tuple(count)), HostPayload::Tuple(items)) => {
            let name = || format!("`{}`", interp.variant_name(variant));
            Arity::Exactly(*count as usize).check(items.len(), name)?;
            items.iter().collect()
        }
        (Some(PayloadShape::Struct(_)), HostPayload::Struct(fields)) => {
            in_declaration_order(interp, RecordId::Variant(variant), fields)?
        }
        _ => return Err(interp.variant_form_fault(variant)),
    };
    Ok((variant, values))
}

fn in_declaration_order<'a>(
    interp: &CEKH,
    record: RecordId,
    fields: &'a [(String, HostValue)],
) -> Result<Vec<&'a HostValue>> {
    let names = fields
        .iter()
        .map(|(name, _)| {
            interp.strings.find(name).ok_or_else(|| {
                let record = interp.record_name(record);
                wrong(format!("`{record}` has no field `{name}`"))
            })
        })
        .collect::<Result<Vec<StrId>>>()?;
    let slots = interp.slots(record, names, false)?;
    let mut values: Vec<(usize, &HostValue)> = slots
        .into_iter()
        .zip(fields.iter().map(|(_, value)| value))
        .collect();
    values.sort_by_key(|(slot, _)| *slot);
    Ok(values.into_iter().map(|(_, value)| value).collect())
}

/// Materialize a host value into the runtime's arenas. [`check_answer`] comes
/// first.
pub(crate) fn from_host_value(interp: &mut CEKH, hv: &HostValue) -> Result<JSValue> {
    Ok(match hv {
        HostValue::Unit => JSValue::Unit,
        HostValue::Bool(b) => JSValue::Bool(*b),
        HostValue::Int(i) => JSValue::Int(*i),
        HostValue::Float(f) => JSValue::Float(*f),
        HostValue::Str(s) => JSValue::String(interp.strings.intern(s)),
        HostValue::Array(items) => {
            let elements = convert_all_in(interp, items)?;
            let id = interp.objects.alloc(Object::array(elements));
            JSValue::Array(ObjId(id.index() as u32))
        }
        HostValue::Tuple(items) if items.is_empty() => JSValue::Unit,
        HostValue::Tuple(items) => {
            let elements = convert_all_in(interp, items)?;
            let id = interp.objects.alloc(Object::tuple(elements));
            JSValue::Tuple(ObjId(id.index() as u32))
        }
        HostValue::Struct { name, fields } => {
            let (def, values) = find_struct(interp, name, fields).map_err(fault)?;
            let values = convert_all_in(interp, values)?;
            interp.new_struct(def, values)
        }
        HostValue::Enum {
            name,
            variant,
            payload,
        } => {
            let (variant, values) = find_payload(interp, name, variant, payload).map_err(fault)?;
            let values = convert_all_in(interp, values)?;
            interp.new_variant(variant, values)
        }
        HostValue::Map(entries) => {
            let mut data = MapData::default();
            for (key, value) in entries {
                let map_key = match key {
                    HostKey::Bool(b) => MapKey::Bool(*b),
                    HostKey::Int(n) => MapKey::Int(*n),
                    HostKey::Str(s) => MapKey::Str(interp.strings.intern(s)),
                };
                let value = from_host_value(interp, value)?;
                if data.insert(map_key, value).is_some() {
                    return Err(fault(repeated_key(key)));
                }
            }
            interp.new_map(data)
        }
    })
}

fn convert_all_in<'a>(
    interp: &mut CEKH,
    values: impl IntoIterator<Item = &'a HostValue>,
) -> Result<Vec<JSValue>> {
    values
        .into_iter()
        .map(|value| from_host_value(interp, value))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::runtime::Runtime;

    #[test]
    fn scalars_round_trip() {
        let mut rt = Runtime::new();
        let interp = &mut rt.interpreter;
        for hv in [
            HostValue::Unit,
            HostValue::Bool(true),
            HostValue::Int(-7),
            HostValue::Float(2.5),
            HostValue::Str("hello".to_string()),
        ] {
            let js = from_host_value(interp, &hv).unwrap();
            assert_eq!(to_host_value(interp, js).unwrap(), hv);
        }
    }

    #[test]
    fn nested_structures_round_trip() {
        let mut rt = Runtime::new();
        let interp = &mut rt.interpreter;
        let hv = HostValue::Enum {
            name: "Option".to_string(),
            variant: "Some".to_string(),
            payload: HostPayload::Tuple(vec![HostValue::Map(vec![
                (
                    HostKey::Str("items".to_string()),
                    HostValue::Array(vec![HostValue::Int(1), HostValue::Str("two".to_string())]),
                ),
                (HostKey::Str("ok".to_string()), HostValue::Bool(false)),
            ])]),
        };
        let js = from_host_value(interp, &hv).unwrap();
        assert_eq!(to_host_value(interp, js).unwrap(), hv);
    }

    #[test]
    fn function_cannot_cross() {
        let mut rt = Runtime::new();
        let v = rt.eval("let f = |x| x; f").unwrap();
        let err = to_host_value(&rt.interpreter, v).unwrap_err();
        assert!(err.to_string().contains("cannot convert"), "{err}");
    }

    #[test]
    fn a_cycle_errors_instead_of_hanging() {
        let mut rt = Runtime::new();
        let v = rt
            .eval(
                "struct Node { mut next: Option<Node> }
                 let a = Node { next: Option::None }; a.next = Option::Some(a); a",
            )
            .unwrap();
        let err = to_host_value(&rt.interpreter, v).unwrap_err();
        assert!(err.to_string().contains("cyclic"), "{err}");
    }
}
