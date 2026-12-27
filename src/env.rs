//! Environment - variable bindings for the CEKH machine
//!
//! Environments form a chain of binding frames.
//! Each frame maps variable names (StrId) to values (JSValue).
//! Closures capture environments by storing EnvId.
//!
//! A frame never gains a name once a program can see it. So whoever holds an
//! environment, such as a closure or a continuation that runs twice, keeps the
//! bindings that were in scope there.

use std::collections::HashMap;

use crate::arena::{Arena, ArenaId};
use crate::string_pool::StrId;
use crate::value::JSValue;

/// Environment ID - index into the environment arena
pub type EnvId = ArenaId<Env>;

const SMALL_ENV_CAPACITY: usize = 2;

/// Bindings storage - inline for small environments, heap for large
#[derive(Clone, Debug, PartialEq)]
enum Bindings {
    Small {
        entries: [(StrId, JSValue); SMALL_ENV_CAPACITY],
        len: u8,
    },
    Large(HashMap<StrId, JSValue>),
}

impl Bindings {
    fn new() -> Self {
        Bindings::Small {
            entries: [(StrId(0), JSValue::Unit); SMALL_ENV_CAPACITY],
            len: 0,
        }
    }

    fn get(&self, name: StrId) -> Option<JSValue> {
        match self {
            Bindings::Small { entries, len } => {
                for i in 0..(*len as usize) {
                    if entries[i].0 == name {
                        return Some(entries[i].1);
                    }
                }
                None
            }
            Bindings::Large(map) => map.get(&name).copied(),
        }
    }

    fn insert(&mut self, name: StrId, value: JSValue) {
        match self {
            Bindings::Small { entries, len } => {
                for i in 0..(*len as usize) {
                    if entries[i].0 == name {
                        entries[i].1 = value;
                        return;
                    }
                }
                if (*len as usize) < SMALL_ENV_CAPACITY {
                    entries[*len as usize] = (name, value);
                    *len += 1;
                } else {
                    let mut map = HashMap::with_capacity(SMALL_ENV_CAPACITY + 1);
                    for i in 0..SMALL_ENV_CAPACITY {
                        map.insert(entries[i].0, entries[i].1);
                    }
                    map.insert(name, value);
                    *self = Bindings::Large(map);
                }
            }
            Bindings::Large(map) => {
                map.insert(name, value);
            }
        }
    }

    fn contains(&self, name: StrId) -> bool {
        match self {
            Bindings::Small { entries, len } => {
                for i in 0..(*len as usize) {
                    if entries[i].0 == name {
                        return true;
                    }
                }
                false
            }
            Bindings::Large(map) => map.contains_key(&name),
        }
    }

    fn len(&self) -> usize {
        match self {
            Bindings::Small { len, .. } => *len as usize,
            Bindings::Large(map) => map.len(),
        }
    }

    fn to_hashmap(&self) -> HashMap<StrId, JSValue> {
        match self {
            Bindings::Small { entries, len } => {
                let mut map = HashMap::with_capacity(*len as usize);
                for i in 0..(*len as usize) {
                    map.insert(entries[i].0, entries[i].1);
                }
                map
            }
            Bindings::Large(map) => map.clone(),
        }
    }

    fn iter(&self) -> BindingsIter<'_> {
        match self {
            Bindings::Small { entries, len } => BindingsIter::Small {
                entries,
                len: *len as usize,
                index: 0,
            },
            Bindings::Large(map) => BindingsIter::Large(map.iter()),
        }
    }
}

enum BindingsIter<'a> {
    Small {
        entries: &'a [(StrId, JSValue); SMALL_ENV_CAPACITY],
        len: usize,
        index: usize,
    },
    Large(std::collections::hash_map::Iter<'a, StrId, JSValue>),
}

impl<'a> Iterator for BindingsIter<'a> {
    type Item = (StrId, JSValue);

    fn next(&mut self) -> Option<Self::Item> {
        match self {
            BindingsIter::Small {
                entries,
                len,
                index,
            } => {
                if *index < *len {
                    let (k, v) = entries[*index];
                    *index += 1;
                    Some((k, v))
                } else {
                    None
                }
            }
            BindingsIter::Large(iter) => iter.next().map(|(&k, &v)| (k, v)),
        }
    }
}

/// How many frames of the top level come before a frame.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct TopLevelDepth(pub(crate) u32);

impl TopLevelDepth {
    /// The frame that is there before any program runs.
    pub(crate) const ROOT: Self = Self(0);

    /// A lookup walks at most this many frames of the top level.
    const LANDMARK_EVERY: u32 = 16;

    /// The frame inside of this one.
    pub(crate) fn next(self) -> Self {
        Self(self.0 + 1)
    }

    fn is_landmark(self) -> bool {
        self.0 % Self::LANDMARK_EVERY == Self::LANDMARK_EVERY - 1
    }
}

/// A single environment frame
#[derive(Clone, Debug, PartialEq)]
pub struct Env {
    /// Variable bindings in this frame
    bindings: Bindings,
    /// Parent environment (lexical scope chain)
    parent: Option<EnvId>,
    /// Set on some frames of the top level. Lookups go on from here in
    /// `TopLevel::holders` instead of walking.
    landmark: Option<TopLevelDepth>,
}

/// The scope that programs share. It grows by a frame per top-level `let` for
/// as long as the session lives, which makes walking it too slow.
///
/// Nothing runs a top-level statement twice, so the frames form a single line,
/// and the index below can tell which of them a given frame sees.
#[derive(Clone, Debug)]
struct TopLevel {
    /// The frame that the rest of the program and the next one run in.
    env: EnvId,
    depth: TopLevelDepth,
    /// The frames that bind a name, outermost first. Derived from the frames.
    holders: HashMap<StrId, Vec<(TopLevelDepth, EnvId)>>,
}

impl TopLevel {
    fn new(root: EnvId) -> Self {
        Self {
            env: root,
            depth: TopLevelDepth::ROOT,
            holders: HashMap::new(),
        }
    }

    /// The frame that a lookup of `name` from the frame at `depth` ends in.
    fn holder(&self, name: StrId, depth: TopLevelDepth) -> Option<EnvId> {
        let frames = self.holders.get(&name)?;
        let (_, env) = frames.iter().rev().find(|(at, _)| *at <= depth)?;
        Some(*env)
    }
}

impl Env {
    /// Create an empty environment (global scope)
    pub fn empty() -> Self {
        Self {
            bindings: Bindings::new(),
            parent: None,
            landmark: None,
        }
    }

    /// Create an environment with a parent
    pub fn with_parent(parent: EnvId) -> Self {
        Self {
            bindings: Bindings::new(),
            parent: Some(parent),
            landmark: None,
        }
    }

    /// Create an environment with bindings and parent
    pub fn with_bindings(bindings: HashMap<StrId, JSValue>, parent: Option<EnvId>) -> Self {
        if bindings.len() <= SMALL_ENV_CAPACITY {
            let mut small_bindings = Bindings::new();
            for (k, v) in bindings {
                small_bindings.insert(k, v);
            }
            Self {
                bindings: small_bindings,
                parent,
                landmark: None,
            }
        } else {
            Self {
                bindings: Bindings::Large(bindings),
                parent,
                landmark: None,
            }
        }
    }

    /// Create an environment from name-value pairs. A small frame stays
    /// inline; only a large one allocates its map.
    pub fn with_pairs(
        pairs: impl ExactSizeIterator<Item = (StrId, JSValue)>,
        parent: Option<EnvId>,
    ) -> Self {
        if pairs.len() <= SMALL_ENV_CAPACITY {
            let mut small_bindings = Bindings::new();
            for (k, v) in pairs {
                small_bindings.insert(k, v);
            }
            Self {
                bindings: small_bindings,
                parent,
                landmark: None,
            }
        } else {
            let map: HashMap<_, _> = pairs.collect();
            Self {
                bindings: Bindings::Large(map),
                parent,
                landmark: None,
            }
        }
    }
}

/// Environment operations
impl Env {
    /// Get binding in this frame only (not parent)
    pub fn get_local(&self, name: StrId) -> Option<JSValue> {
        self.bindings.get(name)
    }

    /// Set binding in this frame
    pub fn set_local(&mut self, name: StrId, value: JSValue) {
        self.bindings.insert(name, value);
    }

    /// Check if binding exists in this frame
    pub fn has_local(&self, name: StrId) -> bool {
        self.bindings.contains(name)
    }

    /// Get parent environment
    pub fn parent(&self) -> Option<EnvId> {
        self.parent
    }

    pub fn get_bindings(&self) -> HashMap<StrId, JSValue> {
        self.bindings.to_hashmap()
    }

    pub fn iter_bindings(&self) -> impl Iterator<Item = (StrId, JSValue)> + '_ {
        self.bindings.iter()
    }
}

/// Environment arena with lookup operations
pub struct EnvArena {
    arena: Arena<Env>,
    top_level: TopLevel,
    /// Cumulative count of the bindings made, which the arena's own counter
    /// does not see.
    bindings: u64,
}

impl EnvArena {
    pub fn new() -> Self {
        let mut arena = Arena::new();
        let root = arena.alloc(Env::empty());
        Self {
            arena,
            top_level: TopLevel::new(root),
            bindings: 0,
        }
    }

    pub fn arena(&self) -> &Arena<Env> {
        &self.arena
    }

    /// Rebuild from a deserialized arena. `None` if the frames from
    /// `top_level` outwards do not end in one without a parent.
    pub fn from_arena(arena: Arena<Env>, top_level: EnvId) -> Option<Self> {
        let mut line = Vec::new();
        let mut current = top_level;
        while let Some(parent) = arena.get(current)?.parent() {
            line.push(current);
            if line.len() >= arena.len() {
                return None;
            }
            current = parent;
        }
        let mut envs = Self {
            arena,
            top_level: TopLevel::new(current),
            bindings: 0,
        };
        for env in line.into_iter().rev() {
            envs.grow_top_level(env);
        }
        Some(envs)
    }

    pub fn top_level(&self) -> EnvId {
        self.top_level.env
    }

    pub(crate) fn top_level_depth(&self) -> TopLevelDepth {
        self.top_level.depth
    }

    /// Whether the frame of the top level at `depth` binds `name`.
    pub(crate) fn top_level_binds(&self, name: StrId, depth: TopLevelDepth) -> bool {
        let frames = self.top_level.holders.get(&name);
        frames.is_some_and(|frames| frames.iter().any(|(at, _)| *at == depth))
    }

    /// Makes `env`, a new frame inside the top level, the scope that the rest
    /// of the program and the next one run in.
    pub fn grow_top_level(&mut self, env: EnvId) {
        let top_level = &mut self.top_level;
        let Some(frame) = self.arena.get_mut(env) else {
            debug_assert!(false, "{env:?} is not in the arena");
            return;
        };
        debug_assert_eq!(frame.parent, Some(top_level.env), "the top level is a line");
        let depth = top_level.depth.next();
        frame.landmark = depth.is_landmark().then_some(depth);
        for (name, _) in frame.iter_bindings() {
            top_level
                .holders
                .entry(name)
                .or_default()
                .push((depth, env));
        }
        top_level.env = env;
        top_level.depth = depth;
    }

    pub fn bindings(&self) -> u64 {
        self.bindings
    }

    pub fn allocations(&self) -> u64 {
        self.arena.allocations()
    }

    fn alloc(&mut self, env: Env) -> EnvId {
        self.bindings += env.bindings.len() as u64;
        self.arena.alloc(env)
    }

    /// Allocate a new empty environment with parent, to be filled by `define`
    pub fn extend(&mut self, parent: EnvId) -> EnvId {
        self.alloc(Env::with_parent(parent))
    }

    pub fn is_marked(&self, id: ArenaId<Env>) -> bool {
        self.arena.is_marked(id)
    }

    pub fn mark(&mut self, id: ArenaId<Env>) {
        self.arena.mark(id);
    }

    pub fn sweep(&mut self) {
        self.arena.sweep()
    }

    pub fn unmark(&mut self) -> bool {
        self.arena.unmark()
    }

    /// An environment with bindings. With none it is `parent` itself.
    pub fn extend_with(&mut self, parent: EnvId, bindings: HashMap<StrId, JSValue>) -> EnvId {
        if bindings.is_empty() {
            return parent;
        }
        self.alloc(Env::with_bindings(bindings, Some(parent)))
    }

    /// An environment with bindings from name-value pairs. With none it is
    /// `parent` itself.
    pub fn extend_with_pairs(
        &mut self,
        parent: EnvId,
        pairs: impl ExactSizeIterator<Item = (StrId, JSValue)>,
    ) -> EnvId {
        if pairs.len() == 0 {
            return parent;
        }
        self.alloc(Env::with_pairs(pairs, Some(parent)))
    }

    /// Create a child environment with a single binding
    pub fn bind(&mut self, parent: EnvId, name: StrId, value: JSValue) -> EnvId {
        self.alloc(Env::with_pairs([(name, value)].into_iter(), Some(parent)))
    }

    /// Look up a variable, walking the environment chain
    pub fn lookup(&self, env_id: EnvId, name: StrId) -> Option<JSValue> {
        let mut env = self.arena.get(env_id)?;
        loop {
            if let Some(value) = env.get_local(name) {
                return Some(value);
            }
            env = self.arena.get(self.next_to_search(env, name)?)?;
        }
    }

    /// Where a search for `name` goes on when `env` does not bind it.
    fn next_to_search(&self, env: &Env, name: StrId) -> Option<EnvId> {
        match env.landmark {
            Some(depth) => self.top_level.holder(name, depth),
            None => env.parent(),
        }
    }

    /// Set a variable, searching the chain for existing binding
    /// Returns true if binding was found and updated, false if not found
    pub fn assign(&mut self, env_id: EnvId, name: StrId, value: JSValue) -> bool {
        let mut current = Some(env_id);
        while let Some(id) = current {
            let Some(env) = self.arena.get(id) else {
                break;
            };
            if env.has_local(name) {
                if let Some(env) = self.arena.get_mut(id) {
                    env.set_local(name, value);
                }
                return true;
            }
            current = self.next_to_search(env, name);
        }
        false
    }

    /// Define a new variable in a frame that no program has seen yet
    pub fn define(&mut self, env_id: EnvId, name: StrId, value: JSValue) {
        if let Some(env) = self.arena.get_mut(env_id) {
            env.set_local(name, value);
            self.bindings += 1;
        }
    }

    /// Get direct access to an environment
    pub fn get(&self, env_id: EnvId) -> Option<&Env> {
        self.arena.get(env_id)
    }

    /// Get mutable access to an environment
    pub fn get_mut(&mut self, env_id: EnvId) -> Option<&mut Env> {
        self.arena.get_mut(env_id)
    }
}

impl Default for EnvArena {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_lookup_chain() {
        let mut envs = EnvArena::new();
        let name_x = StrId(1);
        let name_y = StrId(2);

        // Global: x = 1
        envs.define(envs.top_level(), name_x, JSValue::Int(1));

        // Child: y = 2
        let child = envs.extend(envs.top_level());
        envs.define(child, name_y, JSValue::Int(2));

        // Can see both x and y from child
        assert_eq!(envs.lookup(child, name_x), Some(JSValue::Int(1)));
        assert_eq!(envs.lookup(child, name_y), Some(JSValue::Int(2)));

        // Global can only see x
        assert_eq!(envs.lookup(envs.top_level(), name_x), Some(JSValue::Int(1)));
        assert_eq!(envs.lookup(envs.top_level(), name_y), None);
    }

    #[test]
    fn test_assignment() {
        let mut envs = EnvArena::new();
        let name_x = StrId(1);

        // Global: x = 1
        envs.define(envs.top_level(), name_x, JSValue::Int(1));

        // Child env
        let child = envs.extend(envs.top_level());

        // Assignment from child modifies parent's binding
        assert!(envs.assign(child, name_x, JSValue::Int(42)));
        assert_eq!(
            envs.lookup(envs.top_level(), name_x),
            Some(JSValue::Int(42))
        );
    }

    #[test]
    fn test_shadowing() {
        let mut envs = EnvArena::new();
        let name_x = StrId(1);

        // Global: x = 1
        envs.define(envs.top_level(), name_x, JSValue::Int(1));

        // Child: x = 2 (shadowing)
        let child = envs.extend(envs.top_level());
        envs.define(child, name_x, JSValue::Int(2));

        // Child sees shadowed value
        assert_eq!(envs.lookup(child, name_x), Some(JSValue::Int(2)));
        // Global still has original
        assert_eq!(envs.lookup(envs.top_level(), name_x), Some(JSValue::Int(1)));
    }

    #[test]
    fn a_top_level_that_loops_or_dangles_is_not_restored() {
        let mut arena = Arena::new();
        let first = arena.alloc(Env::with_parent(EnvId::new(1)));
        let second = arena.alloc(Env::with_parent(first));
        assert_eq!(second, EnvId::new(1));
        assert!(EnvArena::from_arena(arena, first).is_none());

        let mut arena = Arena::new();
        let only = arena.alloc(Env::with_parent(EnvId::new(9)));
        assert!(EnvArena::from_arena(arena, only).is_none());
    }
}
