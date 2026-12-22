//! The host boundary: self-contained values that cross between the runtime
//! and a Rust embedder in both directions. The host never touches arena ids.

use crate::cekh::CEKH;
use crate::error::{JSError, Result};
use crate::object::{Object, ObjectKind};
use crate::runtime::FiberId;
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

/// Deep-convert a runtime value into a self-contained host value.
/// Functions, handlers, and continuations cannot cross the boundary;
/// cycles are an error rather than a hang.
pub fn to_host_value(interp: &CEKH, v: JSValue) -> Result<HostValue> {
    let mut visiting = HashSet::new();
    convert_out(interp, v, &mut visiting)
}

fn convert_out(interp: &CEKH, v: JSValue, visiting: &mut HashSet<u32>) -> Result<HostValue> {
    Ok(match v {
        JSValue::Unit => HostValue::Unit,
        JSValue::Bool(b) => HostValue::Bool(b),
        JSValue::Int(i) => HostValue::Int(i),
        JSValue::Float(f) => HostValue::Float(f),
        JSValue::String(id) => HostValue::Str(interp.strings.get(id).unwrap_or("").to_string()),
        JSValue::Array(id) | JSValue::Tuple(id) | JSValue::Object(id) => {
            if !visiting.insert(id.0) {
                return Err(JSError::Message(
                    "host boundary: cyclic object cannot cross".to_string(),
                ));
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
                _ => {
                    return Err(JSError::Message(
                        "host boundary: cannot convert a function to a host value".to_string(),
                    ));
                }
            };
            visiting.remove(&id.0);
            out
        }
        JSValue::Struct(_) | JSValue::Enum(_) | JSValue::Map(_) => {
            return Err(JSError::Message(
                "host boundary: structs, enums and maps cannot cross yet".to_string(),
            ));
        }
        JSValue::Function(_)
        | JSValue::Native(_)
        | JSValue::Handler(_)
        | JSValue::Continuation(..) => {
            return Err(JSError::Message(
                "host boundary: cannot convert code (function/handler/continuation) to a host value"
                    .to_string(),
            ));
        }
    })
}

fn convert_all_out(
    interp: &CEKH,
    values: &[JSValue],
    visiting: &mut HashSet<u32>,
) -> Result<Vec<HostValue>> {
    values
        .iter()
        .map(|value| convert_out(interp, *value, visiting))
        .collect()
}

/// Materialize a host value into the runtime's arenas.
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
        HostValue::Struct { .. } | HostValue::Enum { .. } | HostValue::Map(_) => {
            return Err(JSError::Message(
                "host boundary: structs, enums and maps cannot cross yet".to_string(),
            ));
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
