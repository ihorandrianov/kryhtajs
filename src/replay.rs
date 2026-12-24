//! The deterministic replay log: an append-only record of every host answer
//! in application order, so a run can be re-executed from source + log alone.

use crate::error::{FaultKind, JSError, Result};
use crate::host::{HostPayload, HostValue, RunOutcome};
use crate::runtime::{FiberId, FiberStatus};
use crate::snapshot::{
    read_fault_kind, read_host_value, read_snapshot, write_fault_kind, write_host_value, ByteReader,
    ByteWriter,
};
use crate::storage::StorageRef;

// Legacy wire identifier retained so logs created before the Vuzol rename
// remain readable. Changing the product name must not invalidate durable data.
pub(crate) const LOG_MAGIC: &[u8; 4] = b"KRLG";
pub(crate) const LOG_VERSION: u8 = 14;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct LogHeader {
    pub source: String,
    pub grants: Vec<String>,
    /// Root fuel budget the recorded run started with; None = unlimited.
    pub fuel: Option<u64>,
    /// Slice quantum the recorded run used. Part of the run's identity, so
    /// replay reconstructs the same scheduling boundaries.
    pub quantum: u64,
    /// Memory limit the recorded run started with; part of the run's
    /// identity — it changes where the run pauses.
    pub memory: Option<u64>,
}

#[derive(Debug, Clone, PartialEq)]
pub(crate) enum LogEvent {
    /// One `resume_with`: the answer that was applied, plus the call it
    /// answered (effect + args) so replay can verify, and audits can read.
    HostAnswer {
        call_id: u32,
        effect: String,
        args: Vec<HostValue>,
        answer: HostValue,
    },
    /// One `run_hosted_continue`: scheduler re-entry. The order of these
    /// relative to answers is what makes fiber scheduling reproducible.
    Continue,
    /// Run completed. The result is recorded when it can cross the host
    /// boundary (plain data); a code value records as None.
    Done { result: Option<HostValue> },
    /// One `add_fuel`: the root meter was topped up after an OutOfFuel pause.
    /// Recording it lets replay reproduce the resume without re-consulting
    /// the host for how much fuel it granted.
    Refuel { amount: u64 },
    /// One `raise_memory_limit`: the limit was raised after an OutOfMemory
    /// pause. Recording it lets replay reproduce the resume without
    /// re-consulting the host.
    MemoryRaise { new_limit: u64 },
    /// The program crashed. Without it, the log looks like that of a host that
    /// died.
    Failed { kind: FaultKind, message: String },
}

/// Which log a snapshot belongs to. The digest is 64-bit FNV-1a, which finds
/// damage and mix-ups but no forgery.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) struct LogPosition {
    len: u64,
    digest: u64,
}

impl LogPosition {
    pub(crate) fn of(log: &[u8]) -> Self {
        const OFFSET_BASIS: u64 = 0xcbf2_9ce4_8422_2325;
        const PRIME: u64 = 0x100_0000_01b3;
        let digest = log.iter().fold(OFFSET_BASIS, |digest, byte| {
            (digest ^ u64::from(*byte)).wrapping_mul(PRIME)
        });
        Self {
            len: log.len() as u64,
            digest,
        }
    }

    pub(crate) fn write(self, w: &mut ByteWriter) {
        w.u64(self.len);
        w.u64(self.digest);
    }

    pub(crate) fn read(r: &mut ByteReader) -> Result<Self> {
        Ok(Self {
            len: r.u64()?,
            digest: r.u64()?,
        })
    }
}

#[derive(Debug)]
pub(crate) struct ParsedLog {
    pub header: LogHeader,
    /// Each event paired with the `steps_total` execution-index stamp it was
    /// recorded at; replay verifies the stamp before applying the event.
    pub events: Vec<(u64, LogEvent)>,
    /// Byte offset of the end of the last complete record — where appending
    /// resumes, dropping any torn tail a crash left behind.
    pub good_len: u64,
}

pub(crate) fn encode_header(h: &LogHeader) -> Vec<u8> {
    let mut w = ByteWriter::new();
    for &b in LOG_MAGIC {
        w.u8(b);
    }
    w.u8(LOG_VERSION);
    w.str_(&h.source);
    w.u32(h.grants.len() as u32);
    for g in &h.grants {
        w.str_(g);
    }
    match h.fuel {
        Some(v) => {
            w.bool_(true);
            w.u64(v);
        }
        None => w.bool_(false),
    }
    w.u64(h.quantum);
    match h.memory {
        Some(v) => {
            w.bool_(true);
            w.u64(v);
        }
        None => w.bool_(false),
    }
    w.finish()
}

pub(crate) fn encode_event(e: &LogEvent, steps: u64) -> Vec<u8> {
    let mut w = ByteWriter::new();
    w.u64(steps);
    match e {
        LogEvent::HostAnswer {
            call_id,
            effect,
            args,
            answer,
        } => {
            w.u8(1);
            w.u32(*call_id);
            w.str_(effect);
            w.u32(args.len() as u32);
            for a in args {
                write_host_value(&mut w, a);
            }
            write_host_value(&mut w, answer);
        }
        LogEvent::Continue => w.u8(2),
        LogEvent::Done { result } => {
            w.u8(3);
            match result {
                Some(v) => {
                    w.bool_(true);
                    write_host_value(&mut w, v);
                }
                None => w.bool_(false),
            }
        }
        LogEvent::Refuel { amount } => {
            w.u8(4);
            w.u64(*amount);
        }
        LogEvent::MemoryRaise { new_limit } => {
            w.u8(5);
            w.u64(*new_limit);
        }
        LogEvent::Failed { kind, message } => {
            w.u8(6);
            write_fault_kind(&mut w, *kind);
            w.str_(message);
        }
    }
    let payload = w.finish();
    let mut out = Vec::with_capacity(payload.len() + 4);
    out.extend_from_slice(&(payload.len() as u32).to_le_bytes());
    out.extend_from_slice(&payload);
    out
}

fn decode_event(payload: &[u8]) -> Result<(u64, LogEvent)> {
    let mut r = ByteReader::new(payload);
    let steps = r.u64()?;
    let event = match r.u8()? {
        1 => {
            let call_id = r.u32()?;
            let effect = r.str_()?;
            let n = r.u32()? as usize;
            let mut args = Vec::with_capacity(n.min(1 << 16));
            for _ in 0..n {
                args.push(read_host_value(&mut r)?);
            }
            let answer = read_host_value(&mut r)?;
            LogEvent::HostAnswer {
                call_id,
                effect,
                args,
                answer,
            }
        }
        2 => LogEvent::Continue,
        3 => {
            let result = if r.bool_()? {
                Some(read_host_value(&mut r)?)
            } else {
                None
            };
            LogEvent::Done { result }
        }
        4 => LogEvent::Refuel { amount: r.u64()? },
        5 => LogEvent::MemoryRaise {
            new_limit: r.u64()?,
        },
        6 => LogEvent::Failed {
            kind: read_fault_kind(&mut r)?,
            message: r.str_()?,
        },
        tag => {
            return Err(JSError::Message(format!(
                "replay log: bad event tag {tag}"
            )));
        }
    };
    if !r.is_at_end() {
        return Err(JSError::Message(
            "replay log: trailing bytes inside an event record".to_string(),
        ));
    }
    Ok((steps, event))
}

fn ends_the_run(events: &[(u64, LogEvent)]) -> bool {
    matches!(
        events.last(),
        Some((_, LogEvent::Done { .. } | LogEvent::Failed { .. }))
    )
}

pub(crate) fn parse_log(bytes: &[u8]) -> Result<ParsedLog> {
    let mut r = ByteReader::new(bytes);
    let mut magic = [0u8; 4];
    for m in &mut magic {
        *m = r
            .u8()
            .map_err(|_| JSError::Message("replay log: bad magic".to_string()))?;
    }
    if &magic != LOG_MAGIC {
        return Err(JSError::Message("replay log: bad magic".to_string()));
    }
    let version = r.u8()?;
    if version != LOG_VERSION {
        return Err(JSError::Message(format!(
            "replay log: unsupported version {version} (expected {LOG_VERSION})"
        )));
    }
    let source = r.str_()?;
    let n = r.u32()? as usize;
    let mut grants = Vec::with_capacity(n.min(1 << 16));
    for _ in 0..n {
        grants.push(r.str_()?);
    }
    let fuel = if r.bool_()? { Some(r.u64()?) } else { None };
    let quantum = r.u64()?;
    if quantum == 0 {
        return Err(JSError::Message(
            "replay log: quantum must be at least 1".to_string(),
        ));
    }
    let memory = if r.bool_()? { Some(r.u64()?) } else { None };
    let header = LogHeader {
        source,
        grants,
        fuel,
        quantum,
        memory,
    };

    // Events are length-prefixed so a crash mid-append (torn tail) is
    // distinguishable from corruption: incomplete trailing bytes end the
    // log; a complete record that fails to decode is an error.
    let mut events = Vec::new();
    let mut off = r.pos();
    loop {
        let rem = &bytes[off..];
        if rem.len() < 4 {
            break;
        }
        let len = u32::from_le_bytes(rem[..4].try_into().unwrap()) as usize;
        if rem.len() - 4 < len {
            break;
        }
        let (stamp, event) = decode_event(&rem[4..4 + len])?;
        if ends_the_run(&events) {
            return Err(JSError::Message(
                "replay log: events after Done or Failed".to_string(),
            ));
        }
        events.push((stamp, event));
        off += 4 + len;
    }
    Ok(ParsedLog {
        header,
        events,
        good_len: off as u64,
    })
}

/// Strict equality for verification: floats compare by bit pattern, so a
/// recorded NaN matches a replayed NaN and -0.0 differs from 0.0. Derived
/// PartialEq (NaN != NaN) would produce false divergence errors.
pub(crate) fn host_value_bit_eq(a: &HostValue, b: &HostValue) -> bool {
    match (a, b) {
        (HostValue::Unit, HostValue::Unit) => true,
        (HostValue::Bool(x), HostValue::Bool(y)) => x == y,
        (HostValue::Int(x), HostValue::Int(y)) => x == y,
        (HostValue::Float(x), HostValue::Float(y)) => x.to_bits() == y.to_bits(),
        (HostValue::Str(x), HostValue::Str(y)) => x == y,
        (HostValue::Array(xs), HostValue::Array(ys))
        | (HostValue::Tuple(xs), HostValue::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| host_value_bit_eq(x, y))
        }
        (
            HostValue::Struct { name, fields },
            HostValue::Struct {
                name: other,
                fields: others,
            },
        ) => name == other && entries_bit_eq(fields, others),
        (
            HostValue::Enum {
                name,
                variant,
                payload,
            },
            HostValue::Enum {
                name: other,
                variant: other_variant,
                payload: other_payload,
            },
        ) => name == other && variant == other_variant && payload_bit_eq(payload, other_payload),
        (HostValue::Map(xs), HostValue::Map(ys)) => entries_bit_eq(xs, ys),
        _ => false,
    }
}

fn entries_bit_eq<K: PartialEq>(xs: &[(K, HostValue)], ys: &[(K, HostValue)]) -> bool {
    xs.len() == ys.len()
        && xs
            .iter()
            .zip(ys)
            .all(|((kx, x), (ky, y))| kx == ky && host_value_bit_eq(x, y))
}

fn payload_bit_eq(a: &HostPayload, b: &HostPayload) -> bool {
    match (a, b) {
        (HostPayload::Unit, HostPayload::Unit) => true,
        (HostPayload::Tuple(xs), HostPayload::Tuple(ys)) => {
            xs.len() == ys.len() && xs.iter().zip(ys).all(|(x, y)| host_value_bit_eq(x, y))
        }
        (HostPayload::Struct(xs), HostPayload::Struct(ys)) => entries_bit_eq(xs, ys),
        _ => false,
    }
}

fn storage_err(context: &str, key: &str, e: crate::storage::StorageError) -> JSError {
    JSError::Message(format!("replay log: {context} storage key '{key}': {e}"))
}

/// What the host gets when an event cannot be stored after a run stopped with
/// `result`. An error of the program must not hide behind that of the storage.
pub(crate) fn not_logged(result: &Result<RunOutcome>, storage_error: JSError) -> JSError {
    match result {
        Ok(_) => storage_error,
        Err(error) => JSError::fault(error.fault_kind(), format!("{error}; {storage_error}")),
    }
}

pub(crate) struct LogWriter {
    storage: StorageRef,
    key: String,
    bytes: Vec<u8>,
    /// Once Done or Failed is durable the run is over; guards against a host
    /// loop calling run_hosted_continue again and appending events after it.
    pub(crate) sealed: bool,
}

impl LogWriter {
    pub(crate) fn create(storage: StorageRef, key: &str, header: &LogHeader) -> Result<Self> {
        let bytes = encode_header(header);
        storage
            .put(key, &bytes)
            .map_err(|e| storage_err("cannot create log at", key, e))?;
        Ok(Self {
            storage,
            key: key.to_string(),
            bytes,
            sealed: false,
        })
    }

    /// Reopen for appending after replay. Truncates to `good_len` first,
    /// dropping any torn tail a crash left behind.
    pub(crate) fn open_at(
        storage: StorageRef,
        key: &str,
        mut bytes: Vec<u8>,
        good_len: u64,
    ) -> Result<Self> {
        bytes.truncate(good_len as usize);
        storage
            .put(key, &bytes)
            .map_err(|e| storage_err("cannot truncate torn tail for", key, e))?;
        Ok(Self {
            storage,
            key: key.to_string(),
            bytes,
            sealed: false,
        })
    }

    /// Write-ahead: durably stored before the caller applies the event to the
    /// runtime, so the log never lags the state it explains.
    pub(crate) fn append(&mut self, event: &LogEvent, steps: u64) -> Result<()> {
        let previous_len = self.bytes.len();
        self.bytes.extend_from_slice(&encode_event(event, steps));
        if let Err(error) = self.storage.put(&self.key, &self.bytes) {
            self.bytes.truncate(previous_len);
            return Err(storage_err("cannot append to", &self.key, error));
        }
        Ok(())
    }

    pub(crate) fn position(&self) -> LogPosition {
        LogPosition::of(&self.bytes)
    }
}

pub(crate) enum LogMode {
    Off,
    /// record_to was called; the header (which needs the source text) is
    /// written when eval_hosted starts the run.
    Armed { key: String },
    Recording(LogWriter),
    Replaying,
}

use crate::runtime::{HostEffects, Runtime};

impl Runtime {
    /// Arm recording. The run itself must start via `eval_hosted` — the
    /// header embeds the source text, which AST entry points don't have.
    pub fn record_to(&mut self, key: &str) -> Result<()> {
        if self.next_fiber_id != 0 || !self.fibers.is_empty() {
            return Err(JSError::Message(
                "record_to: recording requires a fresh runtime (one that has not run and was not snapshot-restored)"
                    .to_string(),
            ));
        }
        if !matches!(self.log, LogMode::Off) {
            return Err(JSError::Message(
                "record_to: a log is already attached to this runtime".to_string(),
            ));
        }
        self.log = LogMode::Armed {
            key: key.to_string(),
        };
        Ok(())
    }

    /// Rebuild a run from its log: re-execute the embedded source, feeding
    /// logged answers back with strict verification, then continue live —
    /// recording — under the same storage key. This is both crash recovery
    /// and audit: a divergence can only mean runtime nondeterminism or a
    /// tampered log, never "the script changed", because the source comes
    /// from the log.
    pub fn resume_from_log(path: &str) -> Result<(Runtime, RunOutcome)> {
        Self::resume_from_log_with_storage(crate::storage::default_storage(), path)
    }

    /// Rebuild a recorded run from an arbitrary durable-storage backend and
    /// continue recording to the same key after replay catches up.
    pub fn resume_from_log_with_storage(
        storage: StorageRef,
        key: &str,
    ) -> Result<(Runtime, RunOutcome)> {
        let bytes = storage
            .get(key)
            .map_err(|e| storage_err("cannot read", key, e))?;
        let ParsedLog {
            header,
            events,
            good_len,
        } = parse_log(&bytes)?;

        let mut rt = Runtime::with_storage(storage.clone());
        for name in &header.grants {
            rt.grant(name)?;
        }
        // Apply the recorded fuel config while the runtime is still fresh —
        // the freeze guards reject these once the log mode flips to Replaying.
        rt.set_fuel(header.fuel)?;
        rt.set_quantum(header.quantum)?;
        rt.set_memory_limit(header.memory)?;
        rt.log = LogMode::Replaying;

        // Like eval_hosted, minus its mode guards.
        let program = rt.accept(&header.source, HostEffects::Granted)?;
        let mut outcome = rt.start(program);

        let mut unflushed_answers = false;
        let mut unflushed_resume = false;
        let mut saw_done = false;
        for (i, (stamp, event)) in events.iter().enumerate() {
            if rt.steps_total != *stamp {
                return Err(JSError::Message(format!(
                    "replay diverged at event {i}: execution index mismatch (log {stamp}, live {})",
                    rt.steps_total
                )));
            }
            if let Err(error) = &outcome {
                let recorded = matches!(event, LogEvent::Failed { kind, message }
                    if *kind == error.fault_kind() && *message == error.to_string());
                if recorded || rt.crash().is_none() {
                    return Err(error.clone());
                }
                return Err(JSError::Message(format!(
                    "replay diverged at event {i}: the program crashed with '{error}', which is not what the log records"
                )));
            }
            match event {
                LogEvent::HostAnswer {
                    call_id,
                    effect,
                    args,
                    answer,
                } => {
                    rt.verify_pending_matches(*call_id, effect, args)
                        .map_err(|e| {
                            JSError::Message(format!("replay diverged at event {i}: {e}"))
                        })?;
                    let fiber = FiberId(*call_id);
                    let (effect, _) = rt.pending_call(fiber).expect("verified above");
                    crate::host::check_answer(&rt.interpreter, effect, answer)?;
                    rt.apply_host_answer(fiber, answer)?;
                    unflushed_answers = true;
                }
                LogEvent::Continue => {
                    outcome = rt.continue_scheduler();
                    unflushed_answers = false;
                    unflushed_resume = false;
                }
                LogEvent::Done { result } => {
                    let Ok(RunOutcome::Done(v)) = &outcome else {
                        return Err(JSError::Message(format!(
                            "replay diverged at event {i}: log records Done but the run is still pending"
                        )));
                    };
                    if let Some(expected) = result {
                        let actual = crate::host::to_host_value(&rt.interpreter, *v).ok();
                        let matches =
                            actual.as_ref().is_some_and(|a| host_value_bit_eq(a, expected));
                        if !matches {
                            return Err(JSError::Message(format!(
                                "replay diverged at event {i}: final result does not match the recorded one"
                            )));
                        }
                    }
                    saw_done = true;
                }
                LogEvent::Refuel { amount } => {
                    // Apply directly: the public add_fuel rejects Replaying
                    // mode (refuels come from the log, not the host).
                    rt.meters.add(crate::fuel::Meters::ROOT, *amount);
                    unflushed_resume = true;
                }
                LogEvent::MemoryRaise { new_limit } => {
                    // Apply directly: the public raise_memory_limit rejects
                    // Replaying mode (raises come from the log).
                    rt.interpreter.heap.limit = Some(*new_limit);
                    unflushed_resume = true;
                }
                LogEvent::Failed { message, .. } => {
                    return Err(JSError::Message(format!(
                        "replay diverged at event {i}: log records the crash '{message}' but the program did not crash"
                    )));
                }
            }
        }

        // Replay caught up — continue live under the same storage key.
        let mut writer = LogWriter::open_at(storage, key, bytes, good_len)
            .map_err(|error| not_logged(&outcome, error))?;
        writer.sealed = saw_done;
        rt.log = LogMode::Recording(writer);

        if unflushed_answers || unflushed_resume {
            // The original host died between recording its intent to resume
            // (a host answer, an add_fuel Refuel, or a raise_memory_limit
            // MemoryRaise that unblocked the run) and the Continue that
            // would consume it. The recorded event IS the host's intent to
            // resume, exactly like an answer; perform the continue it would
            // have (recording it, live).
            outcome = rt.run_hosted_continue();
        } else {
            // Re-seal if the crash of the host ate the Done or Failed record.
            outcome = rt.finish_run(outcome);
        }
        Ok((rt, outcome?))
    }

    /// Restores a snapshot that [`Runtime::snapshot`] made of a recording run, and
    /// goes on writing its log. Nothing may have been added to the log since then.
    /// Loading only reads.
    pub fn load_recorded(
        storage: StorageRef,
        snapshot_key: &str,
        log_key: &str,
    ) -> Result<Runtime> {
        let snapshot = Self::stored_snapshot(&storage, snapshot_key)?;
        let log = storage
            .get(log_key)
            .map_err(|e| storage_err("cannot read", log_key, e))?;

        let (mut runtime, position) = read_snapshot(&snapshot)?;
        let Some(position) = position else {
            return Err(JSError::Message(format!(
                "load_recorded: the run was not being recorded when snapshot '{snapshot_key}' was made"
            )));
        };
        if position != LogPosition::of(&log) {
            return Err(JSError::Message(format!(
                "load_recorded: snapshot '{snapshot_key}' does not belong to this log: '{log_key}' is of another run, is damaged, or has grown since"
            )));
        }
        let parsed = parse_log(&log)?;
        if parsed.good_len != log.len() as u64 {
            return Err(JSError::Message(format!(
                "load_recorded: log '{log_key}' ends inside an event"
            )));
        }

        runtime.log = LogMode::Recording(LogWriter {
            storage: storage.clone(),
            key: log_key.to_string(),
            bytes: log,
            sealed: ends_the_run(&parsed.events),
        });
        runtime.storage = storage;
        Ok(runtime)
    }

    /// Strict divergence check for one logged answer against live state.
    fn verify_pending_matches(
        &self,
        call_id: u32,
        effect: &str,
        args: &[HostValue],
    ) -> Result<()> {
        let fiber_id = FiberId(call_id);
        let Some(fiber) = self.fibers.iter().find(|f| f.id == fiber_id) else {
            return Err(JSError::Message(format!(
                "log answers call {call_id}, but no such fiber exists"
            )));
        };
        let FiberStatus::BlockedOnHost {
            effect: actual_effect,
            args: actual_args,
        } = &fiber.status
        else {
            return Err(JSError::Message(format!(
                "log answers call {call_id}, but that fiber is not blocked on a host call"
            )));
        };
        let actual_name = self.interpreter.strings.get(*actual_effect).unwrap_or("");
        if actual_name != effect {
            return Err(JSError::Message(format!(
                "log answers effect '{effect}', but the run performed '{actual_name}'"
            )));
        }
        let args_match = actual_args.len() == args.len()
            && actual_args
                .iter()
                .zip(args)
                .all(|(a, b)| host_value_bit_eq(a, b));
        if !args_match {
            return Err(JSError::Message(format!(
                "args for effect '{effect}' do not match the log"
            )));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::{HostKey, HostValue};

    fn sample_answer() -> LogEvent {
        LogEvent::HostAnswer {
            call_id: 3,
            effect: "Ask".to_string(),
            args: vec![
                HostValue::Str("q".to_string()),
                HostValue::Array(vec![HostValue::Float(f64::NAN)]),
            ],
            answer: HostValue::Map(vec![(HostKey::Str("ok".to_string()), HostValue::Int(1))]),
        }
    }

    fn sample_log(events: &[LogEvent]) -> Vec<u8> {
        let header = LogHeader {
            source: "host effect Ask(question: str) -> str; perform Ask!(\"q\")".to_string(),
            grants: vec!["Ask".to_string()],
            fuel: None,
            quantum: crate::fuel::DEFAULT_QUANTUM,
            memory: None,
        };
        let mut bytes = encode_header(&header);
        for e in events {
            bytes.extend_from_slice(&encode_event(e, 0));
        }
        bytes
    }

    #[test]
    fn header_and_events_round_trip() {
        let events = [
            sample_answer(),
            LogEvent::Continue,
            LogEvent::Done {
                result: Some(HostValue::Int(7)),
            },
        ];
        let bytes = sample_log(&events);
        let parsed = parse_log(&bytes).unwrap();
        assert_eq!(parsed.header.source, "host effect Ask(question: str) -> str; perform Ask!(\"q\")");
        assert_eq!(parsed.header.grants, vec!["Ask".to_string()]);
        assert_eq!(parsed.events.len(), 3);
        assert!(matches!(parsed.events[1], (_, LogEvent::Continue)));
        assert_eq!(parsed.good_len, bytes.len() as u64);
        // NaN survives: bit-exact, not PartialEq
        let (_, LogEvent::HostAnswer { args, .. }) = &parsed.events[0] else {
            panic!("expected HostAnswer");
        };
        let HostValue::Array(items) = &args[1] else {
            panic!("expected array arg");
        };
        let HostValue::Float(f) = items[0] else {
            panic!("expected float");
        };
        assert!(f.is_nan());
    }

    #[test]
    fn done_without_result_round_trips() {
        let bytes = sample_log(&[LogEvent::Done { result: None }]);
        let parsed = parse_log(&bytes).unwrap();
        assert!(matches!(
            parsed.events[0],
            (_, LogEvent::Done { result: None })
        ));
    }

    #[test]
    fn torn_tail_is_end_of_log_not_an_error() {
        let complete = sample_log(&[sample_answer()]);
        let good_len = complete.len();
        let mut torn = sample_log(&[sample_answer(), LogEvent::Continue]);
        torn.truncate(good_len + 2); // partial second record
        let parsed = parse_log(&torn).unwrap();
        assert_eq!(parsed.events.len(), 1);
        assert_eq!(parsed.good_len, good_len as u64);
    }

    #[test]
    fn bad_event_tag_is_corruption() {
        let mut bytes = sample_log(&[]);
        // payload = 8-byte stamp + bogus tag byte
        let mut payload = 0u64.to_le_bytes().to_vec();
        payload.push(99);
        bytes.extend_from_slice(&(payload.len() as u32).to_le_bytes());
        bytes.extend_from_slice(&payload);
        let err = parse_log(&bytes).unwrap_err();
        assert!(err.to_string().contains("tag"), "{err}");
    }

    #[test]
    fn events_after_done_are_corruption() {
        let bytes = sample_log(&[LogEvent::Done { result: None }, LogEvent::Continue]);
        let err = parse_log(&bytes).unwrap_err();
        assert!(err.to_string().contains("after Done"), "{err}");
    }

    fn division_by_zero() -> LogEvent {
        LogEvent::Failed {
            kind: FaultKind::DivisionByZero,
            message: "division by zero in 10 / 0".to_string(),
        }
    }

    #[test]
    fn a_crash_round_trips() {
        let events = [LogEvent::Continue, division_by_zero()];
        let parsed = parse_log(&sample_log(&events)).unwrap();
        assert_eq!(parsed.events, events.map(|event| (0, event)));
    }

    #[test]
    fn events_after_a_crash_are_corruption() {
        let bytes = sample_log(&[division_by_zero(), LogEvent::Continue]);
        let err = parse_log(&bytes).unwrap_err();
        assert!(err.to_string().contains("after Done or Failed"), "{err}");
    }

    #[test]
    fn a_crash_with_an_unknown_kind_is_corruption() {
        let mut bytes = sample_log(&[]);
        // After the length of the record, the stamp and the event tag.
        let kind_at = bytes.len() + 4 + 8 + 1;
        bytes.extend_from_slice(&encode_event(&division_by_zero(), 0));
        bytes[kind_at] = 200;
        let err = parse_log(&bytes).unwrap_err();
        assert!(err.to_string().contains("bad fault kind tag 200"), "{err}");
    }

    #[test]
    fn a_crash_must_be_the_recorded_one() {
        let path = temp_path("crash.klog");
        let replay = |source: &str, stamp: u64, event: &LogEvent| {
            let mut bytes = encode_header(&LogHeader {
                source: source.to_string(),
                grants: Vec::new(),
                fuel: None,
                quantum: crate::fuel::DEFAULT_QUANTUM,
                memory: None,
            });
            bytes.extend_from_slice(&encode_event(event, stamp));
            std::fs::write(&path, &bytes).unwrap();
            let err = Runtime::resume_from_log(&path).map(|_| ()).unwrap_err();
            assert_eq!(std::fs::read(&path).unwrap(), bytes, "the log changed");
            err.to_string()
        };
        let steps_of = |source: &str| {
            let mut rt = Runtime::new();
            let _ = rt.eval(source);
            rt.steps_total
        };

        let crashing = "let z = 0; 10 / z";
        let steps = steps_of(crashing);
        assert_eq!(
            replay(crashing, steps, &division_by_zero()),
            "division by zero in 10 / 0"
        );

        let other_kind = LogEvent::Failed {
            kind: FaultKind::Overflow,
            message: "division by zero in 10 / 0".to_string(),
        };
        let harmless = "let z = 1; 10 / z";
        for (source, stamp, event, why) in [
            (crashing, steps + 1, &division_by_zero(), "execution index"),
            (crashing, steps, &other_kind, "not what the log records"),
            (crashing, steps, &LogEvent::Continue, "not what the log records"),
            (harmless, steps_of(harmless), &division_by_zero(), "did not crash"),
        ] {
            let err = replay(source, stamp, event);
            assert!(err.contains("replay diverged at event 0"), "{err}");
            assert!(err.contains(why), "{err}");
        }
    }

    #[test]
    fn a_run_that_cannot_go_on_is_no_crash() {
        let path = temp_path("stuck.klog");
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("host effect Ask(n: i64) -> i64; perform Ask!(1)")
            .unwrap();
        // No program gets here, but a crafted snapshot can.
        let effect = rt.interpreter.strings.intern("Ask");
        rt.fibers[0].status = FiberStatus::Blocked {
            effect,
            args: Vec::new(),
        };
        let err = rt.run_hosted_continue().unwrap_err();
        assert!(err.to_string().contains("cannot run"), "{err}");
        assert!(rt.crash().is_none());
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        assert!(matches!(
            parsed.events.as_slice(),
            [(_, LogEvent::Continue)]
        ));
    }

    #[test]
    fn bad_magic_and_version_are_errors() {
        let err = parse_log(b"NOPE").unwrap_err();
        assert!(err.to_string().contains("magic"), "{err}");
        let mut bytes = sample_log(&[]);
        bytes[4] = 200; // version byte follows the 4-byte magic
        let err = parse_log(&bytes).unwrap_err();
        assert!(err.to_string().contains("version"), "{err}");
    }

    #[test]
    fn bit_eq_is_strict_about_floats() {
        use HostValue::*;
        assert!(host_value_bit_eq(&Float(f64::NAN), &Float(f64::NAN)));
        assert!(!host_value_bit_eq(&Float(0.0), &Float(-0.0)));
        assert!(!host_value_bit_eq(&Int(1), &Float(1.0)));
        let named = |name: &str| vec![("f".to_string(), Str(name.to_string()))];
        let structure = |field| Struct {
            name: "S".to_string(),
            fields: named(field),
        };
        let variant = |payload| Enum {
            name: "E".to_string(),
            variant: "V".to_string(),
            payload,
        };
        let values = [
            structure("a"),
            structure("b"),
            variant(HostPayload::Unit),
            variant(HostPayload::Tuple(vec![Int(1)])),
            variant(HostPayload::Tuple(vec![Float(1.0)])),
            variant(HostPayload::Struct(named("a"))),
            Map(vec![(HostKey::Int(1), Unit)]),
            Map(vec![(HostKey::Int(2), Unit)]),
            Map(vec![(HostKey::Int(1), Bool(true))]),
        ];
        for (i, a) in values.iter().enumerate() {
            for (j, b) in values.iter().enumerate() {
                assert_eq!(host_value_bit_eq(a, b), i == j, "{a:?} and {b:?}");
            }
        }
    }

    use crate::runtime::Runtime;

    fn temp_path(name: &str) -> String {
        let dir = std::env::temp_dir().join("vuzol_replay_test");
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name).to_str().unwrap().to_string()
    }

    #[test]
    fn both_answer_orderings_record_and_replay_faithfully() {
        // Scheduling-determinism tripwire: the host may answer concurrent
        // calls in either order; each order is its own recorded identity
        // and must replay bit-faithfully, landing on the same final value
        // and the same execution index as its live run.
        use crate::host::{HostValue, RunOutcome, to_host_value};
        let source = "host effect Ask(question: str) -> i64;\n\
                      let a = perform Fork!(|| perform Ask!(\"first\"));\n\
                      let b = perform Fork!(|| perform Ask!(\"second\"));\n\
                      match (perform Join!(a), perform Join!(b)) {\n\
                          (Result::Ok(x), Result::Ok(y)) => [x, y],\n\
                          _ => [],\n\
                      }";
        let expected = HostValue::Array(vec![HostValue::Int(1), HostValue::Int(2)]);

        for (label, reversed) in [("in_order", false), ("reversed", true)] {
            let path = temp_path(&format!("orderings_{label}.klog"));
            let mut rt = Runtime::new();
            rt.grant("Ask").unwrap();
            rt.record_to(&path).unwrap();
            let RunOutcome::Pending(calls) = rt.eval_hosted(source).unwrap() else {
                panic!("{label}: expected both fibers to pend");
            };
            let first = calls
                .iter()
                .find(|c| c.args == vec![HostValue::Str("first".into())])
                .unwrap();
            let second = calls
                .iter()
                .find(|c| c.args == vec![HostValue::Str("second".into())])
                .unwrap();
            if reversed {
                rt.resume_with(second.id, HostValue::Int(2)).unwrap();
                rt.resume_with(first.id, HostValue::Int(1)).unwrap();
            } else {
                rt.resume_with(first.id, HostValue::Int(1)).unwrap();
                rt.resume_with(second.id, HostValue::Int(2)).unwrap();
            }
            let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
                panic!("{label}: expected Done");
            };
            assert_eq!(to_host_value(&rt.interpreter, v).unwrap(), expected);
            let live_steps = rt.steps_total;
            drop(rt);

            let (rt2, outcome) = Runtime::resume_from_log(&path).unwrap();
            let RunOutcome::Done(v2) = outcome else {
                panic!("{label}: replay diverged, got a non-Done outcome");
            };
            assert_eq!(to_host_value(&rt2.interpreter, v2).unwrap(), expected);
            assert_eq!(
                rt2.steps_total, live_steps,
                "{label}: replay execution index drifted from the live run"
            );
        }
    }

    #[test]
    fn both_answer_orderings_survive_string_churn_gc() {
        // Same tripwire as above, but the program first churns strings so
        // GC sweeps run and StrId slots get reused before the fibers pend.
        // Replay must still land on identical values and step counts under
        // both host answer orderings, proving StrId reuse is
        // schedule-independent, not just GC-free-path independent.
        use crate::host::{HostValue, RunOutcome, to_host_value};
        let source = "host effect Ask(question: str) -> i64;\n\
                      let digits = [\"0\", \"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\", \"8\", \"9\"];\n\
                      fn decimal(n: i64) -> str { if n < 10 { digits[n] } else { decimal(n / 10) + digits[n % 10] } }\n\
                      let mut w = 0; while w < 5000 { let s = \"x\" + decimal(w); w = w + 1; }\n\
                      let a = perform Fork!(|| perform Ask!(\"first\"));\n\
                      let b = perform Fork!(|| perform Ask!(\"second\"));\n\
                      match (perform Join!(a), perform Join!(b)) {\n\
                          (Result::Ok(x), Result::Ok(y)) => [x, y],\n\
                          _ => [],\n\
                      }";
        let expected = HostValue::Array(vec![HostValue::Int(1), HostValue::Int(2)]);

        for (label, reversed) in [("in_order", false), ("reversed", true)] {
            let path = temp_path(&format!("orderings_churn_{label}.klog"));
            let mut rt = Runtime::new();
            rt.grant("Ask").unwrap();
            rt.record_to(&path).unwrap();
            let RunOutcome::Pending(calls) = rt.eval_hosted(source).unwrap() else {
                panic!("{label}: expected both fibers to pend");
            };
            let first = calls
                .iter()
                .find(|c| c.args == vec![HostValue::Str("first".into())])
                .unwrap();
            let second = calls
                .iter()
                .find(|c| c.args == vec![HostValue::Str("second".into())])
                .unwrap();
            if reversed {
                rt.resume_with(second.id, HostValue::Int(2)).unwrap();
                rt.resume_with(first.id, HostValue::Int(1)).unwrap();
            } else {
                rt.resume_with(first.id, HostValue::Int(1)).unwrap();
                rt.resume_with(second.id, HostValue::Int(2)).unwrap();
            }
            let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
                panic!("{label}: expected Done");
            };
            assert_eq!(to_host_value(&rt.interpreter, v).unwrap(), expected);
            let live_steps = rt.steps_total;
            drop(rt);

            let (rt2, outcome) = Runtime::resume_from_log(&path).unwrap();
            let RunOutcome::Done(v2) = outcome else {
                panic!("{label}: replay diverged, got a non-Done outcome");
            };
            assert_eq!(to_host_value(&rt2.interpreter, v2).unwrap(), expected);
            assert_eq!(
                rt2.steps_total, live_steps,
                "{label}: replay execution index drifted from the live run"
            );
        }
    }

    #[test]
    fn record_to_requires_a_fresh_runtime() {
        let mut rt = Runtime::new();
        rt.eval("1 + 1").unwrap();
        let err = rt.record_to(&temp_path("used.klog")).unwrap_err();
        assert!(err.to_string().contains("fresh runtime"), "{err}");
    }

    #[test]
    fn record_to_rejects_a_snapshot_restored_runtime() {
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.eval_hosted("host effect Ask(n: i64) -> i64; perform Ask!(1)").unwrap();
        let ready = rt.ready_queue.clone();
        let bytes = crate::snapshot::write_runtime(&rt, &ready);
        let mut rt2 = Runtime::from_snapshot(&bytes).unwrap();
        let err = rt2.record_to(&temp_path("restored.klog")).unwrap_err();
        assert!(err.to_string().contains("fresh runtime"), "{err}");
    }

    #[test]
    fn recorded_eval_writes_the_header() {
        let path = temp_path("header.klog");
        let mut rt = Runtime::new();
        rt.grant("Zeta").unwrap();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("host effect Ask(question: str) -> str; perform Ask!(\"q\")").unwrap();
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(parsed.header.source, "host effect Ask(question: str) -> str; perform Ask!(\"q\")");
        // sorted for byte-stable headers regardless of grant order
        assert_eq!(parsed.header.grants, vec!["Ask".to_string(), "Zeta".to_string()]);
    }

    #[test]
    fn grants_freeze_once_a_recorded_run_starts() {
        let path = temp_path("frozen.klog");
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("host effect Ask(n: i64) -> i64; perform Ask!(1)").unwrap();
        let err = rt.grant("Late").unwrap_err();
        assert!(err.to_string().contains("frozen"), "{err}");
    }

    #[test]
    fn armed_runtime_rejects_ast_entry_points() {
        let path = temp_path("armed.klog");
        let mut rt = Runtime::new();
        rt.record_to(&path).unwrap();
        let err = rt.eval("1 + 1").unwrap_err();
        assert!(err.to_string().contains("eval_hosted"), "{err}");
    }

    use crate::host::{HostValue as HV, RunOutcome};

    #[test]
    fn recording_captures_answers_continues_and_done_in_order() {
        let path = temp_path("session.klog");
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        let RunOutcome::Pending(calls) = rt
            .eval_hosted(
                "host effect Ask(question: str) -> i64;\n\
                 let a = perform Fork!(|| perform Ask!(\"first\"));\n\
                 let b = perform Fork!(|| perform Ask!(\"second\"));\n\
                 match (perform Join!(a), perform Join!(b)) {\n\
                     (Result::Ok(x), Result::Ok(y)) => [x, y],\n\
                     _ => [],\n\
                 }",
            )
            .unwrap()
        else {
            panic!("expected Pending");
        };
        assert_eq!(calls.len(), 2);
        let first = calls
            .iter()
            .find(|c| c.args == vec![HV::Str("first".into())])
            .unwrap();
        let second = calls
            .iter()
            .find(|c| c.args == vec![HV::Str("second".into())])
            .unwrap();

        // answer out of order, in two batches with a continue between
        rt.resume_with(second.id, HV::Int(2)).unwrap();
        let RunOutcome::Pending(_) = rt.run_hosted_continue().unwrap() else {
            panic!("first still pending");
        };
        rt.resume_with(first.id, HV::Int(1)).unwrap();
        let RunOutcome::Done(_) = rt.run_hosted_continue().unwrap() else {
            panic!("expected Done");
        };

        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        let kinds: Vec<u8> = parsed
            .events
            .iter()
            .map(|(_, e)| match e {
                LogEvent::HostAnswer { .. } => 1,
                LogEvent::Continue => 2,
                LogEvent::Done { .. } => 3,
                LogEvent::Refuel { .. } => 4,
                LogEvent::MemoryRaise { .. } => 5,
                LogEvent::Failed { .. } => 6,
            })
            .collect();
        assert_eq!(kinds, vec![1, 2, 1, 2, 3]);
        let (_, LogEvent::HostAnswer { effect, args, answer, .. }) = &parsed.events[0] else {
            panic!();
        };
        assert_eq!(effect, "Ask");
        assert_eq!(args, &vec![HV::Str("second".into())]);
        assert_eq!(answer, &HV::Int(2));
        let (_, LogEvent::Done { result }) = &parsed.events[4] else {
            panic!();
        };
        assert_eq!(
            result,
            &Some(HV::Array(vec![HV::Int(1), HV::Int(2)]))
        );
    }

    #[test]
    fn unconvertible_final_result_records_done_without_a_value() {
        let path = temp_path("fnresult.klog");
        let mut rt = Runtime::new();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("|x| x").unwrap();
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        assert!(matches!(
            parsed.events.as_slice(),
            [(_, LogEvent::Done { result: None })]
        ));
    }

    #[test]
    fn recording_io_failure_surfaces_before_the_run_starts() {
        let mut rt = Runtime::new();
        rt.record_to("/nonexistent_dir_vuzol/x.klog").unwrap();
        let err = rt.eval_hosted("1 + 1").unwrap_err();
        assert!(err.to_string().contains("cannot create log"), "{err}");
    }

    #[test]
    fn flagship_record_crash_recover_then_full_replay() {
        let path = temp_path("flagship.klog");
        let script = "host effect Ask(question: str) -> i64;\n\
                      let a = perform Fork!(|| perform Ask!(\"one\"));\n\
                      let b = perform Fork!(|| perform Ask!(\"two\"));\n\
                      match (perform Join!(a), perform Join!(b)) {\n\
                          (Result::Ok(x), Result::Ok(y)) => [x, y],\n\
                          _ => [],\n\
                      }";

        // original run: answer only "one", then the process "dies"
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        let RunOutcome::Pending(calls) = rt.eval_hosted(script).unwrap() else {
            panic!()
        };
        let one = calls
            .iter()
            .find(|c| c.args == vec![HV::Str("one".into())])
            .unwrap();
        rt.resume_with(one.id, HV::Int(10)).unwrap();
        let expected_two_id = calls
            .iter()
            .find(|c| c.args == vec![HV::Str("two".into())])
            .unwrap()
            .id;
        drop(rt);

        // recovery: replay catches up and surfaces the unanswered call
        let (mut rt2, outcome) = Runtime::resume_from_log(&path).unwrap();
        let RunOutcome::Pending(remaining) = outcome else {
            panic!("expected the unanswered call to resurface");
        };
        assert_eq!(remaining.len(), 1);
        assert_eq!(remaining[0].id, expected_two_id);
        assert_eq!(remaining[0].effect, "Ask");
        assert_eq!(remaining[0].args, vec![HV::Str("two".into())]);

        rt2.resume_with(remaining[0].id, HV::Int(20)).unwrap();
        let RunOutcome::Done(v) = rt2.run_hosted_continue().unwrap() else {
            panic!()
        };
        let hv = crate::host::to_host_value(&rt2.interpreter, v).unwrap();
        assert_eq!(hv, HV::Array(vec![HV::Int(10), HV::Int(20)]));
        drop(rt2);

        // the healed log now replays end-to-end without any live answers
        let (_rt3, outcome) = Runtime::resume_from_log(&path).unwrap();
        let RunOutcome::Done(_) = outcome else {
            panic!("complete log must replay straight to Done");
        };
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        assert!(matches!(
            parsed.events.last(),
            Some((_, LogEvent::Done { result: Some(_) }))
        ));
    }

    #[test]
    fn replay_is_self_contained_no_script_needed() {
        let path = temp_path("selfcontained.klog");
        let mut rt = Runtime::new();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("40 + 2").unwrap();
        drop(rt);
        let (_rt, outcome) = Runtime::resume_from_log(&path).unwrap();
        let RunOutcome::Done(v) = outcome else { panic!() };
        assert_eq!(v, crate::value::JSValue::Int(42));
    }

    #[test]
    fn mid_batch_crash_auto_continues_and_heals_the_log() {
        let path = temp_path("midbatch.klog");
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        let RunOutcome::Pending(calls) = rt.eval_hosted("host effect Ask(question: str) -> i64; perform Ask!(\"q\")").unwrap() else {
            panic!()
        };
        // answer but never call run_hosted_continue — died mid-batch
        rt.resume_with(calls[0].id, HV::Int(5)).unwrap();
        drop(rt);

        let (_rt2, outcome) = Runtime::resume_from_log(&path).unwrap();
        let RunOutcome::Done(v) = outcome else {
            panic!("auto-continue must finish the run");
        };
        assert_eq!(v, crate::value::JSValue::Int(5));
        // the auto-continue and completion were recorded
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        assert!(matches!(parsed.events.last(), Some((_, LogEvent::Done { .. }))));
    }

    /// The execution-index stamp at which `perform Ask!("q")` first blocks
    /// on the host. Forged single-event logs must carry it so the per-event
    /// stamp check passes and the intended (args/effect/id) divergence is
    /// what trips, not a spurious execution-index mismatch.
    fn ask_q_block_stamp() -> u64 {
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&temp_path("stamp_probe.klog")).unwrap();
        rt.eval_hosted("host effect Ask(question: str) -> str; perform Ask!(\"q\")").unwrap();
        rt.steps_total
    }

    /// A log whose single event is forged; the genuine run performs
    /// Ask!("q") and any mismatch with the forged record must diverge.
    fn forged_log(path: &str, event: LogEvent) -> String {
        let p = temp_path(path);
        let header = LogHeader {
            source: "host effect Ask(question: str) -> str; perform Ask!(\"q\")".to_string(),
            grants: vec!["Ask".to_string()],
            fuel: None,
            quantum: crate::fuel::DEFAULT_QUANTUM,
            memory: None,
        };
        let mut bytes = encode_header(&header);
        bytes.extend_from_slice(&encode_event(&event, ask_q_block_stamp()));
        std::fs::write(&p, &bytes).unwrap();
        p
    }

    #[test]
    fn tampered_args_diverge() {
        let p = forged_log(
            "tamper_args.klog",
            LogEvent::HostAnswer {
                call_id: 0,
                effect: "Ask".to_string(),
                args: vec![HV::Str("FORGED".into())],
                answer: HV::Int(1),
            },
        );
        let Err(err) = Runtime::resume_from_log(&p) else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("diverged at event 0"), "{err}");
        assert!(err.to_string().contains("args"), "{err}");
    }

    #[test]
    fn tampered_effect_name_diverges() {
        let p = forged_log(
            "tamper_effect.klog",
            LogEvent::HostAnswer {
                call_id: 0,
                effect: "Evil".to_string(),
                args: vec![HV::Str("q".into())],
                answer: HV::Int(1),
            },
        );
        let Err(err) = Runtime::resume_from_log(&p) else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("'Evil'"), "{err}");
    }

    #[test]
    fn tampered_call_id_diverges() {
        let p = forged_log(
            "tamper_id.klog",
            LogEvent::HostAnswer {
                call_id: 42,
                effect: "Ask".to_string(),
                args: vec![HV::Str("q".into())],
                answer: HV::Int(1),
            },
        );
        let Err(err) = Runtime::resume_from_log(&p) else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("no such fiber"), "{err}");
    }

    #[test]
    fn premature_done_diverges() {
        let p = forged_log("early_done.klog", LogEvent::Done { result: None });
        let Err(err) = Runtime::resume_from_log(&p) else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("still pending"), "{err}");
    }

    #[test]
    fn tampered_final_result_diverges() {
        let path = temp_path("tamper_done.klog");
        let mut rt = Runtime::new();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("40 + 2").unwrap();
        drop(rt);
        // rewrite the log with a forged Done value
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        let mut bytes = encode_header(&parsed.header);
        // Preserve the original Done's stamp so the failure is the forged
        // result, not a stamp mismatch.
        let (stamp, _) = parsed.events[0];
        bytes.extend_from_slice(&encode_event(
            &LogEvent::Done {
                result: Some(HV::Int(999)),
            },
            stamp,
        ));
        std::fs::write(&path, &bytes).unwrap();
        let Err(err) = Runtime::resume_from_log(&path) else {
            panic!("expected error");
        };
        assert!(err.to_string().contains("final result"), "{err}");
    }

    #[test]
    fn tampered_answer_diverges_when_it_propagates() {
        // `answer` is an input to re-execution, not itself a verified field,
        // so tampering it alone must not be caught at its own event — only
        // once it flows into a later verified arg (here, the pass-back).
        let path = temp_path("tamper_answer.klog");
        let script = "host effect Ask(n: i64) -> i64;\n\
                      let x = perform Ask!(0);\n\
                      let y = perform Ask!(x);\n\
                      y";
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        let RunOutcome::Pending(calls) = rt.eval_hosted(script).unwrap() else {
            panic!()
        };
        rt.resume_with(calls[0].id, HV::Int(7)).unwrap();
        let RunOutcome::Pending(calls2) = rt.run_hosted_continue().unwrap() else {
            panic!()
        };
        rt.resume_with(calls2[0].id, HV::Int(1)).unwrap();
        rt.run_hosted_continue().unwrap();
        drop(rt);

        // rewrite the log with event 0's answer forged: 7 -> 999
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        let mut bytes = encode_header(&parsed.header);
        for (i, (stamp, event)) in parsed.events.iter().enumerate() {
            if i == 0 {
                let LogEvent::HostAnswer {
                    call_id,
                    effect,
                    args,
                    answer: _,
                } = event
                else {
                    panic!("expected event 0 to be a HostAnswer");
                };
                bytes.extend_from_slice(&encode_event(
                    &LogEvent::HostAnswer {
                        call_id: *call_id,
                        effect: effect.clone(),
                        args: args.clone(),
                        answer: HV::Int(999),
                    },
                    *stamp,
                ));
            } else {
                bytes.extend_from_slice(&encode_event(event, *stamp));
            }
        }
        std::fs::write(&path, &bytes).unwrap();

        // the second HostAnswer's recorded args say [Int(7)], but the
        // re-executed run (fed the forged 999) performs Ask!(999)
        let Err(err) = Runtime::resume_from_log(&path) else {
            panic!("expected error");
        };
        let msg = err.to_string();
        assert!(msg.contains("diverged at event"), "{msg}");
        assert!(msg.contains("args"), "{msg}");
    }

    #[test]
    fn torn_tail_recovers_and_reseals_the_log() {
        let path = temp_path("torn.klog");
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        let RunOutcome::Pending(calls) = rt.eval_hosted("host effect Ask(question: str) -> i64; perform Ask!(\"q\")").unwrap() else {
            panic!()
        };
        rt.resume_with(calls[0].id, HV::Int(5)).unwrap();
        rt.run_hosted_continue().unwrap();
        drop(rt);

        // crash mid-append: chop bytes off the tail (into the Done record)
        let full = std::fs::read(&path).unwrap();
        std::fs::write(&path, &full[..full.len() - 3]).unwrap();

        let (_rt, outcome) = Runtime::resume_from_log(&path).unwrap();
        let RunOutcome::Done(v) = outcome else { panic!() };
        assert_eq!(v, crate::value::JSValue::Int(5));
        // the tail was truncated and Done re-sealed: the log parses complete
        let parsed = parse_log(&std::fs::read(&path).unwrap()).unwrap();
        assert!(matches!(parsed.events.last(), Some((_, LogEvent::Done { .. }))));
    }

    #[test]
    fn nan_crossing_the_boundary_replays_without_false_divergence() {
        let path = temp_path("nan.klog");
        let script = "host effect Ask(value: f64) -> f64;\n\
                      let x = perform Ask!(0.5);\n\
                      let y = perform Ask!(x);\n\
                      y";
        let mut rt = Runtime::new();
        rt.grant("Ask").unwrap();
        rt.record_to(&path).unwrap();
        let RunOutcome::Pending(calls) = rt.eval_hosted(script).unwrap() else {
            panic!()
        };
        // answer NaN; the script passes it back as the second call's arg,
        // so the recorded args contain NaN and strict verify must not trip
        rt.resume_with(calls[0].id, HV::Float(f64::NAN)).unwrap();
        let RunOutcome::Pending(calls2) = rt.run_hosted_continue().unwrap() else {
            panic!()
        };
        rt.resume_with(calls2[0].id, HV::Float(1.0)).unwrap();
        rt.run_hosted_continue().unwrap();
        drop(rt);

        let (_rt, outcome) = Runtime::resume_from_log(&path).unwrap();
        assert!(matches!(outcome, RunOutcome::Done(_)));
    }

    #[test]
    fn snapshot_effect_is_suppressed_during_replay() {
        let dir = std::env::temp_dir().join("vuzol_replay_test");
        let snap = dir.join("replayed.snap");
        let log = temp_path("with_snapshot.klog");
        let script = format!(
            "let outcome = perform Snapshot!(\"{}\");\n outcome",
            snap.to_str().unwrap()
        );
        let mut rt = Runtime::new();
        rt.record_to(&log).unwrap();
        rt.eval_hosted(&script).unwrap();
        drop(rt);
        assert!(snap.exists(), "the recorded run wrote the snapshot");
        std::fs::remove_file(&snap).unwrap();

        let (rt2, outcome) = Runtime::resume_from_log(&log).unwrap();
        assert!(
            !snap.exists(),
            "replay is read-only reconstruction: no snapshot files"
        );
        let RunOutcome::Done(state) = outcome else {
            panic!("expected the state that Snapshot! answered");
        };
        assert_eq!(rt2.interpreter.to_string(state), "SnapshotState::Saved");
    }

    #[test]
    fn header_roundtrips_fuel_config() {
        let h = LogHeader {
            source: "1".to_string(),
            grants: vec![],
            fuel: Some(9000),
            quantum: 512,
            memory: Some(64 * 1024 * 1024),
        };
        let bytes = encode_header(&h);
        let parsed = parse_log(&bytes).unwrap();
        assert_eq!(parsed.header, h);
    }

    #[test]
    fn the_digest_of_a_log_is_fnv_1a() {
        // A published test vector. Snapshots on disk have such digests.
        let expected = LogPosition {
            len: 6,
            digest: 0x8594_4171_f739_67e8,
        };
        assert_eq!(LogPosition::of(b"foobar"), expected);
    }

    #[test]
    fn crafted_position_in_a_torn_log_is_rejected() {
        let (log, snap) = (temp_path("torn_match.klog"), temp_path("torn_match.snap"));
        let mut torn = sample_log(&[LogEvent::Continue]);
        torn.pop();
        let rt = Runtime::new();
        let bytes =
            crate::snapshot::write_snapshot(&rt, &rt.ready_queue, Some(LogPosition::of(&torn)));
        std::fs::write(&log, &torn).unwrap();
        std::fs::write(&snap, bytes).unwrap();
        let storage = crate::storage::default_storage();
        let Err(err) = Runtime::load_recorded(storage, &snap, &log) else {
            panic!("the next event would be written after half of one");
        };
        assert!(err.to_string().contains("ends inside an event"), "{err}");
    }

    #[test]
    fn events_carry_execution_index_stamps() {
        let mut bytes = encode_header(&LogHeader {
            source: "1".to_string(),
            grants: vec![],
            fuel: None,
            quantum: crate::fuel::DEFAULT_QUANTUM,
            memory: None,
        });
        bytes.extend_from_slice(&encode_event(&LogEvent::Continue, 777));
        bytes.extend_from_slice(&encode_event(&LogEvent::Refuel { amount: 5 }, 900));
        let parsed = parse_log(&bytes).unwrap();
        assert_eq!(parsed.events[0], (777, LogEvent::Continue));
        assert_eq!(parsed.events[1], (900, LogEvent::Refuel { amount: 5 }));
    }

    #[test]
    fn recorded_out_of_fuel_run_replays_through_its_refuel() {
        let log = temp_path("refuel.klog");
        let source = "let mut x = 0; while x < 200 { x = x + 1; } x";
        let (spent_first, final_steps);
        {
            let mut rt = Runtime::new();
            rt.set_fuel(Some(100)).unwrap();
            rt.record_to(&log).unwrap();
            let out = rt.eval_hosted(source).unwrap();
            let RunOutcome::OutOfFuel { spent } = out else {
                panic!("expected OutOfFuel");
            };
            spent_first = spent;
            rt.add_fuel(1_000_000).unwrap();
            let RunOutcome::Done(_) = rt.run_hosted_continue().unwrap() else {
                panic!("expected Done after refuel");
            };
            final_steps = rt.steps_total;
        }
        let (rt2, outcome) = Runtime::resume_from_log(&log).unwrap();
        assert!(matches!(outcome, RunOutcome::Done(_)));
        assert_eq!(rt2.steps_total, final_steps);
        assert!(spent_first >= 100);
    }

    #[test]
    fn refuel_without_continue_recovers_via_auto_continue() {
        use crate::host::to_host_value;
        let log = temp_path("refuel_crash.klog");
        let source = "let mut x = 0; while x < 200 { x = x + 1; } x";
        {
            let mut rt = Runtime::new();
            rt.set_fuel(Some(100)).unwrap();
            rt.record_to(&log).unwrap();
            let RunOutcome::OutOfFuel { .. } = rt.eval_hosted(source).unwrap() else {
                panic!("expected OutOfFuel");
            };
            // The host records its intent to resume — the Refuel event is
            // synced write-ahead before the meter is topped up...
            rt.add_fuel(1_000_000).unwrap();
            // ...then the host crashes before ever calling continue. The log
            // now ends with a trailing Refuel and no Continue.
            drop(rt);
        }
        // Recovery must honor the recorded Refuel as the resume intent and
        // auto-continue to the run's true end, not return OutOfFuel with a
        // meter that add_fuel would then reject.
        let (rt2, outcome) = Runtime::resume_from_log(&log).unwrap();
        let RunOutcome::Done(v) = outcome else {
            panic!("expected Done after auto-continue past the trailing Refuel");
        };
        assert_eq!(
            to_host_value(&rt2.interpreter, v).unwrap(),
            HostValue::Int(200)
        );
        // The auto-continue was recorded live, sealing the log. A second
        // recovery must replay that now-complete log to the same Done.
        let (rt3, outcome2) = Runtime::resume_from_log(&log).unwrap();
        let RunOutcome::Done(v2) = outcome2 else {
            panic!("second recovery did not reach Done");
        };
        assert_eq!(
            to_host_value(&rt3.interpreter, v2).unwrap(),
            HostValue::Int(200)
        );
    }

    #[test]
    fn fuel_config_is_frozen_while_recording() {
        let log = temp_path("frozen_fuel.klog");
        let mut rt = Runtime::new();
        rt.set_fuel(Some(100)).unwrap();
        rt.record_to(&log).unwrap();
        rt.eval_hosted("while true { let x = 1; }").unwrap();
        assert!(rt.set_fuel(None).is_err());
        assert!(rt.set_quantum(5).is_err());
    }

    #[test]
    fn memory_raise_records_and_replays_bit_exact() {
        let path = temp_path("memraise.klog");
        let final_v = {
            let mut rt = Runtime::new();
            rt.set_memory_limit(Some(1024 * 1024)).unwrap();
            rt.record_to(&path).unwrap();
            let outcome = rt
                .eval_hosted(
                    "let a = []; let mut i = 0;\n\
                     while i < 100000 { a.push(i); i = i + 1; }\n\
                     i",
                )
                .unwrap();
            assert!(matches!(outcome, RunOutcome::OutOfMemory { .. }));
            rt.raise_memory_limit(64 * 1024 * 1024).unwrap();
            let RunOutcome::Done(v) = rt.run_hosted_continue().unwrap() else {
                panic!("expected Done after raise");
            };
            v
        };
        let (rt2, outcome) = Runtime::resume_from_log(&path).unwrap();
        let RunOutcome::Done(v2) = outcome else {
            panic!("replay must reach Done, got {outcome:?}");
        };
        assert_eq!(final_v, v2);
        assert_eq!(rt2.interpreter.heap.limit, Some(64 * 1024 * 1024));
    }

    #[test]
    fn set_memory_limit_is_frozen_while_recording() {
        let path = temp_path("memfrozen.klog");
        let mut rt = Runtime::new();
        rt.record_to(&path).unwrap();
        let _ = rt.eval_hosted("1").unwrap();
        let err = rt.set_memory_limit(Some(1)).unwrap_err();
        assert!(err.to_string().contains("frozen"), "{err}");
    }

    #[test]
    fn identical_runs_produce_bit_identical_logs() {
        let (a, b) = (temp_path("det_a.klog"), temp_path("det_b.klog"));
        let source = "let mut x = 0; while x < 500 { x = x + 1; } x";
        for path in [&a, &b] {
            let mut rt = Runtime::new();
            rt.set_fuel(Some(1_000_000)).unwrap();
            rt.record_to(path).unwrap();
            let RunOutcome::Done(_) = rt.eval_hosted(source).unwrap() else {
                panic!("expected Done");
            };
        }
        assert_eq!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
    }

    #[test]
    fn stamp_mismatch_is_a_divergence() {
        let path = temp_path("stamp_mismatch.klog");
        let mut rt = Runtime::new();
        rt.record_to(&path).unwrap();
        rt.eval_hosted("40 + 2").unwrap();
        drop(rt);
        // Overwrite the u64 stamp (first 8 bytes of the event payload, right
        // after the 4-byte length prefix) of the first event record with a
        // wrong execution index. The length prefix stays valid, so the log
        // still parses and the failure must come from the stamp check.
        let bytes = std::fs::read(&path).unwrap();
        let parsed = parse_log(&bytes).unwrap();
        let header_len = encode_header(&parsed.header).len();
        let stamp_off = header_len + 4; // skip the u32 length prefix
        let mut tampered = bytes.clone();
        tampered[stamp_off..stamp_off + 8]
            .copy_from_slice(&u64::MAX.to_le_bytes());
        std::fs::write(&path, &tampered).unwrap();
        let Err(err) = Runtime::resume_from_log(&path) else {
            panic!("expected error");
        };
        assert!(
            err.to_string().contains("execution index mismatch"),
            "{err}"
        );
    }
}
