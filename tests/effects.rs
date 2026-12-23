//! What the machine knows about an effect: its name, how many arguments a
//! `perform` gives, and whether it can get a value back.

use vuzol::host::{HostValue, RunOutcome};
use vuzol::runtime::Runtime;
use vuzol::snapshot::write_runtime;
use vuzol::value::JSValue;

fn eval(source: &str) -> JSValue {
    Runtime::new()
        .eval(source)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

fn fails(source: &str) -> String {
    Runtime::new().eval(source).unwrap_err().to_string()
}

#[test]
#[ignore = "the next commit"]
fn a_clause_of_an_effect_without_an_answer_takes_no_resume() {
    for (source, value) in [
        (
            "effect Fail(message: str) -> !;
             handle { perform Fail!(\"boom\"); 1 } with { Fail!(message) -> message.len() }",
            4,
        ),
        (
            "effect Stop() -> !; handle { perform Stop!(); 1 } with { Stop!() -> 7 }",
            7,
        ),
        (
            "effect Stop() -> !; effect Get() -> i64;
             handle { perform Get!() + { perform Stop!() } } with {
                 Get!(resume) -> resume(1) * 10,
                 Stop!() -> 7,
             }",
            70,
        ),
        (
            "effect Fail(message: str) -> !;
             let recover = handler { Fail!(message) -> message.len(), return(x) -> x + 1 };
             handle { 1 } with recover * 10 + handle { perform Fail!(\"no\") } with recover",
            22,
        ),
    ] {
        assert_eq!(eval(source), JSValue::Int(value), "{source}");
    }
}

#[test]
fn a_later_program_performs_and_handles_an_effect_of_an_earlier_one() {
    let mut rt = Runtime::new();
    rt.eval("effect Get() -> i64; fn get() -> i64 / {Get} { perform Get!() }")
        .unwrap();
    let value = rt.eval("handle { get() } with { Get!(resume) -> resume(5) }");
    assert_eq!(value.unwrap(), JSValue::Int(5));
}

#[test]
#[ignore = "the next commit"]
fn performing_an_effect_that_nothing_declares_is_a_fault() {
    let unknown = "unknown effect `Nope`";
    assert_eq!(fails("perform Nope!()"), unknown);
    assert_eq!(
        fails("handle { perform Nope!() } with { Nope!(resume) -> resume(1) }"),
        unknown
    );

    let mut rt = Runtime::new();
    rt.grant("Nope").unwrap();
    let error = rt.eval_hosted("perform Nope!()").unwrap_err();
    assert_eq!(error.to_string(), unknown);
}

#[test]
#[ignore = "the next commit"]
fn a_perform_gives_the_arguments_that_the_effect_declares() {
    for (source, message) in [
        (
            "effect A(x: i64) -> i64; perform A!()",
            "`A!` takes 1 argument, got 0",
        ),
        (
            "effect A() -> i64; handle { perform A!(1) } with { A!(x, resume) -> x }",
            "`A!` takes 0 arguments, got 1",
        ),
        (
            "effect A(x: i64) -> i64; handle { perform A!(1) } with { A!(resume) -> resume(1) }",
            "`A!` handler takes 0 arguments, got 1",
        ),
        (
            "effect Fail(x: i64) -> !; handle { perform Fail!(1) } with { Fail!(x, resume) -> x }",
            "`Fail!` handler takes 2 arguments, got 1",
        ),
    ] {
        assert_eq!(fails(source), message, "{source}");
    }

    let mut rt = Runtime::new();
    rt.grant("Ask").unwrap();
    let error = rt.eval_hosted("host effect Ask(question: str) -> str; perform Ask!()");
    assert_eq!(
        error.unwrap_err().to_string(),
        "`Ask!` takes 1 argument, got 0"
    );
}

#[test]
#[ignore = "the next commit"]
fn a_program_with_a_wrong_effect_declaration_does_not_load() {
    for (source, message) in [
        (
            "effect A(); effect A();",
            "Syntax error at 1:20: the effect `A` is already declared",
        ),
        (
            "effect A(); host effect A();",
            "Syntax error at 1:25: the effect `A` is already declared",
        ),
        (
            "effect Print();",
            "Syntax error at 1:8: `Print` is a built-in effect",
        ),
        (
            "host effect Fork();",
            "Syntax error at 1:13: `Fork` is a built-in effect",
        ),
        (
            "host effect Quit() -> !;",
            "Syntax error at 1:23: the host always answers, so `Quit` cannot return `!`",
        ),
    ] {
        assert_eq!(fails(source), message, "{source}");
    }
}

#[test]
#[ignore = "the next commit"]
fn an_effect_name_is_taken_for_the_life_of_a_runtime() {
    let mut rt = Runtime::new();
    rt.eval("effect A() -> i64;").unwrap();
    let error = rt.eval("effect B(); effect A();").unwrap_err().to_string();
    assert!(
        error.contains("the effect `A` is already declared"),
        "{error}"
    );
    // The program that was refused declared nothing.
    rt.eval("effect B() -> i64;").unwrap();

    let mut restored = Runtime::from_snapshot(&write_runtime(&rt, &rt.ready_queue)).unwrap();
    let error = restored.eval("effect B();").unwrap_err().to_string();
    assert!(
        error.contains("the effect `B` is already declared"),
        "{error}"
    );
}

#[test]
fn types_and_effects_have_names_of_their_own() {
    assert_eq!(
        eval(
            "struct Get { x: i64 } effect Get() -> Get;
             let get = handle { perform Get!() } with { Get!(resume) -> resume(Get { x: 3 }) };
             get.x"
        ),
        JSValue::Int(3)
    );
}

#[test]
#[ignore = "the next commit"]
fn a_restored_run_knows_which_effects_have_no_answer() {
    let mut rt = Runtime::new();
    rt.grant("Ask").unwrap();
    let outcome = rt
        .eval_hosted(
            "effect Fail(code: i64) -> !; host effect Ask() -> i64;
             handle { perform Fail!(perform Ask!()); 0 } with { Fail!(code) -> code + 1 }",
        )
        .unwrap();
    let RunOutcome::Pending(calls) = outcome else {
        panic!("expected Pending, got {outcome:?}");
    };
    let mut restored = Runtime::from_snapshot(&write_runtime(&rt, &rt.ready_queue)).unwrap();
    restored
        .resume_with(calls[0].id, HostValue::Int(41))
        .unwrap();
    let outcome = restored.run_hosted_continue().unwrap();
    assert!(
        matches!(outcome, RunOutcome::Done(JSValue::Int(42))),
        "{outcome:?}"
    );
}
