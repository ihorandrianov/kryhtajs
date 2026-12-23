//! End-to-end CLI test: snapshot in one process, resume in another.

use std::process::Command;

#[test]
fn resume_continues_a_snapshotted_run() {
    let dir = std::env::temp_dir().join("vuzol_cli_test");
    std::fs::create_dir_all(&dir).unwrap();
    let snap = dir.join("cli.snap");
    let script = dir.join("job.vzl");
    std::fs::write(
        &script,
        format!(
            r#"
            struct State {{ mut count: i64 }}
            let state = State {{ count: 41 }};
            let outcome = perform Snapshot!("{}");
            state.count = state.count + 1;
            perform Print!(outcome, state.count);
            state.count
            "#,
            snap.to_str().unwrap()
        ),
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_vuzol");

    let run1 = Command::new(bin).arg(&script).output().unwrap();
    assert!(run1.status.success());
    assert!(String::from_utf8_lossy(&run1.stdout).contains("SnapshotState::Saved 42"));

    let run2 = Command::new(bin)
        .arg("--resume")
        .arg(&snap)
        .output()
        .unwrap();
    assert!(run2.status.success());
    assert!(String::from_utf8_lossy(&run2.stdout).contains("SnapshotState::Restored 42"));
}

#[test]
fn resume_rejects_garbage_files() {
    let dir = std::env::temp_dir().join("vuzol_cli_test");
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("garbage.snap");
    std::fs::write(&bad, b"not a snapshot").unwrap();

    let bin = env!("CARGO_BIN_EXE_vuzol");
    let out = Command::new(bin)
        .arg("--resume")
        .arg(&bad)
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("snapshot"));
}

#[test]
fn record_then_replay_reproduces_the_run() {
    let dir = std::env::temp_dir().join("vuzol_cli_test");
    std::fs::create_dir_all(&dir).unwrap();
    let log = dir.join("run.klog");
    let script = dir.join("pure.vzl");
    std::fs::write(&script, "perform Print!(\"hi\"); 40 + 2").unwrap();

    let bin = env!("CARGO_BIN_EXE_vuzol");

    let rec = Command::new(bin)
        .arg("--record")
        .arg(&log)
        .arg(&script)
        .output()
        .unwrap();
    assert!(rec.status.success(), "{}", String::from_utf8_lossy(&rec.stderr));
    assert!(String::from_utf8_lossy(&rec.stdout).contains("42"));

    // self-contained: no script argument, source comes from the log
    let rep = Command::new(bin).arg("--replay").arg(&log).output().unwrap();
    assert!(rep.status.success(), "{}", String::from_utf8_lossy(&rep.stderr));
    let out = String::from_utf8_lossy(&rep.stdout);
    assert!(out.contains("hi"), "Print re-runs live during replay: {out}");
    assert!(out.contains("42"));
}

#[test]
fn replay_rejects_garbage_logs() {
    let dir = std::env::temp_dir().join("vuzol_cli_test");
    std::fs::create_dir_all(&dir).unwrap();
    let bad = dir.join("garbage.klog");
    std::fs::write(&bad, b"not a log").unwrap();

    let bin = env!("CARGO_BIN_EXE_vuzol");
    let out = Command::new(bin).arg("--replay").arg(&bad).output().unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("replay log"));
}

#[test]
fn fuel_flag_works_in_any_position() {
    let dir = std::env::temp_dir().join("vuzol_cli_fuel");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("bounded.vzl");
    std::fs::write(&script, "let mut x = 0; while x < 500 { x = x + 1; } x").unwrap();

    let bin = env!("CARGO_BIN_EXE_vuzol");

    // Flag AFTER the script path must still be honored.
    let out = Command::new(bin)
        .arg(&script)
        .arg("--fuel")
        .arg("100")
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "trailing --fuel was ignored: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(String::from_utf8_lossy(&out.stderr).contains("out of fuel after"));

    // Giving the flag twice is an error, not a silent override.
    let out = Command::new(bin)
        .arg("--fuel")
        .arg("100")
        .arg(&script)
        .arg("--fuel")
        .arg("200")
        .output()
        .unwrap();
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("more than once"));
}

#[test]
fn a_tuple_result_prints_as_a_tuple() {
    let dir = std::env::temp_dir().join("vuzol_cli_tuples");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("tuple.vzl");
    let bin = env!("CARGO_BIN_EXE_vuzol");

    for (source, shown) in [
        ("(1, \"a\")", "(1, \"a\")\n"),
        ("(1,)", "(1,)\n"),
        ("[(1, 2)]", "[(1, 2)]\n"),
    ] {
        std::fs::write(&script, source).unwrap();
        let out = Command::new(bin).arg(&script).output().unwrap();
        assert_eq!(String::from_utf8_lossy(&out.stdout), shown, "{source}");
    }
}

#[test]
fn printing_shows_the_kind_of_a_number() {
    let dir = std::env::temp_dir().join("vuzol_cli_numbers");
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("number.vzl");
    let bin = env!("CARGO_BIN_EXE_vuzol");

    for (number, expected) in [
        ("2", "2"),
        ("2.0", "2.0"),
        ("2.5", "2.5"),
        ("-0.0", "-0.0"),
        ("9007199254740993", "9007199254740993"),
        ("9223372036854775808.0", "9.223372036854776e18"),
        ("Math::pow(10.0, 16.0)", "1e16"),
        ("0.0 / 0.0", "NaN"),
        ("1.0 / 0.0", "Infinity"),
        ("-1.0 / 0.0", "-Infinity"),
    ] {
        // Print!, the program result, and a result nested in an array.
        for (tail, shown) in [
            ("perform Print!(x); x", format!("{expected}\n{expected}\n")),
            ("[x]", format!("[{expected}]\n")),
        ] {
            std::fs::write(&script, format!("let x = {number}; {tail}")).unwrap();
            let out = Command::new(bin).arg(&script).output().unwrap();
            assert!(
                out.status.success(),
                "{}",
                String::from_utf8_lossy(&out.stderr)
            );
            assert_eq!(
                String::from_utf8_lossy(&out.stdout),
                shown,
                "{number}; {tail}"
            );
        }
    }
}

fn vuzol(args: &[&str]) -> std::process::Output {
    Command::new(env!("CARGO_BIN_EXE_vuzol"))
        .args(args)
        .output()
        .unwrap()
}

/// Writes `source` to its own file and gives the path.
fn script(name: &str, source: &str) -> String {
    let dir = std::env::temp_dir().join("vuzol_cli_check");
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, source).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn check_is_silent_for_a_program_without_mistakes() {
    let path = script("fine.vzl", "perform Print!(\"ran\"); 40 + 2");
    for args in [["--check", &path], [&path, "--check"]] {
        let out = vuzol(&args);
        assert!(out.status.success(), "{args:?}");
        assert!(out.stdout.is_empty(), "the program must not run");
        assert!(out.stderr.is_empty());
    }
}

#[test]
fn check_prints_every_mistake_and_runs_nothing() {
    let path = script(
        "mistakes.vzl",
        "perform Print!(\"ran\");\nlet x: i64 = \"a\";\n!1\n",
    );
    let out = vuzol(&["--check", &path]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let shown = String::from_utf8(out.stderr).unwrap();
    let first = shown.find(&format!("{path}:2:14")).expect(&shown);
    let second = shown.find(&format!("{path}:3:2")).expect(&shown);
    assert!(first < second);
    assert!(shown.contains("expected `i64`, found `str`"), "{shown}");
}

#[test]
fn check_shows_a_warning_and_succeeds() {
    let path = script("warning.vzl", "match 1 { _ => 1, 2 => 2 }");
    let out = vuzol(&["--check", &path]);
    assert!(out.status.success());
    let shown = String::from_utf8(out.stderr).unwrap();
    assert!(shown.starts_with("warning[W0001]"), "{shown}");
}

#[test]
fn check_reports_a_syntax_error() {
    let path = script("syntax.vzl", "let = 1;");
    let out = vuzol(&["--check", &path]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let shown = String::from_utf8(out.stderr).unwrap();
    assert!(shown.contains("SyntaxError"), "{shown}");
}

#[test]
fn check_takes_one_file_and_no_limits() {
    let path = script("limits.vzl", "1");
    let usage = "Usage: vuzol --check <file.vzl>";
    for (args, message) in [
        (&["--check"][..], usage),
        (&["--check", &path, &path], usage),
        (&["--check", "--resume", &path], usage),
        (&["--check", &path, "--check"], "--check given more than once"),
        (
            &["--check", &path, "--fuel", "10"],
            "--fuel cannot be combined with --check",
        ),
        (
            &["--check", &path, "--memory", "10"],
            "--memory cannot be combined with --check",
        ),
        (
            &["--check", "/nowhere/missing.vzl"],
            "cannot read /nowhere/missing.vzl",
        ),
    ] {
        let out = vuzol(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let shown = String::from_utf8(out.stderr).unwrap();
        assert!(shown.starts_with("Error: "), "{args:?} {shown}");
        assert!(shown.contains(message), "{args:?} {shown}");
    }
}

#[test]
fn a_program_with_a_mistake_does_not_run() {
    let path = script("rejected.vzl", "perform Print!(\"ran\");\n1 + true");
    let log = path.replace(".vzl", ".vlog");
    std::fs::remove_file(&log).ok();
    for args in [&[path.as_str()][..], &["--record", &log, &path]] {
        let out = vuzol(args);
        assert_eq!(out.status.code(), Some(1), "{args:?}");
        assert!(out.stdout.is_empty(), "{args:?}");
        let shown = String::from_utf8(out.stderr).unwrap();
        assert!(shown.starts_with("error[E0308]"), "{shown}");
        assert!(shown.contains(&format!("{path}:2:5")), "{shown}");
        assert!(shown.contains("1 + true\n  | -   ^^^^ expected"), "{shown}");
    }
    assert!(!std::path::Path::new(&log).exists());
}

#[test]
fn a_run_shows_its_warnings_and_goes_on() {
    let path = script("warned.vzl", "match 1 { _ => 1, 2 => 2 }");
    let log = path.replace(".vzl", ".vlog");
    for args in [&[path.as_str()][..], &["--record", &log, &path]] {
        let out = vuzol(args);
        assert!(out.status.success(), "{args:?}");
        assert_eq!(String::from_utf8_lossy(&out.stdout), "1\n", "{args:?}");
        let shown = String::from_utf8(out.stderr).unwrap();
        assert!(shown.starts_with("warning[W0001]"), "{shown}");
        assert!(shown.contains(&path), "{shown}");
    }
}

#[test]
fn a_program_that_needs_a_host_does_not_run() {
    let path = script(
        "hosted.vzl",
        "host effect Ask() -> i64;\nperform Print!(\"ran\");\nperform Ask!()",
    );
    let out = vuzol(&[&path]);
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty());
    let shown = String::from_utf8(out.stderr).unwrap();
    assert!(shown.starts_with("error[E0413]"), "{shown}");
    assert!(shown.contains(&format!("{path}:3:1")), "{shown}");
}

#[test]
fn the_repl_checks_each_line_against_the_lines_before() {
    use std::io::Write;
    use std::process::Stdio;
    let mut repl = Command::new(env!("CARGO_BIN_EXE_vuzol"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let lines = "let n = 1;\nn + true\nlet n = \"a\"; 1 / 0\nn + \"b\"\nmatch 1 { _ => 5, 2 => 6 }\n";
    let mut stdin = repl.stdin.take().unwrap();
    stdin.write_all(lines.as_bytes()).unwrap();
    drop(stdin);
    let out = repl.wait_with_output().unwrap();
    let shown = String::from_utf8(out.stdout).unwrap();
    assert!(shown.contains("> \"ab\"\n> 5\n"), "{shown}");
    let errors = String::from_utf8(out.stderr).unwrap();
    for expected in [
        "<repl>:1:5",
        "expected `i64`, found `bool`",
        "Error: division by zero",
        "warning[W0001]",
    ] {
        assert!(errors.contains(expected), "{expected}: {errors}");
    }
}
