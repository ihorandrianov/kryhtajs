//! Snapshot serialization: whole-runtime durable execution.
//!
//! Format: magic "KRHT", version u8, little-endian, length-prefixed.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::arena::Arena;
use crate::ast::{
    AstArena, BinaryOp, Block, EffectClause, Expr, ExprId, MatchArm, Pattern, PatternField, PatternId,
    PropEntry, Stmt, StmtId, UnaryOp,
};
use crate::builtins::Method;
use crate::cekh::{CEKH, Control};
use crate::cont::{Callee, ContArena, Kont, SequenceKind};
use crate::env::{Env, EnvArena, EnvId};
use crate::error::{FaultKind, JSError, Result};
use crate::fuel::Meters;
use crate::gc::GC;
use crate::handler::{Handler, HandlerArena};
use crate::host::{HostKey, HostPayload, HostValue};
use crate::map::{MapData, MapKey};
use crate::object::{
    ArrayData, BoundFunctionData, EnumData, FunctionData, NativeFn, Object, ObjectKind, Property,
    StructData,
};
use crate::runtime::{BuiltinEffect, EffectKind, Fiber, FiberId, FiberStatus, Runtime};
use crate::string_pool::{StrId, StringPool};
use crate::type_table::{
    DeclaredType, FieldShape, PayloadShape, RecordId, Shape, TypeTable, VariantId, VariantShape,
};
use crate::types::{TypeDefId, VariantIndex};
use crate::value::{JSValue, ObjId};
use crate::{ContId, HandlerId};

pub struct ByteWriter {
    buf: Vec<u8>,
}

pub struct ByteReader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl ByteWriter {
    pub fn new() -> Self {
        Self { buf: Vec::new() }
    }

    pub fn u8(&mut self, v: u8) {
        self.buf.push(v);
    }

    pub fn u16(&mut self, v: u16) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u32(&mut self, v: u32) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn u64(&mut self, v: u64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn i64(&mut self, v: i64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn f64(&mut self, v: f64) {
        self.buf.extend_from_slice(&v.to_le_bytes());
    }

    pub fn bool_(&mut self, v: bool) {
        self.buf.push(v as u8);
    }

    pub fn str_(&mut self, s: &str) {
        self.u32(s.len() as u32);
        self.buf.extend_from_slice(s.as_bytes());
    }

    pub fn finish(self) -> Vec<u8> {
        self.buf
    }
}

fn truncated() -> JSError {
    JSError::Message("snapshot: truncated input".to_string())
}

impl<'a> ByteReader<'a> {
    pub fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn take(&mut self, n: usize) -> Result<&'a [u8]> {
        let end = self.pos.checked_add(n).ok_or_else(truncated)?;
        if end > self.buf.len() {
            return Err(truncated());
        }
        let slice = &self.buf[self.pos..end];
        self.pos = end;
        Ok(slice)
    }

    pub fn u8(&mut self) -> Result<u8> {
        Ok(self.take(1)?[0])
    }

    pub fn u16(&mut self) -> Result<u16> {
        Ok(u16::from_le_bytes(self.take(2)?.try_into().unwrap()))
    }

    pub fn u32(&mut self) -> Result<u32> {
        Ok(u32::from_le_bytes(self.take(4)?.try_into().unwrap()))
    }

    pub fn u64(&mut self) -> Result<u64> {
        Ok(u64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn i64(&mut self) -> Result<i64> {
        Ok(i64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn f64(&mut self) -> Result<f64> {
        Ok(f64::from_le_bytes(self.take(8)?.try_into().unwrap()))
    }

    pub fn bool_(&mut self) -> Result<bool> {
        Ok(self.u8()? != 0)
    }

    pub fn str_(&mut self) -> Result<String> {
        let len = self.u32()? as usize;
        let bytes = self.take(len)?;
        String::from_utf8(bytes.to_vec())
            .map_err(|_| JSError::Message("snapshot: invalid UTF-8".to_string()))
    }

    pub fn is_at_end(&self) -> bool {
        self.pos == self.buf.len()
    }

    pub fn pos(&self) -> usize {
        self.pos
    }
}

fn write_value(w: &mut ByteWriter, v: JSValue) {
    match v {
        JSValue::Unit => w.u8(0),
        JSValue::Bool(b) => {
            w.u8(2);
            w.bool_(b);
        }
        JSValue::Int(n) => {
            w.u8(3);
            w.i64(n);
        }
        JSValue::Float(f) => {
            w.u8(4);
            w.f64(f);
        }
        JSValue::String(s) => {
            w.u8(5);
            w.u32(s.0);
        }
        JSValue::Object(o) => {
            w.u8(6);
            w.u32(o.0);
        }
        JSValue::Function(o) => {
            w.u8(7);
            w.u32(o.0);
        }
        JSValue::Array(o) => {
            w.u8(8);
            w.u32(o.0);
        }
        JSValue::Tuple(o) => {
            w.u8(12);
            w.u32(o.0);
        }
        JSValue::Struct(o) => {
            w.u8(13);
            w.u32(o.0);
        }
        JSValue::Enum(o) => {
            w.u8(14);
            w.u32(o.0);
        }
        JSValue::Map(o) => {
            w.u8(15);
            w.u32(o.0);
        }
        JSValue::Handler(h) => {
            w.u8(9);
            w.u32(h.index() as u32);
        }
        JSValue::Continuation(k, e, h) => {
            w.u8(10);
            w.u32(k.index() as u32);
            w.u32(e.index() as u32);
            w.u32(h.index() as u32);
        }
        JSValue::Native(native) => {
            w.u8(11);
            w.u8(native as u8);
        }
    }
}

fn read_value(r: &mut ByteReader) -> Result<JSValue> {
    Ok(match r.u8()? {
        0 => JSValue::Unit,
        2 => JSValue::Bool(r.bool_()?),
        3 => JSValue::Int(r.i64()?),
        4 => JSValue::Float(r.f64()?),
        5 => JSValue::String(StrId(r.u32()?)),
        6 => JSValue::Object(ObjId(r.u32()?)),
        7 => JSValue::Function(ObjId(r.u32()?)),
        8 => JSValue::Array(ObjId(r.u32()?)),
        9 => JSValue::Handler(HandlerId::new(r.u32()?)),
        10 => {
            let k = ContId::new(r.u32()?);
            let e = EnvId::new(r.u32()?);
            let h = ContId::new(r.u32()?);
            JSValue::Continuation(k, e, h)
        }
        11 => JSValue::Native(read_native_fn(r.u8()?)?),
        12 => JSValue::Tuple(ObjId(r.u32()?)),
        13 => JSValue::Struct(ObjId(r.u32()?)),
        14 => JSValue::Enum(ObjId(r.u32()?)),
        15 => JSValue::Map(ObjId(r.u32()?)),
        tag => return Err(JSError::Message(format!("snapshot: bad value tag {tag}"))),
    })
}

fn write_seq_values(w: &mut ByteWriter, vs: &[JSValue]) {
    w.u32(vs.len() as u32);
    for v in vs {
        write_value(w, *v);
    }
}

fn read_seq_values(r: &mut ByteReader) -> Result<Vec<JSValue>> {
    let n = r.u32()? as usize;
    let mut out = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        out.push(read_value(r)?);
    }
    Ok(out)
}

// HostValue is self-contained (owns its Strings, no arena ids), so unlike
// `write_value`/`read_value` this codec needs no runtime/interner access.
pub(crate) fn write_host_value(w: &mut ByteWriter, v: &HostValue) {
    match v {
        HostValue::Unit => w.u8(0),
        HostValue::Bool(b) => {
            w.u8(2);
            w.bool_(*b);
        }
        HostValue::Int(n) => {
            w.u8(3);
            w.i64(*n);
        }
        HostValue::Float(f) => {
            w.u8(4);
            w.f64(*f);
        }
        HostValue::Str(s) => {
            w.u8(5);
            w.str_(s);
        }
        HostValue::Array(items) => {
            w.u8(6);
            w.u32(items.len() as u32);
            for item in items {
                write_host_value(w, item);
            }
        }
        HostValue::Object(pairs) => {
            w.u8(7);
            write_host_fields(w, pairs);
        }
        HostValue::Tuple(items) => {
            w.u8(8);
            write_seq_host_values(w, items);
        }
        HostValue::Struct { name, fields } => {
            w.u8(9);
            w.str_(name);
            write_host_fields(w, fields);
        }
        HostValue::Enum {
            name,
            variant,
            payload,
        } => {
            w.u8(10);
            w.str_(name);
            w.str_(variant);
            match payload {
                HostPayload::Unit => w.u8(0),
                HostPayload::Tuple(items) => {
                    w.u8(1);
                    write_seq_host_values(w, items);
                }
                HostPayload::Struct(fields) => {
                    w.u8(2);
                    write_host_fields(w, fields);
                }
            }
        }
        HostValue::Map(entries) => {
            w.u8(11);
            w.u32(entries.len() as u32);
            for (key, value) in entries {
                match key {
                    HostKey::Bool(b) => {
                        w.u8(0);
                        w.bool_(*b);
                    }
                    HostKey::Int(n) => {
                        w.u8(1);
                        w.i64(*n);
                    }
                    HostKey::Str(s) => {
                        w.u8(2);
                        w.str_(s);
                    }
                }
                write_host_value(w, value);
            }
        }
    }
}

fn write_host_fields(w: &mut ByteWriter, fields: &[(String, HostValue)]) {
    w.u32(fields.len() as u32);
    for (name, value) in fields {
        w.str_(name);
        write_host_value(w, value);
    }
}

fn read_host_fields(r: &mut ByteReader, depth: u32) -> Result<Vec<(String, HostValue)>> {
    read_host_list(r, |r| Ok((r.str_()?, read_host_value_at(r, depth + 1)?)))
}

fn read_host_list<T>(
    r: &mut ByteReader,
    mut item: impl FnMut(&mut ByteReader) -> Result<T>,
) -> Result<Vec<T>> {
    let n = r.u32()? as usize;
    let mut items = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        items.push(item(r)?);
    }
    Ok(items)
}

fn read_host_payload(r: &mut ByteReader, depth: u32) -> Result<HostPayload> {
    Ok(match r.u8()? {
        0 => HostPayload::Unit,
        1 => HostPayload::Tuple(read_host_list(r, |r| read_host_value_at(r, depth + 1))?),
        2 => HostPayload::Struct(read_host_fields(r, depth)?),
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad host payload tag {tag}"
            )));
        }
    })
}

fn read_host_key(r: &mut ByteReader) -> Result<HostKey> {
    Ok(match r.u8()? {
        0 => HostKey::Bool(r.bool_()?),
        1 => HostKey::Int(r.i64()?),
        2 => HostKey::Str(r.str_()?),
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad host key tag {tag}"
            )));
        }
    })
}

/// Recursion guard for `read_host_value`: this is the codec's only
/// recursive decoder, so a crafted snapshot of nested Array/Object tags
/// (~5 bytes per level) could otherwise overflow the stack.
const MAX_HOST_VALUE_DEPTH: u32 = crate::host::MAX_DEPTH;

pub(crate) fn read_host_value(r: &mut ByteReader) -> Result<HostValue> {
    read_host_value_at(r, 0)
}

fn read_host_value_at(r: &mut ByteReader, depth: u32) -> Result<HostValue> {
    if depth > MAX_HOST_VALUE_DEPTH {
        return Err(JSError::Message(
            "snapshot: host value nested too deep".to_string(),
        ));
    }
    Ok(match r.u8()? {
        0 => HostValue::Unit,
        2 => HostValue::Bool(r.bool_()?),
        3 => HostValue::Int(r.i64()?),
        4 => HostValue::Float(r.f64()?),
        5 => HostValue::Str(r.str_()?),
        tag @ (6 | 8) => {
            let n = r.u32()? as usize;
            let mut items = Vec::with_capacity(n.min(1 << 16));
            for _ in 0..n {
                items.push(read_host_value_at(r, depth + 1)?);
            }
            if tag == 6 {
                HostValue::Array(items)
            } else {
                HostValue::Tuple(items)
            }
        }
        7 => HostValue::Object(read_host_fields(r, depth)?),
        9 => HostValue::Struct {
            name: r.str_()?,
            fields: read_host_fields(r, depth)?,
        },
        10 => HostValue::Enum {
            name: r.str_()?,
            variant: r.str_()?,
            payload: read_host_payload(r, depth)?,
        },
        11 => HostValue::Map(read_host_list(r, |r| {
            Ok((read_host_key(r)?, read_host_value_at(r, depth + 1)?))
        })?),
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad host value tag {tag}"
            )));
        }
    })
}

fn write_seq_host_values(w: &mut ByteWriter, vs: &[HostValue]) {
    w.u32(vs.len() as u32);
    for v in vs {
        write_host_value(w, v);
    }
}

fn read_seq_host_values(r: &mut ByteReader) -> Result<Vec<HostValue>> {
    let n = r.u32()? as usize;
    let mut out = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        out.push(read_host_value(r)?);
    }
    Ok(out)
}

fn write_opt_u32(w: &mut ByteWriter, v: Option<u32>) {
    match v {
        Some(x) => {
            w.bool_(true);
            w.u32(x);
        }
        None => w.bool_(false),
    }
}

fn read_opt_u32(r: &mut ByteReader) -> Result<Option<u32>> {
    Ok(if r.bool_()? { Some(r.u32()?) } else { None })
}

fn write_block(w: &mut ByteWriter, block: &Block) {
    w.u32(block.stmts_start);
    w.u32(block.stmts_count);
    write_opt_u32(w, block.value.map(|value| value.0));
}

fn read_block(r: &mut ByteReader) -> Result<Block> {
    Ok(Block {
        stmts_start: r.u32()?,
        stmts_count: r.u32()?,
        value: read_opt_u32(r)?.map(ExprId),
    })
}

fn write_object(w: &mut ByteWriter, obj: &Object) {
    w.u32(obj.properties.len() as u32);
    for (key, prop) in &obj.properties {
        w.u32(key.0);
        write_value(w, prop.value);
        w.bool_(prop.writable);
        w.bool_(prop.enumerable);
        w.bool_(prop.configurable);
    }
    write_opt_u32(w, obj.prototype.map(|p| p.0));
    match &obj.kind {
        ObjectKind::Ordinary => w.u8(0),
        ObjectKind::Array(a) => {
            w.u8(1);
            write_seq_values(w, &a.elements);
        }
        ObjectKind::Tuple(elements) => {
            w.u8(4);
            write_seq_values(w, elements);
        }
        ObjectKind::Struct(data) => {
            w.u8(5);
            w.u32(data.def.0);
            write_seq_values(w, &data.fields);
        }
        ObjectKind::Enum(data) => {
            w.u8(6);
            write_variant_id(w, data.variant);
            write_seq_values(w, &data.payload);
        }
        ObjectKind::Map(data) => {
            w.u8(7);
            w.u32(data.len() as u32);
            for (key, value) in data.iter() {
                write_value(w, key.value());
                write_value(w, value);
            }
        }
        ObjectKind::Function(f) => {
            w.u8(2);
            w.u32(f.params_start);
            w.u16(f.params_count);
            w.u32(f.body.0);
            w.u32(f.env.index() as u32);
            write_opt_u32(w, f.name.map(|n| n.0));
        }
        ObjectKind::BoundFunction(b) => {
            w.u8(3);
            w.u32(b.target.0);
            write_value(w, b.this_arg);
            write_seq_values(w, &b.bound_args);
        }
    }
}

fn write_variant_id(w: &mut ByteWriter, id: VariantId) {
    w.u32(id.def.0);
    w.u32(id.index.0);
}

fn read_variant_id(r: &mut ByteReader) -> Result<VariantId> {
    Ok(VariantId {
        def: TypeDefId(r.u32()?),
        index: VariantIndex(r.u32()?),
    })
}

fn write_record_id(w: &mut ByteWriter, id: RecordId) {
    match id {
        RecordId::Struct(def) => {
            w.u8(0);
            w.u32(def.0);
        }
        RecordId::Variant(variant) => {
            w.u8(1);
            write_variant_id(w, variant);
        }
    }
}

fn read_record_id(r: &mut ByteReader) -> Result<RecordId> {
    Ok(match r.u8()? {
        0 => RecordId::Struct(TypeDefId(r.u32()?)),
        1 => RecordId::Variant(read_variant_id(r)?),
        tag => return Err(JSError::Message(format!("snapshot: bad record tag {tag}"))),
    })
}

/// The values of a struct or an enum, one for each entry of its shape. The
/// machine finds a field by its place, so another count is refused here.
fn read_shaped_values(r: &mut ByteReader, expected: Option<usize>) -> Result<Box<[JSValue]>> {
    let values = read_seq_values(r)?;
    if expected != Some(values.len()) {
        return Err(JSError::Message(
            "snapshot: a value does not have the shape of its type".to_string(),
        ));
    }
    Ok(values.into_boxed_slice())
}

fn read_map(r: &mut ByteReader) -> Result<MapData> {
    let mut data = MapData::default();
    for _ in 0..r.u32()? {
        let key = MapKey::from_value(read_value(r)?).ok_or_else(|| {
            JSError::Message("snapshot: a map key of a wrong kind".to_string())
        })?;
        if data.insert(key, read_value(r)?).is_some() {
            return Err(JSError::Message(
                "snapshot: a map repeats a key".to_string(),
            ));
        }
    }
    Ok(data)
}

fn read_native_fn(tag: u8) -> Result<NativeFn> {
    Ok(match tag {
        0 => NativeFn::MathFloor,
        1 => NativeFn::MathCeil,
        2 => NativeFn::MathRound,
        3 => NativeFn::MathAbs,
        4 => NativeFn::MathSqrt,
        5 => NativeFn::MathPow,
        6 => NativeFn::MathMin,
        7 => NativeFn::MathMax,
        8 => NativeFn::MathSin,
        9 => NativeFn::MathCos,
        10 => NativeFn::MathLog,
        11 => NativeFn::MathExp,
        12 => NativeFn::MathTrunc,
        13 => NativeFn::MathSign,
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad native fn tag {tag}"
            )));
        }
    })
}

fn read_object(r: &mut ByteReader, types: &TypeTable) -> Result<Object> {
    let n = r.u32()? as usize;
    let mut properties = HashMap::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let key = StrId(r.u32()?);
        let value = read_value(r)?;
        let writable = r.bool_()?;
        let enumerable = r.bool_()?;
        let configurable = r.bool_()?;
        properties.insert(
            key,
            Property {
                value,
                writable,
                enumerable,
                configurable,
            },
        );
    }
    let prototype = read_opt_u32(r)?.map(ObjId);
    let kind = match r.u8()? {
        0 => ObjectKind::Ordinary,
        1 => ObjectKind::Array(ArrayData {
            elements: read_seq_values(r)?,
        }),
        2 => {
            let params_start = r.u32()?;
            let params_count = r.u16()?;
            let body = ExprId(r.u32()?);
            let env = EnvId::new(r.u32()?);
            let name = read_opt_u32(r)?.map(StrId);
            ObjectKind::Function(FunctionData {
                params_start,
                params_count,
                body,
                env,
                name,
            })
        }
        3 => {
            let target = ObjId(r.u32()?);
            let this_arg = read_value(r)?;
            let bound_args = read_seq_values(r)?;
            ObjectKind::BoundFunction(BoundFunctionData {
                target,
                this_arg,
                bound_args,
            })
        }
        4 => {
            let elements = read_seq_values(r)?;
            if elements.is_empty() {
                return Err(JSError::Message("snapshot: empty tuple object".to_string()));
            }
            ObjectKind::Tuple(elements.into_boxed_slice())
        }
        5 => {
            let def = TypeDefId(r.u32()?);
            let fields = read_shaped_values(r, types.fields(def).map(<[_]>::len))?;
            ObjectKind::Struct(StructData { def, fields })
        }
        6 => {
            let variant = read_variant_id(r)?;
            let shape = types.variant(variant);
            let payload = read_shaped_values(r, shape.map(|shape| shape.payload.len()))?;
            ObjectKind::Enum(EnumData { variant, payload })
        }
        7 => ObjectKind::Map(read_map(r)?),
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad object kind tag {tag}"
            )));
        }
    };
    if matches!(kind, ObjectKind::Array(_) | ObjectKind::Tuple(_)) && !properties.is_empty() {
        return Err(JSError::Message(
            "snapshot: array or tuple with named properties".to_string(),
        ));
    }
    Ok(Object {
        properties,
        prototype,
        kind,
    })
}

fn write_env(w: &mut ByteWriter, env: &Env) {
    let bindings: Vec<(StrId, JSValue)> = env.iter_bindings().collect();
    w.u32(bindings.len() as u32);
    for (k, v) in &bindings {
        w.u32(k.0);
        write_value(w, *v);
    }
    write_opt_u32(w, env.parent().map(|p| p.index() as u32));
}

fn read_env(r: &mut ByteReader) -> Result<Env> {
    let n = r.u32()? as usize;
    let mut pairs = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let k = StrId(r.u32()?);
        let v = read_value(r)?;
        pairs.push((k, v));
    }
    let parent = read_opt_u32(r)?.map(EnvId::new);
    Ok(Env::with_pairs(pairs.into_iter(), parent))
}

fn write_handler(w: &mut ByteWriter, h: &Handler) {
    w.u32(h.clauses_start);
    w.u16(h.clauses_count);
    w.u32(h.return_param.0);
    w.u32(h.return_body.0);
    w.u32(h.env.index() as u32);
}

fn read_handler(r: &mut ByteReader) -> Result<Handler> {
    let clauses_start = r.u32()?;
    let clauses_count = r.u16()?;
    let return_param = StrId(r.u32()?);
    let return_body = ExprId(r.u32()?);
    let env = EnvId::new(r.u32()?);
    Ok(Handler::new(
        clauses_start,
        clauses_count,
        return_param,
        return_body,
        env,
    ))
}

fn write_control(w: &mut ByteWriter, c: &Control) {
    match c {
        Control::Expr(e) => {
            w.u8(0);
            w.u32(e.0);
        }
        Control::Stmt(s) => {
            w.u8(1);
            w.u32(s.0);
        }
        Control::Value(v) => {
            w.u8(2);
            write_value(w, *v);
        }
        Control::Returning(v) => {
            w.u8(3);
            write_value(w, *v);
        }
        Control::Halted(v) => {
            w.u8(4);
            write_value(w, *v);
        }
        Control::Suspend { effect, args } => {
            w.u8(5);
            w.u32(effect.0);
            write_seq_values(w, args);
        }
    }
}

fn read_control(r: &mut ByteReader) -> Result<Control> {
    Ok(match r.u8()? {
        0 => Control::Expr(ExprId(r.u32()?)),
        1 => Control::Stmt(StmtId(r.u32()?)),
        2 => Control::Value(read_value(r)?),
        3 => Control::Returning(read_value(r)?),
        4 => Control::Halted(read_value(r)?),
        5 => {
            let effect = StrId(r.u32()?);
            let args = read_seq_values(r)?;
            Control::Suspend { effect, args }
        }
        tag => return Err(JSError::Message(format!("snapshot: bad control tag {tag}"))),
    })
}

fn write_fault_kind(w: &mut ByteWriter, kind: FaultKind) {
    w.u8(match kind {
        FaultKind::OutOfFuel => 0,
        FaultKind::OutOfMemory => 1,
        FaultKind::IndexOutOfBounds => 2,
        FaultKind::DivisionByZero => 3,
        FaultKind::Overflow => 4,
        FaultKind::InvalidCast => 5,
        FaultKind::NoMatch => 6,
        FaultKind::HostError => 7,
        FaultKind::Internal => 8,
    });
}

fn read_fault_kind(r: &mut ByteReader) -> Result<FaultKind> {
    Ok(match r.u8()? {
        0 => FaultKind::OutOfFuel,
        1 => FaultKind::OutOfMemory,
        2 => FaultKind::IndexOutOfBounds,
        3 => FaultKind::DivisionByZero,
        4 => FaultKind::Overflow,
        5 => FaultKind::InvalidCast,
        6 => FaultKind::NoMatch,
        7 => FaultKind::HostError,
        8 => FaultKind::Internal,
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad fault kind tag {tag}"
            )));
        }
    })
}

fn write_fiber_status(w: &mut ByteWriter, s: &FiberStatus) {
    match s {
        FiberStatus::Ready => w.u8(0),
        FiberStatus::Running => w.u8(1),
        FiberStatus::Blocked { effect, args } => {
            w.u8(2);
            w.u32(effect.0);
            write_seq_values(w, args);
        }
        FiberStatus::Completed(v) => {
            w.u8(3);
            write_value(w, *v);
        }
        FiberStatus::Failed(err) => {
            w.u8(4);
            write_fault_kind(w, err.fault_kind());
            w.str_(&err.to_string());
        }
        FiberStatus::BlockedOnHost { effect, args } => {
            w.u8(5);
            w.u32(effect.0);
            write_seq_host_values(w, args);
        }
    }
}

fn read_fiber_status(r: &mut ByteReader) -> Result<FiberStatus> {
    Ok(match r.u8()? {
        0 => FiberStatus::Ready,
        1 => FiberStatus::Running,
        2 => {
            let effect = StrId(r.u32()?);
            let args = read_seq_values(r)?;
            FiberStatus::Blocked { effect, args }
        }
        3 => FiberStatus::Completed(read_value(r)?),
        4 => FiberStatus::Failed(JSError::Fault {
            kind: read_fault_kind(r)?,
            message: r.str_()?,
        }),
        5 => {
            let effect = StrId(r.u32()?);
            let args = read_seq_host_values(r)?;
            FiberStatus::BlockedOnHost { effect, args }
        }
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad fiber status tag {tag}"
            )));
        }
    })
}

fn write_fiber(w: &mut ByteWriter, f: &Fiber) {
    w.u32(f.id.0);
    write_control(w, &f.control);
    w.u32(f.cont.index() as u32);
    w.u32(f.env.index() as u32);
    write_fiber_status(w, &f.status);
    w.u32(f.meter.0);
}

fn read_fiber(r: &mut ByteReader) -> Result<Fiber> {
    let id = FiberId(r.u32()?);
    let control = read_control(r)?;
    let cont = ContId::new(r.u32()?);
    let env = EnvId::new(r.u32()?);
    let status = read_fiber_status(r)?;
    let meter = crate::fuel::MeterId(r.u32()?);
    Ok(Fiber {
        id,
        control,
        cont,
        env,
        status,
        meter,
    })
}

fn write_strings(w: &mut ByteWriter, pool: &StringPool) {
    w.u32(pool.len() as u32);
    for i in 0..pool.len() {
        let id = StrId(i as u32);
        if pool.is_free(id) {
            w.bool_(false);
        } else {
            w.bool_(true);
            w.str_(pool.get(id).expect("snapshot: non-free slot has a string"));
        }
    }
    let fl = pool.free_list();
    w.u32(fl.len() as u32);
    for &i in fl {
        w.u32(i);
    }
    w.u32(pool.pinned_len());
}

fn read_strings(r: &mut ByteReader) -> Result<StringPool> {
    let n = r.u32()? as usize;
    let mut slots: Vec<Option<String>> = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        if r.bool_()? {
            slots.push(Some(r.str_()?));
        } else {
            slots.push(None);
        }
    }
    let fn_ = r.u32()? as usize;
    let mut free_list = Vec::with_capacity(fn_.min(1 << 16));
    for _ in 0..fn_ {
        free_list.push(r.u32()?);
    }
    let pinned_len = r.u32()?;
    StringPool::from_parts(slots, free_list, pinned_len)
}

/// The prelude is the same in every runtime of this version, so only the types
/// that programs declared are written.
fn write_types(w: &mut ByteWriter, types: &TypeTable) {
    write_type_list(w, types.user_types());
}

fn write_type_list(w: &mut ByteWriter, types: &[DeclaredType]) {
    w.u32(types.len() as u32);
    for declared in types {
        w.u32(declared.name.0);
        match &declared.shape {
            Shape::Struct(fields) => {
                w.u8(0);
                w.u32(fields.len() as u32);
                for field in fields {
                    w.u32(field.name.0);
                    w.bool_(field.mutable);
                }
            }
            Shape::Enum(variants) => {
                w.u8(1);
                w.u32(variants.len() as u32);
                for variant in variants {
                    w.u32(variant.name.0);
                    write_payload_shape(w, &variant.payload);
                }
            }
        }
    }
}

fn write_payload_shape(w: &mut ByteWriter, payload: &PayloadShape) {
    match payload {
        PayloadShape::Unit => w.u8(0),
        PayloadShape::Tuple(count) => {
            w.u8(1);
            w.u32(*count);
        }
        PayloadShape::Struct(fields) => {
            w.u8(2);
            w.u32(fields.len() as u32);
            for field in fields {
                w.u32(field.0);
            }
        }
    }
}

fn read_types(r: &mut ByteReader, strings: &mut StringPool) -> Result<TypeTable> {
    let mut types = TypeTable::with_prelude(strings);
    for _ in 0..r.u32()? {
        let name = read_type_name(r, strings)?;
        let shape = match r.u8()? {
            0 => Shape::Struct(read_shape_list(r, strings, |r| r.bool_(), |name, mutable| {
                FieldShape { name, mutable }
            })?),
            1 => Shape::Enum(read_shape_list(
                r,
                strings,
                |r| read_payload_shape(r, strings),
                |name, payload| VariantShape { name, payload },
            )?),
            tag => {
                return Err(JSError::Message(format!(
                    "snapshot: bad declared type tag {tag}"
                )));
            }
        };
        types
            .insert(strings, DeclaredType { name, shape })
            .map_err(|problem| {
                JSError::Message(format!("snapshot: bad declared type name: {problem:?}"))
            })?;
    }
    Ok(types)
}

fn read_payload_shape(r: &mut ByteReader, strings: &StringPool) -> Result<PayloadShape> {
    Ok(match r.u8()? {
        0 => PayloadShape::Unit,
        1 => match r.u32()? {
            0 => {
                return Err(JSError::Message(
                    "snapshot: a variant with an empty tuple payload".to_string(),
                ));
            }
            count => PayloadShape::Tuple(count),
        },
        2 => PayloadShape::Struct(read_shape_list(r, strings, |_| Ok(()), |name, ()| name)?),
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad variant payload tag {tag}"
            )));
        }
    })
}

/// Fields or variants, each a name and what `rest` reads after it. A name can
/// stand once.
fn read_shape_list<T, U>(
    r: &mut ByteReader,
    strings: &StringPool,
    mut rest: impl FnMut(&mut ByteReader) -> Result<U>,
    entry: impl Fn(StrId, U) -> T,
) -> Result<Vec<T>> {
    let n = r.u32()? as usize;
    let mut seen = HashSet::with_capacity(n.min(1 << 16));
    let mut entries = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let name = read_type_name(r, strings)?;
        if !seen.insert(name) {
            return Err(JSError::Message(
                "snapshot: a declared type repeats a name".to_string(),
            ));
        }
        entries.push(entry(name, rest(r)?));
    }
    Ok(entries)
}

fn read_type_name(r: &mut ByteReader, strings: &StringPool) -> Result<StrId> {
    let name = StrId(r.u32()?);
    if strings.get(name).is_none() {
        return Err(JSError::Message(
            "snapshot: a declared type names a missing string".to_string(),
        ));
    }
    Ok(name)
}

fn write_binary_op(w: &mut ByteWriter, op: BinaryOp) {
    w.u8(op as u8);
}

fn read_binary_op(r: &mut ByteReader) -> Result<BinaryOp> {
    Ok(match r.u8()? {
        0 => BinaryOp::Add,
        1 => BinaryOp::Sub,
        2 => BinaryOp::Mul,
        3 => BinaryOp::Div,
        4 => BinaryOp::Mod,
        5 => BinaryOp::Eq,
        6 => BinaryOp::Ne,
        7 => BinaryOp::Lt,
        8 => BinaryOp::Le,
        9 => BinaryOp::Gt,
        10 => BinaryOp::Ge,
        11 => BinaryOp::And,
        12 => BinaryOp::Or,
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad binary op tag {tag}"
            )));
        }
    })
}

fn write_unary_op(w: &mut ByteWriter, op: UnaryOp) {
    w.u8(op as u8);
}

fn read_unary_op(r: &mut ByteReader) -> Result<UnaryOp> {
    Ok(match r.u8()? {
        0 => UnaryOp::Neg,
        1 => UnaryOp::Not,
        2 => UnaryOp::ToI64,
        3 => UnaryOp::ToF64,
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad unary op tag {tag}"
            )));
        }
    })
}

fn read_sequence_kind(r: &mut ByteReader) -> Result<SequenceKind> {
    Ok(match r.u8()? {
        0 => SequenceKind::Array,
        1 => SequenceKind::Tuple,
        tag => {
            return Err(JSError::Message(format!(
                "snapshot: bad sequence kind tag {tag}"
            )));
        }
    })
}

fn write_callee(w: &mut ByteWriter, callee: Callee) {
    match callee {
        Callee::Value(value) => {
            w.u8(0);
            write_value(w, value);
        }
        Callee::Method { receiver, method } => {
            w.u8(1);
            write_value(w, receiver);
            w.u8(method as u8);
        }
        Callee::Variant(variant) => {
            w.u8(2);
            write_variant_id(w, variant);
        }
        Callee::NewMap => w.u8(3),
    }
}

fn read_callee(r: &mut ByteReader) -> Result<Callee> {
    Ok(match r.u8()? {
        0 => Callee::Value(read_value(r)?),
        1 => Callee::Method {
            receiver: read_value(r)?,
            method: read_method(r)?,
        },
        2 => Callee::Variant(read_variant_id(r)?),
        3 => Callee::NewMap,
        tag => return Err(JSError::Message(format!("snapshot: bad callee tag {tag}"))),
    })
}

fn read_method(r: &mut ByteReader) -> Result<Method> {
    Ok(match r.u8()? {
        0 => Method::Push,
        1 => Method::Len,
        2 => Method::Insert,
        3 => Method::Get,
        4 => Method::Remove,
        5 => Method::ContainsKey,
        6 => Method::Keys,
        tag => return Err(JSError::Message(format!("snapshot: bad method tag {tag}"))),
    })
}

fn write_kont(w: &mut ByteWriter, k: &Kont) {
    match k {
        Kont::Halt => w.u8(0),
        Kont::UnaryK { op, k } => {
            w.u8(1);
            write_unary_op(w, *op);
            w.u32(k.index() as u32);
        }
        Kont::BinaryLeftK { op, right, env, k } => {
            w.u8(2);
            write_binary_op(w, *op);
            w.u32(right.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::BinaryRightK { op, left, k } => {
            w.u8(3);
            write_binary_op(w, *op);
            write_value(w, *left);
            w.u32(k.index() as u32);
        }
        Kont::AndK { right, env, k } => {
            w.u8(4);
            w.u32(right.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::OrK { right, env, k } => {
            w.u8(5);
            w.u32(right.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::MemberK { property, k } => {
            w.u8(7);
            w.u32(property.0);
            w.u32(k.index() as u32);
        }
        Kont::IndexObjK { index, env, k } => {
            w.u8(8);
            w.u32(index.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::IndexKeyK { obj, k } => {
            w.u8(9);
            write_value(w, *obj);
            w.u32(k.index() as u32);
        }
        Kont::AssignVarK { name, env, k } => {
            w.u8(10);
            w.u32(name.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::AssignMemberObjK {
            property,
            value,
            env,
            k,
        } => {
            w.u8(12);
            w.u32(property.0);
            w.u32(value.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::AssignMemberValK { obj, property, k } => {
            w.u8(13);
            write_value(w, *obj);
            w.u32(property.0);
            w.u32(k.index() as u32);
        }
        Kont::AssignIndexObjK {
            index,
            value,
            env,
            k,
        } => {
            w.u8(14);
            w.u32(index.0);
            w.u32(value.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::AssignIndexKeyK { obj, value, env, k } => {
            w.u8(15);
            write_value(w, *obj);
            w.u32(value.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::AssignIndexValK { obj, key, k } => {
            w.u8(16);
            write_value(w, *obj);
            write_value(w, *key);
            w.u32(k.index() as u32);
        }
        Kont::IfK {
            consequent,
            alternate,
            env,
            k,
        } => {
            w.u8(17);
            w.u32(consequent.0);
            write_opt_u32(w, alternate.map(|e| e.0));
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::WhileK { test, body, env, k } => {
            w.u8(19);
            w.u32(test.0);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::WhileBodyK { test, body, env, k } => {
            w.u8(20);
            w.u32(test.0);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::CalleeK {
            args_start,
            args_count,
            env,
            k,
        } => {
            w.u8(25);
            w.u32(*args_start);
            w.u16(*args_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ReceiverK {
            name,
            args_start,
            args_count,
            env,
            k,
        } => {
            w.u8(47);
            w.u32(name.0);
            w.u32(*args_start);
            w.u16(*args_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ArgsK {
            callee,
            done,
            args_start,
            args_idx,
            args_count,
            env,
            k,
        } => {
            w.u8(26);
            write_callee(w, *callee);
            write_seq_values(w, done);
            w.u32(*args_start);
            w.u16(*args_idx);
            w.u16(*args_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ReturnK { env, k } => {
            w.u8(27);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ReturnExprK { k } => {
            w.u8(28);
            w.u32(k.index() as u32);
        }
        Kont::SequenceK {
            kind,
            done,
            elems_start,
            elems_idx,
            elems_count,
            env,
            k,
        } => {
            w.u8(29);
            w.u8(*kind as u8);
            write_seq_values(w, done);
            w.u32(*elems_start);
            w.u16(*elems_idx);
            w.u16(*elems_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ObjectK {
            done,
            props_start,
            props_idx,
            props_count,
            env,
            k,
        } => {
            w.u8(30);
            w.u32(done.len() as u32);
            for (key, value) in done {
                w.u32(key.0);
                write_value(w, *value);
            }
            w.u32(*props_start);
            w.u16(*props_idx);
            w.u16(*props_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::StructK {
            record,
            done,
            props_start,
            props_idx,
            props_count,
            env,
            k,
        } => {
            w.u8(48);
            write_record_id(w, *record);
            write_seq_values(w, done);
            w.u32(*props_start);
            w.u16(*props_idx);
            w.u16(*props_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::LetK { name, env, k } => {
            w.u8(31);
            w.u32(name.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::BlockK {
            block,
            stmts_idx,
            env,
            k,
        } => {
            w.u8(36);
            write_block(w, block);
            w.u32(*stmts_idx);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ForInK { name, body, env, k } => {
            w.u8(42);
            w.u32(name.0);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::ForInBodyK {
            name,
            body,
            array,
            next,
            length,
            env,
            k,
        } => {
            w.u8(43);
            w.u32(name.0);
            w.u32(body.0);
            w.u32(array.0);
            w.u64(*next);
            w.u64(*length);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::RangeStartK {
            name,
            end,
            body,
            env,
            k,
        } => {
            w.u8(44);
            w.u32(name.0);
            w.u32(end.0);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::RangeEndK {
            name,
            start,
            body,
            env,
            k,
        } => {
            w.u8(45);
            w.u32(name.0);
            w.i64(*start);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::RangeBodyK {
            name,
            next,
            end,
            body,
            env,
            k,
        } => {
            w.u8(46);
            w.u32(name.0);
            w.i64(*next);
            w.i64(*end);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::MatchK {
            arms_start,
            arms_count,
            env,
            k,
        } => {
            w.u8(37);
            w.u32(*arms_start);
            w.u16(*arms_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::GuardK {
            scrutinee,
            arms_start,
            arms_idx,
            arms_count,
            match_env,
            env,
            k,
        } => {
            w.u8(41);
            write_value(w, *scrutinee);
            w.u32(*arms_start);
            w.u16(*arms_idx);
            w.u16(*arms_count);
            w.u32(match_env.index() as u32);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::HandlerK {
            clauses_start,
            clauses_count,
            env,
            return_body,
            return_param,
            k,
        } => {
            w.u8(38);
            w.u32(*clauses_start);
            w.u16(*clauses_count);
            w.u32(env.index() as u32);
            w.u32(return_body.0);
            w.u32(return_param.0);
            w.u32(k.index() as u32);
        }
        Kont::PerformArgsK {
            effect,
            done,
            args_start,
            args_idx,
            args_count,
            env,
            k,
        } => {
            w.u8(39);
            w.u32(effect.0);
            write_seq_values(w, done);
            w.u32(*args_start);
            w.u16(*args_idx);
            w.u16(*args_count);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
        Kont::HandleWithK { body, env, k } => {
            w.u8(40);
            w.u32(body.0);
            w.u32(env.index() as u32);
            w.u32(k.index() as u32);
        }
    }
}

fn read_kont(r: &mut ByteReader) -> Result<Kont> {
    Ok(match r.u8()? {
        0 => Kont::Halt,
        1 => Kont::UnaryK {
            op: read_unary_op(r)?,
            k: ContId::new(r.u32()?),
        },
        2 => Kont::BinaryLeftK {
            op: read_binary_op(r)?,
            right: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        3 => Kont::BinaryRightK {
            op: read_binary_op(r)?,
            left: read_value(r)?,
            k: ContId::new(r.u32()?),
        },
        4 => Kont::AndK {
            right: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        5 => Kont::OrK {
            right: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        7 => Kont::MemberK {
            property: StrId(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        8 => Kont::IndexObjK {
            index: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        9 => Kont::IndexKeyK {
            obj: read_value(r)?,
            k: ContId::new(r.u32()?),
        },
        10 => Kont::AssignVarK {
            name: StrId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        12 => Kont::AssignMemberObjK {
            property: StrId(r.u32()?),
            value: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        13 => Kont::AssignMemberValK {
            obj: read_value(r)?,
            property: StrId(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        14 => Kont::AssignIndexObjK {
            index: ExprId(r.u32()?),
            value: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        15 => Kont::AssignIndexKeyK {
            obj: read_value(r)?,
            value: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        16 => Kont::AssignIndexValK {
            obj: read_value(r)?,
            key: read_value(r)?,
            k: ContId::new(r.u32()?),
        },
        17 => Kont::IfK {
            consequent: ExprId(r.u32()?),
            alternate: read_opt_u32(r)?.map(ExprId),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        19 => Kont::WhileK {
            test: ExprId(r.u32()?),
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        20 => Kont::WhileBodyK {
            test: ExprId(r.u32()?),
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        25 => Kont::CalleeK {
            args_start: r.u32()?,
            args_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        26 => Kont::ArgsK {
            callee: read_callee(r)?,
            done: read_seq_values(r)?,
            args_start: r.u32()?,
            args_idx: r.u16()?,
            args_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        27 => Kont::ReturnK {
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        28 => Kont::ReturnExprK {
            k: ContId::new(r.u32()?),
        },
        29 => Kont::SequenceK {
            kind: read_sequence_kind(r)?,
            done: read_seq_values(r)?,
            elems_start: r.u32()?,
            elems_idx: r.u16()?,
            elems_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        30 => {
            let n = r.u32()? as usize;
            let mut done = Vec::with_capacity(n.min(1 << 16));
            for _ in 0..n {
                let key = StrId(r.u32()?);
                let value = read_value(r)?;
                done.push((key, value));
            }
            Kont::ObjectK {
                done,
                props_start: r.u32()?,
                props_idx: r.u16()?,
                props_count: r.u16()?,
                env: EnvId::new(r.u32()?),
                k: ContId::new(r.u32()?),
            }
        }
        48 => Kont::StructK {
            record: read_record_id(r)?,
            done: read_seq_values(r)?,
            props_start: r.u32()?,
            props_idx: r.u16()?,
            props_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        31 => Kont::LetK {
            name: StrId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        36 => Kont::BlockK {
            block: read_block(r)?,
            stmts_idx: r.u32()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        42 => Kont::ForInK {
            name: StrId(r.u32()?),
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        43 => Kont::ForInBodyK {
            name: StrId(r.u32()?),
            body: ExprId(r.u32()?),
            array: ObjId(r.u32()?),
            next: r.u64()?,
            length: r.u64()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        44 => Kont::RangeStartK {
            name: StrId(r.u32()?),
            end: ExprId(r.u32()?),
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        45 => Kont::RangeEndK {
            name: StrId(r.u32()?),
            start: r.i64()?,
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        46 => Kont::RangeBodyK {
            name: StrId(r.u32()?),
            next: r.i64()?,
            end: r.i64()?,
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        37 => Kont::MatchK {
            arms_start: r.u32()?,
            arms_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        41 => Kont::GuardK {
            scrutinee: read_value(r)?,
            arms_start: r.u32()?,
            arms_idx: r.u16()?,
            arms_count: r.u16()?,
            match_env: EnvId::new(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        38 => Kont::HandlerK {
            clauses_start: r.u32()?,
            clauses_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            return_body: ExprId(r.u32()?),
            return_param: StrId(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        39 => Kont::PerformArgsK {
            effect: StrId(r.u32()?),
            done: read_seq_values(r)?,
            args_start: r.u32()?,
            args_idx: r.u16()?,
            args_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        40 => Kont::HandleWithK {
            body: ExprId(r.u32()?),
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        47 => Kont::ReceiverK {
            name: StrId(r.u32()?),
            args_start: r.u32()?,
            args_count: r.u16()?,
            env: EnvId::new(r.u32()?),
            k: ContId::new(r.u32()?),
        },
        tag => return Err(JSError::Message(format!("snapshot: bad kont tag {tag}"))),
    })
}

fn write_expr(w: &mut ByteWriter, e: &Expr) {
    match e {
        Expr::Unit => w.u8(1),
        Expr::Bool(b) => {
            w.u8(3);
            w.bool_(*b);
        }
        Expr::Int(n) => {
            w.u8(4);
            w.i64(*n);
        }
        Expr::Float(f) => {
            w.u8(5);
            w.f64(*f);
        }
        Expr::String(s) => {
            w.u8(6);
            w.u32(s.0);
        }
        Expr::Identifier(s) => {
            w.u8(7);
            w.u32(s.0);
        }
        Expr::Path { scope, name } => {
            w.u8(27);
            w.u32(scope.0);
            w.u32(name.0);
        }
        Expr::Binary { op, left, right } => {
            w.u8(8);
            write_binary_op(w, *op);
            w.u32(left.0);
            w.u32(right.0);
        }
        Expr::Unary { op, operand } => {
            w.u8(9);
            write_unary_op(w, *op);
            w.u32(operand.0);
        }
        Expr::Call {
            callee,
            args_start,
            args_count,
        } => {
            w.u8(10);
            w.u32(callee.0);
            w.u32(*args_start);
            w.u16(*args_count);
        }
        Expr::Member { object, property } => {
            w.u8(11);
            w.u32(object.0);
            w.u32(property.0);
        }
        Expr::Index { object, index } => {
            w.u8(12);
            w.u32(object.0);
            w.u32(index.0);
        }
        Expr::Assign { target, value } => {
            w.u8(13);
            w.u32(target.0);
            w.u32(value.0);
        }
        Expr::Array {
            elems_start,
            elems_count,
        } => {
            w.u8(15);
            w.u32(*elems_start);
            w.u16(*elems_count);
        }
        Expr::Tuple {
            elems_start,
            elems_count,
        } => {
            w.u8(28);
            w.u32(*elems_start);
            w.u16(*elems_count);
        }
        Expr::Object {
            props_start,
            props_count,
        } => {
            w.u8(16);
            w.u32(*props_start);
            w.u16(*props_count);
        }
        Expr::Handler {
            clauses_start,
            clauses_count,
            return_param,
            return_body,
        } => {
            w.u8(18);
            w.u32(*clauses_start);
            w.u16(*clauses_count);
            w.u32(return_param.0);
            w.u32(return_body.0);
        }
        Expr::Block(block) => {
            w.u8(21);
            write_block(w, block);
        }
        Expr::Struct {
            head,
            props_start,
            props_count,
        } => {
            w.u8(29);
            w.u32(head.0);
            w.u32(*props_start);
            w.u16(*props_count);
        }
        Expr::Closure {
            params_start,
            params_count,
            body,
        } => {
            w.u8(30);
            w.u32(*params_start);
            w.u16(*params_count);
            w.u32(body.0);
        }
        Expr::If {
            test,
            consequent,
            alternate,
        } => {
            w.u8(31);
            w.u32(test.0);
            w.u32(consequent.0);
            write_opt_u32(w, alternate.map(|e| e.0));
        }
        Expr::While { test, body } => {
            w.u8(32);
            w.u32(test.0);
            w.u32(body.0);
        }
        Expr::ForIn { name, iter, body } => {
            w.u8(33);
            w.u32(name.0);
            w.u32(iter.0);
            w.u32(body.0);
        }
        Expr::ForRange {
            name,
            start,
            end,
            body,
        } => {
            w.u8(34);
            w.u32(name.0);
            w.u32(start.0);
            w.u32(end.0);
            w.u32(body.0);
        }
        Expr::Return(value) => {
            w.u8(35);
            write_opt_u32(w, value.map(|e| e.0));
        }
        Expr::Break => w.u8(36),
        Expr::Continue => w.u8(37),
        Expr::Match {
            scrutinee,
            arms_start,
            arms_count,
        } => {
            w.u8(22);
            w.u32(scrutinee.0);
            w.u32(*arms_start);
            w.u16(*arms_count);
        }
        Expr::Perform {
            effect,
            args_start,
            args_count,
        } => {
            w.u8(23);
            w.u32(effect.0);
            w.u32(*args_start);
            w.u16(*args_count);
        }
        Expr::Handle {
            body,
            clauses_start,
            clauses_count,
            return_param,
            return_body,
        } => {
            w.u8(24);
            w.u32(body.0);
            w.u32(*clauses_start);
            w.u16(*clauses_count);
            w.u32(return_param.0);
            w.u32(return_body.0);
        }
        Expr::HandleWith { body, handler } => {
            w.u8(25);
            w.u32(body.0);
            w.u32(handler.0);
        }
    }
}

fn read_expr(r: &mut ByteReader) -> Result<Expr> {
    Ok(match r.u8()? {
        1 => Expr::Unit,
        3 => Expr::Bool(r.bool_()?),
        4 => Expr::Int(r.i64()?),
        5 => Expr::Float(r.f64()?),
        6 => Expr::String(StrId(r.u32()?)),
        7 => Expr::Identifier(StrId(r.u32()?)),
        8 => Expr::Binary {
            op: read_binary_op(r)?,
            left: ExprId(r.u32()?),
            right: ExprId(r.u32()?),
        },
        9 => Expr::Unary {
            op: read_unary_op(r)?,
            operand: ExprId(r.u32()?),
        },
        10 => Expr::Call {
            callee: ExprId(r.u32()?),
            args_start: r.u32()?,
            args_count: r.u16()?,
        },
        11 => Expr::Member {
            object: ExprId(r.u32()?),
            property: StrId(r.u32()?),
        },
        12 => Expr::Index {
            object: ExprId(r.u32()?),
            index: ExprId(r.u32()?),
        },
        13 => Expr::Assign {
            target: ExprId(r.u32()?),
            value: ExprId(r.u32()?),
        },
        15 => Expr::Array {
            elems_start: r.u32()?,
            elems_count: r.u16()?,
        },
        16 => Expr::Object {
            props_start: r.u32()?,
            props_count: r.u16()?,
        },
        18 => Expr::Handler {
            clauses_start: r.u32()?,
            clauses_count: r.u16()?,
            return_param: StrId(r.u32()?),
            return_body: ExprId(r.u32()?),
        },
        21 => Expr::Block(read_block(r)?),
        29 => Expr::Struct {
            head: ExprId(r.u32()?),
            props_start: r.u32()?,
            props_count: r.u16()?,
        },
        30 => Expr::Closure {
            params_start: r.u32()?,
            params_count: r.u16()?,
            body: ExprId(r.u32()?),
        },
        31 => Expr::If {
            test: ExprId(r.u32()?),
            consequent: ExprId(r.u32()?),
            alternate: read_opt_u32(r)?.map(ExprId),
        },
        32 => Expr::While {
            test: ExprId(r.u32()?),
            body: ExprId(r.u32()?),
        },
        33 => Expr::ForIn {
            name: StrId(r.u32()?),
            iter: ExprId(r.u32()?),
            body: ExprId(r.u32()?),
        },
        34 => Expr::ForRange {
            name: StrId(r.u32()?),
            start: ExprId(r.u32()?),
            end: ExprId(r.u32()?),
            body: ExprId(r.u32()?),
        },
        35 => Expr::Return(read_opt_u32(r)?.map(ExprId)),
        36 => Expr::Break,
        37 => Expr::Continue,
        22 => Expr::Match {
            scrutinee: ExprId(r.u32()?),
            arms_start: r.u32()?,
            arms_count: r.u16()?,
        },
        23 => Expr::Perform {
            effect: StrId(r.u32()?),
            args_start: r.u32()?,
            args_count: r.u16()?,
        },
        24 => Expr::Handle {
            body: ExprId(r.u32()?),
            clauses_start: r.u32()?,
            clauses_count: r.u16()?,
            return_param: StrId(r.u32()?),
            return_body: ExprId(r.u32()?),
        },
        25 => Expr::HandleWith {
            body: ExprId(r.u32()?),
            handler: ExprId(r.u32()?),
        },
        28 => Expr::Tuple {
            elems_start: r.u32()?,
            elems_count: r.u16()?,
        },
        27 => Expr::Path {
            scope: StrId(r.u32()?),
            name: StrId(r.u32()?),
        },
        tag => return Err(JSError::Message(format!("snapshot: bad expr tag {tag}"))),
    })
}

fn write_stmt(w: &mut ByteWriter, s: &Stmt) {
    match s {
        Stmt::Expr(e) => {
            w.u8(1);
            w.u32(e.0);
        }
        Stmt::Let { name, init } => {
            w.u8(2);
            w.u32(name.0);
            w.u32(init.0);
        }
        Stmt::Fn {
            name,
            params_start,
            params_count,
            body,
        } => {
            w.u8(14);
            w.u32(name.0);
            w.u32(*params_start);
            w.u16(*params_count);
            w.u32(body.0);
        }
        Stmt::Declaration => w.u8(15),
    }
}

fn read_stmt(r: &mut ByteReader) -> Result<Stmt> {
    Ok(match r.u8()? {
        1 => Stmt::Expr(ExprId(r.u32()?)),
        2 => Stmt::Let {
            name: StrId(r.u32()?),
            init: ExprId(r.u32()?),
        },
        14 => Stmt::Fn {
            name: StrId(r.u32()?),
            params_start: r.u32()?,
            params_count: r.u16()?,
            body: ExprId(r.u32()?),
        },
        15 => Stmt::Declaration,
        tag => return Err(JSError::Message(format!("snapshot: bad stmt tag {tag}"))),
    })
}

fn write_pattern(w: &mut ByteWriter, p: &Pattern) {
    match p {
        Pattern::Wildcard => w.u8(0),
        Pattern::Literal(e) => {
            w.u8(1);
            w.u32(e.0);
        }
        Pattern::Var(s) => {
            w.u8(2);
            w.u32(s.0);
        }
        Pattern::Array {
            elems_start,
            elems_count,
        } => {
            w.u8(3);
            w.u32(*elems_start);
            w.u16(*elems_count);
        }
        Pattern::Tuple {
            elems_start,
            elems_count,
        } => {
            w.u8(5);
            w.u32(*elems_start);
            w.u16(*elems_count);
        }
        Pattern::Object {
            fields_start,
            fields_count,
        } => {
            w.u8(4);
            w.u32(*fields_start);
            w.u16(*fields_count);
        }
        Pattern::Struct {
            scope,
            name,
            fields_start,
            fields_count,
            rest,
        } => {
            w.u8(6);
            write_opt_u32(w, scope.map(|scope| scope.0));
            w.u32(name.0);
            w.u32(*fields_start);
            w.u16(*fields_count);
            w.bool_(*rest);
        }
        Pattern::Variant {
            scope,
            name,
            elems_start,
            elems_count,
        } => {
            w.u8(7);
            w.u32(scope.0);
            w.u32(name.0);
            w.u32(*elems_start);
            w.u16(*elems_count);
        }
    }
}

fn read_pattern(r: &mut ByteReader) -> Result<Pattern> {
    Ok(match r.u8()? {
        0 => Pattern::Wildcard,
        1 => Pattern::Literal(ExprId(r.u32()?)),
        2 => Pattern::Var(StrId(r.u32()?)),
        3 => Pattern::Array {
            elems_start: r.u32()?,
            elems_count: r.u16()?,
        },
        4 => Pattern::Object {
            fields_start: r.u32()?,
            fields_count: r.u16()?,
        },
        5 => Pattern::Tuple {
            elems_start: r.u32()?,
            elems_count: r.u16()?,
        },
        6 => Pattern::Struct {
            scope: read_opt_u32(r)?.map(StrId),
            name: StrId(r.u32()?),
            fields_start: r.u32()?,
            fields_count: r.u16()?,
            rest: r.bool_()?,
        },
        7 => Pattern::Variant {
            scope: StrId(r.u32()?),
            name: StrId(r.u32()?),
            elems_start: r.u32()?,
            elems_count: r.u16()?,
        },
        tag => return Err(JSError::Message(format!("snapshot: bad pattern tag {tag}"))),
    })
}

fn write_ast(w: &mut ByteWriter, ast: &AstArena) {
    w.u32(ast.exprs.len() as u32);
    for e in &ast.exprs {
        write_expr(w, e);
    }
    w.u32(ast.stmts.len() as u32);
    for s in &ast.stmts {
        write_stmt(w, s);
    }
    w.u32(ast.patterns.len() as u32);
    for p in &ast.patterns {
        write_pattern(w, p);
    }
    w.u32(ast.expr_lists.len() as u32);
    for e in &ast.expr_lists {
        w.u32(e.0);
    }
    w.u32(ast.stmt_lists.len() as u32);
    for s in &ast.stmt_lists {
        w.u32(s.0);
    }
    w.u32(ast.param_lists.len() as u32);
    for p in &ast.param_lists {
        w.u32(p.0);
    }
    w.u32(ast.prop_lists.len() as u32);
    for p in &ast.prop_lists {
        w.u32(p.key.0);
        w.u32(p.value.0);
    }
    w.u32(ast.pattern_lists.len() as u32);
    for p in &ast.pattern_lists {
        w.u32(p.0);
    }
    w.u32(ast.pattern_fields.len() as u32);
    for f in &ast.pattern_fields {
        w.u32(f.key.0);
        w.u32(f.pattern.0);
    }
    w.u32(ast.arms.len() as u32);
    for a in &ast.arms {
        w.u32(a.pattern.0);
        write_opt_u32(w, a.guard.map(|guard| guard.0));
        w.u32(a.body.0);
    }
    w.u32(ast.effect_clauses.len() as u32);
    for c in &ast.effect_clauses {
        w.u32(c.effect.0);
        w.u32(c.params_start);
        w.u16(c.params_count);
        w.u32(c.body.0);
    }
    write_block(w, &ast.root);
}

fn read_ast(r: &mut ByteReader) -> Result<AstArena> {
    let mut ast = AstArena::new();

    let n = r.u32()? as usize;
    ast.exprs = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.exprs.push(read_expr(r)?);
    }

    let n = r.u32()? as usize;
    ast.stmts = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.stmts.push(read_stmt(r)?);
    }

    let n = r.u32()? as usize;
    ast.patterns = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.patterns.push(read_pattern(r)?);
    }

    let n = r.u32()? as usize;
    ast.expr_lists = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.expr_lists.push(ExprId(r.u32()?));
    }

    let n = r.u32()? as usize;
    ast.stmt_lists = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.stmt_lists.push(StmtId(r.u32()?));
    }

    let n = r.u32()? as usize;
    ast.param_lists = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.param_lists.push(StrId(r.u32()?));
    }

    let n = r.u32()? as usize;
    ast.prop_lists = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let key = StrId(r.u32()?);
        let value = ExprId(r.u32()?);
        ast.prop_lists.push(PropEntry { key, value });
    }

    let n = r.u32()? as usize;
    ast.pattern_lists = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ast.pattern_lists.push(PatternId(r.u32()?));
    }

    let n = r.u32()? as usize;
    ast.pattern_fields = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let key = StrId(r.u32()?);
        let pattern = PatternId(r.u32()?);
        ast.pattern_fields.push(PatternField { key, pattern });
    }

    let n = r.u32()? as usize;
    ast.arms = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let pattern = PatternId(r.u32()?);
        let guard = read_opt_u32(r)?.map(ExprId);
        let body = ExprId(r.u32()?);
        ast.arms.push(MatchArm {
            pattern,
            guard,
            body,
        });
    }

    let n = r.u32()? as usize;
    ast.effect_clauses = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let effect = StrId(r.u32()?);
        let params_start = r.u32()?;
        let params_count = r.u16()?;
        let body = ExprId(r.u32()?);
        ast.effect_clauses.push(EffectClause {
            effect,
            params_start,
            params_count,
            body,
        });
    }

    ast.root = read_block(r)?;

    Ok(ast)
}

// Legacy wire identifier retained so snapshots created before the Vuzol rename
// remain readable. Changing the product name must not invalidate durable data.
pub const MAGIC: &[u8; 4] = b"KRHT";
pub const VERSION: u8 = 14;

fn write_arena<T>(w: &mut ByteWriter, arena: &Arena<T>, write_elem: fn(&mut ByteWriter, &T)) {
    let slots = arena.slots();
    w.u32(slots.len() as u32);
    for elem in slots {
        write_elem(w, elem);
    }
    let free_list = arena.free_list();
    w.u32(free_list.len() as u32);
    for &idx in free_list {
        w.u32(idx);
    }
    w.u64(arena.allocations());
}

fn read_arena<T>(
    r: &mut ByteReader,
    mut read_elem: impl FnMut(&mut ByteReader) -> Result<T>,
) -> Result<Arena<T>> {
    let n = r.u32()? as usize;
    let mut data = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        data.push(read_elem(r)?);
    }
    let free_n = r.u32()? as usize;
    let mut free_list = Vec::with_capacity(free_n.min(1 << 16));
    for _ in 0..free_n {
        free_list.push(r.u32()?);
    }
    let allocations = r.u64()?;
    Ok(Arena::from_parts(data, free_list, allocations))
}

/// Serialize the whole runtime: session state (strings/ast), the CEKH heap
/// (objects/envs/conts/handlers), the fiber table, and scheduler
/// bookkeeping. `current` is intentionally NOT serialized — a restored
/// runtime always starts with no fiber selected; `select_next_fiber` picks
/// one from the restored ready queue on the next `run_resumed`.
///
/// `ready_override` lets a caller (e.g. the Snapshot! effect handler) put
/// the performing fiber at the front of the queue in the snapshot without
/// mutating the live `rt.ready_queue`.
pub fn write_runtime(rt: &Runtime, ready_override: &VecDeque<FiberId>) -> Vec<u8> {
    let mut w = ByteWriter::new();
    for &b in MAGIC {
        w.u8(b);
    }
    w.u8(VERSION);

    write_strings(&mut w, &rt.interpreter.strings);
    write_types(&mut w, &rt.interpreter.types);
    write_ast(&mut w, &rt.ast);

    write_arena(&mut w, &rt.interpreter.objects, write_object);
    write_arena(&mut w, rt.interpreter.envs.arena(), write_env);
    write_arena(&mut w, rt.interpreter.conts.arena(), write_kont);
    write_arena(&mut w, rt.interpreter.handlers.arena(), write_handler);

    write_control(&mut w, &rt.interpreter.control);
    w.u32(rt.interpreter.env.index() as u32);
    w.u32(rt.interpreter.cont.index() as u32);

    w.u32(rt.fibers.len() as u32);
    for fiber in &rt.fibers {
        write_fiber(&mut w, fiber);
    }

    w.u32(ready_override.len() as u32);
    for id in ready_override {
        w.u32(id.0);
    }
    w.u32(rt.next_fiber_id);
    w.u32(rt.join_waiters.len() as u32);
    for (fiber_id, waiters) in &rt.join_waiters {
        w.u32(fiber_id.0);
        w.u32(waiters.len() as u32);
        for waiter in waiters {
            w.u32(waiter.0);
        }
    }

    w.u32(rt.effects.len() as u32);
    for (name, kind) in &rt.effects {
        w.u32(name.0);
        w.u8(match kind {
            EffectKind::Builtin(BuiltinEffect::Print) => 0,
            EffectKind::Builtin(BuiltinEffect::Fork) => 1,
            EffectKind::Builtin(BuiltinEffect::Join) => 2,
            EffectKind::Builtin(BuiltinEffect::Gc) => 3,
            EffectKind::Builtin(BuiltinEffect::Snapshot) => 4,
            EffectKind::Host => 5,
            EffectKind::Builtin(BuiltinEffect::ForkWith) => 6,
        });
    }

    let meters = rt.meters.slots();
    w.u32(meters.len() as u32);
    for m in meters {
        match m.remaining {
            Some(v) => {
                w.bool_(true);
                w.u64(v);
            }
            None => w.bool_(false),
        }
        match m.parent {
            Some(p) => {
                w.bool_(true);
                w.u32(p.0);
            }
            None => w.bool_(false),
        }
    }
    w.u64(rt.steps_total);
    w.u64(rt.quantum);

    match rt.interpreter.heap.limit {
        Some(v) => {
            w.bool_(true);
            w.u64(v);
        }
        None => w.bool_(false),
    }

    w.finish()
}

/// Reconstruct a `Runtime` from bytes produced by `write_runtime`.
/// `current` is not part of the format; the restored runtime starts with
/// no fiber selected.
pub fn read_runtime(bytes: &[u8]) -> Result<Runtime> {
    let mut r = ByteReader::new(bytes);
    let magic = [r.u8()?, r.u8()?, r.u8()?, r.u8()?];
    if &magic != MAGIC {
        return Err(JSError::Message("snapshot: bad magic".to_string()));
    }
    let version = r.u8()?;
    if version != VERSION {
        return Err(JSError::Message(format!(
            "snapshot: unsupported version {version} (expected {VERSION})"
        )));
    }

    let mut strings = read_strings(&mut r)?;
    let types = read_types(&mut r, &mut strings)?;
    let ast = read_ast(&mut r)?;

    let objects = read_arena(&mut r, |r| read_object(r, &types))?;
    let env_arena = read_arena(&mut r, read_env)?;
    let cont_arena = read_arena(&mut r, read_kont)?;
    // `from_arena` only debug_asserts non-emptiness; a format-valid but
    // crafted/corrupt snapshot with an empty env or cont section would
    // otherwise panic debug builds instead of failing gracefully.
    if env_arena.slots().is_empty() {
        return Err(JSError::Message(
            "snapshot: env arena missing global env at slot 0".to_string(),
        ));
    }
    if cont_arena.slots().is_empty() {
        return Err(JSError::Message(
            "snapshot: cont arena missing halt cont at slot 0".to_string(),
        ));
    }
    let envs = EnvArena::from_arena(env_arena);
    let conts = ContArena::from_arena(cont_arena);
    let handlers = HandlerArena::from_arena(read_arena(&mut r, read_handler)?);

    let control = read_control(&mut r)?;
    let env = EnvId::new(r.u32()?);
    let cont = ContId::new(r.u32()?);

    let n = r.u32()? as usize;
    let mut fibers = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        fibers.push(read_fiber(&mut r)?);
    }

    let n = r.u32()? as usize;
    let mut ready_queue = VecDeque::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        ready_queue.push_back(FiberId(r.u32()?));
    }
    let next_fiber_id = r.u32()?;

    let n = r.u32()? as usize;
    let mut join_waiters = HashMap::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let fiber_id = FiberId(r.u32()?);
        let wn = r.u32()? as usize;
        let mut waiters = Vec::with_capacity(wn.min(1 << 16));
        for _ in 0..wn {
            waiters.push(FiberId(r.u32()?));
        }
        join_waiters.insert(fiber_id, waiters);
    }

    let n = r.u32()? as usize;
    let mut effects = HashMap::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let name = StrId(r.u32()?);
        let kind = match r.u8()? {
            0 => EffectKind::Builtin(BuiltinEffect::Print),
            1 => EffectKind::Builtin(BuiltinEffect::Fork),
            2 => EffectKind::Builtin(BuiltinEffect::Join),
            3 => EffectKind::Builtin(BuiltinEffect::Gc),
            4 => EffectKind::Builtin(BuiltinEffect::Snapshot),
            5 => EffectKind::Host,
            6 => EffectKind::Builtin(BuiltinEffect::ForkWith),
            tag => {
                return Err(JSError::Message(format!(
                    "snapshot: bad effect kind tag {tag}"
                )));
            }
        };
        effects.insert(name, kind);
    }

    let n = r.u32()? as usize;
    let mut meter_slots = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        let remaining = if r.bool_()? { Some(r.u64()?) } else { None };
        let parent = if r.bool_()? {
            Some(crate::fuel::MeterId(r.u32()?))
        } else {
            None
        };
        meter_slots.push(crate::fuel::Meter { remaining, parent });
    }
    if meter_slots.is_empty() {
        return Err(JSError::Message(
            "snapshot: meters missing root at slot 0".to_string(),
        ));
    }
    // Carve always appends children after their parent, so a valid meter
    // arena is topologically ordered: parent index strictly below child.
    // Enforcing that shape rejects out-of-range ids, self-parents, cycles,
    // and a parented root in one check.
    for (i, m) in meter_slots.iter().enumerate() {
        if let Some(p) = m.parent {
            if p.0 as usize >= i {
                return Err(JSError::Message(format!(
                    "snapshot: meter {i} has parent {} — a parent must precede its child",
                    p.0
                )));
            }
        }
    }
    for f in &fibers {
        if f.meter.0 as usize >= meter_slots.len() {
            return Err(JSError::Message(
                "snapshot: fiber meter id out of range".to_string(),
            ));
        }
    }
    let steps_total = r.u64()?;
    let quantum = r.u64()?;
    if quantum == 0 {
        return Err(JSError::Message(
            "snapshot: quantum must be at least 1".to_string(),
        ));
    }
    let memory_limit = if r.bool_()? { Some(r.u64()?) } else { None };

    let mut heap = crate::heap::HeapMeter::new();
    heap.limit = memory_limit;

    let interpreter = CEKH {
        control,
        env,
        cont,
        envs,
        conts,
        handlers,
        objects,
        strings,
        types,
        // Transient per-slice state; not part of the snapshot.
        steps_spent: 0,
        heap,
        growth_bytes: 0,
    };

    let mut rt = Runtime {
        interpreter,
        fibers,
        ready_queue,
        current: None,
        next_fiber_id,
        join_waiters,
        gc: GC::new(),
        ast,
        effects,
        // A restored runtime never inherits log mode — LogMode is runtime-local.
        log: crate::replay::LogMode::Off,
        // Storage is host configuration, not portable machine state. The
        // from_snapshot_with_storage/load_snapshot APIs replace this default.
        storage: crate::storage::default_storage(),
        meters: Meters::from_slots(meter_slots),
        quantum,
        steps_total,
    };
    // Derived accounting (live_at_gc, counter snapshots) is not serialized:
    // one collection establishes the exact baseline and re-primes the GC
    // threshold. Sweeping garbage the snapshot carried is semantically
    // invisible — no program-observable state depends on mark/free-list
    // internals.
    let Runtime {
        gc,
        interpreter,
        fibers,
        effects,
        ..
    } = &mut rt;
    gc.collect(interpreter, fibers, effects);

    Ok(rt)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::type_table::prelude;

    fn types() -> TypeTable {
        TypeTable::with_prelude(&mut StringPool::new())
    }

    #[test]
    fn ast_round_trips_through_bytes() {
        use crate::parser::Parser;

        let parser =
            Parser::new("fn f(x) { match x { P { y } => y, _ => 0 } } f(P { y: 5 })")
                .unwrap();
        let ast = parser.parse_program().unwrap().arena;

        let mut w = ByteWriter::new();
        write_ast(&mut w, &ast);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        let ast2 = read_ast(&mut r).unwrap();
        assert!(r.is_at_end());
        assert_eq!(ast2.exprs.len(), ast.exprs.len());
        assert_eq!(ast2.stmts.len(), ast.stmts.len());
        assert_eq!(ast2.root, ast.root);
        assert!(ast.root.value.is_some());
    }

    #[test]
    fn kont_round_trips() {
        use crate::cont::Kont;

        for callee in [
            Callee::Value(JSValue::Function(ObjId(2))),
            Callee::Method {
                receiver: JSValue::Array(ObjId(2)),
                method: Method::Push,
            },
            Callee::Method {
                receiver: JSValue::String(StrId(1)),
                method: Method::Len,
            },
        ] {
            let k = Kont::ArgsK {
                callee,
                done: vec![JSValue::Int(1)],
                args_start: 5,
                args_idx: 1,
                args_count: 2,
                env: EnvId::new(0),
                k: ContId::new(0),
            };
            let mut w = ByteWriter::new();
            write_kont(&mut w, &k);
            let bytes = w.finish();
            let mut r = ByteReader::new(&bytes);
            assert_eq!(read_kont(&mut r).unwrap(), k);
            assert!(r.is_at_end());
        }
    }

    #[test]
    fn primitives_round_trip() {
        let mut w = ByteWriter::new();
        w.u8(7);
        w.u16(65_000);
        w.u32(4_000_000_000);
        w.u64(u64::MAX);
        w.i64(i64::MIN);
        w.f64(-0.5);
        w.bool_(true);
        w.str_("крихта");
        let bytes = w.finish();

        let mut r = ByteReader::new(&bytes);
        assert_eq!(r.u8().unwrap(), 7);
        assert_eq!(r.u16().unwrap(), 65_000);
        assert_eq!(r.u32().unwrap(), 4_000_000_000);
        assert_eq!(r.u64().unwrap(), u64::MAX);
        assert_eq!(r.i64().unwrap(), i64::MIN);
        assert_eq!(r.f64().unwrap(), -0.5);
        assert!(r.bool_().unwrap());
        assert_eq!(r.str_().unwrap(), "крихта");
        assert!(r.is_at_end());
    }

    #[test]
    fn truncated_input_errors_not_panics() {
        let mut w = ByteWriter::new();
        w.u32(1234);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes[..2]);
        assert!(r.u32().is_err());
    }

    #[test]
    fn bogus_string_length_errors() {
        let mut w = ByteWriter::new();
        w.u32(u32::MAX); // claims a 4GB string
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        assert!(r.str_().is_err());
    }

    #[test]
    fn value_and_object_round_trip() {
        use crate::object::{Object, Property};
        use crate::string_pool::StrId;
        use crate::value::JSValue;

        let mut w = ByteWriter::new();
        write_value(
            &mut w,
            JSValue::Continuation(
                crate::ContId::new(3),
                crate::EnvId::new(9),
                crate::ContId::new(5),
            ),
        );
        write_value(&mut w, JSValue::Float(6.25));
        write_value(&mut w, JSValue::Native(NativeFn::MathSign));

        let mut obj = Object::new();
        obj.properties
            .insert(StrId(4), Property::readonly(JSValue::Int(7)));
        obj.prototype = Some(crate::ObjId(11));
        write_object(&mut w, &obj);

        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(
            read_value(&mut r).unwrap(),
            JSValue::Continuation(
                crate::ContId::new(3),
                crate::EnvId::new(9),
                crate::ContId::new(5),
            )
        );
        assert_eq!(read_value(&mut r).unwrap(), JSValue::Float(6.25));
        assert_eq!(
            read_value(&mut r).unwrap(),
            JSValue::Native(NativeFn::MathSign)
        );
        let obj2 = read_object(&mut r, &types()).unwrap();
        assert_eq!(obj2.get(StrId(4)), Some(JSValue::Int(7)));
        assert_eq!(obj2.prototype, Some(crate::ObjId(11)));
        assert!(!obj2.properties[&StrId(4)].writable);
        assert!(r.is_at_end());
    }

    #[test]
    fn object_kind_variants_round_trip() {
        use crate::object::{
            ArrayData, BoundFunctionData, FunctionData, Object, ObjectKind,
        };

        let mut arr = Object::new();
        arr.kind = ObjectKind::Array(ArrayData {
            elements: vec![JSValue::Int(1), JSValue::Unit],
        });

        let mut func = Object::new();
        func.kind = ObjectKind::Function(FunctionData {
            params_start: 2,
            params_count: 3,
            body: ExprId(5),
            env: EnvId::new(7),
            name: Some(StrId(8)),
        });

        let tuple = Object::tuple(vec![JSValue::Int(4)]);

        let mut bound = Object::new();
        bound.kind = ObjectKind::BoundFunction(BoundFunctionData {
            target: ObjId(12),
            this_arg: JSValue::Bool(true),
            bound_args: vec![JSValue::Int(9)],
        });

        let mut w = ByteWriter::new();
        write_object(&mut w, &arr);
        write_object(&mut w, &func);
        write_object(&mut w, &bound);
        write_object(&mut w, &tuple);
        let bytes = w.finish();

        let mut r = ByteReader::new(&bytes);
        match read_object(&mut r, &types()).unwrap().kind {
            ObjectKind::Array(a) => {
                assert_eq!(a.elements, vec![JSValue::Int(1), JSValue::Unit])
            }
            _ => panic!("expected Array"),
        }
        match read_object(&mut r, &types()).unwrap().kind {
            ObjectKind::Function(f) => {
                assert_eq!(f.params_start, 2);
                assert_eq!(f.params_count, 3);
                assert_eq!(f.body, ExprId(5));
                assert_eq!(f.env.index(), 7);
                assert_eq!(f.name, Some(StrId(8)));
            }
            _ => panic!("expected Function"),
        }
        match read_object(&mut r, &types()).unwrap().kind {
            ObjectKind::BoundFunction(b) => {
                assert_eq!(b.target, ObjId(12));
                assert_eq!(b.this_arg, JSValue::Bool(true));
                assert_eq!(b.bound_args, vec![JSValue::Int(9)]);
            }
            _ => panic!("expected BoundFunction"),
        }
        match read_object(&mut r, &types()).unwrap().kind {
            ObjectKind::Tuple(elements) => assert_eq!(*elements, [JSValue::Int(4)]),
            _ => panic!("expected Tuple"),
        }
        assert!(r.is_at_end());

        // Unknown object-kind tag must error, never panic.
        let mut w2 = ByteWriter::new();
        w2.u32(0); // empty properties map
        w2.bool_(false); // no prototype
        w2.u8(99); // bogus kind tag
        let bytes2 = w2.finish();
        let mut r2 = ByteReader::new(&bytes2);
        assert!(read_object(&mut r2, &types()).is_err());
    }

    #[test]
    fn an_array_with_named_properties_is_rejected() {
        let mut array = Object::array();
        array.set(StrId(1), JSValue::Int(2));
        let mut w = ByteWriter::new();
        write_object(&mut w, &array);
        let bytes = w.finish();
        let Err(err) = read_object(&mut ByteReader::new(&bytes), &types()) else {
            panic!("decoded an array that carries named properties");
        };
        assert!(
            err.to_string().contains("array or tuple with named properties"),
            "{err}"
        );
    }

    #[test]
    fn a_struct_or_enum_object_must_have_the_shape_of_its_type() {
        let option = |index| VariantId {
            def: prelude::OPTION,
            index: VariantIndex(index),
        };
        let one = || vec![JSValue::Int(1)];
        for object in [
            Object::structure(prelude::FORK_OPTIONS, one()),
            Object::variant(prelude::SOME, one()),
            Object::variant(prelude::NONE, vec![]),
        ] {
            let mut w = ByteWriter::new();
            write_object(&mut w, &object);
            let bytes = w.finish();
            let decoded = read_object(&mut ByteReader::new(&bytes), &types()).unwrap();
            let mut again = ByteWriter::new();
            write_object(&mut again, &decoded);
            assert_eq!(again.finish(), bytes);
        }
        for object in [
            Object::structure(prelude::FORK_OPTIONS, vec![]),
            Object::structure(prelude::OPTION, one()),
            Object::structure(TypeDefId(1000), one()),
            Object::variant(prelude::SOME, vec![]),
            Object::variant(prelude::NONE, one()),
            Object::variant(option(2), vec![]),
            Object::variant(VariantId { def: prelude::FORK_OPTIONS, ..option(0) }, one()),
        ] {
            let mut w = ByteWriter::new();
            write_object(&mut w, &object);
            let bytes = w.finish();
            let Err(error) = read_object(&mut ByteReader::new(&bytes), &types()) else {
                panic!("decoded a value of another shape than its type");
            };
            assert!(error.to_string().contains("shape of its type"), "{error}");
        }
    }

    #[test]
    fn a_map_with_a_wrong_or_repeated_key_is_rejected() {
        for (keys, expected) in [
            ([JSValue::Int(1), JSValue::Float(1.0)], "wrong kind"),
            ([JSValue::Int(1), JSValue::Int(1)], "repeats a key"),
        ] {
            let mut w = ByteWriter::new();
            w.u32(0); // empty properties map
            w.bool_(false); // no prototype
            w.u8(7);
            w.u32(2);
            for key in keys {
                write_value(&mut w, key);
                write_value(&mut w, JSValue::Unit);
            }
            let bytes = w.finish();
            let Err(error) = read_object(&mut ByteReader::new(&bytes), &types()) else {
                panic!("decoded a map with the keys {keys:?}");
            };
            assert!(error.to_string().contains(expected), "{error}");
        }
    }

    #[test]
    fn an_empty_tuple_object_is_rejected() {
        let mut empty = Object::new();
        empty.kind = ObjectKind::Tuple(Box::new([]));
        let mut w = ByteWriter::new();
        write_object(&mut w, &empty);
        let bytes = w.finish();
        let Err(err) = read_object(&mut ByteReader::new(&bytes), &types()) else {
            panic!("decoded a second spelling of the unit value");
        };
        assert!(err.to_string().contains("empty tuple"), "{err}");
    }

    #[test]
    fn env_round_trip() {
        let env = Env::with_pairs(
            [(StrId(1), JSValue::Int(5)), (StrId(2), JSValue::Bool(true))].into_iter(),
            Some(EnvId::new(3)),
        );
        let mut w = ByteWriter::new();
        write_env(&mut w, &env);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        let env2 = read_env(&mut r).unwrap();
        assert_eq!(env2, env);
        assert!(r.is_at_end());
    }

    #[test]
    fn handler_round_trip() {
        let handler = Handler::new(10, 2, StrId(4), ExprId(20), EnvId::new(1));
        let mut w = ByteWriter::new();
        write_handler(&mut w, &handler);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(read_handler(&mut r).unwrap(), handler);
        assert!(r.is_at_end());
    }

    #[test]
    fn control_round_trip() {
        let mut w = ByteWriter::new();
        write_control(&mut w, &Control::Expr(ExprId(1)));
        write_control(&mut w, &Control::Stmt(StmtId(2)));
        write_control(&mut w, &Control::Value(JSValue::Int(3)));
        write_control(&mut w, &Control::Returning(JSValue::Int(4)));
        write_control(&mut w, &Control::Halted(JSValue::Int(5)));
        write_control(
            &mut w,
            &Control::Suspend {
                effect: StrId(6),
                args: vec![JSValue::Int(7)],
            },
        );
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);

        assert!(matches!(read_control(&mut r).unwrap(), Control::Expr(e) if e == ExprId(1)));
        assert!(matches!(read_control(&mut r).unwrap(), Control::Stmt(s) if s == StmtId(2)));
        assert!(matches!(read_control(&mut r).unwrap(), Control::Value(v) if v == JSValue::Int(3)));
        assert!(
            matches!(read_control(&mut r).unwrap(), Control::Returning(v) if v == JSValue::Int(4))
        );
        assert!(
            matches!(read_control(&mut r).unwrap(), Control::Halted(v) if v == JSValue::Int(5))
        );
        match read_control(&mut r).unwrap() {
            Control::Suspend { effect, args } => {
                assert_eq!(effect, StrId(6));
                assert_eq!(args, vec![JSValue::Int(7)]);
            }
            _ => panic!("expected Suspend"),
        }
        assert!(r.is_at_end());

        let mut bad = ByteWriter::new();
        bad.u8(99);
        let bad_bytes = bad.finish();
        let mut bad_r = ByteReader::new(&bad_bytes);
        assert!(read_control(&mut bad_r).is_err());
    }

    #[test]
    fn fiber_round_trip() {
        let fiber = Fiber {
            id: FiberId(1),
            control: Control::Suspend {
                effect: StrId(2),
                args: vec![JSValue::Int(3)],
            },
            cont: ContId::new(4),
            env: EnvId::new(5),
            status: FiberStatus::Blocked {
                effect: StrId(6),
                args: vec![JSValue::Bool(false)],
            },
            meter: Meters::ROOT,
        };
        let mut w = ByteWriter::new();
        write_fiber(&mut w, &fiber);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        let fiber2 = read_fiber(&mut r).unwrap();

        assert_eq!(fiber2.id, FiberId(1));
        assert_eq!(fiber2.cont.index(), 4);
        assert_eq!(fiber2.env.index(), 5);
        match fiber2.control {
            Control::Suspend { effect, args } => {
                assert_eq!(effect, StrId(2));
                assert_eq!(args, vec![JSValue::Int(3)]);
            }
            _ => panic!("expected Suspend control"),
        }
        match fiber2.status {
            FiberStatus::Blocked { effect, args } => {
                assert_eq!(effect, StrId(6));
                assert_eq!(args, vec![JSValue::Bool(false)]);
            }
            _ => panic!("expected Blocked status"),
        }
        assert!(r.is_at_end());
    }

    #[test]
    fn fiber_status_all_variants_round_trip() {
        let mut w = ByteWriter::new();
        write_fiber_status(&mut w, &FiberStatus::Ready);
        write_fiber_status(&mut w, &FiberStatus::Running);
        write_fiber_status(&mut w, &FiberStatus::Completed(JSValue::Int(1)));
        write_fiber_status(
            &mut w,
            &FiberStatus::Failed(JSError::Message("boom".to_string())),
        );
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);

        assert!(matches!(
            read_fiber_status(&mut r).unwrap(),
            FiberStatus::Ready
        ));
        assert!(matches!(
            read_fiber_status(&mut r).unwrap(),
            FiberStatus::Running
        ));
        match read_fiber_status(&mut r).unwrap() {
            FiberStatus::Completed(v) => assert_eq!(v, JSValue::Int(1)),
            _ => panic!("expected Completed"),
        }
        match read_fiber_status(&mut r).unwrap() {
            FiberStatus::Failed(e) => assert_eq!(e.to_string(), "boom"),
            _ => panic!("expected Failed"),
        }
        assert!(r.is_at_end());

        let mut bad = ByteWriter::new();
        bad.u8(99);
        let bad_bytes = bad.finish();
        let mut bad_r = ByteReader::new(&bad_bytes);
        assert!(read_fiber_status(&mut bad_r).is_err());
    }

    #[test]
    fn strings_round_trip() {
        let mut pool = StringPool::new();
        let a = pool.intern("alpha");
        let b = pool.intern("beta");
        let empty = pool.intern("");

        let mut w = ByteWriter::new();
        write_strings(&mut w, &pool);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        let pool2 = read_strings(&mut r).unwrap();

        assert_eq!(pool2.len(), pool.len());
        assert_eq!(pool2.get(StrId(0)), Some(""));
        assert_eq!(pool2.get(a), Some("alpha"));
        assert_eq!(pool2.get(b), Some("beta"));
        assert_eq!(empty, StrId(0));
        assert!(r.is_at_end());
    }

    #[test]
    fn string_codec_roundtrips_free_list_order_and_watermark() {
        let mut pool = StringPool::new();
        pool.intern("pinned");
        pool.pin_all();
        let a = pool.intern("aa");
        let b = pool.intern("bb");
        let c = pool.intern("cc");
        pool.clear_marks();
        pool.mark(b);
        pool.sweep(); // frees a and c, in index order -> free_list [a, c]
        assert_eq!(pool.free_list(), &[a.0, c.0]);

        let mut w = ByteWriter::new();
        write_strings(&mut w, &pool);
        let bytes = w.finish();
        let restored = read_strings(&mut ByteReader::new(&bytes)).unwrap();

        assert_eq!(restored.free_list(), pool.free_list(), "free-list order must round-trip");
        assert_eq!(restored.pinned_len(), pool.pinned_len());
        assert_eq!(restored.len(), pool.len());
        assert_eq!(restored.get(b), Some("bb"));
        assert!(restored.is_free(a) && restored.is_free(c));
    }

    #[test]
    fn binary_and_unary_op_round_trip() {
        let bin_ops = [
            BinaryOp::Add,
            BinaryOp::Sub,
            BinaryOp::Mul,
            BinaryOp::Div,
            BinaryOp::Mod,
            BinaryOp::Eq,
            BinaryOp::Ne,
            BinaryOp::Lt,
            BinaryOp::Le,
            BinaryOp::Gt,
            BinaryOp::Ge,
            BinaryOp::And,
            BinaryOp::Or,
        ];
        let mut w = ByteWriter::new();
        for op in bin_ops {
            write_binary_op(&mut w, op);
        }
        let unary_ops = [UnaryOp::Neg, UnaryOp::Not, UnaryOp::ToI64, UnaryOp::ToF64];
        for op in unary_ops {
            write_unary_op(&mut w, op);
        }
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        for op in bin_ops {
            assert_eq!(read_binary_op(&mut r).unwrap(), op);
        }
        for op in unary_ops {
            assert_eq!(read_unary_op(&mut r).unwrap(), op);
        }
        assert!(r.is_at_end());

        let mut bad = ByteWriter::new();
        bad.u8(99);
        let bad_bytes = bad.finish();
        assert!(read_binary_op(&mut ByteReader::new(&bad_bytes)).is_err());
        assert!(read_unary_op(&mut ByteReader::new(&bad_bytes)).is_err());
    }

    #[test]
    fn all_kont_variants_round_trip() {
        let e = ExprId(1);
        let e2 = ExprId(2);
        let e3 = ExprId(3);
        let block = Block {
            stmts_start: 1,
            stmts_count: 3,
            value: Some(e),
        };
        let env = EnvId::new(1);
        let k = ContId::new(1);
        let name = StrId(1);

        let variants = vec![
            Kont::Halt,
            Kont::UnaryK {
                op: UnaryOp::Neg,
                k,
            },
            Kont::BinaryLeftK {
                op: BinaryOp::Add,
                right: e,
                env,
                k,
            },
            Kont::BinaryRightK {
                op: BinaryOp::Sub,
                left: JSValue::Int(4),
                k,
            },
            Kont::AndK { right: e, env, k },
            Kont::OrK { right: e, env, k },
            Kont::MemberK { property: name, k },
            Kont::IndexObjK { index: e, env, k },
            Kont::IndexKeyK {
                obj: JSValue::Unit,
                k,
            },
            Kont::AssignVarK { name, env, k },
            Kont::AssignMemberObjK {
                property: name,
                value: e,
                env,
                k,
            },
            Kont::AssignMemberValK {
                obj: JSValue::Bool(true),
                property: name,
                k,
            },
            Kont::AssignIndexObjK {
                index: e,
                value: e2,
                env,
                k,
            },
            Kont::AssignIndexKeyK {
                obj: JSValue::Bool(false),
                value: e,
                env,
                k,
            },
            Kont::AssignIndexValK {
                obj: JSValue::Int(1),
                key: JSValue::Int(2),
                k,
            },
            Kont::IfK {
                consequent: e,
                alternate: Some(e2),
                env,
                k,
            },
            Kont::WhileK {
                test: e,
                body: e2,
                env,
                k,
            },
            Kont::WhileBodyK {
                test: e,
                body: e2,
                env,
                k,
            },
            Kont::CalleeK {
                args_start: 3,
                args_count: 4,
                env,
                k,
            },
            Kont::ReceiverK {
                name,
                args_start: 3,
                args_count: 4,
                env,
                k,
            },
            Kont::ArgsK {
                callee: Callee::Value(JSValue::Function(ObjId(2))),
                done: vec![JSValue::Int(1)],
                args_start: 5,
                args_idx: 1,
                args_count: 2,
                env,
                k,
            },
            Kont::ReturnK { env, k },
            Kont::ReturnExprK { k },
            Kont::SequenceK {
                kind: SequenceKind::Tuple,
                done: vec![JSValue::Int(9)],
                elems_start: 1,
                elems_idx: 0,
                elems_count: 3,
                env,
                k,
            },
            Kont::ObjectK {
                done: vec![(name, JSValue::Int(7))],
                props_start: 2,
                props_idx: 1,
                props_count: 5,
                env,
                k,
            },
            Kont::StructK {
                record: RecordId::Variant(prelude::SOME),
                done: vec![JSValue::Int(7)],
                props_start: 2,
                props_idx: 1,
                props_count: 5,
                env,
                k,
            },
            Kont::LetK { name, env, k },
            Kont::BlockK {
                block,
                stmts_idx: 2,
                env,
                k,
            },
            Kont::ForInK {
                name,
                body: e,
                env,
                k,
            },
            Kont::ForInBodyK {
                name,
                body: e,
                array: ObjId(3),
                next: 1,
                length: u64::MAX,
                env,
                k,
            },
            Kont::RangeStartK {
                name,
                end: e,
                body: e2,
                env,
                k,
            },
            Kont::RangeEndK {
                name,
                start: i64::MIN,
                body: e,
                env,
                k,
            },
            Kont::RangeBodyK {
                name,
                next: -1,
                end: i64::MAX,
                body: e,
                env,
                k,
            },
            Kont::MatchK {
                arms_start: 1,
                arms_count: 2,
                env,
                k,
            },
            Kont::GuardK {
                scrutinee: JSValue::Int(1),
                arms_start: 1,
                arms_idx: 0,
                arms_count: 2,
                match_env: env,
                env,
                k,
            },
            Kont::HandlerK {
                clauses_start: 1,
                clauses_count: 2,
                env,
                return_body: e,
                return_param: name,
                k,
            },
            Kont::PerformArgsK {
                effect: name,
                done: vec![JSValue::Int(6)],
                args_start: 1,
                args_idx: 0,
                args_count: 2,
                env,
                k,
            },
            Kont::HandleWithK { body: e3, env, k },
        ];

        assert_eq!(variants.len(), 38, "expected all 38 Kont variants covered");

        for variant in &variants {
            let mut w = ByteWriter::new();
            write_kont(&mut w, variant);
            let bytes = w.finish();
            let mut r = ByteReader::new(&bytes);
            let decoded = read_kont(&mut r).unwrap();
            assert_eq!(&decoded, variant);
            assert!(r.is_at_end());
        }

        let mut bad = ByteWriter::new();
        bad.u8(200);
        let bad_bytes = bad.finish();
        assert!(read_kont(&mut ByteReader::new(&bad_bytes)).is_err());
    }

    #[test]
    fn all_expr_variants_round_trip() {
        let e = ExprId(1);
        let e2 = ExprId(2);
        let e3 = ExprId(3);
        let block = Block {
            stmts_start: 1,
            stmts_count: 2,
            value: None,
        };
        let name = StrId(1);

        let variants = vec![
            Expr::Unit,
            Expr::Bool(true),
            Expr::Int(i64::MIN),
            Expr::Float(2.5),
            Expr::String(name),
            Expr::Identifier(name),
            Expr::Path {
                scope: name,
                name: StrId(2),
            },
            Expr::Tuple {
                elems_start: 1,
                elems_count: 2,
            },
            Expr::Binary {
                op: BinaryOp::Add,
                left: e,
                right: e2,
            },
            Expr::Unary {
                op: UnaryOp::Neg,
                operand: e,
            },
            Expr::Call {
                callee: e,
                args_start: 1,
                args_count: 2,
            },
            Expr::Member {
                object: e,
                property: name,
            },
            Expr::Index {
                object: e,
                index: e2,
            },
            Expr::Assign {
                target: e,
                value: e2,
            },
            Expr::Array {
                elems_start: 1,
                elems_count: 2,
            },
            Expr::Object {
                props_start: 1,
                props_count: 2,
            },
            Expr::Handler {
                clauses_start: 1,
                clauses_count: 2,
                return_param: name,
                return_body: e,
            },
            Expr::Block(block),
            Expr::Struct {
                head: e,
                props_start: 1,
                props_count: 2,
            },
            Expr::Closure {
                params_start: 1,
                params_count: 2,
                body: e,
            },
            Expr::If {
                test: e,
                consequent: e2,
                alternate: None,
            },
            Expr::If {
                test: e,
                consequent: e2,
                alternate: Some(e3),
            },
            Expr::While { test: e, body: e2 },
            Expr::ForIn {
                name,
                iter: e,
                body: e2,
            },
            Expr::ForRange {
                name,
                start: e,
                end: e2,
                body: e3,
            },
            Expr::Return(None),
            Expr::Return(Some(e)),
            Expr::Break,
            Expr::Continue,
            Expr::Match {
                scrutinee: e,
                arms_start: 1,
                arms_count: 2,
            },
            Expr::Perform {
                effect: name,
                args_start: 1,
                args_count: 2,
            },
            Expr::Handle {
                body: e,
                clauses_start: 1,
                clauses_count: 2,
                return_param: name,
                return_body: e2,
            },
            Expr::HandleWith {
                body: e,
                handler: e2,
            },
        ];

        assert_eq!(variants.len(), 33, "expected all 31 Expr variants, two of them twice");

        for variant in &variants {
            let mut w = ByteWriter::new();
            write_expr(&mut w, variant);
            let bytes = w.finish();
            let mut r = ByteReader::new(&bytes);
            let decoded = read_expr(&mut r).unwrap();
            let mut w2 = ByteWriter::new();
            write_expr(&mut w2, &decoded);
            assert_eq!(w2.finish(), bytes);
            assert!(r.is_at_end());
        }

        let mut bad = ByteWriter::new();
        bad.u8(200);
        let bad_bytes = bad.finish();
        assert!(read_expr(&mut ByteReader::new(&bad_bytes)).is_err());
    }

    #[test]
    fn all_stmt_variants_round_trip() {
        let e = ExprId(1);
        let name = StrId(1);

        let variants = vec![
            Stmt::Expr(e),
            Stmt::Let { name, init: e },
            Stmt::Fn {
                name,
                params_start: 1,
                params_count: 2,
                body: e,
            },
            Stmt::Declaration,
        ];

        assert_eq!(variants.len(), 4, "expected all 4 Stmt variants covered");

        for variant in &variants {
            let mut w = ByteWriter::new();
            write_stmt(&mut w, variant);
            let bytes = w.finish();
            let mut r = ByteReader::new(&bytes);
            let decoded = read_stmt(&mut r).unwrap();
            let mut w2 = ByteWriter::new();
            write_stmt(&mut w2, &decoded);
            assert_eq!(w2.finish(), bytes);
            assert!(r.is_at_end());
        }

        let mut bad = ByteWriter::new();
        bad.u8(200);
        let bad_bytes = bad.finish();
        assert!(read_stmt(&mut ByteReader::new(&bad_bytes)).is_err());
    }

    #[test]
    fn all_pattern_variants_round_trip() {
        let variants = vec![
            Pattern::Wildcard,
            Pattern::Literal(ExprId(1)),
            Pattern::Var(StrId(1)),
            Pattern::Array {
                elems_start: 1,
                elems_count: 2,
            },
            Pattern::Tuple {
                elems_start: 1,
                elems_count: 2,
            },
            Pattern::Object {
                fields_start: 1,
                fields_count: 2,
            },
            Pattern::Struct {
                scope: Some(StrId(3)),
                name: StrId(4),
                fields_start: 1,
                fields_count: 2,
                rest: true,
            },
            Pattern::Variant {
                scope: StrId(3),
                name: StrId(4),
                elems_start: 1,
                elems_count: 2,
            },
        ];

        assert_eq!(variants.len(), 8, "expected all 8 Pattern variants covered");

        for variant in &variants {
            let mut w = ByteWriter::new();
            write_pattern(&mut w, variant);
            let bytes = w.finish();
            let mut r = ByteReader::new(&bytes);
            let decoded = read_pattern(&mut r).unwrap();
            let mut w2 = ByteWriter::new();
            write_pattern(&mut w2, &decoded);
            assert_eq!(w2.finish(), bytes);
            assert!(r.is_at_end());
        }

        let mut bad = ByteWriter::new();
        bad.u8(200);
        let bad_bytes = bad.finish();
        assert!(read_pattern(&mut ByteReader::new(&bad_bytes)).is_err());
    }

    #[test]
    fn runtime_round_trips_and_continues() {
        use crate::Runtime;

        let mut rt = Runtime::new();
        rt.eval("struct State { count: i64 }
                 fn inc(x: i64) -> i64 { x + 1 } let state = State { count: inc(41) };")
            .unwrap();

        let bytes = write_runtime(&rt, &rt.ready_queue);
        let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();
        // restored session state is fully usable: closure + heap survive
        assert_eq!(
            rt2.eval("state.count == 42 && inc(1) == 2").unwrap(),
            crate::JSValue::Bool(true)
        );
    }

    #[test]
    fn a_crafted_type_table_is_rejected() {
        let mut strings = StringPool::new();
        let (a, b) = (strings.intern("A"), strings.intern("b"));
        let built_in = strings.intern("Vec");
        let missing = StrId(strings.len() as u32 + 100);
        let field = |name| FieldShape {
            name,
            mutable: false,
        };
        let declared = |name, shape| DeclaredType { name, shape };
        let payload = |payload| Shape::Enum(vec![VariantShape { name: b, payload }]);
        for (types, expected) in [
            (
                vec![declared(a, Shape::Struct(vec![field(b), field(b)]))],
                "repeats a name",
            ),
            (
                vec![declared(a, Shape::Struct(vec![field(missing)]))],
                "names a missing string",
            ),
            (
                vec![declared(missing, Shape::Enum(vec![]))],
                "names a missing string",
            ),
            (
                vec![declared(a, payload(PayloadShape::Tuple(0)))],
                "empty tuple payload",
            ),
            (
                vec![declared(a, payload(PayloadShape::Struct(vec![b, b])))],
                "repeats a name",
            ),
            (
                vec![
                    declared(a, Shape::Enum(vec![])),
                    declared(a, Shape::Struct(vec![])),
                ],
                "DuplicateType",
            ),
            (vec![declared(built_in, Shape::Enum(vec![]))], "BuiltInName"),
        ] {
            let mut w = ByteWriter::new();
            write_type_list(&mut w, &types);
            let bytes = w.finish();
            let error = read_types(&mut ByteReader::new(&bytes), &mut strings).unwrap_err();
            assert!(error.to_string().contains(expected), "{expected}: {error}");
        }
    }

    #[test]
    fn bad_magic_and_version_are_rejected() {
        use crate::Runtime;

        assert!(Runtime::from_snapshot(b"NOPE").is_err());

        let rt = Runtime::new();
        let mut bytes = write_runtime(&rt, &rt.ready_queue);
        bytes[4] = 99; // version byte
        assert!(Runtime::from_snapshot(&bytes).is_err());
        bytes.truncate(bytes.len() / 2);
        assert!(Runtime::from_snapshot(&bytes).is_err());
    }

    #[test]
    fn effect_registry_round_trips_including_grants() {
        use crate::runtime::{EffectKind, Runtime};
        let mut rt = Runtime::new();
        rt.grant("FetchUrl").unwrap();
        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let mut rt2 = read_runtime(&bytes).unwrap();
        // StringPool has no `lookup(&str)`; `intern` returns the existing id
        // for an already-interned string, so it doubles as a lookup here.
        let fetch = rt2.interpreter.strings.intern("FetchUrl");
        assert_eq!(rt2.effects.get(&fetch), Some(&EffectKind::Host));
        assert_eq!(rt2.effects.len(), rt.effects.len());
    }

    #[test]
    fn blocked_on_host_status_round_trips() {
        use crate::runtime::FiberStatus;
        let mut w = ByteWriter::new();
        write_fiber_status(
            &mut w,
            &FiberStatus::BlockedOnHost {
                effect: StrId(7),
                args: vec![
                    HostValue::Int(1),
                    HostValue::Bool(true),
                    HostValue::Array(vec![HostValue::Str("nested".to_string())]),
                    HostValue::Object(vec![("k".to_string(), HostValue::Unit)]),
                    host_kinds(),
                ],
            },
        );
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        let FiberStatus::BlockedOnHost { effect, args } = read_fiber_status(&mut r).unwrap() else {
            panic!("wrong status variant");
        };
        assert_eq!(effect, StrId(7));
        assert_eq!(
            args,
            vec![
                HostValue::Int(1),
                HostValue::Bool(true),
                HostValue::Array(vec![HostValue::Str("nested".to_string())]),
                HostValue::Object(vec![("k".to_string(), HostValue::Unit)]),
                host_kinds(),
            ]
        );
    }

    /// One of each struct, enum payload and map key.
    fn host_kinds() -> HostValue {
        let variant = |payload| HostValue::Enum {
            name: "E".to_string(),
            variant: "V".to_string(),
            payload,
        };
        let field = |value| vec![("f".to_string(), value)];
        HostValue::Struct {
            name: "S".to_string(),
            fields: field(HostValue::Map(vec![
                (HostKey::Bool(true), variant(HostPayload::Unit)),
                (
                    HostKey::Int(-1),
                    variant(HostPayload::Tuple(vec![HostValue::Int(1)])),
                ),
                (
                    HostKey::Str("k".to_string()),
                    variant(HostPayload::Struct(field(HostValue::Unit))),
                ),
            ])),
        }
    }

    #[test]
    fn deeply_nested_host_value_errors_instead_of_overflowing() {
        // Crafted input: 300 one-element Array headers with no real payload
        // behind them — cheap bytes, unbounded recursion if uncapped.
        let mut w = ByteWriter::new();
        for _ in 0..300 {
            w.u8(6);
            w.u32(1);
        }
        w.u8(1);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        let err = read_host_value(&mut r).unwrap_err();
        assert!(err.to_string().contains("too deep"), "{err}");
    }

    #[test]
    fn host_value_nesting_below_the_cap_round_trips() {
        let mut v = HostValue::Int(1);
        for _ in 0..200 {
            v = HostValue::Array(vec![v]);
        }
        let mut w = ByteWriter::new();
        write_host_value(&mut w, &v);
        let bytes = w.finish();
        let mut r = ByteReader::new(&bytes);
        assert_eq!(read_host_value(&mut r).unwrap(), v);
    }

    #[test]
    fn crafted_self_parent_meter_is_rejected() {
        use crate::fuel::{Meter, MeterId};
        let mut rt = Runtime::new();
        rt.meters = Meters::from_slots(vec![
            Meter {
                remaining: None,
                parent: None,
            },
            Meter {
                remaining: Some(5),
                parent: Some(MeterId(1)), // its own slot: a one-node cycle
            },
        ]);
        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let Err(err) = read_runtime(&bytes) else {
            panic!("crafted meter graph must be rejected");
        };
        assert!(err.to_string().contains("parent"), "{err}");
    }

    #[test]
    fn crafted_root_meter_with_parent_is_rejected() {
        use crate::fuel::{Meter, MeterId};
        let mut rt = Runtime::new();
        rt.meters = Meters::from_slots(vec![Meter {
            remaining: None,
            parent: Some(MeterId(0)),
        }]);
        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let Err(err) = read_runtime(&bytes) else {
            panic!("crafted meter graph must be rejected");
        };
        assert!(err.to_string().contains("parent"), "{err}");
    }

    #[test]
    fn crafted_out_of_range_fiber_meter_is_rejected() {
        use crate::fuel::MeterId;
        let mut rt = Runtime::new();
        rt.eval_hosted("1").unwrap();
        rt.fibers[0].meter = MeterId(99);
        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let Err(err) = read_runtime(&bytes) else {
            panic!("out-of-range fiber meter must be rejected");
        };
        assert!(err.to_string().contains("fiber meter"), "{err}");
    }

    #[test]
    fn crafted_zero_quantum_is_rejected() {
        let mut rt = Runtime::new();
        rt.quantum = 0;
        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let Err(err) = read_runtime(&bytes) else {
            panic!("zero quantum must be rejected");
        };
        assert!(err.to_string().contains("quantum"), "{err}");
    }

    #[test]
    fn crafted_empty_meter_section_is_rejected() {
        // A fresh runtime's snapshot ends with a fixed 23-byte tail:
        // meters (u32 count = 1, one {None, None} meter = 2 bool bytes),
        // then u64 steps_total, u64 quantum, and the memory-limit presence
        // bool (false — no limit set). Splice the meter section down to a
        // bare zero count to hit the emptiness guard.
        let rt = Runtime::new();
        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let n = bytes.len();
        let mut forged = Vec::with_capacity(n - 2);
        forged.extend_from_slice(&bytes[..n - 23]);
        forged.extend_from_slice(&0u32.to_le_bytes());
        forged.extend_from_slice(&bytes[n - 17..]);
        let Err(err) = read_runtime(&forged) else {
            panic!("empty meter section must be rejected");
        };
        assert!(err.to_string().contains("meters missing root"), "{err}");
    }

    #[test]
    fn crafted_dangling_env_id_does_not_panic_on_restore() {
        // Restore must not panic: the restore-time GC walks the graph and
        // must tolerate dangling ids. Ok or Err are both acceptable here;
        // aborting the process is not.
        let mut rt = Runtime::new();
        rt.interpreter.env = crate::env::EnvId::new(9999);
        let ready = rt.ready_queue.clone();
        let bytes = write_runtime(&rt, &ready);
        let _ = read_runtime(&bytes);
    }

    #[test]
    fn fuel_state_survives_a_snapshot_roundtrip() {
        use crate::host::RunOutcome;
        let mut rt = Runtime::new();
        rt.set_fuel(Some(300)).unwrap();
        rt.set_quantum(64).unwrap();
        let outcome = rt.eval_hosted("while true { let x = 1; }").unwrap();
        assert!(matches!(outcome, RunOutcome::OutOfFuel { .. }));

        let bytes = write_runtime(&rt, &rt.ready_queue.clone());
        let mut rt2 = read_runtime(&bytes).unwrap();

        assert_eq!(rt2.quantum, 64);
        assert_eq!(rt2.steps_total, rt.steps_total);
        assert_eq!(rt2.meters.remaining(crate::fuel::Meters::ROOT), Some(0));
        // The restored, refueled runtime pauses again — proof the budget
        // machinery survived the trip.
        rt2.add_fuel(100).unwrap();
        let outcome = rt2.run_resumed().unwrap();
        assert!(matches!(outcome, RunOutcome::OutOfFuel { .. }));
    }
}
