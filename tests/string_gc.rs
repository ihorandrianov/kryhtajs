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

#[test]
fn gc_rebaselines_the_heap_estimate_to_the_exact_live_total() {
    let mut rt = Runtime::new();
    rt.eval(
        "let keep = [1, 2, 3];\n\
         let i = 0;\n\
         while (i < 5000) { let t = { a: 1 }; i = i + 1; }",
    )
    .unwrap();
    assert!(rt.gc_stats().collections > 0);
    let counters = rt.interpreter.heap_counters();
    let est = rt.interpreter.heap.estimate(&counters);
    let exact = rt.interpreter.heap.live_at_gc;
    // Between the last GC and run end only bounded work happened; the
    // estimate must sit at-or-above exact (conservative) and exact must be
    // nonzero (globals, pinned strings, the kept array all cost something).
    assert!(exact > 0);
    assert!(est >= exact);
}

#[test]
fn kept_array_costs_exactly_its_cost_model_value_across_gc() {
    // Two identical runtimes; one keeps an extra 3-element array alive in
    // a global. After a forced GC in both, the exact live totals must
    // differ by exactly OBJECT_BASE + 3 * PER_ENTRY: the cost model is
    // pinned by arithmetic, not by an inequality.
    let live_after = |src: &str| {
        let mut rt = Runtime::new();
        rt.eval(src).unwrap();
        rt.eval("perform Gc!();").unwrap();
        rt.interpreter.heap.live_at_gc
    };
    let base = live_after("var x = 0;");
    let with_arr = live_after("var x = 0; var keep = [1, 2, 3];");
    // The extra source also interns the identifier "keep", which is pinned
    // (permanent) by the time GC runs: `pin_all` locks in every string
    // interned during parsing before the first run starts, and pinned
    // strings are charged unconditionally in `pinned_bytes`, independent of
    // whether the GC mark phase reaches them (globals-map values are traced,
    // but their *keys*, already pinned, are not re-charged in `live_cost`).
    // So the measured delta is the array's cost model charge plus the
    // pinned-string charge for "keep":
    //   OBJECT_BASE + 3 * PER_ENTRY   (the array object + its 3 elements)
    // + STRING_BASE + 4               (the pinned identifier "keep", len 4)
    let expected = kryhta::heap::OBJECT_BASE
        + 3 * kryhta::heap::PER_ENTRY
        + kryhta::heap::STRING_BASE
        + 4;
    assert_eq!(
        with_arr - base,
        expected,
        "kept 3-element array + pinned \"keep\" identifier must cost exactly \
         OBJECT_BASE + 3*PER_ENTRY + STRING_BASE + 4"
    );
}
