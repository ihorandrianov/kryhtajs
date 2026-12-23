//! Structs and enums: declarations, values, patterns, equality, and how they
//! cross garbage collection and snapshots.

mod common;

use common::rejection;
use vuzol::{HostValue, JSValue, RunOutcome, Runtime};

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn fault(source: &str) -> String {
    match Runtime::new().eval(source) {
        Ok(value) => panic!("{source}: expected a fault, got {value:?}"),
        Err(error) => error.to_string(),
    }
}

fn assert_values(prelude: &str, cases: &[(&str, JSValue)]) {
    for (source, expected) in cases {
        assert_eq!(eval(&format!("{prelude} {source}")), *expected, "{source}");
    }
}

/// How `Print` shows the value of `source`.
fn printed(source: &str) -> String {
    let mut runtime = Runtime::new();
    let value = runtime
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"));
    runtime.interpreter.to_string(value)
}

fn restored(runtime: &Runtime) -> Runtime {
    let bytes = vuzol::snapshot::write_runtime(runtime, &runtime.ready_queue);
    Runtime::from_snapshot(&bytes).unwrap()
}

const SHAPES: &str = "
    struct Point { x: i64, y: i64 }
    struct Counter { name: str, mut count: i64 }
    enum Shape { Dot, Circle(i64), Line(i64, i64), Rect { w: i64, h: i64 } }
    struct Node { id: i64, mut next: Option<Node> }
";

#[test]
fn a_program_declares_structs_and_enums() {
    for source in [
        "struct Empty {}",
        "struct Route { name: str, mut cost: i64 }",
        "enum Never {}",
        "enum Shape { Dot, Circle(f64), Rect { w: f64, h: f64 }, Marker {} }",
        "struct A { b: Option<B> } struct B { a: Option<A> }",
    ] {
        assert_eq!(eval(source), JSValue::Unit, "{source}");
    }
}

#[test]
fn a_type_name_is_taken_for_the_life_of_a_runtime() {
    let mut runtime = Runtime::new();
    runtime.eval("struct A {}").unwrap();
    assert_eq!(
        rejection(&mut runtime, "enum A {}"),
        "an earlier program already declares `A`"
    );
}

#[test]
fn a_program_that_is_refused_declares_nothing() {
    let mut runtime = Runtime::new();
    for source in [
        "struct A {} struct B { x: i64, x: i64 }",
        "struct A {} let = 1;",
    ] {
        runtime.eval(source).unwrap_err();
    }
    runtime.eval("enum A {}").unwrap();
}

#[test]
fn a_snapshot_carries_the_declared_types() {
    let mut runtime = Runtime::new();
    runtime
        .eval("struct A { mut x: i64, y: str } enum B { C, D(i64, str), E { z: i64 } }")
        .unwrap();
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    assert_eq!(restored.interpreter.types(), runtime.interpreter.types());
    assert_eq!(
        rejection(&mut restored, "struct B {}"),
        "an earlier program already declares `B`"
    );
}

#[test]
fn a_struct_holds_its_fields() {
    assert_values(
        SHAPES,
        &[
            ("Point { x: 1, y: 2 }.y", JSValue::Int(2)),
            (
                "let p = Point { y: 2, x: 1 }; p.x * 10 + p.y",
                JSValue::Int(12),
            ),
            (
                "let x = 3; let p = Point { x, y: 4 }; p.x * p.y",
                JSValue::Int(12),
            ),
            ("struct Empty {} Empty {} == Empty {}", JSValue::Bool(true)),
            (
                "struct Line { from: Point, to: Point }
                 Line { from: Point { x: 1, y: 2 }, to: Point { x: 3, y: 4 } }.to.x",
                JSValue::Int(3),
            ),
        ],
    );
}

#[test]
fn field_values_run_in_source_order() {
    assert_values(
        SHAPES,
        &[(
            "let log = [];
             let note = |n| { log.push(n); n };
             let p = Point { y: note(2), x: note(1) };
             log[0] * 1000 + log[1] * 100 + p.x * 10 + p.y",
            JSValue::Int(2112),
        )],
    );
}

#[test]
fn a_struct_literal_takes_no_rest() {
    let message = fault("struct P { x: i64 } let p = P { x: 1 }; P { ..p }");
    assert!(
        message.starts_with("SyntaxError: a struct literal gives every field"),
        "{message}"
    );
}

#[test]
fn a_variant_is_constructed_on_the_spot() {
    assert_values(
        SHAPES,
        &[
            (
                "match Shape::Dot { Shape::Dot => 1, _ => 2 }",
                JSValue::Int(1),
            ),
            (
                "match Shape::Circle(5) { Shape::Circle(r) => r, _ => 0 }",
                JSValue::Int(5),
            ),
            (
                "match Shape::Line(1, 2) { Shape::Line(a, b) => a * 10 + b, _ => 0 }",
                JSValue::Int(12),
            ),
            (
                "let w = 3; match (Shape::Rect { h: 4, w }) { Shape::Rect { w, h } => w * 10 + h, _ => 0 }",
                JSValue::Int(34),
            ),
            (
                "match Option::Some(Option::Some(7)) {
                Option::Some(Option::Some(n)) => n,
                _ => 0
              }",
                JSValue::Int(7),
            ),
        ],
    );
}

#[test]
fn a_field_is_written_only_if_it_is_mut() {
    assert_values(
        SHAPES,
        &[
            (
                "let c = Counter { name: \"a\", count: 1 }; c.count = 5; c.count",
                JSValue::Int(5),
            ),
            // The two names are one value.
            (
                "let c = Counter { name: \"a\", count: 1 }; let d = c; d.count = 7; c.count",
                JSValue::Int(7),
            ),
            (
                "let c = Counter { name: \"a\", count: 1 }; c.count = 5",
                JSValue::Unit,
            ),
        ],
    );
}

#[test]
fn a_function_in_a_field_is_called_through_it() {
    assert_values(
        "struct Ops { push: fn(i64) -> i64, n: i64 }",
        &[(
            "let o = Ops { push: |x| x + 1, n: 1 }; o.push(1)",
            JSValue::Int(2),
        )],
    );
}

#[test]
fn a_struct_pattern_takes_fields_by_name() {
    assert_values(
        SHAPES,
        &[
            (
                "match (Point { x: 1, y: 2 }) { Point { y, x } => x * 10 + y }",
                JSValue::Int(12),
            ),
            (
                "match (Point { x: 1, y: 2 }) { Point { x: 9, .. } => 0, Point { y: b, .. } => b }",
                JSValue::Int(2),
            ),
            (
                "match (Point { x: 1, y: 2 }) { Point { .. } => 5 }",
                JSValue::Int(5),
            ),
            (
                "match (Point { x: 1, y: 2 }) { Point { x: 2, y } => y, _ => 6 }",
                JSValue::Int(6),
            ),
        ],
    );
    for (source, expected) in [
        (
            "match 1 { Some(x) => x }",
            "a variant is written with its enum, as in `Option::Some(x)`",
        ),
        (
            "match 1 { Shape::Dot() => 1 }",
            "a variant without values has no parentheses",
        ),
        (
            "match 1 { A::B::C => 1 }",
            "a path has two names, as in `Math::floor`",
        ),
        ("match 1 { Point { .., x } => 1 }", "expected `}`"),
    ] {
        let message = fault(source);
        assert!(message.contains(expected), "{source}: {message}");
    }
}

#[test]
fn equality_compares_structs_and_enums_by_content() {
    assert_values(
        SHAPES,
        &[
            (
                "Point { x: 1, y: 2 } == Point { y: 2, x: 1 }",
                JSValue::Bool(true),
            ),
            (
                "Point { x: 1, y: 2 } == Point { x: 1, y: 3 }",
                JSValue::Bool(false),
            ),
            ("Shape::Dot == Shape::Dot", JSValue::Bool(true)),
            ("Shape::Dot == Shape::Circle(1)", JSValue::Bool(false)),
            ("Shape::Circle(1) == Shape::Circle(1)", JSValue::Bool(true)),
            ("Shape::Circle(1) != Shape::Circle(2)", JSValue::Bool(true)),
            (
                "(1, Option::Some((2, \"a\"))) == (1, Option::Some((2, \"a\")))",
                JSValue::Bool(true),
            ),
        ],
    );
}

#[test]
fn equality_ends_on_cyclic_and_shared_values() {
    assert_values(
        &format!(
            "{SHAPES}
             let ring = |id| {{
                 let node = Node {{ id: id, next: Option::None }};
                 node.next = Option::Some(node);
                 node
             }};"
        ),
        &[
            ("let a = ring(1); a == a", JSValue::Bool(true)),
            ("ring(1) == ring(1)", JSValue::Bool(true)),
            ("ring(1) == ring(2)", JSValue::Bool(false)),
            // Two nodes in a ring look the same from inside as one.
            (
                "let a = Node { id: 1, next: Option::None };
                 let b = Node { id: 1, next: Option::Some(a) };
                 a.next = Option::Some(b);
                 a == ring(1)",
                JSValue::Bool(true),
            ),
            // Each level holds the one below twice, so there are 2^60 paths.
            (
                "enum Tree { Leaf, Fork(Tree, Tree) }
                 let tower = || {
                     let mut t = Tree::Leaf;
                     for i in 0..60 { t = Tree::Fork(t, t); }
                     t
                 };
                 tower() == tower()",
                JSValue::Bool(true),
            ),
        ],
    );
}

#[test]
fn print_shows_a_value_as_the_program_writes_it() {
    for (source, expected) in [
        ("Point { y: 2, x: 1 }", "Point { x: 1, y: 2 }"),
        ("struct Empty {} Empty {}", "Empty {}"),
        ("Shape::Dot", "Shape::Dot"),
        ("Shape::Line(1, 2)", "Shape::Line(1, 2)"),
        ("Shape::Rect { w: 1, h: 2 }", "Shape::Rect { w: 1, h: 2 }"),
        ("Option::Some(\"a\")", "Option::Some(\"a\")"),
        ("\"a\"", "a"),
        ("[1.0, 2.5]", "[1.0, 2.5]"),
        ("(1,)", "(1,)"),
        ("(1, ())", "(1, ())"),
        ("let xs: Vec<i64> = []; xs", "[]"),
        ("[|| 1]", "[<function>]"),
    ] {
        assert_eq!(printed(&format!("{SHAPES} {source}")), expected, "{source}");
    }
}

#[test]
fn printing_ends_on_cyclic_shared_and_deep_values() {
    assert_eq!(
        printed(&format!(
            "{SHAPES} let a = Node {{ id: 1, next: Option::None }};
             a.next = Option::Some(a); a"
        )),
        "Node { id: 1, next: Option::Some(Node { .. }) }"
    );
    // Seen twice, but not inside itself.
    assert_eq!(
        printed(&format!("{SHAPES} let p = Point {{ x: 1, y: 2 }}; (p, p)")),
        "(Point { x: 1, y: 2 }, Point { x: 1, y: 2 })"
    );
    for source in [
        "enum Tree { Leaf, Fork(Tree, Tree) }
         let mut t = Tree::Leaf; for i in 0..60 { t = Tree::Fork(t, t); } t",
        "enum Deep { End, Next(Deep) }
         let mut t = Deep::End; for i in 0..100000 { t = Deep::Next(t); } t",
        "let xs = []; for i in 0..100000 { xs.push(i); } xs",
    ] {
        let text = printed(source);
        assert!(text.ends_with(" .."), "{source}");
        assert!(text.len() < 20_000, "{source}: {}", text.len());
    }
}

#[test]
fn values_and_half_built_values_survive_collection() {
    assert_values(
        SHAPES,
        &[
            (
                "let c = Counter { name: \"a\" + \"b\", count: 1 }; perform Gc!(); c.name == \"ab\"",
                JSValue::Bool(true),
            ),
            (
                "let v = Option::Some(\"a\" + \"b\"); perform Gc!(); v == Option::Some(\"ab\")",
                JSValue::Bool(true),
            ),
            (
                "struct Three { a: str, b: (), c: str }
                 let t = Three { a: \"a\" + \"b\", b: perform Gc!(), c: \"c\" };
                 t.a == \"ab\"",
                JSValue::Bool(true),
            ),
            (
                "let a = Node { id: 1, next: Option::None };
                 a.next = Option::Some(a); perform Gc!();
                 match a.next { Option::Some(n) => n.id, Option::None => 0 }",
                JSValue::Int(1),
            ),
        ],
    );
}

#[test]
fn a_kept_value_costs_one_object_and_its_entries() {
    let live_after = |source: &str| {
        let mut runtime = Runtime::new();
        runtime.eval(&format!("{SHAPES} {source}")).unwrap();
        runtime.eval("perform Gc!()").unwrap();
        runtime.interpreter.heap.live_at_gc
    };
    let nothing = live_after("let keep = 0;");
    assert_eq!(
        live_after("let keep = Point { x: 1, y: 2 };") - nothing,
        // The names in the literal are interned by the declaration already.
        vuzol::heap::OBJECT_BASE + 2 * vuzol::heap::PER_ENTRY
    );
    assert_eq!(
        live_after("let keep = Shape::Circle(1);") - nothing,
        vuzol::heap::OBJECT_BASE + vuzol::heap::PER_ENTRY
    );
}

#[test]
fn a_snapshot_keeps_values_and_cycles() {
    let mut runtime = Runtime::new();
    runtime
        .eval(&format!(
            "{SHAPES}
             let c = Counter {{ name: \"n\", count: 3 }};
             let shapes = (Shape::Dot, Shape::Rect {{ w: 1, h: 2 }});
             let a = Node {{ id: 4, next: Option::None }}; a.next = Option::Some(a);"
        ))
        .unwrap();
    let mut restored = restored(&runtime);
    for (source, expected) in [
        ("c", "Counter { name: \"n\", count: 3 }"),
        ("shapes", "(Shape::Dot, Shape::Rect { w: 1, h: 2 })"),
        ("a", "Node { id: 4, next: Option::Some(Node { .. }) }"),
        ("c.count = 9; c.count", "9"),
        ("Shape::Circle(1)", "Shape::Circle(1)"),
    ] {
        let value = restored.eval(source).unwrap();
        assert_eq!(restored.interpreter.to_string(value), expected, "{source}");
    }
}

#[test]
fn a_snapshot_keeps_a_value_that_is_half_built() {
    for (source, expected) in [
        (
            "host effect Ask(name: str) -> i64; Point { y: perform Ask!(\"y\"), x: perform Ask!(\"x\") }",
            "Point { x: 2, y: 1 }",
        ),
        (
            "host effect Ask(name: str) -> i64; Shape::Rect { w: 7, h: perform Ask!(\"h\") }",
            "Shape::Rect { w: 7, h: 1 }",
        ),
        (
            "host effect Ask(name: str) -> i64; Shape::Line(perform Ask!(\"a\"), 5)",
            "Shape::Line(1, 5)",
        ),
        (
            "host effect Ask(name: str) -> i64; let c = Counter { name: \"n\", count: 0 }; c.count = perform Ask!(\"c\"); c",
            "Counter { name: \"n\", count: 1 }",
        ),
    ] {
        let mut runtime = Runtime::new();
        runtime.grant("Ask").unwrap();
        let mut outcome = runtime.eval_hosted(&format!("{SHAPES} {source}")).unwrap();
        let mut answer = 1;
        let value = loop {
            runtime = restored(&runtime);
            match outcome {
                RunOutcome::Pending(calls) => {
                    runtime
                        .resume_with(calls[0].id, HostValue::Int(answer))
                        .unwrap();
                    answer += 1;
                    outcome = runtime.run_hosted_continue().unwrap();
                }
                RunOutcome::Done(value) => break value,
                other => panic!("{source}: {other:?}"),
            }
        };
        assert_eq!(runtime.interpreter.to_string(value), expected, "{source}");
    }
}

#[test]
fn a_literal_can_be_finished_twice() {
    assert_eq!(
        printed(&format!(
            "effect Pick() -> i64;
             {SHAPES}
             let made = [];
             handle {{ made.push(Point {{ x: perform Pick!(), y: 5 }}); }} with {{
                 Pick!(resume) -> {{ resume(1); resume(2) }},
             }}
             made"
        )),
        "[Point { x: 1, y: 5 }, Point { x: 2, y: 5 }]"
    );
}
