use kryhta::runtime::Runtime;

#[test]
fn garbage_strings_are_swept_and_slots_reused() {
    let mut rt = Runtime::new();
    // Each iteration builds a distinct string that is garbage by the next
    // iteration. Cont/env churn trips the GC threshold repeatedly, so the
    // pool must stay far below the ~20k distinct strings created.
    rt.eval(
        "let i = 0;\n\
         while (i < 20000) { let s = \"x\" + i; i = i + 1; }",
    )
    .unwrap();
    assert!(
        rt.interpreter.strings.len() < 5000,
        "pool grew to {} — dead strings are not being reused",
        rt.interpreter.strings.len()
    );
}

#[test]
fn string_gc_is_deterministic_across_runs() {
    let mk = || {
        let mut rt = Runtime::new();
        rt.eval(
            "let i = 0;\n\
             while (i < 5000) { let s = \"x\" + i; i = i + 1; }",
        )
        .unwrap();
        rt.interpreter.strings.len()
    };
    assert_eq!(mk(), mk());
}

#[test]
fn dynamic_object_keys_survive_gc() {
    let mut rt = Runtime::new();
    // The key "k123" is runtime-created (concat) and reachable ONLY as a
    // property key. Alloc churn forces GCs; the key must not be swept.
    let v = rt
        .eval(
            "let o = {};\n\
             let key = \"k\" + 123;\n\
             o[key] = 42;\n\
             let i = 0;\n\
             while (i < 5000) { let t = { a: 1 }; i = i + 1; }\n\
             o[\"k\" + 123];",
        )
        .unwrap();
    assert_eq!(v, kryhta::value::JSValue::Int(42));
}

#[test]
fn runtime_string_values_survive_gc() {
    let mut rt = Runtime::new();
    let v = rt
        .eval(
            "let s = \"a\" + \"b\" + \"c\";\n\
             let i = 0;\n\
             while (i < 5000) { let t = { a: 1 }; i = i + 1; }\n\
             s;",
        )
        .unwrap();
    let kryhta::value::JSValue::String(id) = v else {
        panic!("expected string");
    };
    assert_eq!(rt.interpreter.strings.get(id), Some("abc"));
}
