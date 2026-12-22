use crate::cekh::{CEKH, Control};
use crate::cont::ContId;
use crate::env::EnvId;
use crate::handler::HandlerId;
use crate::runtime::{EffectKind, Fiber, FiberStatus};
use crate::string_pool::StrId;
use crate::value::{JSValue, ObjId};
use std::collections::HashMap;

#[derive(Debug, Default, Clone, Copy)]
pub struct GCStats {
    pub collections: u64,
    pub objects_freed: u64,
    pub strings_freed: u64,
}

pub enum WorkItem {
    Value(JSValue),
    Env(EnvId),
    Cont(ContId),
}

pub struct GC {
    pub stats: GCStats,
    threshold: u64,
    /// interpreter.total_allocations() at the last collection
    alloc_snapshot: u64,
    work_list: Vec<WorkItem>,
    /// Running total of the logical cost of everything marked so far this
    /// collection. Reset at the start of `mark`; read at the end of
    /// `collect` to rebaseline `interpreter.heap`.
    live_cost: u64,
}

impl GC {
    pub fn new() -> Self {
        Self {
            stats: GCStats::default(),
            threshold: 1000,
            alloc_snapshot: 0,
            work_list: Vec::with_capacity(1000),
            live_cost: 0,
        }
    }

    pub fn should_collect(&self, interpreter: &CEKH) -> bool {
        interpreter.total_allocations() - self.alloc_snapshot > self.threshold
    }

    pub fn collect(
        &mut self,
        interpreter: &mut CEKH,
        fibers: &[Fiber],
        effects: &HashMap<StrId, EffectKind>,
    ) {
        self.mark(interpreter, fibers, effects);
        self.sweep(interpreter);
        self.alloc_snapshot = interpreter.total_allocations();
        self.stats.collections += 1;

        let exact = self.live_cost + interpreter.strings.pinned_bytes();
        let counters = interpreter.heap_counters();
        interpreter.heap.rebaseline(exact, &counters);
    }

    fn mark(
        &mut self,
        interpreter: &mut CEKH,
        fibers: &[Fiber],
        effects: &HashMap<StrId, EffectKind>,
    ) {
        self.live_cost = 0;
        self.work_list.clear();
        interpreter.strings.clear_marks();

        // Grant names must survive collection even when no fiber currently
        // references them (e.g. a grant with no pending perform).
        for key in effects.keys() {
            self.work_list.push(WorkItem::Value(JSValue::String(*key)));
        }
        for name in interpreter.types.names() {
            self.work_list.push(WorkItem::Value(JSValue::String(name)));
        }
        let control = interpreter.control.clone();
        let env = interpreter.env;
        let cont = interpreter.cont;
        match &control {
            Control::Value(v) | Control::Returning(v) | Control::Halted(v) => {
                self.work_list.push(WorkItem::Value(*v));
            }
            Control::Suspend { args, .. } => {
                for arg in args {
                    self.work_list.push(WorkItem::Value(*arg));
                }
            }
            Control::Expr(_) | Control::Stmt(_) => {}
        }

        self.work_list.push(WorkItem::Env(env));
        self.work_list.push(WorkItem::Cont(cont));

        // Top-level bindings and builtins live in the global env. Root it
        // directly: a restored or idle machine's env need not chain to it.
        self.work_list
            .push(WorkItem::Env(interpreter.envs.global()));

        for fiber in fibers {
            match &fiber.control {
                Control::Value(v) | Control::Returning(v) | Control::Halted(v) => {
                    self.work_list.push(WorkItem::Value(*v));
                }
                Control::Suspend { args, .. } => {
                    for arg in args {
                        self.work_list.push(WorkItem::Value(*arg));
                    }
                }
                Control::Expr(_) | Control::Stmt(_) => {}
            }

            self.work_list.push(WorkItem::Env(fiber.env));
            self.work_list.push(WorkItem::Cont(fiber.cont));

            // A completed fiber's result (until joined) and a blocked fiber's
            // effect args live only in its status.
            match &fiber.status {
                FiberStatus::Completed(value) => {
                    self.work_list.push(WorkItem::Value(*value));
                }
                FiberStatus::Blocked { args, .. } => {
                    for arg in args {
                        self.work_list.push(WorkItem::Value(*arg));
                    }
                }
                FiberStatus::BlockedOnHost { effect, .. } => {
                    // The effect name lives only in the status while the
                    // fiber waits for the host; without this root a GC could
                    // sweep it before the host reads the call. `args` is
                    // already `HostValue` here (converted at block time), a
                    // self-contained tree owning its own Strings — it holds
                    // no arena ids, so there is nothing else to root.
                    self.work_list
                        .push(WorkItem::Value(JSValue::String(*effect)));
                }
                FiberStatus::Ready | FiberStatus::Running | FiberStatus::Failed(_) => {}
            }
        }

        while let Some(item) = self.work_list.pop() {
            match item {
                WorkItem::Value(value) => self.trace_value(value, interpreter),
                WorkItem::Env(env) => self.trace_env(env, interpreter),
                WorkItem::Cont(cont) => self.trace_cont(cont, interpreter),
            }
        }
    }

    fn sweep(&mut self, interpreter: &mut CEKH) {
        interpreter.objects.sweep();
        interpreter.envs.sweep();
        interpreter.conts.sweep();
        interpreter.handlers.sweep();
        interpreter.strings.sweep();
    }

    fn trace_value(&mut self, value: JSValue, interpreter: &mut CEKH) {
        match value {
            JSValue::String(str_id) => {
                self.mark_string(str_id, interpreter);
            }
            JSValue::Object(obj_id)
            | JSValue::Array(obj_id)
            | JSValue::Tuple(obj_id)
            | JSValue::Struct(obj_id)
            | JSValue::Enum(obj_id)
            | JSValue::Map(obj_id)
            | JSValue::Function(obj_id) => {
                self.trace_object(obj_id, interpreter);
            }
            JSValue::Handler(handler_id) => {
                self.trace_handler(handler_id, interpreter);
            }
            JSValue::Continuation(cont_id, env_id, handler) => {
                self.work_list.push(WorkItem::Env(env_id));
                self.work_list.push(WorkItem::Cont(cont_id));
                self.work_list.push(WorkItem::Cont(handler));
            }
            JSValue::Unit
            | JSValue::Bool(_)
            | JSValue::Int(_)
            | JSValue::Float(_)
            | JSValue::Native(_) => {}
        }
    }

    fn trace_env(&mut self, env_id: EnvId, interpreter: &mut CEKH) {
        if interpreter.envs.is_marked(env_id) {
            return;
        }

        interpreter.envs.mark(env_id);
        let Some(env) = interpreter.envs.get(env_id) else {
            return;
        };
        self.live_cost +=
            crate::heap::ENV_BASE + crate::heap::PER_ENTRY * env.iter_bindings().count() as u64;
        if let Some(parent) = env.parent() {
            self.work_list.push(WorkItem::Env(parent));
        }

        for (name, value) in env.iter_bindings() {
            self.work_list.push(WorkItem::Value(JSValue::String(name)));
            self.work_list.push(WorkItem::Value(value));
        }
    }

    fn trace_cont(&mut self, cont_id: ContId, interpreter: &mut CEKH) {
        if interpreter.conts.is_marked(cont_id) {
            return;
        }
        interpreter.conts.mark(cont_id);
        self.live_cost += crate::heap::CONT_BASE;

        let Some(kont) = interpreter.conts.get(cont_id).cloned() else {
            return;
        };

        use crate::cont::{Callee, Kont};
        match kont {
            Kont::Halt => {}

            Kont::UnaryK { k, .. } => {
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::BinaryLeftK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::BinaryRightK { left, k, .. } => {
                self.work_list.push(WorkItem::Value(left));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AndK { env, k, .. }
            | Kont::OrK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::MemberK { k, .. } => {
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::IndexObjK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::IndexKeyK { obj, k } => {
                self.work_list.push(WorkItem::Value(obj));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AssignVarK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AssignMemberObjK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AssignMemberValK { obj, k, .. } => {
                self.work_list.push(WorkItem::Value(obj));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AssignIndexObjK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AssignIndexKeyK { obj, env, k, .. } => {
                self.work_list.push(WorkItem::Value(obj));
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::AssignIndexValK { obj, key, k } => {
                self.work_list.push(WorkItem::Value(obj));
                self.work_list.push(WorkItem::Value(key));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::IfK { env, k, .. }
            | Kont::WhileK { env, k, .. }
            | Kont::WhileBodyK { env, k, .. }
            | Kont::ForInK { env, k, .. }
            | Kont::RangeStartK { env, k, .. }
            | Kont::RangeEndK { env, k, .. }
            | Kont::RangeBodyK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::ForInBodyK { array, env, k, .. } => {
                self.work_list.push(WorkItem::Value(JSValue::Array(array)));
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::CalleeK { env, k, .. } | Kont::ReceiverK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::ArgsK {
                callee,
                done,
                env,
                k,
                ..
            } => {
                match callee {
                    Callee::Value(value)
                    | Callee::Method {
                        receiver: value, ..
                    } => self.work_list.push(WorkItem::Value(value)),
                    Callee::Variant(_) | Callee::NewMap => {}
                }
                self.live_cost += crate::heap::PER_ENTRY * done.len() as u64;
                for v in done {
                    self.work_list.push(WorkItem::Value(v));
                }
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::ReturnK { env, k } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::ReturnExprK { k } => {
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::SequenceK { done, env, k, .. } | Kont::StructK { done, env, k, .. } => {
                self.live_cost += crate::heap::PER_ENTRY * done.len() as u64;
                for v in done {
                    self.work_list.push(WorkItem::Value(v));
                }
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::ObjectK { done, env, k, .. } => {
                self.live_cost += crate::heap::PER_ENTRY * done.len() as u64;
                for (key, v) in done {
                    self.work_list.push(WorkItem::Value(JSValue::String(key)));
                    self.work_list.push(WorkItem::Value(v));
                }
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::LetK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::BlockK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::MatchK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::GuardK {
                scrutinee,
                match_env,
                env,
                k,
                ..
            } => {
                self.work_list.push(WorkItem::Value(scrutinee));
                self.work_list.push(WorkItem::Env(match_env));
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::HandlerK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::PerformArgsK { done, env, k, .. } => {
                self.live_cost += crate::heap::PER_ENTRY * done.len() as u64;
                for v in done {
                    self.work_list.push(WorkItem::Value(v));
                }
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }

            Kont::HandleWithK { env, k, .. } => {
                self.work_list.push(WorkItem::Env(env));
                self.work_list.push(WorkItem::Cont(k));
            }
        }
    }

    fn trace_object(&mut self, obj_id: ObjId, interpreter: &mut CEKH) {
        if interpreter.objects.is_marked(obj_id.into_arena_id()) {
            return;
        }
        interpreter.objects.mark(obj_id.into_arena_id());

        let Some(obj) = interpreter.objects.get(obj_id.into_arena_id()) else {
            return;
        };

        // Collect values to trace (to avoid borrow issues)
        let prop_values: Vec<JSValue> = obj.properties.values().map(|p| p.value).collect();
        let prop_keys: Vec<StrId> = obj.properties.keys().copied().collect();
        let prototype = obj.prototype;

        self.live_cost +=
            crate::heap::OBJECT_BASE + crate::heap::PER_ENTRY * obj.properties.len() as u64;

        use crate::object::ObjectKind;
        self.live_cost += match &obj.kind {
            ObjectKind::Array(arr) => crate::heap::PER_ENTRY * arr.elements.len() as u64,
            ObjectKind::Tuple(elements) => crate::heap::PER_ENTRY * elements.len() as u64,
            ObjectKind::Struct(data) => crate::heap::PER_ENTRY * data.fields.len() as u64,
            ObjectKind::Enum(data) => crate::heap::PER_ENTRY * data.payload.len() as u64,
            ObjectKind::Map(data) => 2 * crate::heap::PER_ENTRY * data.len() as u64,
            ObjectKind::BoundFunction(b) => crate::heap::PER_ENTRY * b.bound_args.len() as u64,
            _ => 0,
        };
        let kind_data: Vec<WorkItem> = match &obj.kind {
            ObjectKind::Ordinary => vec![],
            ObjectKind::Array(arr) => arr.elements.iter().map(|v| WorkItem::Value(*v)).collect(),
            ObjectKind::Tuple(elements) => elements.iter().map(|v| WorkItem::Value(*v)).collect(),
            ObjectKind::Struct(data) => data.fields.iter().map(|v| WorkItem::Value(*v)).collect(),
            ObjectKind::Enum(data) => data.payload.iter().map(|v| WorkItem::Value(*v)).collect(),
            ObjectKind::Map(data) => data
                .iter()
                .flat_map(|(key, value)| [key.value(), value])
                .map(WorkItem::Value)
                .collect(),
            ObjectKind::Function(func) => {
                vec![WorkItem::Env(func.env)]
            }
            ObjectKind::BoundFunction(bound) => {
                let mut items = vec![
                    WorkItem::Value(JSValue::Function(bound.target)),
                    WorkItem::Value(bound.this_arg),
                ];
                for arg in &bound.bound_args {
                    items.push(WorkItem::Value(*arg));
                }
                items
            }
        };

        // Now push to worklist (no more borrow on interpreter)
        for v in prop_values {
            self.work_list.push(WorkItem::Value(v));
        }
        for k in prop_keys {
            self.work_list.push(WorkItem::Value(JSValue::String(k)));
        }
        if let Some(proto) = prototype {
            self.work_list.push(WorkItem::Value(JSValue::Object(proto)));
        }
        for item in kind_data {
            self.work_list.push(item);
        }
    }

    fn trace_handler(&mut self, handler_id: HandlerId, interpreter: &mut CEKH) {
        if interpreter.handlers.is_marked(handler_id) {
            return;
        }
        interpreter.handlers.mark(handler_id);
        self.live_cost += crate::heap::HANDLER_BASE;

        let Some(handler) = interpreter.handlers.get(handler_id) else {
            return;
        };
        let env = handler.env;

        self.work_list.push(WorkItem::Env(env));
    }

    fn mark_string(&mut self, str_id: StrId, interpreter: &mut CEKH) {
        if interpreter.strings.is_marked(str_id) || interpreter.strings.is_free(str_id) {
            return;
        }
        interpreter.strings.mark(str_id);
        if str_id.0 >= interpreter.strings.pinned_len() {
            if let Some(s) = interpreter.strings.get(str_id) {
                self.live_cost += crate::heap::STRING_BASE + s.len() as u64;
            }
        }
    }
}

impl Default for GC {
    fn default() -> Self {
        Self::new()
    }
}
