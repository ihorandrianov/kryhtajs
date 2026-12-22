//! A `let` binds in a frame of its own, and a run of `fn` items shares one.
//! So a closure keeps what was in scope where it was written, whatever the
//! same block or a later program declares.

use vuzol::host::{HostValue, RunOutcome};
use vuzol::runtime::Runtime;
use vuzol::snapshot::write_runtime;
use vuzol::value::JSValue;

fn run(source: &str) -> JSValue {
    run_session(&[source])
}

fn run_session(programs: &[&str]) -> JSValue {
    let mut rt = Runtime::new();
    let mut last = JSValue::Unit;
    for source in programs {
        last = rt
            .eval(source)
            .unwrap_or_else(|error| panic!("{error}\n{source}"));
    }
    last
}

fn fault(source: &str) -> String {
    Runtime::new().eval(source).unwrap_err().to_string()
}

#[test]
#[ignore = "the next commit"]
fn a_closure_keeps_the_binding_that_a_later_let_shadows() {
    assert_eq!(
        run("let x = 1; let old = || x; let x = 2; old() * 10 + x"),
        JSValue::Int(12)
    );
}

#[test]
#[ignore = "the next commit"]
fn a_closure_does_not_see_an_inner_let_that_comes_after_it() {
    assert_eq!(
        run("let x = 1; { let get = || x; let x = 2; get() * 10 + x }"),
        JSValue::Int(12)
    );
}

#[test]
fn an_initializer_reads_the_binding_it_shadows() {
    assert_eq!(run("let x = 1; let x = x + 1; x"), JSValue::Int(2));
}

#[test]
#[ignore = "the next commit"]
fn an_assignment_writes_the_binding_its_closure_was_made_under() {
    assert_eq!(
        run("let mut x = 1;
             let raise = || { x = x + 1; x };
             let mut x = 10;
             x = x + 1;
             raise() * 100 + x"),
        JSValue::Int(211)
    );
}

#[test]
#[ignore = "the next commit"]
fn a_later_run_of_functions_does_not_change_an_earlier_one() {
    assert_eq!(
        run("fn one() -> i64 { 1 }
             fn get() -> i64 { one() }
             let split = 0;
             fn one() -> i64 { 2 }
             get() * 10 + one()"),
        JSValue::Int(12)
    );
}

#[test]
fn functions_of_one_run_see_each_other_across_a_declaration() {
    assert_eq!(
        run(
            "fn even(n: i64) -> bool { if n == 0 { true } else { odd(n - 1) } }
             struct Unrelated { x: i64 }
             fn odd(n: i64) -> bool { if n == 0 { false } else { even(n - 1) } }
             even(7)"
        ),
        JSValue::Bool(false)
    );
}

#[test]
#[ignore = "the next commit"]
fn a_name_declared_later_is_unknown() {
    assert!(fault("fn get() -> i64 { x } let x = 1; get()").contains("`x`"));
    assert!(fault("let again = |n| again(n); again(1)").contains("`again`"));
}

/// Each resumption runs the rest of the block again, so it must not write the
/// variables of the one before.
#[test]
#[ignore = "the next commit"]
fn resuming_twice_gives_each_run_its_own_variables() {
    assert_eq!(
        run("let reads = [];
             handle {
                 let x = perform Pick!();
                 fn get() -> i64 { x }
                 reads.push(get);
                 reads.push(|| x + 4);
             } with {
                 Pick!(resume) -> { resume(1); resume(2); }
             };
             ((reads[0]() * 10 + reads[1]()) * 10 + reads[2]()) * 10 + reads[3]()"),
        JSValue::Int(1526)
    );
}

#[test]
fn resuming_twice_shares_a_variable_declared_before_the_perform() {
    assert_eq!(
        run("let mut seen = 0;
             handle {
                 let mut total = 0;
                 let x = perform Pick!();
                 total = total + x;
                 seen = seen * 10 + total;
             } with {
                 Pick!(resume) -> { resume(1); resume(2); }
             };
             seen"),
        JSValue::Int(13)
    );
}

#[test]
#[ignore = "the next commit"]
fn a_later_program_shadows_the_names_of_an_earlier_one() {
    assert_eq!(
        run_session(&[
            "let x = 1; fn get() -> i64 { x } let read = || get();",
            "let x = 2; fn get() -> i64 { x + 1 }",
            "(read() * 10 + x) * 10 + get()",
        ]),
        JSValue::Int(123)
    );
}

#[test]
fn a_program_that_faults_keeps_the_bindings_it_made() {
    let mut rt = Runtime::new();
    rt.eval("let x = 1;").unwrap();
    rt.eval("let x = 2; let y = 1 / 0;").unwrap_err();
    assert_eq!(rt.eval("x").unwrap(), JSValue::Int(2));
    assert!(rt.eval("y").unwrap_err().to_string().contains("`y`"));
}

#[test]
fn top_level_bindings_survive_a_collection_between_programs() {
    assert_eq!(
        run_session(&[
            "let name = \"a\" + \"b\"; fn get() -> str { name }",
            "perform Gc!();",
            "let other = \"c\" + \"d\"; perform Gc!();",
            "get() + other == \"abcd\"",
        ]),
        JSValue::Bool(true)
    );
}

#[test]
fn an_idle_snapshot_keeps_the_top_level_scope() {
    let mut rt = Runtime::new();
    rt.eval("let x = 1; let old = || x; let y = x + 1;")
        .unwrap();
    let mut restored = Runtime::from_snapshot(&write_runtime(&rt, &rt.ready_queue)).unwrap();
    assert_eq!(restored.eval("old() * 10 + y").unwrap(), JSValue::Int(12));
}

#[test]
#[ignore = "the next commit"]
fn a_snapshot_between_two_lets_resumes_in_the_right_scope() {
    let mut rt = Runtime::new();
    rt.grant("Ask").unwrap();
    let outcome = rt
        .eval_hosted(
            "let x = 1; let old = || x; let x = perform Ask!(); let sum = old() * 10 + x; sum",
        )
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected Pending, got {outcome:?}");
    };
    let mut restored = Runtime::from_snapshot(&write_runtime(&rt, &rt.ready_queue)).unwrap();
    restored
        .resume_with(calls[0].id, HostValue::Int(2))
        .unwrap();
    let outcome = restored.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(12))),
        "{outcome:?}"
    );
    assert_eq!(restored.eval("sum + old() + x").unwrap(), JSValue::Int(15));
}

/// The estimate between collections may only be too high. Otherwise a program
/// passes its limit unnoticed.
#[test]
fn the_memory_estimate_covers_the_bindings_of_a_frame() {
    let functions: String = (0..200).map(|n| format!("fn f{n}() {{}}\n")).collect();
    let mut rt = Runtime::new();
    rt.eval("0").unwrap();
    rt.eval(&functions).unwrap();
    let estimate = rt
        .interpreter
        .heap
        .estimate(&rt.interpreter.heap_counters());
    let collected = Runtime::from_snapshot(&write_runtime(&rt, &rt.ready_queue)).unwrap();
    let exact = collected.interpreter.heap.live_at_gc;
    assert!(
        exact <= estimate,
        "{exact} live bytes, estimated {estimate}"
    );
}
