//! Structs, enums and maps at the host boundary.

use vuzol::{HostKey, HostPayload, HostValue, RunOutcome, Runtime};

const TYPES: &str = "
    struct Point { x: i64, y: i64 }
    enum Shape { Dot, Circle(i64), Rect { w: i64, h: i64 } }
    struct Node { id: i64, mut next: Option<Node> }
    enum Deep { End, Next(Deep) }
";

fn asking(source: &str) -> (Runtime, RunOutcome) {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    let outcome = runtime.eval_hosted(&format!("{TYPES} {source}")).unwrap();
    (runtime, outcome)
}

/// What the host gets when the program sends `source`, which has type `ty`.
fn sent(ty: &str, source: &str) -> HostValue {
    let (_, outcome) = asking(&format!(
        "host effect Ask(value: {ty}) -> i64; perform Ask!({source})"
    ));
    let RunOutcome::Pending(mut calls) = outcome else {
        panic!("{source}: {outcome:?}");
    };
    calls[0].args.remove(0)
}

fn answer(runtime: &mut Runtime, outcome: &RunOutcome, value: HostValue) -> vuzol::Result<()> {
    let RunOutcome::Pending(calls) = outcome else {
        panic!("{outcome:?}");
    };
    runtime.resume_with(calls[0].id, value)
}

fn finish(runtime: &mut Runtime) -> String {
    let RunOutcome::Done(value) = runtime.run_hosted_continue().unwrap() else {
        panic!("the program did not finish");
    };
    runtime.interpreter.to_string(value)
}

/// What the program sees when it asks for a `ty` and the host answers `value`.
fn received(ty: &str, value: HostValue) -> Result<String, String> {
    let (mut runtime, outcome) = asking(&format!("host effect Ask() -> {ty}; perform Ask!()"));
    answer(&mut runtime, &outcome, value).map_err(|error| error.to_string())?;
    Ok(finish(&mut runtime))
}

fn fields(entries: &[(&str, i64)]) -> Vec<(String, HostValue)> {
    entries
        .iter()
        .map(|(name, value)| (name.to_string(), HostValue::Int(*value)))
        .collect()
}

fn point(entries: &[(&str, i64)]) -> HostValue {
    HostValue::Struct {
        name: "Point".to_string(),
        fields: fields(entries),
    }
}

fn variant(name: &str, variant: &str, payload: HostPayload) -> HostValue {
    HostValue::Enum {
        name: name.to_string(),
        variant: variant.to_string(),
        payload,
    }
}

fn some(value: HostValue) -> HostValue {
    variant("Option", "Some", HostPayload::Tuple(vec![value]))
}

#[test]
fn a_program_sends_structs_enums_and_maps() {
    for (ty, source, expected) in [
        (
            "Point",
            "Point { y: 2, x: 1 }",
            point(&[("x", 1), ("y", 2)]),
        ),
        (
            "Shape",
            "Shape::Dot",
            variant("Shape", "Dot", HostPayload::Unit),
        ),
        (
            "Shape",
            "Shape::Circle(3)",
            variant(
                "Shape",
                "Circle",
                HostPayload::Tuple(vec![HostValue::Int(3)]),
            ),
        ),
        (
            "Shape",
            "Shape::Rect { h: 2, w: 1 }",
            variant(
                "Shape",
                "Rect",
                HostPayload::Struct(fields(&[("w", 1), ("h", 2)])),
            ),
        ),
        (
            "Map<str, Option<i64>>",
            "{ let m = Map::new(); m.insert(\"b\", Option::Some(1)); m.insert(\"a\", Option::None); m }",
            HostValue::Map(vec![
                (HostKey::Str("b".to_string()), some(HostValue::Int(1))),
                (
                    HostKey::Str("a".to_string()),
                    variant("Option", "None", HostPayload::Unit),
                ),
            ]),
        ),
        (
            "Map<i64, bool>",
            "{ let m = Map::new(); m.insert(2, true); m }",
            HostValue::Map(vec![(HostKey::Int(2), HostValue::Bool(true))]),
        ),
    ] {
        assert_eq!(sent(ty, source), expected, "{source}");
    }
}

#[test]
fn a_host_answers_structs_enums_and_maps() {
    for (ty, value, expected) in [
        (
            "Point",
            point(&[("x", 1), ("y", 2)]),
            "Point { x: 1, y: 2 }",
        ),
        // The names say what is what, not the order.
        (
            "Point",
            point(&[("y", 2), ("x", 1)]),
            "Point { x: 1, y: 2 }",
        ),
        (
            "Shape",
            variant("Shape", "Dot", HostPayload::Unit),
            "Shape::Dot",
        ),
        (
            "Option<Point>",
            some(point(&[("x", 1), ("y", 2)])),
            "Option::Some(Point { x: 1, y: 2 })",
        ),
        (
            "Shape",
            variant(
                "Shape",
                "Rect",
                HostPayload::Struct(fields(&[("h", 2), ("w", 1)])),
            ),
            "Shape::Rect { w: 1, h: 2 }",
        ),
        (
            "Map<bool, i64>",
            HostValue::Map(vec![
                (HostKey::Bool(true), HostValue::Int(1)),
                (HostKey::Bool(false), HostValue::Int(2)),
            ]),
            "Map { true: 1, false: 2 }",
        ),
    ] {
        let shown = format!("{value:?}");
        assert_eq!(received(ty, value).as_deref(), Ok(expected), "{shown}");
    }
}

#[test]
fn an_answer_of_another_type_is_refused() {
    let one = || vec![HostValue::Int(1)];
    let named = |name: &str| HostValue::Struct {
        name: name.to_string(),
        fields: vec![],
    };
    for (ty, value, expected) in [
        (
            "Point",
            named("Pt"),
            "expected `Point`, found the struct `Pt`",
        ),
        (
            "Point",
            named("Shape"),
            "expected `Point`, found the struct `Shape`",
        ),
        (
            "Shape",
            named("Shape"),
            "expected `Shape`, found the struct `Shape`",
        ),
        (
            "Point",
            point(&[("x", 1), ("z", 2)]),
            "`Point` has no field `z`",
        ),
        ("Point", point(&[("x", 1)]), "`Point` needs its field `y`"),
        (
            "Point",
            point(&[("x", 1), ("x", 1), ("y", 1)]),
            "the field `x` is given twice",
        ),
        (
            "Shape",
            variant("Oval", "Dot", HostPayload::Unit),
            "expected `Shape`, found the enum `Oval`",
        ),
        (
            "Point",
            variant("Point", "Dot", HostPayload::Unit),
            "expected `Point`, found the enum `Point`",
        ),
        (
            "Shape",
            variant("Shape", "Oval", HostPayload::Unit),
            "`Shape` has no variant `Oval`",
        ),
        (
            "Shape",
            variant("Shape", "Circle", HostPayload::Unit),
            "`Shape::Circle` is written `Shape::Circle(..)`",
        ),
        (
            "Shape",
            variant("Shape", "Dot", HostPayload::Tuple(one())),
            "`Shape::Dot` holds no values",
        ),
        (
            "Shape",
            variant(
                "Shape",
                "Circle",
                HostPayload::Tuple([one(), one()].concat()),
            ),
            "`Shape::Circle` takes 1 argument, got 2",
        ),
        (
            "Shape",
            variant("Shape", "Rect", HostPayload::Struct(fields(&[("w", 1)]))),
            "`Shape::Rect` needs its field `h`",
        ),
        (
            "Map<i64, ()>",
            HostValue::Map(vec![
                (HostKey::Int(1), HostValue::Unit),
                (HostKey::Int(1), HostValue::Unit),
            ]),
            "a map has the key 1 twice",
        ),
        // The mistake can be anywhere inside.
        (
            "Vec<(Option<Point>,)>",
            HostValue::Array(vec![HostValue::Tuple(vec![some(point(&[]))])]),
            "at `[0].0.Some.0`: `Point` needs its field `x`",
        ),
    ] {
        let shown = format!("{value:?}");
        let expected = format!("host answer to `Ask!`: {expected}");
        assert_eq!(received(ty, value), Err(expected), "{shown}");
    }
}

#[test]
fn a_refused_answer_changes_nothing_and_is_not_recorded() {
    let dir = std::env::temp_dir().join(format!("vuzol-refused-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("refused.log");
    let log = log.to_str().unwrap();
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime.record_to(log).unwrap();
    let outcome = runtime
        .eval_hosted(&format!(
            "host effect Ask() -> Point; {TYPES} perform Ask!()"
        ))
        .unwrap();
    let before = std::fs::read(log).unwrap();
    let objects = runtime.interpreter.objects.allocations();
    answer(&mut runtime, &outcome, point(&[("x", 1)])).unwrap_err();
    assert_eq!(std::fs::read(log).unwrap(), before);
    assert_eq!(runtime.interpreter.objects.allocations(), objects);

    answer(&mut runtime, &outcome, point(&[("x", 1), ("y", 2)])).unwrap();
    assert_eq!(finish(&mut runtime), "Point { x: 1, y: 2 }");
    let (replayed, outcome) = Runtime::resume_from_log(log).unwrap();
    let RunOutcome::Done(value) = outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(
        replayed.interpreter.to_string(value),
        "Point { x: 1, y: 2 }"
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn a_value_inside_itself_cannot_cross() {
    for (ty, source) in [
        (
            "Node",
            "{ let a = Node { id: 1, next: Option::None }; a.next = Option::Some(a); a }",
        ),
        (
            "Folder",
            "{ let f = Folder { items: Map::new() }; f.items.insert(1, f); f }",
        ),
    ] {
        let mut runtime = Runtime::new();
        runtime.grant("Ask").unwrap();
        let error = runtime
            .eval_hosted(&format!(
                "{TYPES} struct Folder {{ items: Map<i64, Folder> }}
                 host effect Ask(value: {ty}) -> i64; perform Ask!({source})"
            ))
            .unwrap_err();
        assert!(error.to_string().contains("cyclic"), "{source}: {error}");
    }
}

/// A snapshot and a log refuse to read a value nested deeper than 256. So such
/// a value must not cross, or a run that waits for its answer could not be
/// restored.
#[test]
fn a_value_that_is_nested_too_deep_cannot_cross() {
    // A value of `Deep` that holds `levels` others inside of it.
    let nested = |levels: u32| {
        format!(
            "{TYPES} host effect Ask(value: Deep) -> i64;
             let mut v = Deep::End;
             for i in 0..{levels} {{ v = Deep::Next(v); }} perform Ask!(v)"
        )
    };
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime.eval_hosted(&nested(256)).unwrap();
    let bytes = vuzol::snapshot::write_runtime(&runtime, &runtime.ready_queue);
    Runtime::from_snapshot(&bytes).unwrap();

    for levels in [257, 100_000] {
        let mut runtime = Runtime::new();
        runtime.grant("Ask").unwrap();
        let error = runtime.eval_hosted(&nested(levels)).unwrap_err();
        assert_eq!(
            error.to_string(),
            "host boundary: a value nested deeper than 256 cannot cross"
        );
    }

    let mut value = variant("Deep", "End", HostPayload::Unit);
    for _ in 0..257 {
        value = variant("Deep", "Next", HostPayload::Tuple(vec![value]));
    }
    let first_steps = ".Next.0".repeat(10);
    assert_eq!(
        received("Deep", value),
        Err(format!(
            "host answer to `Ask!`: at `{first_steps}..`: a value nested deeper than 256 cannot cross"
        ))
    );
}
