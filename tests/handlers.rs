//! Programs with effect handlers that the checker accepts, run to a value of the
//! type that it found. Each run is also recorded and replayed.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use vuzol::parser::Parser;
use vuzol::string_pool::StringPool;
use vuzol::typecheck::Session;
use vuzol::types::Names;
use vuzol::{DurableStorage, RunOutcome, Runtime, StorageError, StorageRef};

#[derive(Default)]
struct Memory(Mutex<HashMap<String, Vec<u8>>>);

impl DurableStorage for Memory {
    fn get(&self, key: &str) -> Result<Vec<u8>, StorageError> {
        let blobs = self.0.lock().unwrap();
        let blob = blobs.get(key).cloned();
        blob.ok_or_else(|| StorageError::new(format!("missing key {key}")))
    }

    fn put(&self, key: &str, value: &[u8]) -> Result<(), StorageError> {
        self.0.lock().unwrap().insert(key.into(), value.into());
        Ok(())
    }
}

/// The type of the last program and the effects that it performs, with the
/// others checked before it.
fn type_of(programs: &[&str]) -> String {
    let mut strings = StringPool::new();
    let mut session = Session::new(&mut strings);
    let mut shown = String::new();
    for source in programs {
        let program = Parser::with_strings(source, strings)
            .and_then(Parser::parse_program)
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        let checked = session.check(&program).unwrap_or_else(|diagnostics| {
            let rendered = diagnostics.iter().map(|it| it.render("test.vzl", source));
            panic!("{}", rendered.collect::<String>())
        });
        strings = program.strings;
        session = checked.session;
        let names = Names {
            declarations: session.declarations(),
            strings: &strings,
        };
        shown = names.of(&checked.value.ty).to_string();
        if !checked.effects.effects().is_empty() {
            shown += &format!(" / {}", names.of(&checked.effects));
        }
    }
    shown
}

fn finish(runtime: &Runtime, outcome: RunOutcome) -> String {
    match outcome {
        RunOutcome::Done(value) => runtime.interpreter.to_string(value),
        other => panic!("the program did not finish: {other:?}"),
    }
}

/// Checks and runs `source`, and replays the run from its log. Returns what the
/// run stored.
#[track_caller]
fn gives(source: &str, ty: &str, value: &str) -> StorageRef {
    assert_eq!(type_of(&[source]), ty, "{source}");
    let storage: StorageRef = Arc::new(Memory::default());
    let mut runtime = Runtime::with_storage(storage.clone());
    runtime.record_to("log").unwrap();
    let outcome = runtime.eval_hosted(source);
    let outcome = outcome.unwrap_or_else(|error| panic!("{source}: {error}"));
    assert_eq!(finish(&runtime, outcome), value, "{source}");

    let (replayed, outcome) =
        Runtime::resume_from_log_with_storage(storage.clone(), "log").unwrap();
    assert_eq!(finish(&replayed, outcome), value, "replay of {source}");
    storage
}

#[test]
fn a_resume_runs_after_its_handle_and_its_function_have_ended() {
    gives(
        "effect Ask(what: str) -> i64;
         fn start(saved: Vec<fn(i64) -> i64 / {Print}>, scale: i64) -> i64 / {Print} {
             handle { let n = perform Ask!(\"n\"); perform Print!(n); n * scale } with {
                 Ask!(what, resume) -> { saved.push(resume); what.len() }
             }
         }
         let saved = [];
         let first = start(saved, 10) + start(saved, 100);
         (first, saved[0](4), saved[1](4), saved[0](5))",
        "(i64, i64, i64, i64) / {Print}",
        "(2, 40, 400, 50)",
    );
}

#[test]
fn a_stored_resume_keeps_its_own_handler() {
    // The second `Get` of the body goes to the handler that the body started
    // under, although the call is inside of another handler for `Get`.
    gives(
        "effect Get() -> i64;
         let saved = [];
         handle { perform Get!() * 10 + perform Get!() } with {
             Get!(resume) -> { saved.push(resume); 0 }
         };
         let other = handle { saved[0](1) + perform Get!() } with { Get!(resume) -> resume(7) };
         (other, saved.len(), saved[1](2))",
        "(i64, i64, i64)",
        "(7, 2, 12)",
    );
    // What its clause performs goes to the handler around the call.
    gives(
        "effect Get() -> i64; effect Add(n: i64) -> i64;
         let saved = [];
         let first = handle {
             handle { perform Get!() + perform Get!() } with {
                 Get!(resume) -> { saved.push(resume); perform Add!(1) }
             }
         } with { Add!(n, resume) -> resume(n + 100) };
         let second = handle { saved[0](1) } with { Add!(n, resume) -> resume(n + 200) };
         (first, second)",
        "(i64, i64)",
        "(101, 201)",
    );
}

#[test]
fn a_later_program_can_call_a_resume_of_an_earlier_one() {
    let programs = [
        "effect Get() -> i64;
         let saved = [];
         handle { let n = perform Get!(); perform Print!(n); n + 1 } with {
             Get!(resume) -> { saved.push(resume); 0 }
         }",
        "fn again(n: i64) -> i64 / {Print} { saved[0](n) } again(1) + again(2)",
    ];
    assert_eq!(type_of(&programs), "i64 / {Print}");
    let mut runtime = Runtime::new();
    let values = programs.map(|source| {
        let value = runtime.eval(source).unwrap();
        runtime.interpreter.to_string(value)
    });
    assert_eq!(values, ["0", "5"]);
}

#[test]
fn a_run_goes_on_from_a_snapshot_inside_of_a_clause() {
    let source = "effect Get() -> i64;
         handle { perform Get!() * 100 + perform Get!() } with {
             Get!(resume) -> resume(match perform Snapshot!(\"in a clause\") {
                 SnapshotState::Saved => 1,
                 SnapshotState::Restored => 2,
             })
         }";
    let storage = gives(source, "i64 / {Snapshot}", "101");
    let bytes = storage.get("in a clause").unwrap();
    let mut restored = Runtime::from_snapshot_with_storage(&bytes, storage).unwrap();
    let outcome = restored.run_resumed().unwrap();
    assert_eq!(finish(&restored, outcome), "102");
}

#[test]
fn a_clause_gives_the_value_of_a_body_that_never_ends() {
    gives(
        "effect Fail(why: str) -> !;
         let caught = handle { perform Fail!(\"boom\") } with { Fail!(why) -> why.len() };
         fn check(n: i64) -> i64 / {Fail} { if n < 0 { perform Fail!(\"low\") } n }
         let safe = |n| handle { check(n) } with {
             Fail!(why) -> Option::None,
             return(n) -> Option::Some(n)
         };
         (caught, safe(1), safe(-1))",
        "(i64, Option<i64>, Option<i64>)",
        "(4, Option::Some(1), Option::None)",
    );
}

#[test]
fn a_handler_can_be_kept_in_a_struct_and_in_a_vec() {
    gives(
        "effect Get() -> i64;
         struct Source { name: str, get: Handler<i64, i64, {Get}, {Print}> }
         fn constant(n: i64) -> Handler<i64, i64, {Get}, {Print}> {
             handler { Get!(resume) -> resume(n) }
         }
         let sources = [
             Source { name: \"one\", get: constant(1) },
             Source { name: \"log\", get: handler { Get!(resume) -> { perform Print!(\"get\"); resume(2) } } },
         ];
         let handlers = [constant(3), sources[0].get];
         let mut sum = 0;
         for source in sources {
             sum = sum * 10 + handle { perform Get!() + 1 } with source.get;
         }
         for h in handlers { sum = sum * 10 + handle { perform Get!() } with h; }
         sum",
        "i64 / {Print}",
        "2331",
    );
}

#[test]
fn each_run_of_a_body_has_its_own_variables() {
    gives(
        "effect Pick() -> i64;
         let picks = [];
         let sum = handle {
             let n = perform Pick!();
             let double = n * 2;
             picks.push(|| double);
             double
         } with { Pick!(resume) -> resume(1) + resume(2) + resume(3) };
         (sum, picks[0](), picks[1](), picks[2]())",
        "(i64, i64, i64, i64)",
        "(12, 2, 4, 6)",
    );
}

#[test]
fn a_state_is_passed_through_the_handler() {
    gives(
        "effect Get() -> i64; effect Put(n: i64);
         let state = handler {
             Get!(resume) -> |s| resume(s)(s),
             Put!(n, resume) -> |s| resume(())(n),
             return(x) -> |s| (x, s)
         };
         fn count(times: i64) -> str / {Get, Put} {
             for i in 0..times { perform Put!(perform Get!() + i); }
             \"done\"
         }
         let five = handle { count(5) } with state;
         let none = handle { count(0) } with state;
         let inner = handle {
             handle { count(3); perform Get!() } with state
         } with { Get!(resume) -> resume(0), Put!(n, resume) -> resume(()) };
         (five(100), five(0), none(1), inner(7))",
        "((str, i64), (str, i64), (str, i64), (i64, i64))",
        r#"(("done", 110), ("done", 10), ("done", 1), (10, 10))"#,
    );
}

#[test]
fn a_handler_stands_in_for_the_host() {
    // The runtime has no grant for `Ask`.
    gives(
        "host effect Ask(question: str) -> str;
         fn greet() -> str / {Ask} { \"hello \" + perform Ask!(\"name\") }
         handle { greet() } with { Ask!(question, resume) -> resume(question + \"!\") }",
        "str",
        "hello name!",
    );
}

#[test]
fn a_handler_is_generic_over_what_its_body_performs() {
    gives(
        "effect Get() -> i64; effect Fail(why: str) -> !;
         fn supply<T, effect E>(n: i64, body: fn() -> T / {Get, ..E}) -> T / E {
             handle { body() } with { Get!(resume) -> resume(n) }
         }
         fn or<T, effect E>(other: T, body: fn() -> T / {Fail, ..E}) -> T / E {
             handle { body() } with { Fail!(why) -> other }
         }
         let small = || {
             let n = perform Get!();
             if n > 9 { perform Fail!(\"big\") }
             n
         };
         (supply(5, || or(0, small)), or(0, || supply(50, small)), supply(1, || supply(2, || perform Get!())))",
        "(i64, i64, i64)",
        "(5, 0, 2)",
    );
}
