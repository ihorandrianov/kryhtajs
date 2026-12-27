# Vuzol

*вузол (vuzol)* is Ukrainian for "knot" or "node".

Vuzol is an effects-first language and durable workflow runtime, written in
Rust. Programs do I/O by performing effects, run concurrent work in
deterministic fibers, and can save their whole execution state and resume it
later. Blocks, functions, closures, and `match` are written as in Rust. The
[language reference](docs/language-reference.md) describes the syntax and the
semantics.

Vuzol checks the types and the effects of a program before the first step. A
program that adds a string to a number, misses a case in a `match`, or performs
an effect that nothing handles does not start. The effects of a function are part
of its type, so `fn report(n: i64) / {Print}` can print and do nothing else.

## CEKH machine

The interpreter walks the AST directly and keeps its state in four parts:

- **C** (control) is the current expression or statement.
- **E** (environment) holds the variable bindings.
- **K** (kontinuation) is what to do next.
- **H** (handlers) holds the installed effect handlers.

The continuation is plain data, so a handler can capture it and resume it
later. Algebraic effects are built on that.

## Build

```bash
cargo build --bin vuzol
cargo run --bin vuzol           # REPL
cargo run --bin vuzol file.vzl  # Run file
cargo run --bin vuzol -- --check file.vzl  # Check types and effects, run nothing
```

The Asteria mission demo uses most of the language and checkpoints itself
partway through:

```bash
cargo run --bin vuzol examples/asteria_mission.vzl
cargo run --bin vuzol -- --resume asteria-mission.snap
```

## Example

```vuzol
// Pattern matching
fn fib(n: i64) -> i64 {
    match n {
        0 => 0,
        1 => 1,
        x => fib(x - 1) + fib(x - 2),
    }
}

// Algebraic effects
effect Get() -> i64;
effect Put(value: i64) -> i64;

handle {
    let x = perform Get!();
    perform Put!(x + 1);
    perform Get!()
} with {
    Get!(resume) -> resume(42),
    Put!(value, resume) -> resume(value * 2),
}
```

## Errors

A mistake in names, types, or effects is reported before the program runs, with
the place and often a way to fix it:

```vuzol,refused
let items = 3;
"items: " + items
```

```text
error[E0308]: mismatched types
 --> <program>:2:13
  |
2 | "items: " + items
  | ---------   ^^^^^ expected `str`, found `i64`
  | |
  | expected because of this value
```

On the command line, `vuzol file.vzl` prints this to stderr and exits with 1.
`vuzol --check file.vzl` checks a file and runs nothing. From Rust, `rt.eval` and
`rt.eval_hosted` return `JSError::Rejected`, which has the list of diagnostics as
data and prints as above. `rt.check` returns the warnings of a program without
running it.

Vuzol has no exceptions. A failure of a program that runs is a value, an effect,
or a fault:

- **Expected failures** are values. Return `Result::Err(reason)` or an enum of
  your own and take it apart with `match`. A value that may be absent is an
  `Option`.
- **Recoverable failures** are effects. Call `perform Fail!(reason)` and let a
  handler decide. The handler can call `resume(fallback)` to continue from
  the `perform`. If it returns without resuming, the handled block stops and
  the clause's value becomes the block's result. An effect that returns `!`
  cannot be resumed, so its clause gets no `resume`.
- **Faults** end the fiber. They come from a value or a limit, such as an index out
  of range, a division by zero, or no more fuel. A fault in the root fiber ends
  the program. A fault in a child fiber comes back as `Result::Err(fault)` to the
  fiber that joins it.

```vuzol
// Recoverable: the handler's value replaces the block's
effect Fail(reason: str) -> !;

let r = handle {
    perform Fail!("boom");
    "unreachable"
} with {
    Fail!(msg) -> msg,
};  // r == "boom"

// Fibers: Join returns the fiber's result or its error as a value
let f = perform Fork!(|| 42);
match perform Join!(f) {
    Result::Ok(value) => value,          // fiber returned: value == 42
    Result::Err(Fault::OutOfFuel) => 0,  // fiber crashed: the fault says why
    Result::Err(_) => 1,
}
```

## Durable execution

A running program, including every suspended fiber, can save itself to a
self-contained snapshot file. A later process can resume from that file, even
after the first process has exited:

```vuzol,no_run
match perform Snapshot!("job.snap") {
    SnapshotState::Saved => perform Print!("checkpoint written"),
    SnapshotState::Restored => perform Print!("welcome back"),
}
```

```bash
vuzol job.vzl             # runs, writes job.snap at the Snapshot! call
vuzol --resume job.snap   # resumes inside that call, which returns SnapshotState::Restored
```

The snapshot holds the whole machine state: fibers, heap, continuations, the
AST, and the types of everything that later programs can use. Resuming does not
need the original source file. A snapshot or a replay log from a version of Vuzol
with another format is refused.

## Host effects

The Rust program that embeds Vuzol is the host. A script asks the host for
work the language cannot do, such as a network call, a file read, or a
person's approval. It does this by performing a `host effect` that the host
granted with `rt.grant`. When no `handle` block in the script catches that effect,
the fiber suspends and the host answers it from Rust:

```rust
use vuzol::{HostValue, Result, RunOutcome, Runtime};

fn main() -> Result<()> {
    let mut rt = Runtime::new();
    rt.grant("AskHuman")?;

    let mut outcome = rt.eval_hosted(
        "host effect AskHuman(question: str) -> str;\n\
         let answer = perform AskHuman!(\"Approve the deploy?\");\n\
         perform Print!(answer);\n\
         answer",
    )?;

    while let RunOutcome::Pending(calls) = outcome {
        for call in calls {
            println!("host got effect {}({:?})", call.effect, call.args);
            rt.resume_with(call.id, HostValue::Str("approved".to_string()))?;
        }
        outcome = rt.run_hosted_continue()?;
    }

    Ok(())
}
```

- A script that needs a host effect which is not granted does not start. That
  includes the effects of its fibers. The error points at the `perform` or at the
  `Fork!`. `rt.eval` runs only scripts that need no host effect at all.
- The runtime checks an answer against the result type that the script declares,
  down to every field. `rt.resume_with` returns an error for a wrong answer. The
  script and the replay log never see it, and the call stays pending.
- Other fibers keep running while one waits on a host call. When the ready
  queue is empty, the runtime returns every pending call together in
  `RunOutcome::Pending`. The host can answer any subset of them, in any
  order, before it continues the run.
- `rt.snapshot(path)` saves pending calls, and restoring the snapshot brings
  them back. A process can suspend on a tool call and exit. A later process
  restores the snapshot and gets the same pending call.
- Effect arguments and host answers are `HostValue`s, and `HostValue::Unit`
  is the unit value `()`. `HostValue::Int` is an `i64` and `HostValue::Float`
  is an `f64`, and one does not stand in for the other. Vuzol has no null. When
  your data holds a JSON `null`, send what the declared type has for it, such as
  `Option::None` as a `HostValue::Enum`.
- Structs and enums cross as `HostValue::Struct` and `HostValue::Enum`, with the
  names of their type, variant, and fields as text.

`cargo run --example host_effect` runs this loop end to end.

## Durable storage

By default, snapshots and replay logs are files on the local filesystem. A
host can store them somewhere else by implementing the `DurableStorage`
trait:

```rust
use std::sync::Arc;
use vuzol::{Runtime, StorageRef};

// Your adapter can use S3, a database, or another durable blob store.
let storage: StorageRef = Arc::new(MyRemoteStorage::new());
let mut rt = Runtime::with_storage(storage.clone());

// Snapshot! strings and record_to arguments are opaque storage keys.
rt.record_to("runs/job-42/replay")?;
let outcome = rt.eval_hosted(source)?;

// In another process, using the same backend:
let restored = Runtime::load_snapshot(storage.clone(), "runs/job-42/checkpoint")?;
let (replayed, outcome) =
    Runtime::resume_from_log_with_storage(storage, "runs/job-42/replay")?;
```

`DurableStorage` is synchronous and must be `Send + Sync`. `put` must
replace the whole blob atomically and durably before it returns success.
Without that guarantee, the replay log is not write-ahead. Because storage
calls block, a service can run each `Runtime` on its own worker thread or
task, so slow storage delays only that workflow.

Vuzol does not stop two processes from writing the same run. A distributed
deployment must make sure one process at a time owns each run, usually with a
fenced lease.

## Deterministic replay log

The runtime can record every host answer to an append-only binary log before
the script receives it. The log also stores the script source and the grant
set. A new process can rebuild the exact run from the log alone. It
re-executes the embedded source and feeds it the recorded answers, so it
needs no snapshot.

    let mut rt = Runtime::new();
    rt.grant("FetchUrl")?;
    rt.record_to("run.vlog")?;          // start recording
    let outcome = rt.eval_hosted(src)?; // writes the header, then records the run
    // ... normal host loop: resume_with / run_hosted_continue ...

    // later, in a different process:
    let (mut rt, outcome) = Runtime::resume_from_log("run.vlog")?;
    // replay is done; unanswered calls are pending again and recording continues

Replay checks every host call against the log. The call id, the effect name,
and the arguments must match the log bit for bit. At the end, replay compares
the final result with the recorded one. Any mismatch is a divergence error.
The log embeds the source, so a divergence means the run was nondeterministic
or someone edited the log.

Replay does not write snapshot files, so `Snapshot!` does nothing during
replay. `Print!` still prints, because the printed output is part of the
audit trail.

Replay checks the type of each recorded answer, and an answer of another type ends
it with an error. An edited answer of the right type is caught later, when it
changes a checked argument or the final result.

If the program crashes, the last event of the log is the crash, with the kind and
the text of the error. Replay checks that the program fails at the same step with
the same error, and returns that error. A log that ends
with neither a result nor a crash belongs to a run that is still going or whose
host died. `rt.crash()` returns the error of the
program, so a host can tell it from an error of its own storage. After a crash,
`resume_with`, `add_fuel`, and `raise_memory_limit` are refused.

From the command line, record with `vuzol --record run.vlog script.vzl` and
replay with `vuzol --replay run.vlog`.

### Pause a run and move it

A host can stop a run at the end of a slice, save it, and go on with it
elsewhere. The log comes out as if the run had never stopped.

    let handle = rt.pause_handle();     // can go to another thread
    handle.request();                   // the run stops at the end of its slice
    // eval_hosted, run_hosted_continue, or resume_paused returns RunOutcome::Paused
    rt.snapshot("run.snap")?;

    // later, with copies of run.snap and run.vlog:
    let mut rt = Runtime::load_recorded(storage, "run.snap", "run.vlog")?;
    let outcome = rt.resume_paused()?;

- A pause is not in the log. While the run is paused, only `resume_paused`
  continues it, and answers, fuel, and memory are refused.
- A request ends when the run stops for any reason. If the run stops to wait for
  the host instead, ask again.
- `load_recorded` also takes a snapshot of a run that waits for the host or is out
  of fuel or memory. `rt.waiting()` lists the calls without an answer.
- `load_recorded` refuses a log of another run, a damaged log, and a log that has
  grown since the snapshot. It compares a hash that finds mix-ups, not forgery.
- The snapshot must come from `rt.snapshot` while the run was being recorded. The
  file of the program's own `Snapshot!` does not work. `Runtime::load_snapshot`
  restores either one, without a log.

A host that keeps runs durable this way may not want the files of `Snapshot!`.
After `rt.set_program_snapshots(ProgramSnapshots::Ignore)` the effect writes
nothing and still returns `SnapshotState::Saved`. No snapshot or log stores this
setting, so set it again after a restore. `resume_from_log` can run the program
past the end of the log before it returns, and stores snapshots while it does.

`cargo run --example pause_and_move` pauses a run, moves it, and replays its log.

## Fuel

A runtime can have a fuel budget, counted in interpreter steps. Each step
spends one unit of fuel. When the budget runs out, the run pauses instead of
looping forever. Use a budget for scripts you do not trust or that may never
finish.

```bash
vuzol --fuel 100000 script.vzl   # exits 1: "out of fuel after N steps"
```

`rt.set_fuel(Some(n))` works only on a fresh runtime, because the budget is
part of the run's identity. It applies to plain runs and recorded runs.
`--replay` rejects `--fuel`, because replay reads the budget from the log
header.

A fork can move part of the parent's fuel into its own budget with
`perform ForkWith!(f, ForkOptions { fuel: Option::Some(n) })`. When that child
runs out, the parent's budget is unaffected, and joining the child returns
`Result::Err(Fault::OutOfFuel)`.

When the root budget runs out, the host gets
`RunOutcome::OutOfFuel { spent }`. It can call `rt.add_fuel(amount)` and
then continue the run. Recorded logs store the fuel settings, so replay uses
the same budget without a flag.

On the command line, use `vuzol --fuel N script.vzl` or
`vuzol --fuel N --record run.vlog script.vzl`. Flags can appear in any order.

The scheduler preempts a fiber after a quantum of 10,000 steps, whether or
not a budget is set. That way one looping fiber cannot starve the other fibers
or the GC. `rt.set_quantum(n)` changes the quantum. The quantum changes how
fibers interleave, so recorded logs store it as part of the run's identity,
like the budget.

Fuel does not reset between evaluations. A second `eval` on the same runtime
uses whatever fuel the root budget has left. Fuel moved to a child fiber that
is never joined is lost. It does not return to the parent.

## Memory

A runtime can also have a memory budget, counted in logical bytes. Logical
bytes are the runtime's estimate of heap cost, not the process RSS. A script
that leaks or allocates too much pauses instead of growing without limit.

```bash
vuzol --memory 64M script.vzl   # exits 1: "out of memory: N live logical bytes exceeds limit 67108864"
```

`rt.set_memory_limit(Some(n))` follows the same rules as fuel. It works only
on a fresh runtime, and recorded logs store it, so replay uses the same limit.
`--replay` rejects `--memory` because replay reads the limit from the log
header.

When the estimate crosses the limit, the runtime runs a GC first, because a
sweep may free enough memory to continue. It pauses with
`RunOutcome::OutOfMemory { live, limit }` only if the exact count after the
GC still exceeds the limit. The host can then call
`rt.raise_memory_limit(new_limit)` and continue the run. The new limit must
be higher than the current one.

The limit is soft. The runtime checks it between steps, so one step can exceed
the limit by at most the memory that step allocates.

On the command line, use `vuzol --memory N script.vzl` or
`vuzol --memory N --record run.vlog script.vzl`. Flags can appear in any
order. `N` takes an optional `K`, `M`, or `G` suffix, as in `64M`.

## License

MIT
