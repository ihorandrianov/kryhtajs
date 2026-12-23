use vuzol::runtime::Runtime;
use vuzol::{HostValue, RunOutcome};

/// Vuzol source for `decimal(n)`, the digits of a non-negative integer.
/// The churn loops use it to build a distinct string per iteration, since
/// `+` no longer turns a number into a string.
const DECIMAL: &str = "let digits = [\"0\", \"1\", \"2\", \"3\", \"4\", \"5\", \"6\", \"7\", \"8\", \"9\"];\n\
    fn decimal(n: i64) -> str { if n < 10 { digits[n] } else { decimal(n / 10) + digits[n % 10] } }\n";

#[test]
fn garbage_strings_are_swept_and_slots_reused() {
    let mut rt = Runtime::new();
    // Each iteration builds a distinct string that is garbage by the next
    // iteration. Cont/env churn trips the GC threshold repeatedly, so the
    // pool must stay far below the ~20k distinct strings created.
    rt.eval(&format!(
        "{DECIMAL}let mut i = 0;\n\
         while i < 20000 {{ let s = \"x\" + decimal(i); i = i + 1; }}"
    ))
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
        rt.eval(&format!(
            "{DECIMAL}let mut i = 0;\n\
             while i < 5000 {{ let s = \"x\" + decimal(i); i = i + 1; }}"
        ))
        .unwrap();
        rt.interpreter.strings.len()
    };
    assert_eq!(mk(), mk());
}

#[test]
fn a_key_that_only_a_map_holds_survives_gc() {
    let mut rt = Runtime::new();
    // The key "k123" is runtime-created (concat) and reachable ONLY as the
    // key of a map. Alloc churn forces GCs; the key must not be swept.
    let v = rt
        .eval(
            "struct Junk { value: i64 }\n\
             let m = Map::new();\n\
             m.insert(\"k\" + \"123\", 42);\n\
             let mut i = 0;\n\
             while i < 5000 { let t = Junk { value: 1 }; i = i + 1; }\n\
             (m.get(\"k\" + \"123\"), m)",
        )
        .unwrap();
    assert_eq!(
        rt.interpreter.to_string(v),
        "(Option::Some(42), Map { \"k123\": 42 })"
    );
}

#[test]
fn runtime_string_values_survive_gc() {
    let mut rt = Runtime::new();
    let v = rt
        .eval(
            "struct Junk { value: i64 }\n\
             let s = \"a\" + \"b\" + \"c\";\n\
             let mut i = 0;\n\
             while i < 5000 { let t = Junk { value: 1 }; i = i + 1; }\n\
             s",
        )
        .unwrap();
    let vuzol::value::JSValue::String(id) = v else {
        panic!("expected string");
    };
    assert_eq!(rt.interpreter.strings.get(id), Some("abc"));
}

#[test]
fn gc_rebaselines_the_heap_estimate_to_the_exact_live_total() {
    let mut rt = Runtime::new();
    rt.eval(
        "struct Junk { value: i64 }\n\
         let keep = [1, 2, 3];\n\
         let mut i = 0;\n\
         while i < 5000 { let t = Junk { value: 1 }; i = i + 1; }",
    )
    .unwrap();
    assert!(rt.gc_stats().collections > 0);
    let counters = rt.interpreter.heap_counters();
    let est = rt.interpreter.heap.estimate(&counters);
    let exact = rt.interpreter.heap.live_at_gc;
    // Between the last GC and run end only bounded work happened; the
    // estimate must sit at-or-above exact (conservative) and exact must be
    // nonzero (the top level, pinned strings, the kept array all cost something).
    assert!(exact > 0);
    assert!(est >= exact);
}

#[test]
fn kept_array_costs_exactly_its_cost_model_value_across_gc() {
    // Two identical runtimes; one keeps an extra 3-element array alive in
    // a top-level binding. After a forced GC in both, the exact live totals
    // must differ by exactly the cost-model charges below: the cost model
    // is pinned by arithmetic, not by an inequality.
    let live_after = |src: &str| {
        let mut rt = Runtime::new();
        rt.eval(src).unwrap();
        rt.eval("perform Gc!()").unwrap();
        rt.interpreter.heap.live_at_gc
    };
    let base = live_after("let x = 0;");
    let with_arr = live_after("let x = 0; let keep = [1, 2, 3];");
    // The extra source also interns the identifier "keep", which is pinned
    // (permanent) by the time GC runs: `pin_all` locks in every string
    // interned during parsing before the first run starts, and pinned
    // strings are charged unconditionally in `pinned_bytes`, independent of
    // whether the GC mark phase reaches them (binding names are traced, but
    // already-pinned names are not re-charged in `live_cost`). `keep` also
    // binds in a frame of its own. So the measured delta is:
    //   OBJECT_BASE + 3 * PER_ENTRY   (the array object + its 3 elements)
    // + ENV_BASE + PER_ENTRY          (the frame that binds `keep`)
    // + STRING_BASE + 4               (the pinned identifier "keep", len 4)
    let expected = vuzol::heap::OBJECT_BASE
        + 3 * vuzol::heap::PER_ENTRY
        + vuzol::heap::ENV_BASE
        + vuzol::heap::PER_ENTRY
        + vuzol::heap::STRING_BASE
        + 4;
    assert_eq!(
        with_arr - base,
        expected,
        "kept 3-element array + its frame + pinned \"keep\" identifier must cost \
         exactly OBJECT_BASE + ENV_BASE + 4*PER_ENTRY + STRING_BASE + 4"
    );
}

#[test]
fn a_string_that_only_an_effect_holds_reaches_the_host() {
    let mut rt = Runtime::new();
    rt.grant("Say").unwrap();
    let mut outcome = rt.eval_hosted(&format!(
        "host effect Say(text: str);\n\
         {DECIMAL}for i in 0..3000 {{ perform Say!(\"x\" + decimal(i)); }}"
    ));
    let mut said = 0;
    while let RunOutcome::Pending(calls) = outcome.unwrap() {
        for call in calls {
            assert_eq!(call.args, [HostValue::Str(format!("x{said}"))]);
            rt.resume_with(call.id, HostValue::Unit).unwrap();
            said += 1;
        }
        outcome = rt.run_hosted_continue();
    }
    assert_eq!(said, 3000);
}
