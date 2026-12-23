//! Interned string pool with O(1) lookup

use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct StrId(pub u32);

impl StrId {
    pub const EMPTY: StrId = StrId(0);

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

pub struct StringPool {
    strings: Vec<String>,
    intern_map: HashMap<String, StrId>,
    marks: Vec<bool>,
    /// Freed slot indices, reused LIFO by `intern`. Deterministic.
    free_list: Vec<u32>,
    /// Parallel to `strings`: true = slot is a hole awaiting reuse.
    free: Vec<bool>,
    /// StrIds below this are permanent (AST identifiers/literals, builtin
    /// and effect names). The AST is not traced by GC, so these must never
    /// die. Advances at parse commit (`pin_all`), never moves down.
    pinned_len: u32,
    /// Constant cost of the pinned prefix, part of every exact live total.
    pinned_bytes: u64,
    /// Cumulative logical bytes of genuinely-new interns (never decremented;
    /// the heap estimate uses deltas against a snapshot).
    bytes_interned: u64,
}

impl StringPool {
    pub fn new() -> Self {
        let mut pool = Self {
            strings: Vec::new(),
            intern_map: HashMap::new(),
            marks: Vec::new(),
            free_list: Vec::new(),
            free: Vec::new(),
            pinned_len: 0,
            pinned_bytes: 0,
            bytes_interned: 0,
        };
        pool.intern("");
        pool
    }

    pub fn with_capacity(capacity: usize) -> Self {
        let mut pool = Self {
            strings: Vec::with_capacity(capacity),
            intern_map: HashMap::with_capacity(capacity),
            marks: Vec::with_capacity(capacity),
            free_list: Vec::new(),
            free: Vec::with_capacity(capacity),
            pinned_len: 0,
            pinned_bytes: 0,
            bytes_interned: 0,
        };
        pool.intern("");
        pool
    }

    pub fn intern(&mut self, s: &str) -> StrId {
        if let Some(&id) = self.intern_map.get(s) {
            return id;
        }
        self.bytes_interned += crate::heap::STRING_BASE + s.len() as u64;
        if let Some(index) = self.free_list.pop() {
            let i = index as usize;
            self.strings[i] = s.to_string();
            self.marks[i] = false;
            self.free[i] = false;
            // A hole below the watermark that gets reused is permanent:
            // sweep() only cleans unpinned slots, so this slot can never die.
            // Its cost must join the pinned baseline immediately.
            if i < self.pinned_len as usize {
                self.pinned_bytes += crate::heap::STRING_BASE + s.len() as u64;
            }
            let id = StrId(index);
            self.intern_map.insert(s.to_string(), id);
            return id;
        }
        let id = StrId(self.strings.len() as u32);
        self.strings.push(s.to_string());
        self.intern_map.insert(s.to_string(), id);
        self.marks.push(false);
        self.free.push(false);
        id
    }

    /// The id of a text that is in the pool.
    pub fn find(&self, text: &str) -> Option<StrId> {
        self.intern_map.get(text).copied()
    }

    pub fn get(&self, id: StrId) -> Option<&str> {
        if self.free.get(id.index()).copied().unwrap_or(false) {
            return None;
        }
        self.strings.get(id.index()).map(|s| s.as_str())
    }

    pub fn len(&self) -> usize {
        self.strings.len()
    }

    pub fn is_empty(&self) -> bool {
        self.strings.is_empty()
    }

    pub fn clear_marks(&mut self) {
        for mark in &mut self.marks {
            *mark = false;
        }
        if !self.marks.is_empty() {
            self.marks[0] = true;
        }
    }

    pub fn mark(&mut self, id: StrId) {
        if let Some(mark) = self.marks.get_mut(id.index()) {
            *mark = true;
        }
    }

    pub fn is_marked(&self, id: StrId) -> bool {
        self.marks.get(id.index()).copied().unwrap_or(false)
    }

    /// Free unmarked, unpinned slots. Index order + LIFO reuse keeps StrId
    /// assignment bit-exact under replay.
    pub fn sweep(&mut self) {
        for i in (self.pinned_len as usize)..self.strings.len() {
            if self.free[i] || self.marks[i] {
                continue;
            }
            self.intern_map.remove(&self.strings[i]);
            self.strings[i] = String::new();
            self.free[i] = true;
            self.free_list.push(i as u32);
        }
    }

    /// Pin everything currently interned. Called at parse commit: AST
    /// strings must never die. Runtime strings surviving to a later parse
    /// commit become pinned too — a documented conservative leak. Holes
    /// below the new watermark stay reusable; once reused they are
    /// permanent.
    pub fn pin_all(&mut self) {
        self.pinned_len = self.strings.len() as u32;
        self.pinned_bytes = (0..self.pinned_len as usize)
            .filter(|&i| !self.free[i])
            .map(|i| crate::heap::STRING_BASE + self.strings[i].len() as u64)
            .sum();
    }

    pub fn is_free(&self, id: StrId) -> bool {
        self.free.get(id.index()).copied().unwrap_or(false)
    }

    pub fn free_list(&self) -> &[u32] {
        &self.free_list
    }

    pub fn pinned_len(&self) -> u32 {
        self.pinned_len
    }

    pub fn pinned_bytes(&self) -> u64 {
        self.pinned_bytes
    }

    pub fn bytes_interned(&self) -> u64 {
        self.bytes_interned
    }

    /// Rebuild a pool from serialized parts, validating every crafted-input
    /// hazard: slot 0 must be the present empty string; free-list entries
    /// must be in-bounds, refer to absent slots, and cover each absent slot
    /// exactly once (order is preserved — reuse is LIFO); pinned_len must
    /// be within bounds; present strings must be unique (the intern map
    /// cannot hold two ids for one string).
    pub fn from_parts(
        slots: Vec<Option<String>>,
        free_list: Vec<u32>,
        pinned_len: u32,
    ) -> crate::error::Result<StringPool> {
        use crate::error::JSError;
        let err = |m: &str| JSError::Message(format!("snapshot: string pool: {m}"));
        if slots.first().map(|s| s.as_deref()) != Some(Some("")) {
            return Err(err("slot 0 must be the empty string"));
        }
        if pinned_len as usize > slots.len() {
            return Err(err("pinned_len out of range"));
        }
        let mut seen = vec![false; slots.len()];
        for &i in &free_list {
            let i = i as usize;
            if i >= slots.len() {
                return Err(err("free-list index out of range"));
            }
            if slots[i].is_some() {
                return Err(err("free-list entry points at a present slot"));
            }
            if seen[i] {
                return Err(err("duplicate free-list entry"));
            }
            seen[i] = true;
        }
        if slots.iter().filter(|s| s.is_none()).count() != free_list.len() {
            return Err(err("absent slot missing from the free list"));
        }

        let mut pool = StringPool {
            strings: Vec::with_capacity(slots.len()),
            intern_map: HashMap::with_capacity(slots.len()),
            marks: vec![false; slots.len()],
            free_list,
            free: Vec::with_capacity(slots.len()),
            pinned_len,
            pinned_bytes: 0,
            bytes_interned: 0,
        };
        for (i, slot) in slots.into_iter().enumerate() {
            match slot {
                Some(s) => {
                    let id = StrId(i as u32);
                    if pool.intern_map.insert(s.clone(), id).is_some() {
                        return Err(err("duplicate string across slots"));
                    }
                    pool.bytes_interned += crate::heap::STRING_BASE + s.len() as u64;
                    pool.strings.push(s);
                    pool.free.push(false);
                }
                None => {
                    pool.strings.push(String::new());
                    pool.free.push(true);
                }
            }
        }
        pool.pinned_bytes = (0..pool.pinned_len as usize)
            .filter(|&i| !pool.free[i])
            .map(|i| crate::heap::STRING_BASE + pool.strings[i].len() as u64)
            .sum();
        Ok(pool)
    }
}

impl Default for StringPool {
    fn default() -> Self {
        Self::new()
    }
}

impl Clone for StringPool {
    fn clone(&self) -> Self {
        Self {
            strings: self.strings.clone(),
            intern_map: self.intern_map.clone(),
            marks: self.marks.clone(),
            free_list: self.free_list.clone(),
            free: self.free.clone(),
            pinned_len: self.pinned_len,
            pinned_bytes: self.pinned_bytes,
            bytes_interned: self.bytes_interned,
        }
    }
}

#[cfg(test)]
mod pool_tests {
    use super::*;

    #[test]
    fn intern_charges_bytes_only_for_new_strings() {
        let mut p = StringPool::new();
        let base = p.bytes_interned();
        let a = p.intern("hello");
        assert_eq!(p.bytes_interned(), base + 16 + 5);
        let b = p.intern("hello");
        assert_eq!(a, b);
        assert_eq!(p.bytes_interned(), base + 16 + 5, "dedup must not re-charge");
    }

    #[test]
    fn sweep_frees_unmarked_unpinned_and_reuses_lifo() {
        let mut p = StringPool::new();
        p.intern("pinned");
        p.pin_all();
        let a = p.intern("dead-a");
        let b = p.intern("dead-b");
        p.clear_marks();
        p.sweep();
        assert!(p.is_free(a) && p.is_free(b));
        assert_eq!(p.get(a), None);
        // LIFO: the last-freed slot (highest index, b) is reused first.
        let c = p.intern("fresh");
        assert_eq!(c, b);
        assert!(!p.is_free(c));
        assert_eq!(p.get(c), Some("fresh"));
    }

    #[test]
    fn marked_and_pinned_strings_survive_sweep() {
        let mut p = StringPool::new();
        let pin = p.intern("keep-forever");
        p.pin_all();
        let live = p.intern("keep-live");
        p.clear_marks();
        p.mark(live);
        p.sweep();
        assert_eq!(p.get(pin), Some("keep-forever"));
        assert_eq!(p.get(live), Some("keep-live"));
        assert!(!p.is_free(pin) && !p.is_free(live));
    }

    #[test]
    fn empty_string_slot_zero_is_never_freed() {
        let mut p = StringPool::new();
        p.clear_marks();
        p.sweep();
        assert_eq!(p.get(StrId::EMPTY), Some(""));
    }

    #[test]
    fn pin_all_counts_pinned_bytes() {
        let mut p = StringPool::new();
        p.intern("abcd"); // 16 + 4
        let before = p.pinned_bytes();
        p.pin_all();
        // "" costs 16 + 0; "abcd" costs 16 + 4; both now pinned.
        assert_eq!(p.pinned_bytes(), 16 + 20);
        assert!(p.pinned_bytes() > before);
    }

    #[test]
    fn sweep_after_intern_map_removal_still_deduplicates() {
        let mut p = StringPool::new();
        p.pin_all();
        let a = p.intern("x1");
        p.clear_marks();
        p.sweep();
        let b = p.intern("x1"); // re-created after free: new slot, valid map entry
        assert_eq!(b, a, "freed slot must be reusable for the same content");
        assert_eq!(p.intern("x1"), b, "dedup must work after a free/re-intern cycle");
    }

    #[test]
    fn reused_hole_below_watermark_joins_pinned_bytes() {
        let mut p = StringPool::new();
        p.intern("foo");
        p.pin_all();
        let dead = p.intern("bar");
        p.clear_marks();
        p.sweep();
        assert!(p.is_free(dead));
        p.pin_all(); // watermark advances past the hole
        let before = p.pinned_bytes();
        let reused = p.intern("baz");
        assert_eq!(reused, dead, "hole must be reused");
        assert!(reused.index() < p.pinned_len() as usize);
        assert_eq!(
            p.pinned_bytes(),
            before + 16 + 3,
            "permanent reuse must join the pinned baseline immediately"
        );
    }

    #[test]
    fn from_parts_rejects_crafted_input() {
        let ok_slots = || vec![Some(String::new()), None, Some("a".to_string())];
        // Baseline sanity: this shape is valid.
        assert!(StringPool::from_parts(ok_slots(), vec![1], 1).is_ok());
        // Free list points at a present slot.
        assert!(StringPool::from_parts(ok_slots(), vec![2], 1).is_err());
        // Free list out of range.
        assert!(StringPool::from_parts(ok_slots(), vec![9], 1).is_err());
        // Duplicate free-list entry / absent slot not covered.
        assert!(StringPool::from_parts(ok_slots(), vec![1, 1], 1).is_err());
        assert!(StringPool::from_parts(ok_slots(), vec![], 1).is_err());
        // pinned_len out of range.
        assert!(StringPool::from_parts(ok_slots(), vec![1], 9).is_err());
        // Slot 0 must be the present empty string.
        assert!(StringPool::from_parts(vec![None], vec![0], 0).is_err());
        // Duplicate string content.
        assert!(
            StringPool::from_parts(
                vec![Some(String::new()), Some("a".into()), Some("a".into())],
                vec![],
                1
            )
            .is_err()
        );
    }
}
