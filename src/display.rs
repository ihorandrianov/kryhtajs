//! Values as text.

use std::borrow::Cow;
use std::collections::HashSet;

use crate::cekh::CEKH;
use crate::object::ObjectKind;
use crate::type_table::{PayloadShape, VariantId};
use crate::value::{JSValue, ObjId, float_text};

/// Where the text of a value is cut. A value can hold another one many times,
/// so its text can be far longer than the value is large.
const MAX_LEN: usize = 10_000;

/// Stands for what is left out.
const LEFT_OUT: &str = "..";

/// What is still to be written.
enum Piece<'a> {
    Text(Cow<'a, str>),
    Value(JSValue),
    /// All of the object is written.
    End(ObjId),
}

impl<'a> Piece<'a> {
    fn text(text: impl Into<Cow<'a, str>>) -> Self {
        Piece::Text(text.into())
    }
}

impl CEKH {
    /// The text that `Print` writes: a string as it is, and any other value as
    /// a program writes it.
    pub fn to_string(&self, value: JSValue) -> String {
        match value {
            JSValue::String(id) => self.strings.get(id).unwrap_or("").to_string(),
            _ => self.to_source(value),
        }
    }

    /// The value as a program writes it. An object inside itself and all
    /// text past `MAX_LEN` is left out.
    pub fn to_source(&self, value: JSValue) -> String {
        let mut out = String::new();
        let mut open = HashSet::new();
        // A program can nest values deeper than the native stack allows.
        let mut pieces = vec![Piece::Value(value)];
        while let Some(piece) = pieces.pop() {
            if out.len() > MAX_LEN {
                out.push(' ');
                out.push_str(LEFT_OUT);
                break;
            }
            match piece {
                Piece::Text(text) => out.push_str(&text),
                Piece::End(id) => {
                    open.remove(&id);
                }
                Piece::Value(value) => match value.as_object() {
                    Some(id) => {
                        let inner = self.object_pieces(id, open.insert(id));
                        pieces.extend(inner.into_iter().rev());
                    }
                    None => out.push_str(&self.scalar_text(value)),
                },
            }
        }
        out
    }

    fn scalar_text(&self, value: JSValue) -> Cow<'_, str> {
        match value {
            JSValue::Unit => "()".into(),
            JSValue::Bool(b) => b.to_string().into(),
            JSValue::Int(n) => n.to_string().into(),
            JSValue::Float(f) => float_text(f).into(),
            JSValue::String(id) => format!("{:?}", self.strings.get(id).unwrap_or("")).into(),
            _ => format!("<{}>", value.kind()).into(),
        }
    }

    /// The parts of an object. `is_new` is false inside the object itself.
    fn object_pieces(&self, id: ObjId, is_new: bool) -> Vec<Piece<'_>> {
        let Some(object) = self.objects.get(id.into_arena_id()) else {
            debug_assert!(false, "{id:?} is not in the arena");
            return vec![Piece::text("<missing>")];
        };
        let mut pieces = match &object.kind {
            ObjectKind::Array(data) => list("[", &data.elements, "]", is_new),
            ObjectKind::Tuple(elements) => {
                // A tuple of one is written `(x,)`.
                let close = if elements.len() == 1 { ",)" } else { ")" };
                list("(", elements, close, is_new)
            }
            ObjectKind::Struct(data) => {
                let fields = self.types.fields(data.def).unwrap_or(&[]);
                let names = fields.iter().map(|field| self.name_text(field.name));
                record(self.type_name(data.def).into(), names, &data.fields, is_new)
            }
            ObjectKind::Enum(data) => {
                let name = self.variant_name(data.variant);
                match self.payload_shape(data.variant) {
                    Some(PayloadShape::Struct(fields)) => {
                        let names = fields.iter().map(|field| self.name_text(*field));
                        record(name.into(), names, &data.payload, is_new)
                    }
                    Some(PayloadShape::Tuple(_)) => {
                        let mut pieces = vec![Piece::text(name)];
                        pieces.extend(list("(", &data.payload, ")", is_new));
                        pieces
                    }
                    Some(PayloadShape::Unit) | None => vec![Piece::text(name)],
                }
            }
            ObjectKind::Map(data) => {
                let mut pieces = vec![Piece::text(if data.is_empty() {
                    "Map {"
                } else {
                    "Map { "
                })];
                if is_new {
                    for (index, (key, value)) in data.iter().take(MAX_LEN + 1).enumerate() {
                        let comma = if index > 0 { ", " } else { "" };
                        let key = self.scalar_text(key.value());
                        pieces.push(Piece::text(format!("{comma}{key}: ")));
                        pieces.push(Piece::Value(value));
                    }
                } else {
                    pieces.push(Piece::text(LEFT_OUT));
                }
                pieces.push(Piece::text(if data.is_empty() { "}" } else { " }" }));
                pieces
            }
            ObjectKind::Ordinary => vec![Piece::text("<object>")],
            ObjectKind::Function(_) | ObjectKind::BoundFunction(_) => {
                vec![Piece::text("<function>")]
            }
        };
        if is_new {
            pieces.push(Piece::End(id));
        }
        pieces
    }

    /// `Shape::Circle`
    pub(crate) fn variant_name(&self, id: VariantId) -> String {
        let name = self.types.variant(id).map(|variant| variant.name);
        debug_assert!(name.is_some(), "{id:?} is not in the table");
        let name = name.map_or("?", |name| self.name_text(name));
        format!("{}::{name}", self.type_name(id.def))
    }

    pub(crate) fn payload_shape(&self, id: VariantId) -> Option<&PayloadShape> {
        self.types.variant(id).map(|variant| &variant.payload)
    }
}

fn list<'a>(
    open: &'static str,
    values: &[JSValue],
    close: &'static str,
    is_new: bool,
) -> Vec<Piece<'a>> {
    if !is_new {
        return vec![Piece::text(open), Piece::text(LEFT_OUT), Piece::text(close)];
    }
    let mut pieces = vec![Piece::text(open)];
    // Every value writes something, so more values are never reached.
    for (index, value) in values.iter().take(MAX_LEN + 1).enumerate() {
        if index > 0 {
            pieces.push(Piece::text(", "));
        }
        pieces.push(Piece::Value(*value));
    }
    pieces.push(Piece::text(close));
    pieces
}

fn record<'a>(
    name: Cow<'a, str>,
    fields: impl Iterator<Item = &'a str>,
    values: &[JSValue],
    is_new: bool,
) -> Vec<Piece<'a>> {
    let mut pieces = vec![Piece::Text(name)];
    if values.is_empty() {
        pieces.push(Piece::text(" {}"));
        return pieces;
    }
    pieces.push(Piece::text(" { "));
    if is_new {
        for (index, (field, value)) in fields.zip(values).enumerate() {
            let comma = if index > 0 { ", " } else { "" };
            pieces.push(Piece::text(format!("{comma}{field}: ")));
            pieces.push(Piece::Value(*value));
        }
    } else {
        pieces.push(Piece::text(LEFT_OUT));
    }
    pieces.push(Piece::text(" }"));
    pieces
}
