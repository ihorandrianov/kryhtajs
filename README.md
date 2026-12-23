# Vuzol

*вузол (vuzol)* is Ukrainian for "knot" or "node".

Vuzol is an effects-first language and durable workflow runtime, written in
Rust. Programs do I/O by performing effects, run concurrent work in
deterministic fibers, and can save their whole execution state and resume it
later. Blocks, functions, closures, and `match` are written as in Rust. The
[language reference](docs/language-reference.md) describes the syntax and the
semantics.

`vuzol --check file.vzl` checks types and effects without running the program.
It prints each mistake with its source line and exits with 1, or exits with 0
if there is none. It does not cover handlers and fibers yet, and a normal run
does not use it.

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

Vuzol has no exceptions. A failure is a value, an effect, or a fault:

- **Expected failures** are values. Return `Result::Err(reason)` or an enum of
  your own and take it apart with `match`. A value that may be absent is an
  `Option`.
- **Recoverable failures** are effects. Call `perform Fail!(reason)` and let a
  handler decide. The handler can call `resume(fallback)` to continue from
  the `perform`. If it returns without resuming, the handled block stops and
  the clause's value becomes the block's result. An effect that returns `!`
  cannot be resumed, so its clause gets no `resume`.
- **Faults**, such as calling a non-function, passing the wrong number of
  arguments, reading an unknown name, testing a condition that is not a
  boolean, adding a string to a number, or performing an unknown effect, kill
  the fiber. A fault in the root fiber ends the program. A fault in a child
  fiber comes back as `Result::Err(fault)` to the fiber that joins it.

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

```vuzol
match perform Snapshot!("job.snap") {
    SnapshotState::Saved => perform Print!("checkpoint written"),
    SnapshotState::Restored => perform Print!("welcome back"),
}
```

```bash
vuzol job.vzl             # runs, writes job.snap at the Snapshot! call
vuzol --resume job.snap   # resumes inside that call, which returns SnapshotState::Restored
```

The snapshot holds the whole machine state: fibers, heap, continuations, and
the AST. Resuming does not need the original source file.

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

- Performing an effect that is neither granted nor handled faults the fiber
  at the `perform`. A script can reach only the host effects the host granted.
- Other fibers keep running while one waits on a host call. When the ready
  queue is empty, the runtime returns every pending call together in
  `RunOutcome::Pending`. The host can answer any subset of them, in any
  order, before it continues the run.
- `rt.snapshot(path)` saves pending calls, and restoring the snapshot brings
  them back. A process can suspend on a tool call and exit. A later process
  restores the snapshot and gets the same pending call.
- Effect arguments and host answers are `HostValue`s, and `HostValue::Unit`
  is the unit value `()`. `HostValue::Int` is an `i64` and `HostValue::Float`
  is an `f64`, and the script sees the kind you send. Vuzol has no null. When
  your data holds a JSON `null`, choose what the script sees:
  `HostValue::Unit` when the null only means "nothing", or `Option::None` as a
  `HostValue::Enum` when the value is absent.
- Structs and enums cross as `HostValue::Struct` and `HostValue::Enum`, with the
  names of their type, variant, and fields as text. `rt.resume_with` returns an
  error when an answer names something that the script does not declare, and the
  call stays pending.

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

Replay feeds recorded answers to the script without checking them. An edited
answer is caught later, when it changes a checked argument or the final
result. Replay does not catch it at the event where it was recorded.

From the command line, record with `vuzol --record run.vlog script.vzl` and
replay with `vuzol --replay run.vlog`.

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
