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
use crate::types::TypeDefId;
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
}

#[derive(Debug, Clone, PartialEq)]
pub enum HostValue {
    /// `()`. The runtime has no null. A host whose data holds a JSON null
    /// decides what to send: `Unit` when the null only means "nothing",
    /// or a shape the program can match, such as an object without the key.
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    Str(String),
    Array(Vec<HostValue>),
    /// The empty tuple is `()`, so the runtime reads it as `Unit`.
    Tuple(Vec<HostValue>),
    Object(Vec<(String, HostValue)>),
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

fn check_depth(depth: usize) -> Result<()> {
    if depth > MAX_DEPTH as usize {
        return Err(fault(format_args!(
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
    check_depth(visiting.len())?;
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
        | JSValue::Object(id)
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
        return Err(fault("cyclic object cannot cross"));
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
                .types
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
        ObjectKind::Ordinary => {
            let mut pairs = Vec::with_capacity(obj.properties.len());
            for (key, prop) in &obj.properties {
                let name = interp.strings.get(*key).unwrap_or("").to_string();
                pairs.push((name, convert_out(interp, prop.value, visiting)?));
            }
            // HashMap iteration order is nondeterministic; the replay
            // log needs byte-stable host values, so sort by key.
            pairs.sort_by(|a, b| a.0.cmp(&b.0));
            HostValue::Object(pairs)
        }
        ObjectKind::Function(_) | ObjectKind::BoundFunction(_) => {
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
        .types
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

/// Whether the program can take `value`: every type, variant and field it names
/// is declared, and nothing is missing. Changes nothing, so that a host answer
/// can be checked before it goes into the replay log.
pub fn check_host_value(interp: &CEKH, value: &HostValue) -> Result<()> {
    check_in(interp, value, 0)
}

fn check_in(interp: &CEKH, value: &HostValue, depth: usize) -> Result<()> {
    check_depth(depth)?;
    let inner: Vec<&HostValue> = match value {
        HostValue::Unit
        | HostValue::Bool(_)
        | HostValue::Int(_)
        | HostValue::Float(_)
        | HostValue::Str(_) => return Ok(()),
        HostValue::Array(items) | HostValue::Tuple(items) => items.iter().collect(),
        HostValue::Object(pairs) => pairs.iter().map(|(_, value)| value).collect(),
        HostValue::Struct { name, fields } => find_struct(interp, name, fields)?.1,
        HostValue::Enum {
            name,
            variant,
            payload,
        } => find_payload(interp, name, variant, payload)?.1,
        HostValue::Map(entries) => {
            let mut seen = HashSet::with_capacity(entries.len());
            for (key, _) in entries {
                if !seen.insert(key) {
                    return Err(repeated_key(key));
                }
            }
            entries.iter().map(|(_, value)| value).collect()
        }
    };
    inner
        .into_iter()
        .try_for_each(|value| check_in(interp, value, depth + 1))
}

fn repeated_key(key: &HostKey) -> JSError {
    let key: &dyn std::fmt::Debug = match key {
        HostKey::Bool(b) => b,
        HostKey::Int(n) => n,
        HostKey::Str(s) => s,
    };
    fault(format_args!("a map has the key {key:?} twice"))
}

fn find_type(interp: &CEKH, name: &str) -> Result<StrId> {
    interp
        .strings
        .find(name)
        .filter(|name| interp.types.find(*name).is_some())
        .ok_or_else(|| fault(format_args!("unknown type `{name}`")))
}

/// The struct `name`, and its values in declaration order.
fn find_struct<'a>(
    interp: &CEKH,
    name: &str,
    fields: &'a [(String, HostValue)],
) -> Result<(TypeDefId, Vec<&'a HostValue>)> {
    let name = find_type(interp, name)?;
    let record = interp.find_record(None, name).map_err(fault)?;
    let RecordId::Struct(def) = record else {
        return Err(JSError::InternalError("host boundary: not a struct"));
    };
    Ok((def, in_declaration_order(interp, record, fields)?))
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
        .ok_or_else(|| fault(format_args!("`{name}` has no variant `{variant}`")))?;
    let variant = interp
        .find_variant(scope, id)
        .map_err(fault)?
        .ok_or(JSError::InternalError("host boundary: unknown enum"))?;
    let values = match (interp.payload_shape(variant), payload) {
        (Some(PayloadShape::Unit), HostPayload::Unit) => Vec::new(),
        (Some(PayloadShape::Tuple(count)), HostPayload::Tuple(items)) => {
            let name = || format!("`{}`", interp.variant_name(variant));
            Arity::Exactly(*count as usize)
                .check(items.len(), name)
                .map_err(fault)?;
            items.iter().collect()
        }
        (Some(PayloadShape::Struct(_)), HostPayload::Struct(fields)) => {
            in_declaration_order(interp, RecordId::Variant(variant), fields)?
        }
        _ => return Err(fault(interp.variant_form_fault(variant))),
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
                fault(format_args!("`{record}` has no field `{name}`"))
            })
        })
        .collect::<Result<Vec<StrId>>>()?;
    let slots = interp.slots(record, names, false).map_err(fault)?;
    let mut values: Vec<(usize, &HostValue)> = slots
        .into_iter()
        .zip(fields.iter().map(|(_, value)| value))
        .collect();
    values.sort_by_key(|(slot, _)| *slot);
    Ok(values.into_iter().map(|(_, value)| value).collect())
}

/// Materialize a host value into the runtime's arenas. Fails where
/// `check_host_value` does.
pub fn from_host_value(interp: &mut CEKH, hv: &HostValue) -> Result<JSValue> {
    Ok(match hv {
        HostValue::Unit => JSValue::Unit,
        HostValue::Bool(b) => JSValue::Bool(*b),
        HostValue::Int(i) => JSValue::Int(*i),
        HostValue::Float(f) => JSValue::Float(*f),
        HostValue::Str(s) => JSValue::String(interp.strings.intern(s)),
        HostValue::Array(items) => {
            let elements = convert_all_in(interp, items)?;
            let mut obj = Object::array();
            if let ObjectKind::Array(data) = &mut obj.kind {
                data.elements = elements;
            }
            let id = interp.objects.alloc(obj);
            JSValue::Array(ObjId(id.index() as u32))
        }
        HostValue::Tuple(items) if items.is_empty() => JSValue::Unit,
        HostValue::Tuple(items) => {
            let elements = convert_all_in(interp, items)?;
            let id = interp.objects.alloc(Object::tuple(elements));
            JSValue::Tuple(ObjId(id.index() as u32))
        }
        HostValue::Object(pairs) => {
            let mut obj = Object::new();
            for (name, value) in pairs {
                let value = from_host_value(interp, value)?;
                obj.set(interp.strings.intern(name), value);
            }
            let id = interp.objects.alloc(obj);
            JSValue::Object(ObjId(id.index() as u32))
        }
        HostValue::Struct { name, fields } => {
            let (def, values) = find_struct(interp, name, fields)?;
            let values = convert_all_in(interp, values)?;
            interp.new_struct(def, values)
        }
        HostValue::Enum {
            name,
            variant,
            payload,
        } => {
            let (variant, values) = find_payload(interp, name, variant, payload)?;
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
                    return Err(repeated_key(key));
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
        let hv = HostValue::Object(vec![
            (
                "items".to_string(),
                HostValue::Array(vec![HostValue::Int(1), HostValue::Str("two".to_string())]),
            ),
            ("ok".to_string(), HostValue::Bool(false)),
        ]);
        let js = from_host_value(interp, &hv).unwrap();
        assert_eq!(to_host_value(interp, js).unwrap(), hv);
    }

    #[test]
    fn object_keys_are_sorted_deterministically() {
        let mut rt = Runtime::new();
        let v = rt.eval("let o = {zeta: 1, alpha: 2}; o").unwrap();
        let hv = to_host_value(&rt.interpreter, v).unwrap();
        let HostValue::Object(pairs) = hv else {
            panic!("expected object, got {hv:?}")
        };
        let keys: Vec<&str> = pairs.iter().map(|(k, _)| k.as_str()).collect();
        assert_eq!(keys, vec!["alpha", "zeta"]);
    }

    #[test]
    fn function_cannot_cross() {
        let mut rt = Runtime::new();
        let v = rt.eval("let f = |x| x; f").unwrap();
        let err = to_host_value(&rt.interpreter, v).unwrap_err();
        assert!(err.to_string().contains("cannot convert"), "{err}");
    }

    #[test]
    fn cyclic_object_errors_instead_of_hanging() {
        let mut rt = Runtime::new();
        let v = rt.eval("let o = { me: 0 }; o.me = o; o").unwrap();
        let err = to_host_value(&rt.interpreter, v).unwrap_err();
        assert!(err.to_string().contains("cyclic"), "{err}");
    }
}
