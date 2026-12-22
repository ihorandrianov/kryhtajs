//! Which binding a name means.
//!
//! The machine looks a name up when the code that reads it runs. It walks the
//! frames outward and takes the first one that holds the name *by then*. A
//! program is only safe if that is the binding it was checked with, so:
//!
//! - A scope declares a name once. A second `let x` would replace the value that
//!   closures captured under the type of the first.
//! - A closure cannot read a name past a scope that declares it later. When the
//!   closure runs, that scope may hold the later one.

use std::collections::HashMap;

use crate::span::Span;
use crate::string_pool::StrId;
use crate::types::{RowParamId, Scheme, TypeParamId};

/// How many functions a place is inside of.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(super) struct FnDepth(pub(super) usize);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum BindingKind {
    Let,
    LetMut,
    Fn,
    /// A parameter, the variable of a `for`, or a name in a pattern.
    Local,
}

#[derive(Debug, Clone)]
pub(super) struct Binding {
    pub(super) scheme: Scheme,
    pub(super) kind: BindingKind,
    /// `None` when an earlier program declared it.
    pub(super) declared: Option<Span>,
    /// The parameter types of a `fn`, to explain what a call expects.
    pub(super) params: Vec<Span>,
}

impl Binding {
    pub(super) fn new(scheme: Scheme, kind: BindingKind, declared: Span) -> Self {
        Self {
            scheme,
            kind,
            declared: Some(declared),
            params: vec![],
        }
    }

    /// Drops what refers to the text of the program that declared it.
    pub(super) fn forget_program(&mut self) {
        self.declared = None;
        self.params.clear();
    }
}

/// What the name of a generic parameter stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GenericName {
    Type(TypeParamId),
    Row(RowParamId),
}

#[derive(Debug)]
struct Scope {
    depth: FnDepth,
    bindings: HashMap<StrId, Binding>,
    /// Names that statements further down declare in this scope.
    later: HashMap<StrId, Span>,
}

/// The scopes around the current place, one for each frame of the machine.
#[derive(Debug, Default)]
pub(super) struct Scopes(Vec<Scope>);

pub(super) enum Lookup<'a> {
    Found(&'a Binding),
    /// The name is known, but the block at `later` would replace it before the
    /// function that reads it runs.
    ReplacedLater {
        later: Span,
    },
    /// `later` is where a block around the place declares it.
    Unknown {
        later: Option<Span>,
    },
}

impl Scopes {
    pub(super) fn new(globals: HashMap<StrId, Binding>) -> Self {
        Self(vec![Scope {
            depth: FnDepth(1),
            bindings: globals,
            later: HashMap::new(),
        }])
    }

    pub(super) fn into_globals(self) -> HashMap<StrId, Binding> {
        debug_assert_eq!(self.0.len(), 1, "every scope but the global one ended");
        self.0
            .into_iter()
            .next()
            .map_or_else(HashMap::new, |scope| scope.bindings)
    }

    pub(super) fn is_global(&self) -> bool {
        self.0.len() == 1
    }

    pub(super) fn push(&mut self, depth: FnDepth) {
        self.0.push(Scope {
            depth,
            bindings: HashMap::new(),
            later: HashMap::new(),
        });
    }

    pub(super) fn pop(&mut self) {
        debug_assert!(!self.is_global(), "the global scope does not end");
        self.0.pop();
    }

    fn innermost(&mut self) -> &mut Scope {
        self.0.last_mut().expect("the global scope does not end")
    }

    /// Notes that a statement further down declares `name`.
    pub(super) fn announce(&mut self, name: StrId, span: Span) {
        self.innermost().later.entry(name).or_insert(span);
    }

    /// Declares `name` in the innermost scope. Returns the binding that has the
    /// name there already, and then keeps it.
    pub(super) fn declare(&mut self, name: StrId, binding: Binding) -> Option<&Binding> {
        let scope = self.innermost();
        scope.later.remove(&name);
        if scope.bindings.contains_key(&name) {
            return scope.bindings.get(&name);
        }
        scope.bindings.insert(name, binding);
        None
    }

    /// Finds `name` for a place inside of `depth` functions.
    pub(super) fn lookup(&self, name: StrId, depth: FnDepth) -> Lookup<'_> {
        let mut later = None;
        let mut replaced = None;
        for scope in self.0.iter().rev() {
            if let Some(binding) = scope.bindings.get(&name) {
                return match replaced {
                    Some(later) => Lookup::ReplacedLater { later },
                    None => Lookup::Found(binding),
                };
            }
            if let Some(span) = scope.later.get(&name) {
                later = later.or(Some(*span));
                if scope.depth < depth {
                    replaced = replaced.or(Some(*span));
                }
            }
        }
        Lookup::Unknown { later }
    }

    pub(super) fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.0.iter().flat_map(|scope| scope.bindings.values())
    }
}
