//! What a runtime remembers from one program for checking the next one.

use vuzol::error::FaultKind;
use vuzol::snapshot::write_runtime;
use vuzol::{HostValue, JSError, JSValue, RunOutcome, Runtime};

fn restored(runtime: &Runtime) -> Runtime {
    Runtime::from_snapshot(&write_runtime(runtime, &runtime.ready_queue)).unwrap()
}

fn int(runtime: &mut Runtime, source: &str) -> i64 {
    match runtime.eval(source) {
        Ok(JSValue::Int(n)) => n,
        other => panic!("{source}: {other:?}"),
    }
}

/// The labels of the errors that refuse `source`.
fn refused(runtime: &mut Runtime, source: &str) -> Vec<String> {
    match runtime.eval(source) {
        Err(JSError::Rejected(rejection)) => rejection
            .diagnostics()
            .iter()
            .map(|diagnostic| diagnostic.primary.text.clone())
            .collect(),
        other => panic!("{source}: expected a rejection, got {other:?}"),
    }
}

fn divides_by_zero(runtime: &mut Runtime, source: &str) {
    let error = runtime.eval(source).unwrap_err();
    assert_eq!(
        error.fault_kind(),
        FaultKind::DivisionByZero,
        "{source}: {error}"
    );
}

#[test]
fn a_run_that_faults_keeps_the_bindings_that_it_made() {
    let mut runtime = Runtime::new();
    runtime
        .eval("let a = 1; let b = 2; fn f() -> i64 { 10 } fn g() -> i64 { 20 }")
        .unwrap();
    divides_by_zero(
        &mut runtime,
        "let a = \"new\"; let _ = 5; fn f() -> str { \"new\" }
         1 / 0;
         let b = \"never\"; fn g() -> str { \"never\" } let c = 3;",
    );
    for runtime in [&mut restored(&runtime), &mut runtime] {
        assert_eq!(int(runtime, "a.len() * 10 + f().len()"), 33);
        assert_eq!(int(runtime, "b + g()"), 22);
        assert_eq!(refused(runtime, "c"), ["unknown name `c`"]);
        assert_eq!(refused(runtime, "a + 1"), ["expected `str`, found `i64`"]);
    }
}

#[test]
fn a_run_that_faults_keeps_its_declarations() {
    let mut runtime = Runtime::new();
    divides_by_zero(
        &mut runtime,
        "struct Point { x: i64 } effect Ask() -> i64; 1 / 0; let p = Point { x: 1 };",
    );
    for runtime in [&mut restored(&runtime), &mut runtime] {
        assert_eq!(int(runtime, "Point { x: 4 }.x"), 4);
        assert_eq!(
            int(
                runtime,
                "handle { perform Ask!() } with { Ask!(resume) -> resume(6) }"
            ),
            6
        );
        assert_eq!(
            refused(runtime, "struct Point {}"),
            ["an earlier program already declares `Point`"]
        );
    }
}

#[test]
fn a_refused_program_leaves_nothing_behind() {
    let mut runtime = Runtime::new();
    runtime.eval("let x = 1;").unwrap();
    refused(
        &mut runtime,
        "struct Gone {} effect Lost(); let x = \"a\"; let y = 1; x + 1",
    );
    assert_eq!(int(&mut runtime, "x"), 1);
    assert_eq!(refused(&mut runtime, "y"), ["unknown name `y`"]);
    runtime
        .eval("struct Gone { back: i64 } effect Lost(n: i64);")
        .unwrap();
}

#[test]
fn an_abandoned_run_keeps_the_bindings_that_it_made() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let outcome = runtime
        .eval_hosted("host effect Ask() -> i64; let made = 1; let asked = perform Ask!();")
        .unwrap();
    assert!(matches!(outcome, RunOutcome::Pending(_)));
    let mut later = restored(&runtime);
    assert_eq!(int(&mut runtime, "made"), 1);
    assert_eq!(refused(&mut runtime, "asked"), ["unknown name `asked`"]);

    // A run that goes on makes the others too.
    let RunOutcome::Pending(calls) = later.run_resumed().unwrap() else {
        panic!("the restored run asks again");
    };
    later
        .resume_with(calls[0].id, HostValue::Bool(true))
        .unwrap_err();
    later.resume_with(calls[0].id, HostValue::Int(9)).unwrap();
    assert!(matches!(
        later.run_hosted_continue().unwrap(),
        RunOutcome::Done(_)
    ));
    assert_eq!(int(&mut later, "made + asked"), 10);
}

#[test]
fn a_restored_session_checks_against_the_types_it_had() {
    let mut runtime = Runtime::new();
    runtime
        .eval(
            "struct Pair<A, B> { first: A, mut second: B }
             enum Tree<T> { Leaf, Node(Tree<T>, T, Tree<T>), Named { name: T } }
             effect Log(line: str); effect Stop() -> !;
             host effect Ask(tree: Tree<i64>) -> Map<str, (i64, Option<f64>)>;
             fn apply<T, U, effect E>(f: fn(T) -> U / {Log, ..E}, x: T) -> U / {Log, ..E} { f(x) }
             let same = |x| x;
             let mut total = 0;
             let logger = handler { Log!(line, resume) -> resume(()) };
             let pair = Pair { first: 1, second: \"b\" };
             let fiber = perform Fork!(|| 1);
             let shared = Map::new(); shared.insert(\"a\", [Tree::Leaf, Tree::Named { name: 1.5 }]);",
        )
        .unwrap();
    for source in [
        "same(1) + same(\"abc\").len() + total",
        "total = total + pair.first; pair.second = \"c\"; total",
        "handle { apply(|n| { perform Log!(\"a\"); n + 1 }, 1) } with logger",
        "match shared.get(\"a\") { Option::Some(trees) => trees.len(), Option::None => 0 }",
        "handle { perform Ask!(Tree::Leaf).len() } with { Ask!(tree, resume) -> resume(Map::new()) }",
    ] {
        let (before, after) = (
            int(&mut restored(&runtime), source),
            int(&mut runtime, source),
        );
        assert_eq!(before, after, "{source}");
    }
    for source in [
        "same(1) + same(\"abc\")",
        "total = 1.5;",
        "pair.first = 2;",
        "pair.second = 2;",
        "apply(|n| n + 1, 1)",
        "apply(|n| n + 1, true)",
        "perform Join!(pair)",
        "shared.insert(1, []);",
        "shared.insert(\"b\", [Tree::Named { name: 1 }]);",
        "|t: Tree<i64>| match t { Tree::Leaf => 1, Tree::Node(_, n, _) => n }",
        "perform Ask!(Tree::Named { name: true }); 0",
        "perform Stop!(); 0",
    ] {
        let said = refused(&mut runtime, source);
        assert_eq!(refused(&mut restored(&runtime), source), said, "{source}");
    }
}

#[test]
fn shadowing_a_fault_and_a_restore_in_one_session() {
    let mut runtime = Runtime::new();
    runtime.eval("let x = 1; let get = || x;").unwrap();
    runtime.eval("let x = \"two\";").unwrap();
    assert_eq!(int(&mut runtime, "get() * 10 + x.len()"), 13);

    let mut runtime = restored(&runtime);
    divides_by_zero(&mut runtime, "let x = [x]; 1 / 0; let x = 4.0;");
    let mut runtime = restored(&runtime);
    assert_eq!(int(&mut runtime, "x[0].len() + get()"), 4);
    assert_eq!(
        refused(&mut runtime, "x + 1.0"),
        ["`+` does not take `Vec<str>`"]
    );
    runtime.eval("let x = 5; let get = || x + 1;").unwrap();
    assert_eq!(int(&mut restored(&runtime), "get() + x"), 11);
}

#[test]
fn a_later_program_cannot_add_an_effect_to_what_an_earlier_one_forks() {
    let mut runtime = Runtime::new();
    let first = "effect Put(n: i64);
        let spawn = |f| perform Fork!(f);
        let one = spawn(|| 1);";
    runtime.eval(first).unwrap();
    let more = "perform Join!(spawn(|| { perform Put!(1); 3 }))";
    for mut runtime in [restored(&runtime), runtime] {
        assert_eq!(
            refused(&mut runtime, more),
            ["this closure must not perform `Put`"]
        );
    }
}
