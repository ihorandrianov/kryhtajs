use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::Kont;
use crate::arity::Arity;
use crate::ast::AstArena;
use crate::cekh::{CEKH, Control};
use crate::cont::ContId;
use crate::env::EnvId;
use crate::error::{FaultKind, JSError, Result};
use crate::fuel::{MeterId, Meters};
use crate::gc::GC;
use crate::host::{CallId, HostValue, PendingCall, RunOutcome, check_answer};
use crate::object::{FunctionData, ObjectKind};
use crate::parser::{ParsedProgram, Parser};
use crate::replay::{LogEvent, LogHeader, LogMode, LogWriter, not_logged};
use crate::storage::StorageRef;
use crate::string_pool::{StrId, StringPool};
use crate::type_table::prelude;
use crate::typecheck::diagnostics::{Diagnostic, Rejection};
use crate::typecheck::{Checked, Session};
use crate::value::JSValue;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct FiberId(pub u32);

impl FiberId {
    /// The fiber that runs the program itself.
    pub(crate) const ROOT: Self = Self(0);
}

#[derive(Debug, Clone)]
pub enum FiberStatus {
    Ready,
    Running,
    /// Never constructed anywhere; kept because snapshot tag 2 encodes it —
    /// removing the variant would orphan the tag in the v2 wire format.
    Blocked { effect: StrId, args: Vec<JSValue> },
    BlockedOnHost { effect: StrId, args: Vec<HostValue> },
    Completed(JSValue),
    Failed(JSError),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuiltinEffect {
    Print,
    Fork,
    ForkWith,
    Join,
    Gc,
    Snapshot,
}

impl BuiltinEffect {
    pub const ALL: [BuiltinEffect; 6] = [
        BuiltinEffect::Print,
        BuiltinEffect::Fork,
        BuiltinEffect::ForkWith,
        BuiltinEffect::Join,
        BuiltinEffect::Gc,
        BuiltinEffect::Snapshot,
    ];

    pub fn name(self) -> &'static str {
        match self {
            BuiltinEffect::Print => "Print",
            BuiltinEffect::Fork => "Fork",
            BuiltinEffect::ForkWith => "ForkWith",
            BuiltinEffect::Join => "Join",
            BuiltinEffect::Gc => "Gc",
            BuiltinEffect::Snapshot => "Snapshot",
        }
    }

    pub(crate) fn arity(self) -> Arity {
        match self {
            BuiltinEffect::Print => Arity::Variadic,
            BuiltinEffect::ForkWith => Arity::Exactly(2),
            BuiltinEffect::Fork | BuiltinEffect::Join | BuiltinEffect::Snapshot => {
                Arity::Exactly(1)
            }
            BuiltinEffect::Gc => Arity::Exactly(0),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum EffectKind {
    Builtin(BuiltinEffect),
    Host,
}

#[derive(Debug, Clone)]
pub struct Fiber {
    pub id: FiberId,

    pub control: Control,
    pub cont: ContId,
    pub env: EnvId,

    pub status: FiberStatus,

    pub meter: MeterId,
}

#[derive(Debug, Clone)]
pub enum Outcome {
    Done(JSValue),
    Suspended { effect: StrId, args: Vec<JSValue> },
    /// Slice allowance exhausted mid-fiber; interpreter state is intact
    /// and the fiber can be re-entered.
    Preempted,
    /// The heap estimate crossed the limit; state is intact, parked
    /// between steps. The scheduler forces a GC and decides.
    MemoryPressure,
}

#[derive(Debug, Clone)]
pub enum EffectResult {
    Resume,
    Block,
    Spawned(FiberId),
}

/// Which host effects a run can perform.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum HostEffects {
    None,
    Granted,
}

/// A program that passed every check, with the state that the runtime has once
/// it starts.
pub(crate) struct AcceptedProgram {
    strings: StringPool,
    ast: AstArena,
    session: Session,
}

fn rejected(source: &str, diagnostics: Vec<Diagnostic>) -> JSError {
    JSError::Rejected(Box::new(Rejection::new(source, diagnostics)))
}

/// Asks one runtime for a pause, also from another thread. A runtime restored from
/// it has its own handle. A request ends when the run stops, for whatever reason.
#[derive(Debug, Clone)]
pub struct PauseHandle(Arc<AtomicBool>);

impl PauseHandle {
    pub(crate) fn new() -> Self {
        Self(Arc::new(AtomicBool::new(false)))
    }

    pub fn request(&self) {
        self.0.store(true, Ordering::Relaxed);
    }

    fn is_requested(&self) -> bool {
        self.0.load(Ordering::Relaxed)
    }

    fn clear(&self) {
        self.0.store(false, Ordering::Relaxed);
    }
}

/// What `Snapshot!` does with the file it makes. The running program
/// sees `Saved` either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgramSnapshots {
    #[default]
    Store,
    /// Write nothing, for a host that keeps the run durable itself.
    Ignore,
}

pub struct Runtime {
    pub interpreter: CEKH,
    pub fibers: Vec<Fiber>,
    pub ready_queue: VecDeque<FiberId>,
    pub current: Option<FiberId>,
    pub(crate) next_fiber_id: u32,
    pub(crate) join_waiters: HashMap<FiberId, Vec<FiberId>>,
    pub(crate) gc: GC,
    /// Session AST — grows across `eval` calls so function bodies from
    /// earlier evals stay resolvable.
    pub(crate) ast: AstArena,
    /// Which effect names are handleable by the runtime itself (builtins)
    /// or granted to cross the host boundary.
    pub(crate) effects: HashMap<StrId, EffectKind>,
    /// Replay-log state. Off by default; see src/replay.rs.
    pub(crate) log: LogMode,
    /// Backend for Snapshot! checkpoints, host checkpoints, and replay logs.
    /// It is host configuration and is deliberately not serialized.
    pub(crate) storage: StorageRef,
    /// Host configuration like `storage`, and not serialized either.
    pub(crate) program_snapshots: ProgramSnapshots,
    pub(crate) meters: Meters,
    /// Slice quantum: max steps per scheduler slice. Always on.
    pub(crate) quantum: u64,
    /// Execution index: total steps across the whole run. Deterministic.
    pub(crate) steps_total: u64,
    pub(crate) pause: PauseHandle,
    /// The run stopped for a pause and only `resume_paused` goes on.
    pub(crate) paused: bool,
}

impl Runtime {
    /// The builtin effect names every runtime understands out of the box.
    pub(crate) fn builtin_effects(strings: &mut StringPool) -> HashMap<StrId, EffectKind> {
        BuiltinEffect::ALL
            .into_iter()
            .map(|effect| (strings.intern(effect.name()), EffectKind::Builtin(effect)))
            .collect()
    }

    pub fn new() -> Self {
        Self::with_storage(crate::storage::default_storage())
    }

    /// Create a runtime whose snapshots and replay logs use `storage`.
    pub fn with_storage(storage: StorageRef) -> Self {
        let mut interpreter = CEKH::new();
        let effects = Self::builtin_effects(&mut interpreter.strings);
        Self {
            interpreter,
            fibers: Vec::new(),
            ready_queue: VecDeque::new(),
            current: None,
            next_fiber_id: 0,
            join_waiters: HashMap::new(),
            gc: GC::new(),
            ast: AstArena::new(),
            effects,
            log: LogMode::Off,
            storage,
            program_snapshots: ProgramSnapshots::default(),
            meters: Meters::new(),
            quantum: crate::fuel::DEFAULT_QUANTUM,
            steps_total: 0,
            pause: PauseHandle::new(),
            paused: false,
        }
    }

    /// Grant the script permission to perform `name` as a host effect.
    /// A program that needs an ungranted one does not start. Grants are
    /// frozen once a recorded or replaying run starts: the log header is
    /// the single source of truth for what the run was allowed to do.
    pub fn grant(&mut self, name: &str) -> Result<()> {
        if matches!(self.log, LogMode::Recording(_) | LogMode::Replaying) {
            return Err(JSError::Message(
                "grant: grants are frozen once a recorded run starts".to_string(),
            ));
        }
        let id = self.interpreter.strings.intern(name);
        if let Some(EffectKind::Builtin(_)) = self.effects.get(&id) {
            return Err(JSError::Message(format!(
                "grant: `{name}` is a built-in effect, which needs no grant"
            )));
        }
        self.effects.insert(id, EffectKind::Host);
        Ok(())
    }

    /// Set the root fuel budget (None = unlimited). Fresh runtimes only:
    /// the budget is part of a run's identity, so it cannot change once
    /// fibers exist, and it is frozen while a log is recording/replaying
    /// (the log header is the source of truth for the recorded config).
    /// The budget is spent, not reset: a later run on the same runtime
    /// starts from whatever the root meter has left, and fuel carved for
    /// never-joined children is forfeited.
    pub fn set_fuel(&mut self, budget: Option<u64>) -> Result<()> {
        if matches!(self.log, LogMode::Recording(_) | LogMode::Replaying) {
            return Err(JSError::Message(
                "set_fuel: fuel config is frozen while a log is recording or replaying"
                    .to_string(),
            ));
        }
        if self.next_fiber_id != 0 || !self.fibers.is_empty() {
            return Err(JSError::Message(
                "set_fuel: requires a fresh runtime (budget is part of the run's identity)"
                    .to_string(),
            ));
        }
        self.meters.set_root_budget(budget);
        Ok(())
    }

    /// Set the memory limit in logical bytes (None = unlimited). Same
    /// freeze rules as set_fuel: fresh runtimes only, and frozen while a
    /// log is recording or replaying (the header is the source of truth).
    pub fn set_memory_limit(&mut self, limit: Option<u64>) -> Result<()> {
        if matches!(self.log, LogMode::Recording(_) | LogMode::Replaying) {
            return Err(JSError::Message(
                "set_memory_limit: memory config is frozen while a log is recording or replaying"
                    .to_string(),
            ));
        }
        if self.next_fiber_id != 0 || !self.fibers.is_empty() {
            return Err(JSError::Message(
                "set_memory_limit: requires a fresh runtime (the limit is part of the run's identity)"
                    .to_string(),
            ));
        }
        self.interpreter.heap.limit = limit;
        Ok(())
    }

    /// Raise the limit after an OutOfMemory pause. Only valid in that
    /// state (derivable from meter state alone, so it survives
    /// snapshot/restore), and only upward — memory cannot be silently
    /// re-budgeted mid-run. (Recording appends a MemoryRaise event —
    /// added in the replay task.)
    pub fn raise_memory_limit(&mut self, new_limit: u64) -> Result<()> {
        if matches!(self.log, LogMode::Replaying) {
            return Err(JSError::Message(
                "raise_memory_limit: runtime is replaying; raises come from the log".to_string(),
            ));
        }
        self.refuse_if_paused("raise_memory_limit", "use resume_paused first")?;
        self.refuse_if_failed("raise_memory_limit")?;
        let Some(current) = self.interpreter.heap.limit else {
            return Err(JSError::Message(
                "raise_memory_limit: no memory limit is set".to_string(),
            ));
        };
        let counters = self.interpreter.heap_counters();
        if self.interpreter.heap.estimate(&counters) <= current {
            return Err(JSError::Message(
                "raise_memory_limit: runtime is not out of memory".to_string(),
            ));
        }
        if new_limit <= current {
            return Err(JSError::Message(format!(
                "raise_memory_limit: new limit {new_limit} must exceed the current limit {current}"
            )));
        }
        // Write-ahead like add_fuel: the MemoryRaise record hits disk
        // before the limit changes, so the log never lags the runtime.
        if matches!(self.log, LogMode::Recording(_)) {
            let steps = self.steps_total;
            let event = LogEvent::MemoryRaise { new_limit };
            if let LogMode::Recording(w) = &mut self.log {
                w.append(&event, steps)?;
            }
        }
        self.interpreter.heap.limit = Some(new_limit);
        Ok(())
    }

    /// Whether `Snapshot!` writes to the storage. Neither the steps, the memory
    /// accounting nor the log depend on it, so it can change at any time.
    ///
    /// No snapshot or log contains it. Every restored runtime starts with
    /// `Store`, also one from `load_recorded` or `resume_from_log`, so set it
    /// again or the program can write files. `resume_from_log` can already run the
    /// program past the end of the log before it returns, and does that with
    /// `Store`.
    pub fn set_program_snapshots(&mut self, mode: ProgramSnapshots) {
        self.program_snapshots = mode;
    }

    /// Set the slice quantum. Same freeze rules as set_fuel: the quantum
    /// determines fiber interleaving, hence replay identity.
    pub fn set_quantum(&mut self, quantum: u64) -> Result<()> {
        if quantum == 0 {
            return Err(JSError::Message(
                "set_quantum: quantum must be at least 1".to_string(),
            ));
        }
        if matches!(self.log, LogMode::Recording(_) | LogMode::Replaying) {
            return Err(JSError::Message(
                "set_quantum: fuel config is frozen while a log is recording or replaying"
                    .to_string(),
            ));
        }
        if self.next_fiber_id != 0 || !self.fibers.is_empty() {
            return Err(JSError::Message(
                "set_quantum: requires a fresh runtime".to_string(),
            ));
        }
        self.quantum = quantum;
        Ok(())
    }

    /// Top up the root meter after an OutOfFuel pause. Refusing any other
    /// state keeps the API honest: fuel cannot be silently topped up
    /// mid-run, and the check is derivable from meter state alone, so it
    /// survives snapshot/restore. (Recording appends a Refuel event —
    /// added in the replay task.)
    pub fn add_fuel(&mut self, amount: u64) -> Result<()> {
        if matches!(self.log, LogMode::Replaying) {
            return Err(JSError::Message(
                "add_fuel: runtime is replaying; refuels come from the log".to_string(),
            ));
        }
        self.refuse_if_paused("add_fuel", "use resume_paused first")?;
        self.refuse_if_failed("add_fuel")?;
        if self.meters.remaining(Meters::ROOT) != Some(0) {
            return Err(JSError::Message(
                "add_fuel: runtime is not out of fuel".to_string(),
            ));
        }
        // Write-ahead like resume_with: the Refuel record hits disk before
        // the meter is topped up, so the log never lags the runtime.
        if matches!(self.log, LogMode::Recording(_)) {
            let steps = self.steps_total;
            let event = LogEvent::Refuel { amount };
            if let LogMode::Recording(w) = &mut self.log {
                w.append(&event, steps)?;
            }
        }
        self.meters.add(Meters::ROOT, amount);
        Ok(())
    }

    /// Host-granted effect names, sorted so the log header is byte-stable
    /// regardless of HashMap iteration order.
    pub(crate) fn granted_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .effects
            .iter()
            .filter(|(_, kind)| matches!(kind, EffectKind::Host))
            .map(|(id, _)| self.interpreter.strings.get(*id).unwrap_or("").to_string())
            .collect();
        names.sort();
        names
    }

    /// Reconstruct a runtime from bytes produced by `snapshot::write_runtime`.
    pub fn from_snapshot(bytes: &[u8]) -> Result<Runtime> {
        crate::snapshot::read_runtime(bytes)
    }

    /// Reconstruct a runtime from snapshot bytes and attach host-provided
    /// storage for subsequent Snapshot! effects and replay logs.
    pub fn from_snapshot_with_storage(bytes: &[u8], storage: StorageRef) -> Result<Runtime> {
        let mut runtime = crate::snapshot::read_runtime(bytes)?;
        runtime.storage = storage;
        Ok(runtime)
    }

    /// Load a snapshot from `storage` and keep using that backend after
    /// restoration. `key` is an opaque backend key, not necessarily a path.
    ///
    /// The restored runtime writes no log, also if the run was recorded. Use
    /// `load_recorded` to go on with its log.
    pub fn load_snapshot(storage: StorageRef, key: &str) -> Result<Runtime> {
        let bytes = Self::stored_snapshot(&storage, key)?;
        Self::from_snapshot_with_storage(&bytes, storage)
    }

    pub(crate) fn stored_snapshot(storage: &StorageRef, key: &str) -> Result<Vec<u8>> {
        storage.get(key).map_err(|e| {
            JSError::Message(format!("snapshot: cannot read storage key '{key}': {e}"))
        })
    }

    /// Host-triggered checkpoint. Callable between runs — typically after
    /// a run returned `Pending` — when `self.ast` holds the session AST.
    /// If the run is being recorded, `load_recorded` can go on with its log.
    pub fn snapshot(&mut self, key: &str) -> Result<()> {
        let position = match &self.log {
            LogMode::Recording(writer) => Some(writer.position()),
            LogMode::Off | LogMode::Armed { .. } | LogMode::Replaying => None,
        };
        let bytes = crate::snapshot::write_snapshot(self, &self.ready_queue, position);
        self.storage.put(key, &bytes).map_err(|e| {
            JSError::Message(format!("Snapshot: cannot store key '{key}': {e}"))
        })
    }

    /// What the next program can use: the declarations of the programs so far and
    /// the bindings that they made.
    pub fn session(&self) -> Session {
        let mut session = self.interpreter.session.clone();
        // The last program may have ended before it made all of its bindings.
        session.keep_globals(self.interpreter.envs.top_level_depth());
        session
    }

    /// Checks `source` against what the programs so far declared, without
    /// running it. Answers the warnings. The host effects that the program needs
    /// are no error here, because they depend on how it is run.
    pub fn check(&self, source: &str) -> Result<Vec<Diagnostic>> {
        Ok(self.checked(source)?.1.warnings)
    }

    /// Checks `source` and runs it. Later programs see its declarations and its
    /// top-level bindings. A program that is refused changes nothing.
    ///
    /// The whole program must stay inside the language. Use `eval_hosted` for one
    /// that needs a host effect.
    pub fn eval(&mut self, source: &str) -> Result<JSValue> {
        if !matches!(self.log, LogMode::Off) {
            return Err(JSError::Message(
                "eval: a recorded run must start via eval_hosted".to_string(),
            ));
        }
        let program = self.accept(source, HostEffects::None)?;
        match self.start(program)? {
            RunOutcome::Done(v) => Ok(v),
            RunOutcome::Pending(_) => Err(JSError::InternalError(
                "a program without a host effect waits for the host",
            )),
            RunOutcome::OutOfFuel { spent } => Err(JSError::Message(format!(
                "run out of fuel after {spent} steps; use eval_hosted and add_fuel to resume"
            ))),
            RunOutcome::OutOfMemory { live, limit } => Err(JSError::Message(format!(
                "run out of memory: {live} live logical bytes exceeds limit {limit}; use eval_hosted and raise_memory_limit to resume"
            ))),
            RunOutcome::Paused => Err(JSError::Message(
                "run paused; use eval_hosted and resume_paused to resume".to_string(),
            )),
        }
    }

    fn checked(&self, source: &str) -> Result<(ParsedProgram, Checked)> {
        let program =
            Parser::with_state(source, self.interpreter.strings.clone(), self.ast.clone())?
                .parse_program()?;
        let checked = self
            .session()
            .into_checked(&program)
            .map_err(|errors| rejected(source, errors))?;
        Ok((program, checked))
    }

    /// The only way to a program that can run.
    pub(crate) fn accept(&self, source: &str, effects: HostEffects) -> Result<AcceptedProgram> {
        let (program, checked) = self.checked(source)?;
        let ungranted = checked.ungranted(&program.strings, |name| match effects {
            HostEffects::None => false,
            HostEffects::Granted => self.effects.get(&name) == Some(&EffectKind::Host),
        });
        if !ungranted.is_empty() {
            return Err(rejected(source, ungranted));
        }
        Ok(AcceptedProgram {
            strings: program.strings,
            ast: program.arena,
            session: checked.session,
        })
    }

    /// Runs a program that `accept` made for this runtime as it is now.
    pub(crate) fn start(&mut self, program: AcceptedProgram) -> Result<RunOutcome> {
        self.interpreter.strings = program.strings;
        self.interpreter.session = program.session;
        self.ast = program.ast;
        let ast = std::mem::take(&mut self.ast);
        let result = self.run_from_start(&ast);
        self.ast = ast;
        debug_assert!(
            !matches!(result, Ok(RunOutcome::Done(_)))
                || self.interpreter.envs.top_level_depth() == self.interpreter.session.depth(),
            "the machine makes the frames that the checker counted"
        );
        result
    }

    /// Runs a program that the checker may refuse. A crafted snapshot can put the
    /// machine in the same states, so its own guards need tests.
    #[cfg(test)]
    pub(crate) fn eval_unchecked(&mut self, source: &str) -> Result<RunOutcome> {
        let program =
            Parser::with_state(source, self.interpreter.strings.clone(), self.ast.clone())?
                .parse_program()?;
        self.interpreter.session = self.interpreter.session.clone().declaring(&program);
        self.interpreter.strings = program.strings;
        self.ast = AstArena::new();
        let result = self.run_from_start(&program.arena);
        self.ast = program.arena;
        result
    }

    fn run_from_start(&mut self, ast: &AstArena) -> Result<RunOutcome> {
        // Parse has committed by the time any run starts: everything
        // interned so far (builtins, effect names, AST identifiers and
        // literals) is permanent. The AST is not traced by GC.
        self.interpreter.strings.pin_all();
        self.interpreter.fresh_exec_setup(ast)?;

        // Each run is a fresh top-level execution: fibers from a previous
        // run are dead (completed, failed, or abandoned blocked waiters).
        self.fibers.clear();
        self.ready_queue.clear();
        self.join_waiters.clear();
        self.current = None;
        self.paused = false;

        // Reset the meter arena and step index for this run, but preserve
        // whatever root budget was configured — a fresh run should not
        // silently regain unlimited fuel just because it's a new run.
        let root_budget = self.meters.remaining(Meters::ROOT);
        self.meters = Meters::new();
        self.meters.set_root_budget(root_budget);
        self.steps_total = 0;

        let root_fiber = Fiber {
            id: FiberId::ROOT,
            control: self.interpreter.control.clone(),
            cont: self.interpreter.cont,
            env: self.interpreter.env,
            status: FiberStatus::Ready,
            meter: Meters::ROOT,
        };

        self.fibers.push(root_fiber);
        self.ready_queue.push_back(FiberId::ROOT);
        // Never an id of an earlier run: the program can still hold it, and
        // then it would join a fiber of another type.
        self.next_fiber_id = self.next_fiber_id.max(1);

        let result = self.run_scheduler(ast);
        self.finish_run(result)
    }

    /// Continue a runtime restored from a snapshot: enter the scheduler
    /// without the per-run reset, re-surfacing any still-pending host calls.
    pub fn run_resumed(&mut self) -> Result<RunOutcome> {
        self.run_hosted_continue()
    }

    /// Re-enter the scheduler after `resume_with` — no per-run reset,
    /// mirroring `run_resumed`.
    pub fn run_hosted_continue(&mut self) -> Result<RunOutcome> {
        if matches!(self.log, LogMode::Replaying) {
            return Err(JSError::Message(
                "run_hosted_continue: runtime is replaying".to_string(),
            ));
        }
        self.refuse_if_paused("run_hosted_continue", "use resume_paused")?;
        let steps = self.steps_total;
        let failed = self.root_error().is_some();
        if let LogMode::Recording(w) = &mut self.log {
            if !w.sealed && !failed {
                w.append(&LogEvent::Continue, steps)?;
            }
        }
        self.continue_scheduler()
    }

    pub fn pause_handle(&self) -> PauseHandle {
        self.pause.clone()
    }

    pub fn is_paused(&self) -> bool {
        self.paused
    }

    /// Goes on after `Paused`. Not in the log.
    pub fn resume_paused(&mut self) -> Result<RunOutcome> {
        if !self.paused {
            return Err(JSError::Message(
                "resume_paused: the run is not paused".to_string(),
            ));
        }
        self.paused = false;
        self.continue_scheduler()
    }

    /// A pause is not in the log. An event logged during one would be at a point
    /// where a replay does not stop.
    fn refuse_if_paused(&self, operation: &str, instead: &str) -> Result<()> {
        if self.paused {
            return Err(JSError::Message(format!(
                "{operation}: the run is paused; {instead}"
            )));
        }
        Ok(())
    }

    /// The other fibers ended with the root, so a replay takes nothing after that.
    fn refuse_if_failed(&self, operation: &str) -> Result<()> {
        if let Some(error) = self.root_error() {
            return Err(JSError::Message(format!(
                "{operation}: the program has failed: {error}"
            )));
        }
        Ok(())
    }

    pub(crate) fn continue_scheduler(&mut self) -> Result<RunOutcome> {
        let ast = std::mem::take(&mut self.ast);
        let result = self.run_scheduler(&ast);
        self.ast = ast;
        self.finish_run(result)
    }

    /// Seal a recorded run that completed or crashed with a Done or Failed
    /// event (once). The result is recorded when it's plain data; code values
    /// record as None.
    pub(crate) fn finish_run(&mut self, result: Result<RunOutcome>) -> Result<RunOutcome> {
        if !matches!(&self.log, LogMode::Recording(w) if !w.sealed) {
            return result;
        }
        let event = match (&result, self.crash()) {
            (Ok(RunOutcome::Done(v)), _) => LogEvent::Done {
                result: crate::host::to_host_value(&self.interpreter, *v).ok(),
            },
            (Err(_), Some(error)) => LogEvent::Failed {
                kind: error.fault_kind(),
                message: error.to_string(),
            },
            _ => return result,
        };
        let steps = self.steps_total;
        if let LogMode::Recording(w) = &mut self.log {
            w.append(&event, steps)
                .map_err(|error| not_logged(&result, error))?;
            w.sealed = true;
        }
        result
    }

    /// Checks `source` and runs it until it ends, waits for the host or is out of
    /// fuel or memory. A program that is refused changes nothing.
    pub fn eval_hosted(&mut self, source: &str) -> Result<RunOutcome> {
        if matches!(self.log, LogMode::Recording(_) | LogMode::Replaying) {
            return Err(JSError::Message(
                "eval_hosted: a recorded or replaying run is already active on this runtime"
                    .to_string(),
            ));
        }
        let program = self.accept(source, HostEffects::Granted)?;

        if let LogMode::Armed { key } = &self.log {
            let header = LogHeader {
                source: source.to_string(),
                grants: self.granted_names(),
                fuel: self.meters.remaining(Meters::ROOT),
                quantum: self.quantum,
                memory: self.interpreter.heap.limit,
            };
            let writer = LogWriter::create(self.storage.clone(), key, &header)?;
            self.log = LogMode::Recording(writer);
        }

        self.start(program)
    }

    /// Deliver a host answer to a suspended `perform` and mark its fiber
    /// ready. Derived fresh from fiber state each call rather than stored,
    /// since fiber state is already the single source of truth for what's
    /// pending (see `waiting`).
    pub fn resume_with(&mut self, id: CallId, value: HostValue) -> Result<()> {
        if matches!(self.log, LogMode::Replaying) {
            return Err(JSError::Message(
                "resume_with: runtime is replaying; answers come from the log".to_string(),
            ));
        }
        self.refuse_if_paused("resume_with", "answer when it waits for the host")?;
        self.refuse_if_failed("resume_with")?;
        let fiber_id = id.0;
        let Some((effect, args)) = self.pending_call(fiber_id) else {
            return Err(JSError::Message(format!(
                "resume_with: no pending host call for fiber {}",
                fiber_id.0
            )));
        };
        // Before the log has it: a wrong answer in the log would fail every
        // replay.
        check_answer(&self.interpreter, effect, &value)?;
        if matches!(self.log, LogMode::Recording(_)) {
            let event = LogEvent::HostAnswer {
                call_id: fiber_id.0,
                effect: self.interpreter.name_text(effect).to_string(),
                args: args.to_vec(),
                answer: value.clone(),
            };
            let steps = self.steps_total;
            if let LogMode::Recording(w) = &mut self.log {
                // Write-ahead: if the append fails, the answer is NOT
                // applied — the log never lags the runtime.
                w.append(&event, steps)?;
            }
        }
        self.apply_host_answer(fiber_id, &value)
    }

    /// The host effect that `fiber` waits for, and its arguments.
    pub(crate) fn pending_call(&self, fiber: FiberId) -> Option<(StrId, &[HostValue])> {
        self.fibers.iter().find_map(|f| match &f.status {
            FiberStatus::BlockedOnHost { effect, args } if f.id == fiber => {
                Some((*effect, args.as_slice()))
            }
            _ => None,
        })
    }

    /// The answer must have passed `check_answer`.
    pub(crate) fn apply_host_answer(&mut self, fiber_id: FiberId, value: &HostValue) -> Result<()> {
        let v = crate::host::from_host_value(&mut self.interpreter, value)?;
        self.unblock_fiber(fiber_id, v);
        Ok(())
    }

    /// The host calls that have no answer yet. Reads only.
    ///
    /// Pending-call derivation (single source of truth — never stored).
    /// Args were already converted to `HostValue` at block time
    /// (`handle_host_effect`), so this is just a read, not a fallible
    /// conversion — draining can't fail because of what a sibling fiber did
    /// to a shared arg after the block.
    pub fn waiting(&self) -> Vec<PendingCall> {
        let mut calls = Vec::new();
        for fiber in &self.fibers {
            if let FiberStatus::BlockedOnHost { effect, args } = &fiber.status {
                let name = self
                    .interpreter
                    .strings
                    .get(*effect)
                    .unwrap_or("")
                    .to_string();
                calls.push(PendingCall {
                    id: CallId(fiber.id),
                    effect: name,
                    args: args.clone(),
                });
            }
        }
        calls
    }

    /// The error with which the program crashed. A program that failed because the
    /// host could not store its `Snapshot!` did not crash: a replay skips that
    /// write and goes on, so the log cannot say that the run ended there.
    pub fn crash(&self) -> Option<&JSError> {
        self.root_error()
            .filter(|error| error.fault_kind() != FaultKind::HostError)
    }

    fn root_error(&self) -> Option<&JSError> {
        match self.root_status() {
            Some(FiberStatus::Failed(error)) => Some(error),
            _ => None,
        }
    }

    fn root_status(&self) -> Option<&FiberStatus> {
        let root = self.fibers.iter().find(|f| f.id == FiberId::ROOT);
        root.map(|fiber| &fiber.status)
    }

    fn run_scheduler(&mut self, ast: &AstArena) -> Result<RunOutcome> {
        debug_assert!(!self.paused, "only resume_paused goes on after a pause");
        let result = self.run_slices(ast);
        // Whatever stopped the run, an old request must not stop the next one.
        self.pause.clear();
        result
    }

    fn run_slices(&mut self, ast: &AstArena) -> Result<RunOutcome> {
        // Its fault ended the run, and the other fibers with it.
        if let Some(error) = self.root_error() {
            return Err(error.clone());
        }

        loop {
            if self.current.is_none() {
                if self.select_next_fiber().is_none() {
                    let pending = self.waiting();
                    if !pending.is_empty() {
                        return Ok(RunOutcome::Pending(pending));
                    }
                    return match self.root_status() {
                        Some(FiberStatus::Completed(value)) => Ok(RunOutcome::Done(*value)),
                        Some(_) => Err(JSError::InternalError(
                            "the program waits for a fiber that cannot run",
                        )),
                        None => Err(JSError::Message(
                            "there is no program to go on with".to_string(),
                        )),
                    };
                }
            }

            let meter_id = self.current_fiber_meter();
            let allowance = match self.meters.remaining(meter_id) {
                None => self.quantum,
                Some(0) => {
                    if meter_id == Meters::ROOT {
                        // Pause the whole run. The fiber goes back to the
                        // FRONT of the queue so a refueled continue picks
                        // up exactly where the pause happened.
                        self.save_current_fiber_state();
                        let id = self.current.take().expect("selected fiber");
                        self.ready_queue.push_front(id);
                        return Ok(RunOutcome::OutOfFuel {
                            spent: self.steps_total,
                        });
                    }
                    // Carved meter ran dry: the fiber fails, contained
                    // like any child failure; parents see it at Join.
                    self.fail_current_fiber(JSError::fault(FaultKind::OutOfFuel, "out_of_fuel"));
                    self.current = None;
                    continue;
                }
                Some(rem) => self.quantum.min(rem),
            };

            let result = self.run_current_fiber(ast, allowance);
            let spent = self.interpreter.steps_spent;
            self.meters.charge(meter_id, spent);
            self.steps_total += spent;

            match result {
                Ok(Outcome::Done(value)) => {
                    self.complete_current_fiber(value);
                    self.current = None;
                }
                Ok(Outcome::Suspended { effect, args }) => {
                    match self.handle_effect(effect, args, ast) {
                        Ok(EffectResult::Resume) => {}
                        Ok(EffectResult::Block) => {
                            self.current = None;
                        }
                        Ok(EffectResult::Spawned(id)) => {
                            self.interpreter.control =
                                Control::Value(JSValue::Int(i64::from(id.0)));
                        }
                        // Such as a `ForkWith!` for more fuel than there is.
                        Err(err) => self.end_current_fiber(err)?,
                    }
                }
                Ok(Outcome::Preempted) => {
                    self.save_current_fiber_state();
                    let id = self.current.take().expect("preempted without current");
                    self.ready_queue.push_back(id);
                    // The state of the fiber is saved, so nothing else holds a value.
                    if self.gc.should_collect(&self.interpreter) {
                        self.gc
                            .collect(&mut self.interpreter, &self.fibers, &self.effects, &[]);
                    }
                }
                Ok(Outcome::MemoryPressure) => {
                    // Park at the FRONT: if the forced GC frees enough, or
                    // the host raises the limit, execution resumes exactly
                    // where the pressure hit.
                    self.save_current_fiber_state();
                    let id = self.current.take().expect("memory pressure without current");
                    self.ready_queue.push_front(id);
                    self.gc
                        .collect(&mut self.interpreter, &self.fibers, &self.effects, &[]);
                    let counters = self.interpreter.heap_counters();
                    let live = self.interpreter.heap.estimate(&counters);
                    if let Some(limit) = self.interpreter.heap.limit {
                        if live > limit {
                            return Ok(RunOutcome::OutOfMemory { live, limit });
                        }
                    }
                }
                Err(err) => self.end_current_fiber(err)?,
            }

            // Also without a pause: a collection keeps what the saved state of a
            // fiber refers to. If only a pause renewed it, a paused run would hold
            // less memory and take its turns differently.
            if self.current.is_some() {
                self.save_current_fiber_state();
            }

            if self.pause.is_requested() {
                if let Some(id) = self.current.take() {
                    self.ready_queue.push_front(id);
                }
                self.paused = true;
                return Ok(RunOutcome::Paused);
            }
        }
    }

    /// The failure of the root fiber is that of the program. The failure of
    /// another fiber is what its `Join!` answers.
    fn end_current_fiber(&mut self, error: JSError) -> Result<()> {
        let is_root = self.current == Some(FiberId::ROOT);
        self.fail_current_fiber(error.clone());
        self.current = None;
        if is_root { Err(error) } else { Ok(()) }
    }

    fn select_next_fiber(&mut self) -> Option<FiberId> {
        let fiber_id = self.ready_queue.pop_front()?;
        self.current = Some(fiber_id);

        let fiber = self.fibers.iter_mut().find(|f| f.id == fiber_id);

        let fiber = fiber.expect("Current fiber not found in fibers list");

        assert!(
            matches!(fiber.status, FiberStatus::Ready),
            "Selected fiber is not Ready"
        );

        self.interpreter.control = fiber.control.clone();
        self.interpreter.cont = fiber.cont;
        self.interpreter.env = fiber.env;
        fiber.status = FiberStatus::Running;

        Some(fiber_id)
    }

    fn run_current_fiber(&mut self, ast: &AstArena, allowance: u64) -> Result<Outcome> {
        assert!(self.current.is_some(), "No current fiber to run");
        self.interpreter.run(ast, allowance)
    }

    fn current_fiber_meter(&self) -> MeterId {
        let id = self.current.expect("No current fiber");
        self.fibers
            .iter()
            .find(|f| f.id == id)
            .expect("Current fiber not found")
            .meter
    }

    fn complete_current_fiber(&mut self, value: JSValue) {
        assert!(self.current.is_some(), "No current fiber to complete");
        let fiber_id = self.current.unwrap();

        let fiber = self
            .fibers
            .iter_mut()
            .find(|f| f.id == fiber_id)
            .expect("Current fiber should be found");

        fiber.status = FiberStatus::Completed(value);

        if let Some(waiters) = self.join_waiters.remove(&fiber_id) {
            for waiter_id in waiters {
                let result = self.interpreter.new_variant(prelude::OK, vec![value]);
                self.unblock_fiber(waiter_id, result);
            }
            // Result delivered to every joiner — the fiber is consumed.
            self.remove_fiber(fiber_id);
        }
    }

    fn remove_fiber(&mut self, fiber_id: FiberId) {
        if let Some(pos) = self.fibers.iter().position(|f| f.id == fiber_id) {
            let meter = self.fibers[pos].meter;
            // Refund only when no other fiber (any status) still holds
            // this meter: the last consumed holder returns the leftover.
            // Never-joined fibers are never removed, so they forfeit —
            // documented in the spec.
            let shared = self
                .fibers
                .iter()
                .any(|f| f.id != fiber_id && f.meter == meter);
            if !shared {
                self.meters.refund_into_parent(meter);
            }
            self.fibers.swap_remove(pos);
        }
    }

    fn spawn_fiber(
        &mut self,
        cont: ContId,
        env: EnvId,
        control: Control,
        meter: MeterId,
    ) -> Result<FiberId> {
        let id = self.take_fiber_id()?;

        let fiber = Fiber {
            id,
            control,
            cont,
            env,
            status: FiberStatus::Ready,
            meter,
        };

        self.fibers.push(fiber);
        self.ready_queue.push_back(id);
        Ok(id)
    }

    fn take_fiber_id(&mut self) -> Result<FiberId> {
        let id = FiberId(self.next_fiber_id);
        self.next_fiber_id = id.0.checked_add(1).ok_or_else(|| {
            JSError::Message("Fork: the runtime has no number left for a fiber".to_string())
        })?;
        Ok(id)
    }

    fn handle_effect(
        &mut self,
        effect: StrId,
        args: Vec<JSValue>,
        ast: &AstArena,
    ) -> Result<EffectResult> {
        if self.gc.should_collect(&self.interpreter) {
            // The machine has given the arguments away, and a closure that is
            // written in a `Fork!` is nowhere else.
            self.gc
                .collect(&mut self.interpreter, &self.fibers, &self.effects, &args);
        }

        match self.effects.get(&effect).copied() {
            Some(EffectKind::Builtin(b)) => {
                match b {
                    BuiltinEffect::Print => self.handle_print(args),
                    BuiltinEffect::Fork => {
                        let meter = self.current_fiber_meter();
                        self.fork("Fork", args[0], meter)
                    }
                    BuiltinEffect::ForkWith => self.handle_fork_with(args),
                    BuiltinEffect::Join => self.handle_join(args),
                    BuiltinEffect::Gc => self.handle_gc(),
                    BuiltinEffect::Snapshot => self.handle_snapshot(args, ast),
                }
            }
            Some(EffectKind::Host) => self.handle_host_effect(effect, args),
            None => {
                let name = self.interpreter.strings.get(effect).unwrap_or("?");
                Err(JSError::Message(format!(
                    "effect '{name}' is not handled and not granted"
                )))
            }
        }
    }

    /// Move a granted effect from the language runtime to the host: no
    /// in-language handler caught it, so it blocks the performing fiber
    /// until a later task's hosted run loop resumes it with a host answer.
    fn handle_host_effect(&mut self, effect: StrId, args: Vec<JSValue>) -> Result<EffectResult> {
        // Convert to HostValue now, not at drain time: this both faults an
        // unconvertible argument at the perform site, and freezes what the
        // host will see. A sibling fiber can still run before the ready
        // queue drains; if the args were left as JSValue and converted
        // later, a shared arg object mutated by a sibling after this block
        // would change the host-visible call, and a sibling adding a
        // function to it would turn draining itself into a
        // fallible operation that could wedge the whole run.
        let mut host_args = Vec::with_capacity(args.len());
        for arg in args {
            host_args.push(crate::host::to_host_value(&self.interpreter, arg)?);
        }

        let fiber_id = self.current.expect("No current fiber for host effect");
        self.save_current_fiber_state();
        let fiber = self
            .fibers
            .iter_mut()
            .find(|f| f.id == fiber_id)
            .expect("Current fiber not found");
        fiber.status = FiberStatus::BlockedOnHost {
            effect,
            args: host_args,
        };
        Ok(EffectResult::Block)
    }

    /// Start a fiber that calls `function` and pays from `meter`.
    fn fork(&mut self, effect: &str, function: JSValue, meter: MeterId) -> Result<EffectResult> {
        let func_data = self.forked_function(effect, function)?;
        let cont = self.interpreter.conts.alloc(Kont::Halt);
        let id = self.spawn_fiber(cont, func_data.env, Control::Expr(func_data.body), meter)?;
        Ok(EffectResult::Spawned(id))
    }

    fn forked_function(&self, effect: &str, function: JSValue) -> Result<FunctionData> {
        let JSValue::Function(id) = function else {
            return Err(JSError::Message(format!("{effect}: expected function")));
        };
        let object = self
            .interpreter
            .objects
            .get(id.into_arena_id())
            .ok_or(JSError::InternalError("Invalid function object"))?;
        let ObjectKind::Function(func_data) = &object.kind else {
            return Err(JSError::Message(format!("{effect}: not a function")));
        };
        self.interpreter.check_function_arity(func_data, 0)?;
        Ok(func_data.clone())
    }

    fn handle_fork_with(&mut self, args: Vec<JSValue>) -> Result<EffectResult> {
        // First, so that a wrong function leaves the fuel where it was.
        self.forked_function("ForkWith", args[0])?;
        let parent = self.current_fiber_meter();
        let meter = match self.fork_fuel(args[1])? {
            Some(amount) => self.meters.carve(parent, amount)?,
            None => parent,
        };
        self.fork("ForkWith", args[0], meter)
    }

    /// The `fuel` in the `ForkOptions` value `options`.
    fn fork_fuel(&self, options: JSValue) -> Result<Option<u64>> {
        let wrong_options = |got: &dyn std::fmt::Display| {
            Err(JSError::Message(format!(
                "ForkWith: the options must be a `ForkOptions`, got {got}"
            )))
        };
        let JSValue::Struct(id) = options else {
            return wrong_options(&options.kind());
        };
        let data = self.interpreter.struct_data(id)?;
        if data.def != prelude::FORK_OPTIONS {
            return wrong_options(&self.interpreter.type_name(data.def));
        }
        let fuel = data.fields[0];
        if let JSValue::Enum(id) = fuel {
            let data = self.interpreter.enum_data(id)?;
            if data.variant == prelude::NONE {
                return Ok(None);
            }
            if data.variant == prelude::SOME
                && let Some(amount) = data.payload[0].as_int()
                && let Ok(amount) = u64::try_from(amount)
            {
                return Ok(Some(amount));
            }
        }
        Err(JSError::Message(
            "ForkWith: `fuel` must be an `Option` of an i64 that is not negative".to_string(),
        ))
    }

    fn handle_join(&mut self, args: Vec<JSValue>) -> Result<EffectResult> {
        let JSValue::Int(id) = args[0] else {
            return Err(JSError::type_error("Join: expected fiber id"));
        };

        let current_id = self.current.expect("No current fiber");

        // An id past u32 names no fiber. Truncating it would join another one.
        let target = u32::try_from(id)
            .ok()
            .and_then(|id| self.fibers.iter().find(|f| f.id == FiberId(id)));
        let Some(target) = target else {
            return self.refuse_join("this fiber was joined before, or its program ended");
        };
        let target_id = target.id;

        match &target.status {
            FiberStatus::Completed(value) => {
                let value = *value;
                let result = self.interpreter.new_variant(prelude::OK, vec![value]);
                self.interpreter.control = Control::Value(result);
                self.remove_fiber(target_id);
                Ok(EffectResult::Resume)
            }
            FiberStatus::Failed(err) => {
                let err = err.clone();
                let result = self.failure_value(&err);
                self.interpreter.control = Control::Value(result);
                self.remove_fiber(target_id);
                Ok(EffectResult::Resume)
            }
            _ if self.waits_for(target_id, current_id) => {
                self.refuse_join("this fiber waits for the one that joins it")
            }
            _ => {
                self.join_waiters
                    .entry(target_id)
                    .or_default()
                    .push(current_id);

                self.save_current_fiber_state();
                Ok(EffectResult::Block)
            }
        }
    }

    /// A `Join!` that no fiber can answer is a fault as a value, like the fault
    /// of a fiber.
    fn refuse_join(&mut self, why: &str) -> Result<EffectResult> {
        let error = JSError::Message(format!("Join: {why}"));
        let result = self.failure_value(&error);
        self.interpreter.control = Control::Value(result);
        Ok(EffectResult::Resume)
    }

    /// Whether `fiber` is `other`, or joins a fiber for which this is true.
    fn waits_for(&self, fiber: FiberId, other: FiberId) -> bool {
        let joins: HashMap<FiberId, FiberId> = self
            .join_waiters
            .iter()
            .flat_map(|(joined, waiters)| waiters.iter().map(|waiter| (*waiter, *joined)))
            .collect();
        // The bound is for a snapshot that has a circle already.
        std::iter::successors(Some(fiber), |fiber| joins.get(fiber).copied())
            .take(joins.len() + 1)
            .any(|fiber| fiber == other)
    }

    fn save_current_fiber_state(&mut self) {
        let fiber_id = self.current.expect("No current fiber");
        let fiber = self
            .fibers
            .iter_mut()
            .find(|f| f.id == fiber_id)
            .expect("Current fiber not found");

        fiber.control = self.interpreter.control.clone();
        fiber.cont = self.interpreter.cont;
        fiber.env = self.interpreter.env;
        fiber.status = FiberStatus::Ready;
    }

    pub fn gc_stats(&self) -> crate::gc::GCStats {
        self.gc.stats
    }

    pub fn fiber_count(&self) -> usize {
        self.fibers.len()
    }

    fn handle_gc(&mut self) -> Result<EffectResult> {
        self.gc
            .collect(&mut self.interpreter, &self.fibers, &self.effects, &[]);
        self.interpreter.control = Control::Value(JSValue::Unit);
        Ok(EffectResult::Resume)
    }

    fn handle_snapshot(&mut self, args: Vec<JSValue>, ast: &AstArena) -> Result<EffectResult> {
        let JSValue::String(key_id) = args[0] else {
            return Err(JSError::type_error("Snapshot: expected storage key string"));
        };
        let key = self
            .interpreter
            .strings
            .get(key_id)
            .unwrap_or("")
            .to_string();

        let restored = self.interpreter.new_variant(prelude::RESTORED, Vec::new());
        let fiber_id = self.current.expect("No current fiber for Snapshot");

        // The file must contain a machine that wakes up seeing `Restored`.
        self.interpreter.control = Control::Value(restored);
        self.save_current_fiber_state();

        let mut ready = self.ready_queue.clone();
        ready.push_front(fiber_id);

        // Replay is read-only reconstruction: the original run already
        // wrote this snapshot, and on a from-start run Snapshot! always
        // returned `Saved` — deterministic, so nothing needs the log.
        if !matches!(self.log, LogMode::Replaying)
            && self.program_snapshots == ProgramSnapshots::Store
        {
            let prev_ast = std::mem::replace(&mut self.ast, ast.clone());
            // Without a log position, also while recording: a replay never sees
            // `Restored`, so the log cannot go on from this file.
            let bytes = crate::snapshot::write_runtime(self, &ready);
            self.ast = prev_ast;
            self.storage.put(&key, &bytes).map_err(|e| {
                JSError::fault(
                    FaultKind::HostError,
                    format!("Snapshot: cannot store key '{key}': {e}"),
                )
            })?;
        }

        // The live run continues, seeing `Saved`.
        let saved = self.interpreter.new_variant(prelude::SAVED, Vec::new());
        self.interpreter.control = Control::Value(saved);
        Ok(EffectResult::Resume)
    }

    fn handle_print(&mut self, args: Vec<JSValue>) -> Result<EffectResult> {
        let output: Vec<String> = args
            .iter()
            .map(|arg| self.interpreter.to_string(*arg))
            .collect();
        let msg = output.join(" ");

        #[cfg(feature = "wasm")]
        web_sys::console::log_1(&msg.into());

        #[cfg(not(feature = "wasm"))]
        println!("{}", msg);

        self.interpreter.control = Control::Value(JSValue::Unit);
        Ok(EffectResult::Resume)
    }

    fn fail_current_fiber(&mut self, error: JSError) {
        let fiber_id = self.current.expect("No current fiber to fail");

        let waiters = self.join_waiters.remove(&fiber_id);
        let results: Vec<JSValue> = waiters
            .iter()
            .flatten()
            .map(|_| self.failure_value(&error))
            .collect();
        let fiber = self
            .fibers
            .iter_mut()
            .find(|f| f.id == fiber_id)
            .expect("Current fiber should be found");

        fiber.status = FiberStatus::Failed(error);

        if let Some(waiters) = waiters {
            for (waiter_id, result) in waiters.into_iter().zip(results) {
                self.unblock_fiber(waiter_id, result);
            }
            // Error delivered to every joiner — the fiber is consumed.
            self.remove_fiber(fiber_id);
        }
    }

    /// What `Join!` answers for a fiber that `error` ended.
    fn failure_value(&mut self, error: &JSError) -> JSValue {
        let kind = error.fault_kind();
        let payload = match kind {
            FaultKind::HostError | FaultKind::Internal => {
                let text = self.interpreter.strings.intern(&error.to_string());
                vec![JSValue::String(text)]
            }
            FaultKind::OutOfFuel
            | FaultKind::OutOfMemory
            | FaultKind::IndexOutOfBounds
            | FaultKind::DivisionByZero
            | FaultKind::Overflow
            | FaultKind::InvalidCast
            | FaultKind::NoMatch => Vec::new(),
        };
        let fault = self.interpreter.new_variant(prelude::fault(kind), payload);
        self.interpreter.new_variant(prelude::ERR, vec![fault])
    }

    fn unblock_fiber(&mut self, fiber_id: FiberId, value: JSValue) {
        let fiber = self.fibers.iter_mut().find(|f| f.id == fiber_id);
        assert!(fiber.is_some(), "Fiber to unblock not found");
        let fiber = fiber.unwrap();

        fiber.control = Control::Value(value);
        fiber.status = FiberStatus::Ready;
        self.ready_queue.push_back(fiber_id);
    }
}

#[cfg(test)]
mod host_effect_tests {
    use super::*;

    #[test]
    fn granted_effect_blocks_the_fiber() {
        use crate::host::RunOutcome;
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        // eval_hosted surfaces the block as RunOutcome::Pending rather than
        // leaving the caller to inspect fiber internals.
        let outcome = rt.eval_hosted("host effect Ask(question: str) -> str; perform Ask!(\"q\")").unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].effect, "Ask");
        assert!(
            rt.fibers
                .iter()
                .any(|f| matches!(f.status, FiberStatus::BlockedOnHost { .. }))
        );
    }

    #[test]
    fn host_effect_suspends_and_resumes_end_to_end() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        let outcome = rt.eval_hosted("host effect Ask(question: str, n: i64) -> str; perform Ask!(\"q\", 42)").unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].effect, "Ask");
        assert_eq!(
            calls[0].args,
            vec![HostValue::Str("q".to_string()), HostValue::Int(42)]
        );

        rt.resume_with(calls[0].id, HostValue::Str("answer".to_string()))
            .unwrap();
        let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done");
        };
        let JSValue::String(id) = v else {
            panic!("expected string result, got {v:?}");
        };
        assert_eq!(rt.interpreter.strings.get(id), Some("answer"));
    }

    #[test]
    fn resume_with_unknown_call_id_is_an_error() {
        use crate::host::{CallId, HostValue};
        let mut rt = Runtime::new();
        let err = rt
            .resume_with(CallId(FiberId(99)), HostValue::Int(1))
            .unwrap_err();
        assert!(err.to_string().contains("no pending host call"), "{err}");
    }

    #[test]
    fn in_language_handler_beats_a_grant() {
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        let v = rt
            .eval("effect Ask(n: i64) -> i64; handle { perform Ask!(1) } with { Ask!(x, resume) -> resume(x + 1) }")
            .unwrap();
        assert_eq!(v, JSValue::Int(2));
    }

    #[test]
    fn two_fibers_pend_concurrently_and_answer_out_of_order() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        let outcome = rt
            .eval_hosted(
                "host effect Ask(question: str) -> i64;\n\
                 let a = perform Fork!(|| perform Ask!(\"first\"));\n\
                 let b = perform Fork!(|| perform Ask!(\"second\"));\n\
                 match (perform Join!(a), perform Join!(b)) {\n\
                     (Result::Ok(x), Result::Ok(y)) => [x, y],\n\
                     _ => [],\n\
                 }",
            )
            .unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending, root should be blocked on Join");
        };
        assert_eq!(calls.len(), 2);

        let first = calls
            .iter()
            .find(|c| c.args == vec![HostValue::Str("first".into())])
            .unwrap();
        let second = calls
            .iter()
            .find(|c| c.args == vec![HostValue::Str("second".into())])
            .unwrap();

        // Answer in reverse arrival order.
        rt.resume_with(second.id, HostValue::Int(2)).unwrap();
        rt.resume_with(first.id, HostValue::Int(1)).unwrap();

        let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done");
        };
        let hv = crate::host::to_host_value(&rt.interpreter, v).unwrap();
        assert_eq!(
            hv,
            HostValue::Array(vec![HostValue::Int(1), HostValue::Int(2)])
        );
    }

    #[test]
    fn answering_a_subset_returns_the_remainder() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        let outcome = rt
            .eval_hosted(
                "host effect Ask(question: str) -> i64;\n\
                 let a = perform Fork!(|| perform Ask!(\"one\"));\n\
                 let b = perform Fork!(|| perform Ask!(\"two\"));\n\
                 let ra = perform Join!(a);\n\
                 let rb = perform Join!(b);\n\
                 0",
            )
            .unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending")
        };
        assert_eq!(calls.len(), 2);

        // Match by args, not position: fiber scheduling order is not part
        // of the contract, only which call carries which args.
        let one = calls
            .iter()
            .find(|c| c.args == vec![HostValue::Str("one".into())])
            .unwrap();
        let two = calls
            .iter()
            .find(|c| c.args == vec![HostValue::Str("two".into())])
            .unwrap();

        rt.resume_with(one.id, HostValue::Int(1)).unwrap();
        let RunOutcome::Pending(rest) = rt.run_hosted_continue().unwrap() else {
            panic!("expected the unanswered call to still pend");
        };
        assert_eq!(rest.len(), 1);
        assert_eq!(rest[0].id, two.id);

        rt.resume_with(rest[0].id, HostValue::Int(2)).unwrap();
        let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done")
        };
        assert_eq!(v, JSValue::Int(0));
    }

    #[test]
    fn root_result_survives_while_child_pends() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        // The root fiber forks a child that blocks on a host effect, then
        // completes on its own. run_hosted_continue must report the root's
        // recorded result once the child is answered, not the () placeholder.
        let outcome = rt
            .eval_hosted("host effect Ask(question: str) -> i64; let a = perform Fork!(|| perform Ask!(\"bg\")); 7")
            .unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending, child should be blocked on Ask");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].effect, "Ask");
        assert_eq!(calls[0].args, vec![HostValue::Str("bg".into())]);

        rt.resume_with(calls[0].id, HostValue::Int(99)).unwrap();
        let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done");
        };
        assert_eq!(v, JSValue::Int(7));
    }

    #[test]
    fn pending_host_call_survives_snapshot_round_trip() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        let RunOutcome::Pending(calls) = rt.eval_hosted("host effect Ask(question: str) -> i64; perform Ask!(\"q\")").unwrap() else {
            panic!()
        };

        let ready = rt.ready_queue.clone();
        let bytes = {
            // In-memory round trip: same codec `Runtime::snapshot` writes to disk.
            crate::snapshot::write_runtime(&rt, &ready)
        };
        let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();

        let RunOutcome::Pending(calls2) = rt2.run_resumed().unwrap() else {
            panic!("restored runtime must re-surface the pending call");
        };
        assert_eq!(calls2.len(), 1);
        assert_eq!(calls2[0].effect, "Ask");
        assert_eq!(calls2[0].args, calls[0].args);
        assert_eq!(calls2[0].id, calls[0].id);

        rt2.resume_with(calls2[0].id, HostValue::Int(5)).unwrap();
        let RunOutcome::Done(v) = rt2.run_hosted_continue().unwrap() else {
            panic!()
        };
        assert_eq!(v, JSValue::Int(5));
    }

    #[test]
    fn pending_call_args_are_frozen_at_block_time_not_drain_time() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        // `a` forks first, so it lands at the front of the ready queue and
        // runs (and blocks on Ask, converting `o`) before `b` gets a turn.
        // `b` then mutates the same shared object. If conversion happened at
        // drain time instead of block time, the surfaced call would see
        // `b`'s mutation even though it happened after `a` had already
        // asked.
        let outcome = rt
            .eval_hosted(
                "host effect Ask(shared: Shared) -> i64;\n\
                 struct Shared { mut v: i64 }\n\
                 let o = Shared { v: 1 };\n\
                 let a = perform Fork!(|| perform Ask!(o));\n\
                 let b = perform Fork!(|| { o.v = 2; 0; });\n\
                 0",
            )
            .unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending, a should be blocked on Ask");
        };
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].effect, "Ask");
        assert_eq!(
            calls[0].args,
            vec![HostValue::Struct {
                name: "Shared".to_string(),
                fields: vec![("v".to_string(), HostValue::Int(1))],
            }],
            "pending call must reflect the struct's value at block time, not after b's later mutation"
        );

        rt.resume_with(calls[0].id, HostValue::Int(99)).unwrap();
        let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done");
        };
        assert_eq!(v, JSValue::Int(0));
    }
}

#[cfg(test)]
mod fuel_budget_tests {
    use super::*;
    use crate::host::RunOutcome;

    #[test]
    fn root_budget_pauses_an_infinite_loop() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(5_000)).unwrap();
        let outcome = rt.eval_hosted("while true { let x = 1; }").unwrap();
        let RunOutcome::OutOfFuel { spent } = outcome else {
            panic!("expected OutOfFuel, got {outcome:?}");
        };
        assert!(spent >= 5_000);
    }

    #[test]
    fn refuel_and_continue_finishes_a_bounded_program() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(50)).unwrap();
        let outcome = rt
            .eval_hosted("let mut x = 0; while x < 100 { x = x + 1; } x")
            .unwrap();
        assert!(matches!(outcome, RunOutcome::OutOfFuel { .. }));
        rt.add_fuel(1_000_000).unwrap();
        let outcome = rt.run_hosted_continue().unwrap();
        let RunOutcome::Done(v) = outcome else {
            panic!("expected Done after refuel, got {outcome:?}");
        };
        assert_eq!(v, crate::value::JSValue::Int(100));
    }

    #[test]
    fn add_fuel_requires_the_out_of_fuel_state() {
        let mut rt = Runtime::new();
        let err = rt.add_fuel(10).unwrap_err();
        assert!(err.to_string().contains("not out of fuel"), "{err}");
    }

    #[test]
    fn set_fuel_requires_a_fresh_runtime() {
        let mut rt = Runtime::new();
        rt.eval("1").unwrap();
        let err = rt.set_fuel(Some(10)).unwrap_err();
        assert!(err.to_string().contains("fresh"), "{err}");
    }

    #[test]
    fn set_quantum_rejects_zero() {
        let mut rt = Runtime::new();
        let err = rt.set_quantum(0).unwrap_err();
        assert!(err.to_string().contains("quantum"), "{err}");
    }

    #[test]
    fn plain_run_reports_out_of_fuel_as_error() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(100)).unwrap();
        let err = rt.eval("while true { let x = 1; }").unwrap_err();
        assert!(err.to_string().contains("out of fuel"), "{err}");
    }
}

#[cfg(test)]
mod fuel_scheduler_tests {
    use super::*;

    // NOTE: the user-visible fairness win (a spinner no longer starves
    // its siblings) is only observable once a run can END despite the
    // spinner — that needs the root budget, so it's tested in Task 4/5
    // (fuel_fork_tests::fork_without_options_shares_the_parent_meter).
    // Here we test the mechanics the quantum adds: charging and GC.

    #[test]
    fn steps_total_accumulates_across_slices() {
        let mut rt = Runtime::new();
        rt.eval("let mut x = 0; while x < 100 { x = x + 1; }").unwrap();
        assert!(rt.steps_total > 100);
    }

    #[test]
    fn steps_total_is_deterministic() {
        let mut a = Runtime::new();
        let mut b = Runtime::new();
        a.eval("let mut x = 0; while x < 100 { x = x + 1; }").unwrap();
        b.eval("let mut x = 0; while x < 100 { x = x + 1; }").unwrap();
        assert_eq!(a.steps_total, b.steps_total);
    }

    #[test]
    fn effect_free_loop_no_longer_starves_gc() {
        // Allocates in a loop that performs no effects. Before this task,
        // GC only ran inside handle_effect, so collections stayed at 0.
        let mut rt = Runtime::new();
        rt.eval(
            "struct Junk { value: i64 }\n\
             let mut i = 0;\n\
             while i < 20000 { let o = Junk { value: 1 }; i = i + 1; }",
        )
        .unwrap();
        assert!(
            rt.gc_stats().collections > 0,
            "GC never ran during an effect-free allocating loop"
        );
    }
}

#[cfg(test)]
mod fuel_fork_tests {
    use super::*;

    #[test]
    fn carved_child_that_spins_fails_with_out_of_fuel_at_join() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(1_000_000)).unwrap();
        let v = rt
            .eval(
                "let f = perform ForkWith!(|| { while true { let x = 1; } }, ForkOptions { fuel: Option::Some(2000) });\n\
                 perform Join!(f)",
            )
            .unwrap();
        assert_eq!(
            rt.interpreter.to_string(v),
            "Result::Err(Fault::OutOfFuel)"
        );
    }

    #[test]
    fn unspent_carved_fuel_is_refunded_at_join() {
        use crate::host::{HostValue, RunOutcome};
        let mut rt = Runtime::new();
        rt.set_fuel(Some(100_000)).unwrap();
        rt.grant("Probe").unwrap();

        // A host-effect pause between the fork and the join gives us a
        // mid-flight observation point: by the time we're blocked on
        // Probe, the carve has already happened (proving deduction), but
        // the join hasn't run yet, so the child's leftover fuel is still
        // parked in the child meter, not yet folded back into root
        // (proving the eventual refund is a distinct, later event).
        let outcome = rt
            .eval_hosted(
                "host effect Probe() -> ();\n\
                 let f = perform ForkWith!(|| 42, ForkOptions { fuel: Option::Some(50000) });\n\
                 perform Probe!();\n\
                 perform Join!(f)",
            )
            .unwrap();
        let RunOutcome::Pending(calls) = outcome else {
            panic!("expected Pending on Probe");
        };
        // Root was charged the full 50,000 up front at carve time; the
        // child's near-total leftover hasn't been refunded yet, so root
        // must still be at or below the post-carve level here.
        let mid_flight = rt.meters.remaining(crate::fuel::Meters::ROOT).unwrap();
        assert!(
            mid_flight <= 50_000,
            "carve did not deduct up front: root has {mid_flight}"
        );

        rt.resume_with(calls[0].id, HostValue::Unit).unwrap();
        let RunOutcome::Done(_) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done after resuming Probe and joining");
        };
        // The child spent a handful of steps of its 50k carve; nearly all
        // of it must be back in the root meter now that the join has
        // consumed the fiber and refunded its leftover.
        let rem = rt.meters.remaining(crate::fuel::Meters::ROOT).unwrap();
        assert!(rem > 90_000, "leftover not refunded: root has {rem}");
    }

    #[test]
    fn a_plain_fork_shares_the_parent_meter() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(5_000)).unwrap();
        // Shared meter: the forked spinner drains the ROOT budget, so the
        // whole run pauses rather than the child failing alone.
        let outcome = rt
            .eval_hosted(
                "let f = perform Fork!(|| { while true { let x = 1; } });\n\
                 perform Join!(f)",
            )
            .unwrap();
        assert!(matches!(
            outcome,
            crate::host::RunOutcome::OutOfFuel { .. }
        ));
    }

    #[test]
    fn fork_with_insufficient_fuel_fails_the_forking_fiber() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(100)).unwrap();
        let err = rt
            .eval("let f = perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(5000) }); 1")
            .unwrap_err();
        assert!(err.to_string().contains("insufficient fuel"), "{err}");
    }

    #[test]
    fn carved_child_forking_beyond_its_fuel_is_contained_at_join() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(1_000_000)).unwrap();
        // The child holds a 2,000-step carve. Inside it, a fork asking for
        // 100,000 exceeds the child's own meter, so the carve fails inside
        // an effect handler. That failure must be CONTAINED (not kill the
        // run): the root joins the child, sees `Err` with "insufficient
        // fuel", then runs past the join to return a value that proves it
        // survived. Before the fix, this handle_effect error propagated out
        // of the scheduler and killed the whole run.
        let v = rt
            .eval(
                "let child = perform ForkWith!(|| {\n\
                     perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(100000) });\n\
                     1;\n\
                 }, ForkOptions { fuel: Option::Some(2000) });\n\
                 let r = perform Join!(child);\n\
                 let survived = 40 + 2;\n\
                 (r, survived)",
            )
            .unwrap();
        let shown = rt.interpreter.to_string(v);
        assert!(
            shown.starts_with(
                "(Result::Err(Fault::Internal(\"ForkWith: insufficient fuel (requested 100000,"
            ),
            "join did not surface the child's insufficient-fuel failure: {shown}"
        );
        assert!(
            shown.ends_with("42)"),
            "root did not run past the join: {shown}"
        );
    }

    #[test]
    fn zero_fuel_carve_fails_the_child_at_out_of_fuel() {
        let mut rt = Runtime::new();
        rt.set_fuel(Some(1_000_000)).unwrap();
        // Zero-budget carve corner: the carve succeeds (0 <= remaining) and
        // the child gets a meter with remaining 0, so at its very first
        // selection the scheduler fails it with out_of_fuel. The parent's
        // join sees the fault; the run is unaffected.
        let v = rt
            .eval(
                "let f = perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(0) });\n\
                 perform Join!(f)",
            )
            .unwrap();
        assert_eq!(
            rt.interpreter.to_string(v),
            "Result::Err(Fault::OutOfFuel)"
        );
    }
}
