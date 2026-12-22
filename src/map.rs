//! The data of a `Map`: values under keys, in the order in which the keys
//! came. Replay needs an order that does not depend on hashing.

use std::collections::{BTreeMap, HashMap};

use crate::string_pool::StrId;
use crate::value::JSValue;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MapKey {
    Bool(bool),
    Int(i64),
    /// Equal texts have one id.
    Str(StrId),
}

impl MapKey {
    /// `None` if values of this kind cannot be keys.
    pub fn from_value(value: JSValue) -> Option<Self> {
        match value {
            JSValue::Bool(b) => Some(MapKey::Bool(b)),
            JSValue::Int(n) => Some(MapKey::Int(n)),
            JSValue::String(id) => Some(MapKey::Str(id)),
            _ => None,
        }
    }

    pub fn value(self) -> JSValue {
        match self {
            MapKey::Bool(b) => JSValue::Bool(b),
            MapKey::Int(n) => JSValue::Int(n),
            MapKey::Str(id) => JSValue::String(id),
        }
    }
}

#[derive(Clone, Debug, Default)]
pub struct MapData {
    /// Grows with every new key. Places are never used again, so a key that
    /// comes back after its removal is the last one.
    next_place: u64,
    places: HashMap<MapKey, u64>,
    entries: BTreeMap<u64, (MapKey, JSValue)>,
}

impl MapData {
    /// Returns the value that `key` had. A key that is there keeps its place.
    pub fn insert(&mut self, key: MapKey, value: JSValue) -> Option<JSValue> {
        if let Some(place) = self.places.get(&key) {
            return self
                .entries
                .insert(*place, (key, value))
                .map(|(_, old)| old);
        }
        self.places.insert(key, self.next_place);
        self.entries.insert(self.next_place, (key, value));
        self.next_place += 1;
        debug_assert_eq!(self.places.len(), self.entries.len());
        None
    }

    pub fn get(&self, key: MapKey) -> Option<JSValue> {
        let place = self.places.get(&key)?;
        self.entries.get(place).map(|(_, value)| *value)
    }

    pub fn remove(&mut self, key: MapKey) -> Option<JSValue> {
        let place = self.places.remove(&key)?;
        self.entries.remove(&place).map(|(_, value)| value)
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// In the order in which the keys came.
    pub fn iter(&self) -> impl Iterator<Item = (MapKey, JSValue)> + '_ {
        self.entries.values().copied()
    }
}
