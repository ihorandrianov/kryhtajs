//! Structs and enums: declarations, values, patterns, equality, and how they
//! cross garbage collection and snapshots.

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

fn assert_faults(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(fault(source), *expected, "{source}");
    }
}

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
fn a_wrong_declaration_is_refused_where_it_stands() {
    assert_faults(&[
        (
            "struct A {}\nenum A {}",
            "SyntaxError: the type `A` is already declared at 2:6",
        ),
        (
            "struct Option {}",
            "SyntaxError: the type `Option` is already declared at 1:8",
        ),
        (
            "struct Vec {}",
            "SyntaxError: `Vec` is a built-in name at 1:8",
        ),
        (
            "enum i64 {}",
            "SyntaxError: `i64` is a built-in name at 1:6",
        ),
        (
            "struct Math {}",
            "SyntaxError: `Math` is a built-in name at 1:8",
        ),
        (
            "struct _ {}",
            "SyntaxError: `_` cannot name a type, a variant or a field at 1:8",
        ),
        (
            "struct A { x: i64, x: str }",
            "SyntaxError: the field `x` is already declared at 1:20",
        ),
        (
            "enum A { B, C, B(i64) }",
            "SyntaxError: the variant `B` is already declared at 1:16",
        ),
        (
            "enum A { B { x: i64, x: i64 } }",
            "SyntaxError: the field `x` is already declared at 1:22",
        ),
        (
            "enum A { B { mut x: i64 } }",
            "SyntaxError: the field `x` of an enum variant cannot be `mut` at 1:18",
        ),
        (
            "enum A { B() }",
            "SyntaxError: a variant without values has no parentheses at 1:11",
        ),
    ]);
}

#[test]
fn a_type_name_is_taken_for_the_life_of_a_runtime() {
    let mut runtime = Runtime::new();
    runtime.eval("struct A {}").unwrap();
    let error = runtime.eval("enum A {}").unwrap_err();
    assert_eq!(
        error.to_string(),
        "SyntaxError: the type `A` is already declared at 1:6"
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
    assert_eq!(restored.interpreter.types, runtime.interpreter.types);
    let error = restored.eval("struct B {}").unwrap_err();
    assert_eq!(
        error.to_string(),
        "SyntaxError: the type `B` is already declared at 1:8"
    );
}

#[test]
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
fn a_struct_literal_gives_every_field_once() {
    for (source, expected) in [
        ("Pt { x: 1 }", "unknown type `Pt`"),
        ("Point { x: 1 }", "`Point` needs its field `y`"),
        ("Point {}", "`Point` needs its field `x`"),
        ("Point { x: 1, x: 2, y: 3 }", "the field `x` is given twice"),
        ("Point { x: 1, y: 2, z: 3 }", "`Point` has no field `z`"),
        (
            "Shape { x: 1 }",
            "`Shape` is an enum, name one of its variants",
        ),
        (
            "Point::Origin { x: 1 }",
            "`Point` is a struct and has no variants",
        ),
        // The shape is wrong before any field runs.
        ("Point { x: 1 / 0 }", "`Point` needs its field `y`"),
    ] {
        assert_eq!(fault(&format!("{SHAPES} {source}")), expected, "{source}");
    }
    let message = fault("struct P { x: i64 } let p = P { x: 1 }; P { ..p }");
    assert!(
        message.starts_with("SyntaxError: a struct literal gives every field"),
        "{message}"
    );
}

#[test]
#[ignore = "the next commit"]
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
                "let w = 3; match Shape::Rect { h: 4, w } { Shape::Rect { w, h } => w * 10 + h, _ => 0 }",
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
    for (source, expected) in [
        ("Shape::Oval", "`Shape` has no variant `Oval`"),
        ("Shape::Oval(1)", "`Shape` has no variant `Oval`"),
        ("Shape::Oval { r: 1 }", "`Shape` has no variant `Oval`"),
        (
            "Shape::Circle",
            "`Shape::Circle` is written `Shape::Circle(..)`",
        ),
        (
            "Shape::Circle { r: 1 }",
            "`Shape::Circle` is written `Shape::Circle(..)`",
        ),
        (
            "Shape::Rect",
            "`Shape::Rect` is written `Shape::Rect { .. }`",
        ),
        (
            "Shape::Rect(1, 2)",
            "`Shape::Rect` is written `Shape::Rect { .. }`",
        ),
        ("Shape::Dot()", "`Shape::Dot` holds no values"),
        ("Shape::Dot {}", "`Shape::Dot` holds no values"),
        ("Shape::Line(1)", "`Shape::Line` takes 2 arguments, got 1"),
        ("Shape::Rect { w: 1 }", "`Shape::Rect` needs its field `h`"),
        ("Point::Dot", "`Point` is a struct and has no variants"),
        ("Nothing::Dot", "unknown path `Nothing::Dot`"),
    ] {
        assert_eq!(fault(&format!("{SHAPES} {source}")), expected, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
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
    for (source, expected) in [
        (
            "let c = Counter { name: \"a\", count: 1 }; c.name = \"b\";",
            "the field `name` of `Counter` is not `mut`",
        ),
        (
            "let c = Counter { name: \"a\", count: 1 }; c.size = 1;",
            "`Counter` has no field `size`",
        ),
        (
            "let c = Counter { name: \"a\", count: 1 }; c.size",
            "`Counter` has no field `size`",
        ),
        ("Shape::Circle(1).r", "enum has no property `r`"),
    ] {
        assert_eq!(fault(&format!("{SHAPES} {source}")), expected, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
fn a_function_in_a_field_is_called_through_it() {
    assert_values(
        "struct Ops { push: fn(i64) -> i64, n: i64 }",
        &[(
            "let o = Ops { push: |x| x + 1, n: 1 }; o.push(1)",
            JSValue::Int(2),
        )],
    );
    assert_faults(&[
        (
            "struct Ops { n: i64 } Ops { n: 1 }.f(1)",
            "`Ops` has no field `f`",
        ),
        (
            "struct Ops { n: i64 } Ops { n: 1 }.n(1)",
            "TypeError: not a function",
        ),
    ]);
}

#[test]
#[ignore = "the next commit"]
fn a_struct_pattern_takes_fields_by_name() {
    assert_values(
        SHAPES,
        &[
            (
                "match Point { x: 1, y: 2 } { Point { y, x } => x * 10 + y }",
                JSValue::Int(12),
            ),
            (
                "match Point { x: 1, y: 2 } { Point { x: 9, .. } => 0, Point { y: b, .. } => b }",
                JSValue::Int(2),
            ),
            (
                "match Point { x: 1, y: 2 } { Point { .. } => 5 }",
                JSValue::Int(5),
            ),
            (
                "match Point { x: 1, y: 2 } { Point { x: 2, y } => y, _ => 6 }",
                JSValue::Int(6),
            ),
            // A value of another kind is no match, as for every pattern.
            (
                "match 1 { Point { .. } => 1, Shape::Dot => 2, _ => 3 }",
                JSValue::Int(3),
            ),
        ],
    );
    for (source, expected) in [
        (
            "match Point { x: 1, y: 2 } { Pt { .. } => 1 }",
            "unknown type `Pt`",
        ),
        (
            "match Point { x: 1, y: 2 } { Point { x } => x }",
            "`Point` needs its field `y`",
        ),
        (
            "match Point { x: 1, y: 2 } { Point { z, .. } => z }",
            "`Point` has no field `z`",
        ),
        (
            "match Point { x: 1, y: 2 } { Point { x, x: 1, .. } => x }",
            "the field `x` is given twice",
        ),
        (
            "match Shape::Dot { Shape::Oval => 1 }",
            "`Shape` has no variant `Oval`",
        ),
        (
            "match Shape::Dot { Shape::Circle => 1 }",
            "`Shape::Circle` is written `Shape::Circle(..)`",
        ),
        (
            "match Shape::Dot { Shape::Dot { .. } => 1 }",
            "`Shape::Dot` holds no values",
        ),
        (
            "match Shape::Dot { Shape::Line(a) => 1 }",
            "`Shape::Line` takes 2 arguments, got 1",
        ),
        (
            "match Shape::Dot { Shape::Circle(r) => r }",
            "no match arm matched enum",
        ),
    ] {
        assert_eq!(fault(&format!("{SHAPES} {source}")), expected, "{source}");
    }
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
#[ignore = "the next commit"]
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
    for (source, expected) in [
        (
            "Point { x: 1, y: 2 } == Shape::Dot",
            "cannot compare struct with enum",
        ),
        (
            "Shape::Dot == Option::None",
            "cannot compare `Shape` with `Option`",
        ),
        (
            "Option::Some([1]) == Option::Some([1])",
            "cannot compare array with array",
        ),
        (
            "Option::Some(|| 1) == Option::Some(|| 1)",
            "cannot compare function with function",
        ),
    ] {
        assert_eq!(fault(&format!("{SHAPES} {source}")), expected, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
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
                "let tower = || {
                     let mut t = (1, 1);
                     for i in 0..60 { t = (t, t); }
                     t
                 };
                 tower() == tower()",
                JSValue::Bool(true),
            ),
        ],
    );
}

#[test]
#[ignore = "the next commit"]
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
        ("[]", "[]"),
        ("[|| 1]", "[<function>]"),
    ] {
        assert_eq!(printed(&format!("{SHAPES} {source}")), expected, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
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
        "let mut t = (1, 1); for i in 0..60 { t = (t, t); } t",
        "let mut t = Option::None; for i in 0..100000 { t = Option::Some(t); } t",
        "let xs = []; for i in 0..100000 { xs.push(i); } xs",
    ] {
        let text = printed(source);
        assert!(text.ends_with(" .."), "{source}");
        assert!(text.len() < 20_000, "{source}: {}", text.len());
    }
}

#[test]
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
fn a_snapshot_keeps_a_value_that_is_half_built() {
    for (source, expected) in [
        (
            "Point { y: perform Ask!(\"y\"), x: perform Ask!(\"x\") }",
            "Point { x: 2, y: 1 }",
        ),
        (
            "Shape::Rect { w: 7, h: perform Ask!(\"h\") }",
            "Shape::Rect { w: 7, h: 1 }",
        ),
        ("Shape::Line(perform Ask!(\"a\"), 5)", "Shape::Line(1, 5)"),
        (
            "let c = Counter { name: \"n\", count: 0 }; c.count = perform Ask!(\"c\"); c",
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
#[ignore = "the next commit"]
fn a_literal_can_be_finished_twice() {
    assert_eq!(
        printed(&format!(
            "{SHAPES}
             handle {{ Point {{ x: perform Pick!(), y: 5 }} }} with {{
                 Pick!(resume) -> (resume(1), resume(2)),
             }}"
        )),
        "(Point { x: 1, y: 5 }, Point { x: 2, y: 5 })"
    );
}
