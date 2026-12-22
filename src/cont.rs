//! Continuation - explicit "what to do next" for the CEKH machine
//!
//! Each continuation frame represents a pending computation.
//! The continuation stack makes control flow explicit.

use crate::arena::{Arena, ArenaId};
use crate::ast::{BinaryOp, Block, ExprId, UnaryOp};
use crate::builtins::Method;
use crate::env::EnvId;
use crate::string_pool::StrId;
use crate::type_table::{RecordId, VariantId};
use crate::value::{JSValue, ObjId};

/// Continuation ID - index into the continuation arena
pub type ContId = ArenaId<Kont>;

/// What a `SequenceK` frame builds from its elements.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum SequenceKind {
    Array,
    Tuple,
}

/// What a call runs once its arguments are evaluated.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Callee {
    Value(JSValue),
    Method { receiver: JSValue, method: Method },
    /// A variant with a tuple payload, as in `Option::Some(x)`.
    Variant(VariantId),
    /// `Map::new`
    NewMap,
}

/// Continuation frame - what to do when we have a value
#[derive(Clone, Debug, PartialEq)]
pub enum Kont {
    /// Program complete - return final value
    Halt,

    // Unary/Binary Operators
    /// Unary operator waiting for operand
    UnaryK {
        op: UnaryOp,
        k: ContId,
    },

    /// Binary operator - evaluated left, waiting for right
    BinaryLeftK {
        op: BinaryOp,
        right: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// Binary operator - have both values, apply operator
    BinaryRightK {
        op: BinaryOp,
        left: JSValue,
        k: ContId,
    },

    // Short-Circuit Operators
    /// && - short-circuit if left is falsy
    AndK {
        right: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// || - short-circuit if left is truthy
    OrK {
        right: ExprId,
        env: EnvId,
        k: ContId,
    },

    //Property/Index Access    /// obj.prop - have obj, access property
    MemberK {
        property: StrId,
        k: ContId,
    },

    /// obj[idx] - evaluating obj
    IndexObjK {
        index: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// obj[idx] - have obj, evaluating index
    IndexKeyK {
        obj: JSValue,
        k: ContId,
    },

    //Assignment    /// x = expr - evaluating expr
    AssignVarK {
        name: StrId,
        env: EnvId,
        k: ContId,
    },

    /// obj.prop = expr - evaluating obj
    AssignMemberObjK {
        property: StrId,
        value: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// obj.prop = expr - have obj, evaluating value
    AssignMemberValK {
        obj: JSValue,
        property: StrId,
        k: ContId,
    },

    /// obj[key] = expr - evaluating obj
    AssignIndexObjK {
        index: ExprId,
        value: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// obj[key] = expr - have obj, evaluating key
    AssignIndexKeyK {
        obj: JSValue,
        value: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// obj[key] = expr - have obj and key, evaluating value
    AssignIndexValK {
        obj: JSValue,
        key: JSValue,
        k: ContId,
    },

    /// if test { consequent } else { alternate } - evaluating the test
    IfK {
        consequent: ExprId,
        alternate: Option<ExprId>,
        env: EnvId,
        k: ContId,
    },

    //Loops
    /// while test { body } - evaluating the test
    WhileK {
        test: ExprId,
        body: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// while test { body } - evaluating the body
    WhileBodyK {
        test: ExprId,
        body: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// for name in iter { body } - evaluating the array
    ForInK {
        name: StrId,
        body: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// for name in iter { body } - evaluating the body. Goes on with the
    /// element at `next`. The loop ends at `length`, which the array had when
    /// the loop started.
    ForInBodyK {
        name: StrId,
        body: ExprId,
        array: ObjId,
        next: u64,
        length: u64,
        env: EnvId,
        k: ContId,
    },

    /// for name in start..end { body } - evaluating the start
    RangeStartK {
        name: StrId,
        end: ExprId,
        body: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// for name in start..end { body } - have the start, evaluating the end
    RangeEndK {
        name: StrId,
        start: i64,
        body: ExprId,
        env: EnvId,
        k: ContId,
    },

    /// for name in start..end { body } - evaluating the body. Goes on with
    /// `next`.
    RangeBodyK {
        name: StrId,
        next: i64,
        end: i64,
        body: ExprId,
        env: EnvId,
        k: ContId,
    },

    //Function Calls
    /// Evaluating callee - args to evaluate after
    CalleeK {
        args_start: u32,
        args_count: u16,
        env: EnvId,
        k: ContId,
    },

    /// `receiver.name(args)` - evaluating the receiver
    ReceiverK {
        name: StrId,
        args_start: u32,
        args_count: u16,
        env: EnvId,
        k: ContId,
    },

    /// Evaluating arguments - have callee, collecting args
    ArgsK {
        callee: Callee,
        done: Vec<JSValue>,
        args_start: u32,
        args_idx: u16,
        args_count: u16,
        env: EnvId,
        k: ContId,
    },

    /// Return point - restore caller environment
    ReturnK {
        env: EnvId,
        k: ContId,
    },

    /// `return value` - evaluating the value
    ReturnExprK {
        k: ContId,
    },

    // Literals
    /// Array or tuple literal - evaluating elements
    SequenceK {
        kind: SequenceKind,
        done: Vec<JSValue>,
        elems_start: u32,
        elems_idx: u16,
        elems_count: u16,
        env: EnvId,
        k: ContId,
    },

    /// Object literal - evaluating property values
    ObjectK {
        done: Vec<(StrId, JSValue)>,
        props_start: u32,
        props_idx: u16,
        props_count: u16,
        env: EnvId,
        k: ContId,
    },

    /// Struct literal - evaluating field values, in the order they are written
    StructK {
        record: RecordId,
        done: Vec<JSValue>,
        props_start: u32,
        props_idx: u16,
        props_count: u16,
        env: EnvId,
        k: ContId,
    },

    //Variable Binding    /// let x = init
    LetK {
        name: StrId,
        env: EnvId,
        k: ContId,
    },

    /// Block or program - evaluating a statement, whose value is dropped.
    /// Goes on with the statement at `stmts_idx`, then the block's value.
    BlockK {
        block: Block,
        stmts_idx: u32,
        env: EnvId,
        k: ContId,
    },

    //Pattern Matching    /// Match expression - evaluating the scrutinee
    MatchK {
        arms_start: u32,
        arms_count: u16,
        env: EnvId,
        k: ContId,
    },

    /// Match expression - evaluating the guard of arm `arms_idx`, whose
    /// pattern matched
    GuardK {
        scrutinee: JSValue,
        arms_start: u32,
        arms_idx: u16,
        arms_count: u16,
        match_env: EnvId,
        env: EnvId,
        k: ContId,
    },

    //  Effect Handlers
    /// Handler frame - marks handler boundary
    HandlerK {
        clauses_start: u32,
        clauses_count: u16,
        env: EnvId,
        return_body: ExprId,
        return_param: StrId,
        k: ContId,
    },

    PerformArgsK {
        effect: StrId,
        done: Vec<JSValue>,
        args_start: u32,
        args_idx: u16,
        args_count: u16,
        env: EnvId,
        k: ContId,
    },

    HandleWithK {
        body: ExprId,
        env: EnvId,
        k: ContId,
    },
}

impl Kont {
    /// Get the outer continuation (for unwinding)
    pub fn outer(&self) -> Option<ContId> {
        match self {
            Kont::Halt => None,
            Kont::UnaryK { k, .. }
            | Kont::BinaryLeftK { k, .. }
            | Kont::BinaryRightK { k, .. }
            | Kont::AndK { k, .. }
            | Kont::OrK { k, .. }
            | Kont::MemberK { k, .. }
            | Kont::IndexObjK { k, .. }
            | Kont::IndexKeyK { k, .. }
            | Kont::AssignVarK { k, .. }
            | Kont::AssignMemberObjK { k, .. }
            | Kont::AssignMemberValK { k, .. }
            | Kont::AssignIndexObjK { k, .. }
            | Kont::AssignIndexKeyK { k, .. }
            | Kont::AssignIndexValK { k, .. }
            | Kont::IfK { k, .. }
            | Kont::WhileK { k, .. }
            | Kont::WhileBodyK { k, .. }
            | Kont::ForInK { k, .. }
            | Kont::ForInBodyK { k, .. }
            | Kont::RangeStartK { k, .. }
            | Kont::RangeEndK { k, .. }
            | Kont::RangeBodyK { k, .. }
            | Kont::CalleeK { k, .. }
            | Kont::ReceiverK { k, .. }
            | Kont::ArgsK { k, .. }
            | Kont::ReturnK { k, .. }
            | Kont::ReturnExprK { k, .. }
            | Kont::SequenceK { k, .. }
            | Kont::ObjectK { k, .. }
            | Kont::StructK { k, .. }
            | Kont::LetK { k, .. }
            | Kont::BlockK { k, .. }
            | Kont::MatchK { k, .. }
            | Kont::GuardK { k, .. }
            | Kont::HandlerK { k, .. }
            | Kont::PerformArgsK { k, .. }
            | Kont::HandleWithK { k, .. } => Some(*k),
        }
    }

    /// Whether this frame waits for the body of a loop, so that `break` and
    /// `continue` stop at it.
    pub fn is_loop_body(&self) -> bool {
        matches!(
            self,
            Kont::WhileBodyK { .. } | Kont::ForInBodyK { .. } | Kont::RangeBodyK { .. }
        )
    }
}

impl Default for Kont {
    fn default() -> Self {
        Kont::Halt
    }
}

/// Continuation arena
pub struct ContArena {
    arena: Arena<Kont>,
    halt: ContId,
}

impl ContArena {
    pub fn new() -> Self {
        let mut arena = Arena::new();
        let halt = arena.alloc(Kont::Halt);
        Self { arena, halt }
    }

    pub fn arena(&self) -> &Arena<Kont> {
        &self.arena
    }

    /// Rebuild from a deserialized arena; slot 0 is the halt continuation.
    pub fn from_arena(arena: Arena<Kont>) -> Self {
        debug_assert!(
            !arena.slots().is_empty(),
            "ContArena::from_arena: missing halt cont at slot 0"
        );
        Self {
            arena,
            halt: ArenaId::new(0),
        }
    }

    /// Get the halt continuation
    pub fn halt(&self) -> ContId {
        self.halt
    }

    pub fn allocations(&self) -> u64 {
        self.arena.allocations()
    }

    /// Allocate a new continuation
    pub fn alloc(&mut self, kont: Kont) -> ContId {
        self.arena.alloc(kont)
    }

    /// Get a continuation
    pub fn get(&self, id: ContId) -> Option<&Kont> {
        self.arena.get(id)
    }

    /// Get mutable continuation
    pub fn get_mut(&mut self, id: ContId) -> Option<&mut Kont> {
        self.arena.get_mut(id)
    }

    /// Take ownership of continuation (replaces with Halt)
    pub fn take(&mut self, id: ContId) -> Option<Kont> {
        self.arena.take(id)
    }

    pub fn is_marked(&self, id: ContId) -> bool {
        self.arena.is_marked(id)
    }

    pub fn mark(&mut self, id: ContId) {
        self.arena.mark(id)
    }

    pub fn sweep(&mut self) {
        self.arena.sweep()
    }
}

impl Default for ContArena {
    fn default() -> Self {
        Self::new()
    }
}
