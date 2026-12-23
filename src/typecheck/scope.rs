//! Which binding a name means.
//!
//! The machine looks a name up when the code that reads it runs, from the frame
//! that the code was reached with. No frame gains a name after that, so it finds
//! the binding that was in scope when the code was checked. A later `let` of
//! the same name only counts for the statements after it.

use std::collections::HashMap;

use crate::env::TopLevelDepth;
use crate::span::Span;
use crate::string_pool::StrId;
use crate::types::{RowParamId, Scheme, TypeParamId};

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

    pub(super) fn of_earlier_program(scheme: Scheme, kind: BindingKind) -> Self {
        Self {
            scheme,
            kind,
            declared: None,
            params: vec![],
        }
    }

    /// Drops what refers to the text of the program that declared it.
    pub(super) fn forget_program(&mut self) {
        self.declared = None;
        self.params.clear();
    }
}

/// A binding of the top level, which later programs see too.
#[derive(Debug, Clone)]
pub(super) struct Global {
    pub(super) name: StrId,
    pub(super) binding: Binding,
    /// The frame that the machine makes for it.
    pub(super) frame: TopLevelDepth,
}

/// What the name of a generic parameter stands for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum GenericName {
    Type(TypeParamId),
    Row(RowParamId),
}

#[derive(Debug, Default)]
struct Scope {
    bindings: HashMap<StrId, Binding>,
    /// Names that statements further down declare in this scope.
    later: HashMap<StrId, Span>,
}

/// The scopes around the current place.
#[derive(Debug, Default)]
pub(super) struct Scopes(Vec<Scope>);

/// A name that nothing in scope declares.
#[derive(Debug)]
pub(super) struct UnknownName {
    /// Where a block around the place declares it further down.
    pub(super) later: Option<Span>,
}

impl Scopes {
    /// Of two globals with one name, the later one is in scope.
    pub(super) fn new(globals: &[Global]) -> Self {
        let bindings = globals
            .iter()
            .map(|global| (global.name, global.binding.clone()));
        Self(vec![Scope {
            bindings: bindings.collect(),
            later: HashMap::new(),
        }])
    }

    pub(super) fn is_global(&self) -> bool {
        self.0.len() == 1
    }

    pub(super) fn push(&mut self) {
        self.0.push(Scope::default());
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

    /// Declares `name` in the innermost scope. Returns the binding that it
    /// shadows there.
    pub(super) fn declare(&mut self, name: StrId, binding: Binding) -> Option<Binding> {
        let scope = self.innermost();
        scope.later.remove(&name);
        scope.bindings.insert(name, binding)
    }

    pub(super) fn lookup(&self, name: StrId) -> Result<&Binding, UnknownName> {
        let mut scopes = self.0.iter().rev();
        scopes
            .clone()
            .find_map(|scope| scope.bindings.get(&name))
            .ok_or_else(|| UnknownName {
                later: scopes.find_map(|scope| scope.later.get(&name).copied()),
            })
    }

    pub(super) fn bindings(&self) -> impl Iterator<Item = &Binding> {
        self.0.iter().flat_map(|scope| scope.bindings.values())
    }
}
