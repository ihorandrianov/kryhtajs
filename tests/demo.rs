use vuzol::{JSValue, RunOutcome, Runtime};

#[test]
fn asteria_mission_runs_and_resumes() {
    let snapshot =
        std::env::temp_dir().join(format!("vuzol_asteria_demo_{}.snap", std::process::id()));
    let source = include_str!("../examples/asteria_mission.vzl")
        .replace("asteria-mission.snap", snapshot.to_str().unwrap());

    let mut original = Runtime::new();
    let JSValue::String(original_result) = original.eval(&source).unwrap() else {
        panic!("expected the demo to return a string");
    };
    assert_eq!(
        original.interpreter.strings.get(original_result),
        Some("launch-complete")
    );

    let bytes = std::fs::read(&snapshot).unwrap();
    let mut restored = Runtime::from_snapshot(&bytes).unwrap();
    let RunOutcome::Done(JSValue::String(restored_result)) = restored.run_resumed().unwrap() else {
        panic!("expected the restored demo to finish");
    };
    assert_eq!(
        restored.interpreter.strings.get(restored_result),
        Some("launch-complete")
    );

    std::fs::remove_file(snapshot).ok();
}

#[test]
fn every_program_in_the_repository_passes_the_checker() {
    let root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"));
    let mut checked = 0;
    for folder in ["examples", "tests", "tests/fixtures"] {
        for entry in std::fs::read_dir(root.join(folder)).unwrap() {
            let path = entry.unwrap().path();
            if path.extension().is_none_or(|extension| extension != "vzl") {
                continue;
            }
            let source = std::fs::read_to_string(&path).unwrap();
            let warnings = Runtime::new()
                .check(&source)
                .unwrap_or_else(|error| panic!("{}: {error}", path.display()));
            assert!(warnings.is_empty(), "{}: {warnings:?}", path.display());
            checked += 1;
        }
    }
    assert!(checked > 20, "only {checked} programs found");
}
