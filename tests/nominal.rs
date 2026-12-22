//! Structs and enums: declarations, values, patterns, equality, and how they
//! cross garbage collection and snapshots.

use vuzol::{JSValue, Runtime};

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

fn assert_faults(cases: &[(&str, &str)]) {
    for (source, expected) in cases {
        assert_eq!(fault(source), *expected, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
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
        ("enum i64 {}", "SyntaxError: `i64` is a built-in name at 1:6"),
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
#[ignore = "the next commit"]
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
#[ignore = "the next commit"]
fn a_program_that_is_refused_declares_nothing() {
    let mut runtime = Runtime::new();
    for source in ["struct A {} struct B { x: i64, x: i64 }", "struct A {} let = 1;"] {
        runtime.eval(source).unwrap_err();
    }
    runtime.eval("enum A {}").unwrap();
}

#[test]
#[ignore = "the next commit"]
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
