//! `Map`: its methods, its order, and how it crosses garbage collection,
//! snapshots and replay.

use vuzol::{HostValue, RunOutcome, Runtime};

/// How `Print` shows the value of `source`.
fn printed(source: &str) -> String {
    let mut runtime = Runtime::new();
    let value = runtime
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    runtime.interpreter.to_string(value)
}

fn assert_printed(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(printed(source), *expected, "{source}");
    }
}

fn assert_faults(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        match Runtime::new().eval(source) {
            Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
            Err(error) => assert_eq!(error.to_string(), *expected, "{source}"),
        }
    }
}

fn restored(runtime: &Runtime) -> Runtime {
    let bytes = vuzol::snapshot::write_runtime(runtime, &runtime.ready_queue);
    Runtime::from_snapshot(&bytes).unwrap()
}

#[test]
fn a_map_gives_back_what_was_put_in() {
    assert_printed(&[
        ("let m: Map<str, i64> = Map::new(); m", "Map {}"),
        ("let m: Map<str, i64> = Map::new(); m.len()", "0"),
        ("let m = Map::new(); m.insert(\"a\", 1)", "Option::None"),
        (
            "let m = Map::new(); m.insert(\"a\", 1); m.insert(\"a\", 2)",
            "Option::Some(1)",
        ),
        (
            "let m = Map::new(); m.insert(\"a\", 1); (m.get(\"a\"), m.get(\"b\"))",
            "(Option::Some(1), Option::None)",
        ),
        (
            "let m = Map::new(); m.insert(\"a\", 1);
             (m.contains_key(\"a\"), m.contains_key(\"b\"), m.len())",
            "(true, false, 1)",
        ),
        (
            "let m = Map::new(); m.insert(\"a\", 1); (m.remove(\"a\"), m.remove(\"a\"), m.len())",
            "(Option::Some(1), Option::None, 0)",
        ),
        // Two names for one map.
        (
            "let m = Map::new(); let n = m; n.insert(1, 2); m.len()",
            "1",
        ),
    ]);
}

#[test]
fn a_key_is_a_bool_an_i64_or_a_str() {
    assert_printed(&[
        (
            "let m = Map::new(); m.insert(true, 1); m.insert(false, 2); m",
            "Map { true: 1, false: 2 }",
        ),
        (
            "let m = Map::new(); m.insert(-1, 1); m.get(0 - 1)",
            "Option::Some(1)",
        ),
        (
            "let m = Map::new(); m.insert(\"a\" + \"b\", 1); m.get(\"ab\")",
            "Option::Some(1)",
        ),
    ]);
    assert_faults(&[
        (
            "Map::new().insert(1.0, 1)",
            "the key of a map is a bool, an i64 or a str, got f64",
        ),
        (
            "Map::new().get((1, 2))",
            "the key of a map is a bool, an i64 or a str, got tuple",
        ),
        (
            "Map::new().contains_key(())",
            "the key of a map is a bool, an i64 or a str, got unit",
        ),
        (
            "Map::new().remove([1])",
            "the key of a map is a bool, an i64 or a str, got array",
        ),
    ]);
}

#[test]
fn a_map_keeps_the_order_in_which_keys_came() {
    let build = "let m = Map::new();
         for k in [5, 3, 9, 1] { m.insert(k, k * 10); }";
    for (then, expected) in [
        ("m.keys()", "[5, 3, 9, 1]"),
        // A new value leaves the key where it is.
        ("m.insert(3, 0); m", "Map { 5: 50, 3: 0, 9: 90, 1: 10 }"),
        // A key that comes back goes to the end.
        ("m.remove(3); m.insert(3, 1); m.keys()", "[5, 9, 1, 3]"),
        ("m.remove(5); m.remove(1); m.keys()", "[3, 9]"),
        // `keys` is a copy.
        ("for k in m.keys() { m.remove(k); } m.len()", "0"),
    ] {
        assert_eq!(printed(&format!("{build} {then}")), expected, "{then}");
    }
}

#[test]
fn what_a_map_cannot_do_is_a_fault() {
    assert_faults(&[
        ("Map::new", "`Map::new` is written `Map::new()`"),
        ("Map::new(1)", "`Map::new` takes 0 arguments, got 1"),
        ("Map::from()", "unknown path `Map::from`"),
        ("Map::new().push(1)", "map has no method `push`"),
        ("Map::new().insert(1)", "`insert` takes 2 arguments, got 1"),
        ("[1].insert(1, 2)", "array has no method `insert`"),
        ("Map::new()[1]", "cannot index map"),
        ("Map::new() == Map::new()", "cannot compare map with map"),
        (
            "for x in Map::new() { 1; }",
            "`for` walks an array, got map",
        ),
    ]);
}

#[test]
fn a_map_can_hold_itself() {
    assert_printed(&[(
        "struct Folder { items: Map<i64, Folder> }
         let f = Folder { items: Map::new() }; f.items.insert(1, f); f",
        "Folder { items: Map { 1: Folder { .. } } }",
    )]);
}

#[test]
fn a_map_and_its_keys_survive_collection() {
    assert_printed(&[
        (
            "let m = Map::new(); m.insert(\"a\" + \"b\", \"c\" + \"d\");
             perform Gc!(); let other = \"x\" + \"y\"; m",
            "Map { \"ab\": \"cd\" }",
        ),
        (
            "struct Folder { items: Map<i64, Folder> }
             let f = Folder { items: Map::new() }; f.items.insert(1, f);
             perform Gc!(); f.items.len()",
            "1",
        ),
    ]);
}

#[test]
fn a_map_costs_one_object_and_two_entries_for_each_key() {
    let live_after = |source: &str| {
        let mut runtime = Runtime::new();
        runtime.eval(source).unwrap();
        runtime.eval("perform Gc!()").unwrap();
        runtime.interpreter.heap.live_at_gc
    };
    let base = live_after("let keep: Map<i64, i64> = Map::new();");
    assert_eq!(
        base - live_after("let keep = 0;"),
        vuzol::heap::OBJECT_BASE + names_cost(&["Map", "new"])
    );
    assert_eq!(
        live_after("let keep: Map<i64, i64> = Map::new(); { keep.insert(1, 2); }") - base,
        2 * vuzol::heap::PER_ENTRY + names_cost(&["insert"])
    );
}

/// The names of a program are pinned and count as live.
fn names_cost(names: &[&str]) -> u64 {
    names
        .iter()
        .map(|name| vuzol::heap::STRING_BASE + name.len() as u64)
        .sum()
}

#[test]
fn a_map_that_only_grows_reaches_the_memory_limit() {
    let mut runtime = Runtime::new();
    runtime.set_memory_limit(Some(200_000)).unwrap();
    let outcome = runtime
        .eval_hosted("let m = Map::new(); let mut i = 0; while true { m.insert(i, i); i = i + 1; }")
        .unwrap();
    assert!(
        matches!(outcome, RunOutcome::OutOfMemory { .. }),
        "{outcome:?}"
    );
}

#[test]
fn a_snapshot_keeps_a_map_and_its_order() {
    let mut runtime = Runtime::new();
    runtime
        .eval(
            "let m = Map::new(); m.insert(\"b\", 1); m.insert(\"a\", 2); m.insert(\"c\", 3);
             m.remove(\"b\"); m.insert(\"b\", 4);",
        )
        .unwrap();
    let mut restored = restored(&runtime);
    let value = restored
        .eval("m.insert(\"d\", 5); m.insert(\"a\", 6); m")
        .unwrap();
    assert_eq!(
        restored.interpreter.to_string(value),
        "Map { \"a\": 6, \"c\": 3, \"b\": 4, \"d\": 5 }"
    );
}

#[test]
fn a_snapshot_keeps_a_map_call_that_waits_for_its_argument() {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let outcome = runtime
        .eval_hosted(
            "host effect Ask() -> i64;
             let m = Map::new(); m.insert(\"k\", 1);
             let old = m.insert(\"k\", perform Ask!()); (old, m)",
        )
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("{outcome:?}");
    };
    let mut runtime = restored(&runtime);
    runtime.resume_with(calls[0].id, HostValue::Int(9)).unwrap();
    let RunOutcome::Done(value) = runtime.run_hosted_continue().unwrap() else {
        panic!("the program did not finish");
    };
    assert_eq!(
        runtime.interpreter.to_string(value),
        "(Option::Some(1), Map { \"k\": 9 })"
    );
}

#[test]
fn a_replay_builds_the_same_map() {
    let dir = std::env::temp_dir().join(format!("vuzol-maps-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("map.log");
    let log = log.to_str().unwrap();
    let source = "host effect Ask(name: str) -> str;
         let m = Map::new();
         for name in [\"x\", \"y\", \"z\"] { m.insert(perform Ask!(name), name); }
         m.remove(\"second\");
         m";
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime.record_to(log).unwrap();
    let mut outcome = runtime.eval_hosted(source).unwrap();
    for answer in ["third", "second", "first"] {
        let RunOutcome::Pending(calls) = outcome else {
            panic!("{outcome:?}");
        };
        runtime
            .resume_with(calls[0].id, HostValue::Str(answer.to_string()))
            .unwrap();
        outcome = runtime.run_hosted_continue().unwrap();
    }
    let RunOutcome::Done(first) = outcome else {
        panic!("{outcome:?}");
    };
    let (replayed, outcome) = Runtime::resume_from_log(log).unwrap();
    let RunOutcome::Done(second) = outcome else {
        panic!("{outcome:?}");
    };
    let expected = "Map { \"third\": \"x\", \"first\": \"z\" }";
    assert_eq!(runtime.interpreter.to_string(first), expected);
    assert_eq!(replayed.interpreter.to_string(second), expected);
    // The same steps put it in the same place.
    assert_eq!(first, second);
    std::fs::remove_dir_all(&dir).unwrap();
}
