//! What the type checker accepts, and what it says about the rest.

use vuzol::parser::{ParsedProgram, Parser};
use vuzol::string_pool::StringPool;
use vuzol::typecheck::diagnostics::Diagnostic;
use vuzol::typecheck::{Checked, Session};
use vuzol::types::Names;

/// Programs checked one after another, as a REPL evaluates them.
struct Repl {
    session: Session,
    strings: StringPool,
}

impl Repl {
    fn new() -> Self {
        let mut strings = StringPool::new();
        let session = Session::new(&mut strings);
        Self { session, strings }
    }

    fn check(&mut self, source: &str) -> Result<Checked, Vec<Diagnostic>> {
        let parser = Parser::with_strings(source, self.strings.clone());
        let program: ParsedProgram = parser
            .and_then(Parser::parse_program)
            .unwrap_or_else(|error| panic!("{source}: {error}"));
        self.strings = program.strings.clone();
        let result = self.session.check(&program);
        if let Ok(checked) = &result {
            self.session = checked.session.clone();
        }
        result
    }

    /// The type of the program's value and the effects that it performs, as in
    /// `i64 / {Print}`.
    #[track_caller]
    fn accepts(&mut self, source: &str, expected: &str) {
        let checked = self.check(source).unwrap_or_else(|diagnostics| {
            let rendered: Vec<_> = diagnostics
                .iter()
                .map(|diagnostic| diagnostic.render("test.vzl", source))
                .collect();
            panic!("expected `{expected}`\n{}", rendered.join("\n"))
        });
        let names = Names {
            declarations: checked.session.declarations(),
            strings: &self.strings,
        };
        let mut found = names.of(&checked.value.ty).to_string();
        if !checked.effects.effects().is_empty() {
            found.push_str(&format!(" / {}", names.of(&checked.effects)));
        }
        assert_eq!(found, expected, "{source}");
    }

    #[track_caller]
    fn rejects(&mut self, source: &str, expected: &[&str]) {
        match self.check(source) {
            Ok(_) => panic!("{source}: expected {expected:#?}"),
            Err(diagnostics) => assert_eq!(summaries(&diagnostics, source), expected, "{source}"),
        }
    }
}

/// `E0308 ‹the marked text› what the label says` for each diagnostic.
fn summaries(diagnostics: &[Diagnostic], source: &str) -> Vec<String> {
    diagnostics
        .iter()
        .map(|diagnostic| {
            let marked = diagnostic.primary.span.text(source);
            let said = match diagnostic.primary.text.as_str() {
                "" => &diagnostic.message,
                label => label,
            };
            format!("{} ‹{marked}› {said}", diagnostic.code)
        })
        .collect()
}

#[track_caller]
fn accepts(source: &str, expected: &str) {
    Repl::new().accepts(source, expected);
}

#[track_caller]
fn rejects(source: &str, expected: &[&str]) {
    Repl::new().rejects(source, expected);
}

/// The only diagnostic for `source`, as the command line prints it.
#[track_caller]
fn rendered(source: &str) -> String {
    match Repl::new().check(source) {
        Ok(_) => panic!("{source}: accepted"),
        Err(diagnostics) => {
            assert_eq!(
                diagnostics.len(),
                1,
                "{:#?}",
                summaries(&diagnostics, source)
            );
            diagnostics[0].render("job.vzl", source)
        }
    }
}

mod values {
    use super::*;

    #[test]
    fn literals_have_their_own_types() {
        accepts("1", "i64");
        accepts("1.0", "f64");
        accepts("\"a\"", "str");
        accepts("true", "bool");
        accepts("()", "()");
        accepts("", "()");
        accepts("1;", "()");
        accepts("(1, \"a\", (2.0,))", "(i64, str, (f64,))");
    }

    #[test]
    fn arithmetic_takes_two_numbers_of_one_type() {
        accepts("1 + 2 * 3 - 4 / 5 % 6", "i64");
        accepts("1.0 + 2.0 * 3.0 - 4.0 / 5.0 % 6.0", "f64");
        accepts("\"a\" + \"b\"", "str");
        accepts("-1", "i64");
        accepts("let x = 1.5; -x", "f64");
        rejects("1 + 2.0", &["E0308 ‹2.0› expected `i64`, found `f64`"]);
        rejects("\"n: \" + 3", &["E0308 ‹3› expected `str`, found `i64`"]);
        rejects("\"a\" - \"b\"", &["E0369 ‹\"a\"› `-` does not take `str`"]);
        rejects("true + true", &["E0369 ‹true› `+` does not take `bool`"]);
        rejects("-\"a\"", &["E0369 ‹\"a\"› `-` does not take `str`"]);
        rejects("-()", &["E0369 ‹()› `-` does not take `()`"]);
    }

    #[test]
    fn comparisons_take_two_ordered_values_of_one_type() {
        accepts("1 < 2", "bool");
        accepts("1.0 >= 2.0", "bool");
        accepts("\"a\" <= \"b\"", "bool");
        rejects("1 < 2.0", &["E0308 ‹2.0› expected `i64`, found `f64`"]);
        rejects("true < false", &["E0369 ‹true› `<` does not take `bool`"]);
        rejects(
            "(1, 2) < (1, 3)",
            &["E0369 ‹(1, 2)› `<` does not take `(i64, i64)`"],
        );
    }

    #[test]
    fn equality_takes_primitives_and_tuples_of_them() {
        accepts("1 == 1", "bool");
        accepts("() != ()", "bool");
        accepts("(1, (\"a\", true)) == (2, (\"b\", false))", "bool");
        rejects("1 == \"1\"", &["E0308 ‹\"1\"› expected `i64`, found `str`"]);
        rejects("[1] == [1]", &["E0369 ‹[1]› `==` does not take `Vec<i64>`"]);
        rejects(
            "(1, [2]) == (1, [2])",
            &["E0369 ‹(1, [2])› `==` does not take `(i64, Vec<i64>)`"],
        );
        rejects(
            "let f = |x: i64| x; f != f",
            &["E0369 ‹f› `!=` does not take `fn(i64) -> i64`"],
        );
        rejects(
            "(1, 2) == (1, 2, 3)",
            &["E0308 ‹(1, 2, 3)› expected `(i64, i64)`, found `(i64, i64, i64)`"],
        );
        rejects(
            "fn same<T>(a: T, b: T) -> bool { a == b }",
            &["E0369 ‹a› `==` does not take `T`"],
        );
    }

    #[test]
    fn logic_takes_booleans() {
        accepts("true && !false || 1 == 2", "bool");
        rejects("1 && true", &["E0308 ‹1› expected `bool`, found `i64`"]);
        rejects(
            "true || \"a\"",
            &["E0308 ‹\"a\"› expected `bool`, found `str`"],
        );
        rejects("!0", &["E0308 ‹0› expected `bool`, found `i64`"]);
    }

    #[test]
    fn a_cast_converts_between_the_number_types() {
        accepts("1 as f64", "f64");
        accepts("1.5 as i64", "i64");
        accepts("1 as i64", "i64");
        rejects(
            "\"1\" as i64",
            &["E0369 ‹\"1\"› `as i64` does not take `str`"],
        );
        rejects(
            "true as f64",
            &["E0369 ‹true› `as f64` does not take `bool`"],
        );
    }

    #[test]
    fn a_long_chain_of_operators_is_checked() {
        let chain = vec!["1"; 50_000].join(" + ");
        accepts(&chain, "i64");
    }

    #[test]
    fn a_vec_holds_one_type() {
        accepts("[1, 2]", "Vec<i64>");
        accepts("[[1], []]", "Vec<Vec<i64>>");
        rejects("[1, \"a\"]", &["E0308 ‹\"a\"› expected `i64`, found `str`"]);
        accepts("let xs = [1.5]; xs[0]", "f64");
        accepts("let xs = [1.5]; xs[0] = 2.5", "()");
        accepts("[[1]][0][0]", "i64");
        rejects("[1][true]", &["E0308 ‹true› expected `i64`, found `bool`"]);
        rejects(
            "let xs = [1]; xs[0] = \"a\";",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects("let n = 1; n[0]", &["E0608 ‹n› `i64` has no index"]);
        rejects("\"abc\"[0]", &["E0608 ‹\"abc\"› `str` has no index"]);
        rejects("(1, 2)[0]", &["E0608 ‹(1, 2)› `(i64, i64)` has no index"]);
    }

    #[test]
    fn a_vec_and_a_string_have_methods() {
        accepts("let xs = [1]; xs.push(2)", "()");
        accepts("[1, 2].len()", "i64");
        accepts("\"abc\".len()", "i64");
        rejects(
            "let xs = [1]; xs.push(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "[1].push()",
            &["E0061 ‹[1].push()› `push` takes 1 argument, got 0"],
        );
        rejects(
            "[1].len(1)",
            &["E0061 ‹[1].len(1)› `len` takes 0 arguments, got 1"],
        );
        rejects("[1].pop()", &["E0599 ‹pop› `Vec<i64>` has no method `pop`"]);
        rejects(
            "\"a\".push(\"b\")",
            &["E0599 ‹push› `str` has no method `push`"],
        );
        rejects(
            "let n = 1; n.len()",
            &["E0599 ‹len› `i64` has no method `len`"],
        );
        rejects(
            "[1].length",
            &["E0599 ‹length› `Vec<i64>` has no field `length`"],
        );
        rejects(
            "[1].len",
            &["E0599 ‹len› `len` is a method, so a call needs `()`"],
        );
        rejects(
            "[1].length = 2;",
            &["E0599 ‹length› `Vec<i64>` has no field `length`"],
        );
    }

    #[test]
    fn math_works_on_floats() {
        accepts("Math::floor(2.5)", "f64");
        accepts("Math::PI", "f64");
        accepts("Math::pow", "fn(f64, f64) -> f64");
        accepts("let up = Math::ceil; up(1.5)", "f64");
        rejects("Math::floor(2)", &["E0308 ‹2› expected `f64`, found `i64`"]);
        rejects(
            "Math::pow(2.0)",
            &["E0061 ‹Math::pow(2.0)› `Math::pow` takes 2 arguments, got 1"],
        );
        rejects(
            "Math::nope",
            &["E0425 ‹Math::nope› unknown name `Math::nope`"],
        );
        rejects(
            "Maths::floor(1.0)",
            &["E0425 ‹Maths::floor› unknown name `Maths::floor`"],
        );
    }
}

mod bindings {
    use super::*;

    #[test]
    fn an_annotation_is_checked() {
        accepts("let x: i64 = 1; x", "i64");
        accepts("let xs: Vec<f64> = []; xs", "Vec<f64>");
        accepts("let p: (i64, Vec<str>) = (1, []); p", "(i64, Vec<str>)");
        accepts("let f: fn(i64) -> i64 = |x| x; f", "fn(i64) -> i64");
        rejects(
            "let x: i64 = \"a\"; x + 1",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "let p: (i64, str) = (1, 2);",
            &["E0308 ‹2› expected `str`, found `i64`"],
        );
        rejects(
            "let xs: Vec<i64> = [1, true];",
            &["E0308 ‹true› expected `i64`, found `bool`"],
        );
    }

    #[test]
    fn a_type_must_exist() {
        rejects("let x: int = 1;", &["E0412 ‹int› unknown type `int`"]);
        rejects(
            "let x: Vec = [];",
            &["E0107 ‹Vec› `Vec` takes 1 type argument, got 0"],
        );
        rejects(
            "let x: i64<str> = 1;",
            &["E0107 ‹i64<str>› `i64` takes 0 type arguments, got 1"],
        );
        rejects(
            "fn f(g: fn() / {Prnt}) {}",
            &["E0405 ‹Prnt› unknown effect `Prnt`"],
        );
        rejects(
            "fn f<T>(g: fn() / T) {}",
            &["E0412 ‹T› `T` is a type, not an effect row"],
        );
        rejects(
            "fn f<effect E>(x: E) {}",
            &["E0412 ‹E› `E` is an effect row, not a type"],
        );
    }

    #[test]
    fn a_name_must_exist_when_it_is_read() {
        rejects("x", &["E0425 ‹x› unknown name `x`"]);
        rejects("x = 1;", &["E0425 ‹x› unknown name `x`"]);
        rejects("let x = x;", &["E0425 ‹x› unknown name `x`"]);
        rejects("{ let x = 1; } x", &["E0425 ‹x› unknown name `x`"]);
        rejects("y + 1; let y = 1;", &["E0425 ‹y› `y` is declared later"]);
    }

    #[test]
    fn only_a_mutable_binding_can_be_assigned() {
        accepts("let mut x = 1; x = 2; x", "i64");
        accepts("let mut x = 1; x = 2", "()");
        accepts("let mut x: Vec<str> = []; x = [\"a\"]; x", "Vec<str>");
        rejects("let x = 1; x = 2;", &["E0384 ‹x› `x` is not mutable"]);
        rejects("fn f(a: i64) { a = 2; }", &["E0384 ‹a› `a` is not mutable"]);
        rejects(
            "for i in 0..3 { i = 2; }",
            &["E0384 ‹i› `i` is not mutable"],
        );
        rejects(
            "match 1 { n => { n = 2; } }",
            &["E0384 ‹n› `n` is not mutable"],
        );
        rejects("fn f() {} f = f;", &["E0384 ‹f› `f` is not mutable"]);
        rejects(
            "let mut x = 1; x = \"a\";",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn a_closure_can_assign_a_captured_mutable_variable() {
        accepts(
            "let mut n = 0; let add = |x| { n = n + x; }; add(2); n",
            "i64",
        );
        rejects(
            "let n = 0; let add = |x| { n = n + x; };",
            &["E0384 ‹n› `n` is not mutable"],
        );
        rejects(
            "let mut n = 0; let set = |s: str| n = s;",
            &["E0308 ‹s› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn an_assignment_is_unit() {
        rejects(
            "let mut a = 0; let mut b = 0; a = b = 1;",
            &["E0308 ‹b = 1› expected `i64`, found `()`"],
        );
    }

    #[test]
    fn a_later_binding_shadows_an_earlier_one() {
        accepts("let x = 1; let x = \"a\"; x", "str");
        accepts("let x = 1; let x = (x, x); x", "(i64, i64)");
        accepts("fn f() {} let f = 1; f", "i64");
        accepts("let f = 1; fn f() -> str { \"a\" } f()", "str");
        accepts("fn f() {} let split = 0; fn f() -> i64 { 1 } f()", "i64");
        accepts("let x = 1; { let x = \"a\"; x }", "str");
        accepts("fn f(x: i64) -> str { let x = \"a\"; x } f(1)", "str");
        accepts("let _ = 1; let _ = \"a\";", "()");
    }

    #[test]
    fn functions_of_one_run_have_different_names() {
        rejects(
            "fn f() {} fn f() {}",
            &["E0428 ‹f› this run of functions already has a `f`"],
        );
        rejects(
            "fn f() {} struct S {} fn f() {}",
            &["E0428 ‹f› this run of functions already has a `f`"],
        );
    }

    /// The closure still writes the array that `v` was.
    #[test]
    fn a_shadowed_binding_keeps_its_one_type() {
        rejects(
            "let v = []; let push = |x| v.push(x); let v = 1; push(v); push(\"a\")",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn a_closure_keeps_the_binding_that_a_later_one_shadows() {
        accepts(
            "let x = 1; let g = || x + 1; let x = \"a\"; (g(), x)",
            "(i64, str)",
        );
        accepts("let x = 1; { let g = || x + 1; let x = \"a\"; g() }", "i64");
        accepts("let x = 1; { let x = || x; x() }", "i64");
        accepts(
            "let x = 1; { fn g() -> i64 { x } let x = \"a\"; g() }",
            "i64",
        );
        accepts(
            "let x = 1; { let y = x; let x = \"a\"; (x, y) }",
            "(str, i64)",
        );
        accepts("let x = 1; { let x = x + 1; x }", "i64");
    }
}

mod functions {
    use super::*;

    #[test]
    fn a_wrong_argument_of_a_generic_call_is_reported_once() {
        rejects(
            "fn run<T>(f: fn() -> T) -> T { f() } run(1)",
            &["E0308 ‹1› expected `fn() -> _`, found `i64`"],
        );
        rejects(
            "fn both<T>(a: Vec<T>, b: T) -> T { b } let x = both(1, []);",
            &["E0308 ‹1› expected `Vec<_>`, found `i64`"],
        );
    }

    #[test]
    fn a_function_has_its_declared_type() {
        accepts(
            "fn add(a: i64, b: i64) -> i64 { a + b } add",
            "fn(i64, i64) -> i64",
        );
        accepts("fn f() {} f", "fn() -> ()");
        accepts("fn f() { 5; } f()", "()");
        rejects(
            "fn f(a: i64) {} f(\"a\")",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "fn f(a: i64) {} f()",
            &["E0061 ‹f()› `f` takes 1 argument, got 0"],
        );
        rejects(
            "fn f(a: i64) {} f(1, 2)",
            &["E0061 ‹f(1, 2)› `f` takes 1 argument, got 2"],
        );
        rejects("let x = 1; x(2)", &["E0618 ‹x› `i64` is not a function"]);
    }

    #[test]
    fn a_parameter_needs_a_type() {
        rejects(
            "fn f(a, b: i64) -> i64 { a + b }",
            &["E0282 ‹a› parameter `a` needs a type"],
        );
    }

    #[test]
    fn the_body_has_the_return_type() {
        rejects(
            "fn f() -> i64 { \"a\" }",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects("fn f() { 5 }", &["E0308 ‹5› expected `()`, found `i64`"]);
        rejects(
            "fn f() -> i64 { return \"a\"; }",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "fn f() -> i64 { return; }",
            &["E0308 ‹return› expected `i64`, found `()`"],
        );
        accepts("fn f() -> i64 { return 1; } f()", "i64");
    }

    #[test]
    fn a_function_that_can_fall_off_its_end_returns_unit() {
        rejects(
            "fn f() -> i64 { 5; }",
            &["E0308 ‹}› expected `i64`, found `()`"],
        );
        rejects(
            "fn f(c: bool) -> i64 { if c { return 1; } }",
            &["E0308 ‹if c { return 1; }› expected `i64`, found `()`"],
        );
        rejects(
            "fn f(c: bool) -> i64 { while c { return 1; } }",
            &["E0308 ‹while c { return 1; }› expected `i64`, found `()`"],
        );
        rejects(
            "fn f(c: bool) -> i64 { while true { if c { break; } } }",
            &["E0308 ‹while true { if c { break; } }› expected `i64`, found `()`"],
        );
        rejects(
            "fn f() -> i64 { for i in 0..3 { return i; } }",
            &["E0308 ‹for i in 0..3 { return i; }› expected `i64`, found `()`"],
        );
    }

    #[test]
    fn a_function_that_never_reaches_its_end_can_have_any_type() {
        accepts(
            "fn f(c: bool) -> i64 { if c { return 1; } else { return 2; } } f(true)",
            "i64",
        );
        accepts(
            "fn f(c: bool) -> i64 { if c { return 1; } return 2; } f(true)",
            "i64",
        );
        accepts("fn f() -> i64 { while true {} } f()", "i64");
        accepts(
            "fn f(c: bool) -> i64 { while true { if c { return 1; } } } f(true)",
            "i64",
        );
        accepts(
            "fn f() -> i64 { while true { while true { break; } } } f()",
            "i64",
        );
        accepts(
            "fn f(n: i64) -> str { match n { 0 => return \"a\", _ => return \"b\" }; } f(1)",
            "str",
        );
        accepts("fn f() -> i64 { return 1; let x = 2; } f()", "i64");
        accepts("fn g(n: i64) {} fn f() -> i64 { g(return 1); } f()", "i64");
        accepts(
            "fn stop() -> ! { while true {} } fn f() -> i64 { stop() } f()",
            "i64",
        );
        accepts(
            "fn stop() -> ! { while true {} } fn f() -> i64 { stop(); } f()",
            "i64",
        );
        rejects(
            "fn stop() -> ! { 1 }",
            &["E0308 ‹1› expected `!`, found `i64`"],
        );
    }

    #[test]
    fn code_that_leaves_fits_any_type() {
        accepts(
            "fn f(c: bool) -> i64 { let n = if c { return 1 } else { 2 }; n + 1 } f(true)",
            "i64",
        );
        accepts(
            "fn f(c: bool) -> i64 { 1 + (if c { return 1 } else { 2 }) } f(true)",
            "i64",
        );
        accepts("fn f() -> i64 { [return 1][0] } f()", "i64");
        accepts(
            "let mut n = 0; for x in [1, 2] { n = n + if x == 1 { continue } else { x }; } n",
            "i64",
        );
        rejects(
            "return 1;",
            &["E0572 ‹return 1› `return` is outside of a function"],
        );
    }

    #[test]
    fn functions_in_a_run_see_each_other() {
        accepts(
            "fn even(n: i64) -> bool { if n == 0 { true } else { odd(n - 1) } }
             fn odd(n: i64) -> bool { if n == 0 { false } else { even(n - 1) } }
             even(4)",
            "bool",
        );
        rejects(
            "fn f() -> i64 { g() } let x = 1; fn g() -> i64 { x } f()",
            &["E0425 ‹g› `g` is declared later"],
        );
        rejects(
            "fn f() -> i64 { x } let x = 1; f()",
            &["E0425 ‹x› `x` is declared later"],
        );
        rejects("f(); fn f() {}", &["E0425 ‹f› `f` is declared later"]);
        accepts("let x = 1; fn f() -> i64 { x } f()", "i64");
    }

    #[test]
    fn a_nested_function_captures() {
        accepts(
            "fn outer<T>(x: T) -> T { fn inner() -> T { x } inner() } outer(\"a\")",
            "str",
        );
        accepts(
            "fn counter() -> fn() -> i64 {
                 let mut n = 0;
                 fn next() -> i64 { n = n + 1; n }
                 next
             }
             counter()()",
            "i64",
        );
        rejects(
            "fn outer<T>(x: T) { fn inner<U>(y: U) { let z: U = x; } }",
            &["E0308 ‹x› expected `U`, found `T`"],
        );
    }

    #[test]
    fn a_generic_function_takes_any_type() {
        accepts(
            "fn pair<A, B>(a: A, b: B) -> (B, A) { (b, a) } (pair(1, \"a\"), pair(true, ()))",
            "((str, i64), ((), bool))",
        );
        rejects(
            "fn f<T>(x: T) -> i64 { x }",
            &["E0308 ‹x› expected `i64`, found `T`"],
        );
        rejects(
            "fn f<T>(x: T) -> T { x + x }",
            &["E0369 ‹x› `+` does not take `T`"],
        );
        rejects(
            "fn f<T>(a: T, b: T) {} f(1, \"a\")",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "fn f<T, T>(x: T) {}",
            &["E0403 ‹T› `T` is already a parameter of this function"],
        );
        rejects(
            "fn make<T>() -> Vec<T> { [] } let xs = make();",
            &["E0282 ‹make› cannot tell what `T` is"],
        );
        accepts(
            "fn make<T>() -> Vec<T> { [] } let xs: Vec<i64> = make(); xs",
            "Vec<i64>",
        );
    }

    #[test]
    fn a_recursive_use_picks_new_types() {
        accepts(
            "fn depth<T>(x: T, n: i64) -> i64 {
                 if n == 0 { 0 } else { 1 + depth([x], n - 1) }
             }
             depth(1, 3)",
            "i64",
        );
    }
}

mod closures {
    use super::*;

    #[test]
    fn a_closure_infers_its_type_from_its_body() {
        accepts("|x| x + 1", "fn(i64) -> i64");
        accepts("|x, y| if x { y } else { \"a\" }", "fn(bool, str) -> str");
        accepts("|x: i64| -> f64 { x as f64 }", "fn(i64) -> f64");
        accepts("|| ()", "fn() -> ()");
        rejects(
            "|x: i64| -> str { x }",
            &["E0308 ‹x› expected `str`, found `i64`"],
        );
        rejects(
            "let f = |x| x + 1; f(\"a\")",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn a_closure_takes_types_from_where_it_is_used() {
        accepts(
            "fn map<T, U>(xs: Vec<T>, f: fn(T) -> U) -> Vec<U> {
                 let out: Vec<U> = [];
                 for x in xs { out.push(f(x)); }
                 out
             }
             map([\"a\", \"bc\"], |s| s.len())",
            "Vec<i64>",
        );
        accepts("let f: fn(Vec<i64>) -> i64 = |xs| xs[0]; f([1])", "i64");
        rejects(
            "let f: fn(i64) -> i64 = |x, y| x;",
            &["E0308 ‹|x, y| x› expected `fn(i64) -> i64`, found `fn(_, _) -> _`"],
        );
        rejects(
            "let f: fn(i64) -> i64 = |x: str| 1;",
            &["E0308 ‹str› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn a_closure_takes_types_from_the_result_of_the_call_around_it() {
        const RUN: &str = "fn run<T>(f: fn() -> T) -> T { f() }
             fn list<T>(f: fn() -> T) -> Vec<T> { [f()] }
             fn both<T, U>(x: T, f: fn(T) -> U) -> (T, U) { (x, f(x)) }
             fn make<T, U>(f: fn(T) -> U) -> fn(T) -> U { f }
             fn pass<T, effect E>(f: fn() -> T / E) -> fn() -> T / E { f }
             fn same<T>(x: T) -> T { x }\n";
        for (source, expected) in [
            (
                "let f: fn(i64, i64) -> i64 = run(|| |a, b| a + b); f",
                "fn(i64, i64) -> i64",
            ),
            (
                "let f: fn(str) -> i64 = make(|s| s.len()); f",
                "fn(str) -> i64",
            ),
            (
                "let f: fn(str) -> i64 = same(make(|s| s.len())); f",
                "fn(str) -> i64",
            ),
            (
                "let p: (i64, fn(str) -> i64) = both(1, |_| |s| s.len()); p",
                "(i64, fn(str) -> i64)",
            ),
            (
                "let f: Vec<fn() -> i64 / {Print}> = list(|| || 1); f",
                "Vec<fn() -> i64 / {Print}>",
            ),
            (
                "fn f() -> Option<fn(str) -> i64> { run(|| Option::Some(|s| s.len())) } f()",
                "Option<fn(str) -> i64>",
            ),
            (
                "let start: Fiber<fn() -> i64 / {Print}> = perform Fork!(|| || 1); start",
                "Fiber<fn() -> i64 / {Print}> / {Fork}",
            ),
            (
                "let start: Fiber<fn(str) -> i64> =
                     perform ForkWith!(|| |s| s.len(), ForkOptions { fuel: Option::None });
                 start",
                "Fiber<fn(str) -> i64> / {ForkWith}",
            ),
            (
                "let r: Result<fn(str) -> i64, Fault> =
                     perform Join!(perform Fork!(|| |s| s.len()));
                 r",
                "Result<fn(str) -> i64, Fault> / {Fork, Join}",
            ),
        ] {
            accepts(&format!("{RUN}{source}"), expected);
        }
    }

    /// The place wants more effects than the function has, which fits. What the
    /// closure returns does not have to list them.
    #[test]
    fn the_result_of_a_call_does_not_add_effects_to_its_arguments() {
        const FIRST: &str = "fn first<T>(f: fn() -> Vec<T>) -> T { f()[0] }
             fn pass<effect E>(f: fn() -> i64 / E) -> fn() -> i64 / E { f }
             let ones: Vec<fn() -> i64> = [|| 1];\n";
        accepts(
            &format!("{FIRST}let f: fn() -> i64 / {{Print}} = first(|| ones); 1"),
            "i64",
        );
        accepts(
            &format!("{FIRST}let f: fn() -> i64 / {{Print}} = pass(|| 1); 1"),
            "i64",
        );
        accepts(
            &format!(
                "{FIRST}let f: fn() -> i64 / {{Print}} = pass(|| {{ perform Print!(1); 1 }}); 1"
            ),
            "i64",
        );
        rejects(
            &format!("{FIRST}let f: fn() -> i64 = first(|| [|| {{ perform Print!(1); 1 }}]);"),
            &[
                "E0308 ‹first(|| [|| { perform Print!(1); 1 }])› expected `fn() -> i64`, found `fn() -> i64 / {Print}`",
            ],
        );
        rejects(
            &format!("{FIRST}let f: fn() -> str = first(|| [|| 1]);"),
            &["E0308 ‹1› expected `str`, found `i64`"],
        );
        rejects(
            "fn run<T>(f: fn() -> T) -> T { f() } let s: str = run(|| 1);",
            &["E0308 ‹1› expected `str`, found `i64`"],
        );
        assert_eq!(
            rendered("fn run<T>(f: fn() -> T) -> T { f() }\nlet s: str = run(|| 1);"),
            "error[E0308]: mismatched types
 --> job.vzl:2:21
  |
2 | let s: str = run(|| 1);
  |                     ^ expected `str`, found `i64`
"
        );
    }

    #[test]
    fn a_let_bound_closure_is_generic() {
        accepts("let id = |x| x; (id(1), id(\"a\"))", "(i64, str)");
        accepts(
            "let id = |x| x; let same = id; (same(1), same(\"a\"))",
            "(i64, str)",
        );
        accepts(
            "let k = |x| |y| x; (k(1)(\"a\"), k(true)(2))",
            "(i64, bool)",
        );
        accepts("let fs = (|x| x, 1); fs", "(fn(_) -> _, i64)");
        accepts("let id = |x| x; id", "fn(_) -> _");
        accepts("let none = || []; none().push(1); none().push(\"a\")", "()");
        accepts(
            "let apply = |f, x| f(x); (apply(|n| n + 1, 1), apply(|s| s + \"!\", \"a\"))",
            "(i64, str)",
        );
    }

    #[test]
    fn only_values_become_generic() {
        rejects(
            "let xs = []; xs.push(1); xs.push(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "let mut id = |x| x; id(1); id(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "let mk = |x| |y| y; let id = mk(0); id(1); id(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn the_type_of_an_outer_variable_stays_one_type() {
        rejects(
            "let xs = []; let add = |x| xs.push(x); add(1); add(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "let f = |x| { let g = |y| [x, y]; g(1); g(\"a\"); };",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "let mut last = |x| x; let set = |f| { last = f; }; set(|n| n + 1); last(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn a_type_cannot_contain_itself() {
        rejects(
            "|x| x(x)",
            &["E0644 ‹x› this needs a type that contains itself"],
        );
        rejects(
            "let xs = []; xs.push(xs);",
            &["E0644 ‹xs› this needs a type that contains itself"],
        );
    }

    #[test]
    fn return_leaves_the_closure() {
        accepts(
            "|n| { if n > 0 { return \"big\"; } \"small\" }",
            "fn(i64) -> str",
        );
        accepts(
            "|n| match n { 0 => return \"zero\", 1 => { return \"one\"; } _ => \"many\" }",
            "fn(i64) -> str",
        );
        rejects(
            "|n| { if n > 0 { return \"big\"; } n }",
            &["E0308 ‹n› expected `str`, found `i64`"],
        );
    }

    #[test]
    fn a_type_that_nothing_decides_needs_an_annotation() {
        rejects(
            "let xs = [];",
            &["E0282 ‹[]› cannot tell the type of the elements"],
        );
        rejects(
            "let mut f = |x| 1;",
            &["E0282 ‹x› cannot tell the type of `x`"],
        );
        rejects(
            "let sub = |a, b| a - b;",
            &["E0282 ‹a› cannot tell the type of this operand"],
        );
        rejects(
            "|x| x as i64",
            &["E0282 ‹x› cannot tell the type of this operand"],
        );
        rejects(
            "|x| x == x",
            &["E0282 ‹x› cannot tell the type of this operand"],
        );
        accepts("|a, b| a - b + 1", "fn(i64, i64) -> i64");
        accepts("|a, b| { let c = a - b; c == 1.0 }", "fn(f64, f64) -> bool");
        accepts(
            "fn f() -> i64 { let sub = |a, b| a - b; sub(3, 1) } f()",
            "i64",
        );
        rejects(
            "fn f() { let sub = |a, b| a - b; } let x = 1;",
            &["E0282 ‹a› cannot tell the type of this operand"],
        );
        rejects("|xs| xs.len()", &["E0282 ‹xs› the type must be known here"]);
        rejects("|xs| xs[0]", &["E0282 ‹xs› the type must be known here"]);
        accepts("|xs: Vec<i64>| xs[0]", "fn(Vec<i64>) -> i64");
    }

    #[test]
    fn a_pending_operator_keeps_its_variable_from_being_generic() {
        rejects(
            "fn f() { let sub = |a, b| a - b; sub(1, 2); sub(1.0, 2.0); }",
            &[
                "E0308 ‹1.0› expected `i64`, found `f64`",
                "E0308 ‹2.0› expected `i64`, found `f64`",
            ],
        );
        rejects(
            "fn f() { let add = |a, b| a + b; add(true, false); }",
            &["E0369 ‹a› `+` does not take `bool`"],
        );
    }
}

mod control_flow {
    use super::*;

    #[test]
    fn an_if_has_one_type() {
        accepts("if 1 < 2 { 1 } else { 2 }", "i64");
        accepts("if true { 1 } else if false { 2 } else { 3 }", "i64");
        rejects("if 1 { }", &["E0308 ‹1› expected `bool`, found `i64`"]);
        rejects(
            "let x = if true { 1 } else { \"a\" };",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "let x: i64 = if true { 1 } else { \"a\" };",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn an_if_without_else_is_unit() {
        accepts("if true { }", "()");
        accepts("if true { 1; }", "()");
        rejects("if true { 1 };", &["E0308 ‹1› expected `()`, found `i64`"]);
        rejects(
            "let x: i64 = if true { 1 };",
            &["E0308 ‹if true { 1 }› expected `i64`, found `()`"],
        );
    }

    #[test]
    fn a_block_in_statement_position_is_unit() {
        accepts("if true { 1 } else { 2 }; 3", "i64");
        rejects(
            "if true { 1 } else { 2 } 3",
            &[
                "E0308 ‹1› expected `()`, found `i64`",
                "E0308 ‹2› expected `()`, found `i64`",
            ],
        );
        rejects("{ 1 } 3", &["E0308 ‹1› expected `()`, found `i64`"]);
        rejects(
            "match 1 { _ => 5 } 3",
            &["E0308 ‹5› expected `()`, found `i64`"],
        );
        accepts("fn f() -> i64 { { return 1; } 3 } f()", "i64");
    }

    #[test]
    fn loops_are_unit() {
        accepts("let mut n = 0; while n < 3 { n = n + 1; }", "()");
        rejects("while 1 { }", &["E0308 ‹1› expected `bool`, found `i64`"]);
        rejects(
            "while false { 1 }",
            &["E0308 ‹1› expected `()`, found `i64`"],
        );
        accepts("let mut s = \"\"; for x in [\"a\"] { s = s + x; } s", "str");
        accepts("let mut s = 0; for i in 0..3 { s = s + i; } s", "i64");
        rejects(
            "for x in 3 { }",
            &["E0308 ‹3› expected `Vec<_>`, found `i64`"],
        );
        rejects(
            "for x in \"abc\" { }",
            &["E0308 ‹\"abc\"› expected `Vec<_>`, found `str`"],
        );
        rejects(
            "for i in 0..2.0 { }",
            &["E0308 ‹2.0› expected `i64`, found `f64`"],
        );
        rejects(
            "for x in [1] { x }",
            &["E0308 ‹x› expected `()`, found `i64`"],
        );
        accepts("while true { }", "!");
    }
}

mod matches {
    use super::*;

    #[test]
    fn arms_have_one_type() {
        accepts("match 1 { 0 => \"a\", _ => \"b\" }", "str");
        rejects(
            "match 1 { 0 => \"a\", _ => 2 }",
            &["E0308 ‹2› expected `str`, found `i64`"],
        );
        accepts(
            "fn f(n: i64) -> i64 { match n { 0 => return 5, n => n } } f(1)",
            "i64",
        );
    }

    #[test]
    fn a_pattern_has_the_type_of_the_value() {
        accepts("match (1, \"a\") { (n, s) => (s, n) }", "(str, i64)");
        accepts("match [1, 2] { [a, b] => a + b, _ => 0 }", "i64");
        accepts(
            "|p| match p { (1, s) => s, _ => \"\" }",
            "fn((i64, str)) -> str",
        );
        rejects(
            "match 1 { \"a\" => 1, _ => 2 }",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "match (1, 2) { (a, b, c) => 1 }",
            &["E0308 ‹(a, b, c)› expected `(i64, i64)`, found `(_, _, _)`"],
        );
        rejects(
            "match 1 { [a] => 1, _ => 2 }",
            &["E0308 ‹[a]› expected `i64`, found `Vec<_>`"],
        );
        rejects(
            "match (1, 2) { (a, a) => a }",
            &["E0416 ‹a› this pattern already binds `a`"],
        );
        accepts("match (1, 2) { (_, _) => 1 }", "i64");
    }

    #[test]
    fn a_guard_is_a_boolean_that_can_fail() {
        accepts("match 1 { n if n > 0 => n, _ => 0 }", "i64");
        rejects(
            "match 1 { n if n => n, _ => 0 }",
            &["E0308 ‹n› expected `bool`, found `i64`"],
        );
        rejects(
            "match 1 { n if n > 0 => n }",
            &["E0004 ‹1› `_` is not covered"],
        );
    }

    #[test]
    fn a_match_covers_every_value() {
        accepts("match true { true => 1, false => 2 }", "i64");
        accepts(
            "match (true, false) { (true, _) => 1, (_, true) => 2, (false, false) => 3 }",
            "i64",
        );
        rejects(
            "match true { true => 1 }",
            &["E0004 ‹true› `false` is not covered"],
        );
        rejects("match 1 { 0 => 1 }", &["E0004 ‹1› `_` is not covered"]);
        rejects(
            "match [1] { [a] => a }",
            &["E0004 ‹[1]› `_` is not covered"],
        );
        rejects(
            "match (true, 1) { (true, _) => 1, (false, 0) => 2 }",
            &["E0004 ‹(true, 1)› `(false, _)` is not covered"],
        );
    }

    #[test]
    fn an_arm_that_is_never_reached_is_a_warning() {
        let source = "match 1 { n => n, 2 => 3 }";
        let checked = Repl::new().check(source).expect("a warning is no error");
        assert_eq!(
            summaries(&checked.warnings, source),
            ["W0001 ‹2› the arms above match every value that this one does"]
        );
    }

    #[test]
    fn a_wrong_pattern_is_not_also_a_missing_one() {
        rejects(
            "match true { 1 => 1, false => 2 }",
            &["E0308 ‹1› expected `bool`, found `i64`"],
        );
    }
}

mod effects {
    use super::*;

    #[test]
    fn the_program_performs_the_effects_of_its_statements() {
        accepts("perform Print!(\"a\", 1, [2])", "() / {Print}");
        accepts(
            "perform Gc!(); perform Print!(); perform Print!(); 1",
            "i64 / {Print, Gc}",
        );
        accepts("|| perform Print!(1)", "fn() -> () / {Print}");
        accepts("let log = || perform Print!(1); log()", "() / {Print}");
        rejects(
            "perform Snapshot!(1)",
            &["E0308 ‹1› expected `str`, found `i64`"],
        );
        rejects(
            "perform Gc!(1)",
            &["E0061 ‹perform Gc!(1)› `Gc!` takes 0 arguments, got 1"],
        );
        rejects("perform Nope!()", &["E0405 ‹Nope› unknown effect `Nope`"]);
    }

    #[test]
    fn a_snapshot_says_whether_it_was_restored() {
        accepts("perform Snapshot!(\"key\")", "SnapshotState / {Snapshot}");
        accepts(
            "match perform Snapshot!(\"key\") {
                 SnapshotState::Saved => 1,
                 SnapshotState::Restored => 2,
             }",
            "i64 / {Snapshot}",
        );
    }

    #[test]
    fn a_function_performs_only_what_it_declares() {
        accepts(
            "fn log(s: str) / {Print} { perform Print!(s); } log(\"a\")",
            "() / {Print}",
        );
        rejects(
            "fn log() { perform Print!(1); }",
            &["E0401 ‹perform Print!(1)› `log` does not declare `Print`"],
        );
        rejects(
            "fn log() / {Print} { perform Print!(1); } fn run() { log(); }",
            &["E0401 ‹log()› `run` does not declare `Print`"],
        );
        rejects(
            "fn log() { let f = || perform Print!(1); f(); }",
            &["E0401 ‹f()› `log` does not declare `Print`"],
        );
        // A closure that is never called performs nothing.
        accepts("fn quiet() { let f = || perform Print!(1); } quiet()", "()");
    }

    #[test]
    fn a_pure_function_fits_everywhere() {
        accepts(
            "fn one() -> i64 { 1 } fn log() / {Print} { perform Print!(one()); one(); } log()",
            "() / {Print}",
        );
        accepts(
            "let f: fn(i64) -> i64 / {Print} = |x| x; f(1)",
            "i64 / {Print}",
        );
        accepts(
            "fn run(f: fn() / {Print}) / {Print} { f(); } run(|| ()); run(|| perform Print!(1));",
            "() / {Print}",
        );
        rejects(
            "fn log() / {Print} { perform Print!(1); } fn run(f: fn()) { f(); } run(log);",
            &["E0308 ‹log› expected `fn() -> ()`, found `fn() -> () / {Print}`"],
        );
        rejects(
            "fn run(f: fn()) { f(); } run(|| perform Print!(1));",
            &["E0401 ‹perform Print!(1)› this closure must not perform `Print`"],
        );
    }

    #[test]
    fn a_use_under_an_effect_does_not_change_a_closure() {
        accepts(
            "fn f() -> (fn(i64) -> i64) / {Print} {
                 let g = |x| x + 1;
                 perform Print!(g(1));
                 g
             }
             fn pure() -> i64 {
                 let g = |x| x + 1;
                 g(1)
             }
             let g = |x| x + 1; perform Print!(g(1)); g",
            "fn(i64) -> i64 / {Print}",
        );
        // The value of the program is pure. `/ {Print}` is the program's own row.
        let source = "let g = |x| x + 1; perform Print!(g(1)); let h: fn(i64) -> i64 = g;";
        accepts(source, "() / {Print}");
    }

    #[test]
    fn the_order_of_effects_in_a_closure_does_not_matter() {
        let expected = "fn(fn() -> _ / {Print, .._}) -> () / {Print, .._}";
        accepts("|f| { f(); perform Print!(1) }", expected);
        accepts("|f| { perform Print!(1); f(); }", expected);
        for body in ["f(); perform Print!(1);", "perform Print!(1); f();"] {
            accepts(
                &format!(
                    "fn twice<effect E>(f: fn() / E) / {{Print, ..E}} {{
                         let g = || {{ {body} }};
                         g(); f();
                     }}
                     twice(|| ())"
                ),
                "() / {Print}",
            );
        }
    }

    #[test]
    fn a_function_passes_on_the_effects_of_its_argument() {
        let map = "fn map<T, U, effect E>(xs: Vec<T>, f: fn(T) -> U / E) -> Vec<U> / E {
                       let out: Vec<U> = [];
                       for x in xs { out.push(f(x)); }
                       out
                   }";
        accepts(&format!("{map} map([1], |x| x + 1)"), "Vec<i64>");
        accepts(
            &format!("{map} map([1], |x| {{ perform Print!(x); x }})"),
            "Vec<i64> / {Print}",
        );
        accepts(
            &format!("{map} fn pure() -> Vec<i64> {{ map([1], |x| x) }} pure()"),
            "Vec<i64>",
        );
        rejects(
            "fn run<effect E>(f: fn() / E) { f(); }",
            &["E0401 ‹f()› `run` does not declare `..E`"],
        );
        rejects(
            "fn run<effect E>(f: fn() / E) / E { f(); perform Gc!(); }",
            &["E0401 ‹perform Gc!()› `run` does not declare `Gc`"],
        );
    }

    /// A call performs its open row at once, but nothing has to be decided about
    /// that row before the end of the function.
    #[test]
    fn a_call_does_not_tie_its_result_to_the_effects_around() {
        let keep = "let keep = |h| { h(); h };";
        accepts(
            &format!("{keep} let mut x = keep(|| ()); perform Print!(1); let y: fn() = x; y"),
            "fn() -> () / {Print}",
        );
        accepts(
            "fn keep<effect E>(h: fn() / E) -> (fn() / E) / E { h(); h }
             fn run() -> (fn()) / {Print} {
                 let x = keep(|| ());
                 perform Print!(1);
                 x
             }
             run()",
            "fn() -> () / {Print}",
        );
        accepts(
            "|h| { h(); let y: fn() = h; perform Print!(1); }",
            "fn(fn() -> ()) -> () / {Print}",
        );
    }

    #[test]
    fn one_parameter_can_go_to_functions_that_add_different_effects() {
        let traced = "fn traced<effect E>(f: fn() / E) / {Print, ..E} { perform Print!(1); f() }
                      fn swept<effect E>(f: fn() / E) / {Gc, ..E} { perform Gc!(); f() }";
        accepts(
            &format!("{traced} let f = |g| {{ g(); traced(g); g(); }}; f(|| ())"),
            "() / {Print}",
        );
        accepts(
            &format!("{traced} let f = |g: fn()| {{ traced(g); swept(g); }}; f(|| ())"),
            "() / {Print, Gc}",
        );
        // `g` can perform what the two functions perform, because an effect that
        // a call lists twice needs to be around it once.
        accepts(
            &format!("{traced} |g| {{ traced(g); swept(g); }}"),
            "fn(fn() -> () / {Gc, .._}) -> () / {Print, Gc, .._}",
        );
        accepts(
            &format!(
                "{traced} let f = |g| {{ traced(g); swept(g); }}; f(|| ()); f(|| perform Print!(1));"
            ),
            "() / {Print, Gc}",
        );
    }

    #[test]
    fn a_closure_passes_on_one_row_only() {
        rejects(
            "fn both<effect E, effect F>(f: fn() / E, g: fn() / F) { let h = || { f(); g(); }; }",
            &["E0401 ‹g()› this closure already performs `..E`, and a row has one such part"],
        );
    }

    #[test]
    fn a_missing_effect_is_reported_once_per_function() {
        rejects(
            "fn f() { perform Print!(1); perform Print!(2); perform Gc!(); }",
            &[
                "E0401 ‹perform Print!(1)› `f` does not declare `Print`",
                "E0401 ‹perform Gc!()› `f` does not declare `Gc`",
            ],
        );
    }
}

mod declared_effects {
    use super::*;

    #[test]
    fn a_perform_follows_the_declaration() {
        accepts(
            "host effect Ask(question: str, tries: i64) -> str;
             perform Ask!(\"name\", 3)",
            "str / {Ask}",
        );
        accepts(
            "host effect Log(line: str); perform Log!(\"a\")",
            "() / {Log}",
        );
        accepts(
            "effect Ask() -> i64; || perform Ask!() + 1",
            "fn() -> i64 / {Ask}",
        );
        rejects(
            "host effect Ask(question: str) -> str; perform Ask!(1)",
            &["E0308 ‹1› expected `str`, found `i64`"],
        );
        rejects(
            "host effect Ask(question: str) -> str; perform Ask!() + 1",
            &[
                "E0061 ‹perform Ask!()› `Ask!` takes 1 argument, got 0",
                "E0308 ‹1› expected `str`, found `i64`",
            ],
        );
    }

    #[test]
    fn an_effect_is_visible_in_the_whole_program() {
        accepts(
            "let ask = || perform Ask!(User { name: \"a\" });
             struct Asker { ask: fn() -> i64 / {Ask} }
             effect Ask(who: User) -> i64;
             struct User { name: str }
             fn f(asker: Asker) -> i64 / {Ask} { asker.ask() + perform Ask!(User { name: \"b\" }) }
             || f(Asker { ask: ask })",
            "fn() -> i64 / {Ask}",
        );
        // An effect and a type can share a name.
        accepts(
            "effect Ask(ask: Ask) -> Ask; struct Ask { text: str }
             |ask| perform Ask!(ask)",
            "fn(Ask) -> Ask / {Ask}",
        );
    }

    #[test]
    fn a_perform_that_gets_no_answer_leaves() {
        accepts(
            "effect Fail(reason: str) -> !;
             fn check(n: i64) -> i64 / {Fail} { if n > 0 { n } else { perform Fail!(\"low\") } }
             fn never() -> str / {Fail} { perform Fail!(\"no\"); }
             || (check(1), never())",
            "fn() -> (i64, str) / {Fail}",
        );
    }

    #[test]
    fn the_types_in_a_declaration_must_exist() {
        rejects(
            "effect Ask(who: Nobody) -> Nothing; || perform Ask!(1) + 1; perform Ask!(2);",
            &[
                "E0412 ‹Nobody› unknown type `Nobody`",
                "E0412 ‹Nothing› unknown type `Nothing`",
                "E0411 ‹perform Ask!(2)› this performs `Ask`, and nothing handles it",
            ],
        );
    }

    #[test]
    fn a_wrong_declaration_is_reported_once() {
        rejects(
            "effect Print(line: str); perform Print!(1)",
            &["E0410 ‹Print› `Print` is a built-in effect"],
        );
        rejects(
            "host effect Stop(code: i64) -> !;
             struct Stopper { stop: fn() -> i64 / {Stop} }
             fn f(stopper: Stopper) -> i64 / {Stop} { stopper.stop() + perform Stop!(1) }
             f(Stopper { stop: || perform Stop!(2) })",
            &["E0406 ‹!› the host always answers, so `Stop` cannot return `!`"],
        );
        rejects(
            "host effect Ask() -> i64; host effect Ask() -> str; perform Ask!() + 1",
            &["E0428 ‹Ask› the effect `Ask` is already declared"],
        );
    }

    #[test]
    fn an_effect_is_declared_once_in_a_session() {
        let mut repl = Repl::new();
        repl.accepts("host effect Ask() -> i64;", "()");
        repl.accepts("perform Ask!()", "i64 / {Ask}");
        repl.rejects(
            "host effect Ask() -> i64;",
            &["E0428 ‹Ask› an earlier program already declares `Ask`"],
        );
        repl.accepts(
            "fn ask() -> i64 / {Ask} { perform Ask!() } ask()",
            "i64 / {Ask}",
        );
    }

    #[test]
    fn only_data_goes_to_the_host_and_back() {
        accepts(
            "enum Shape { Dot, Line(i64, i64) }
             host effect Draw(shapes: Vec<Shape>, names: Map<str, (f64, bool)>) -> Option<Shape>;",
            "()",
        );
        rejects(
            "struct Job { run: fn() -> i64 }
             host effect Start(job: Job, then: fn()) -> Vec<fn(i64)>;",
            &[
                "E0204 ‹Job› `Job` contains `fn() -> i64`, which only the program can use",
                "E0204 ‹fn()› only the program can use a `fn() -> ()`",
                "E0204 ‹Vec<fn(i64)>› `Vec<fn(i64) -> ()>` contains `fn(i64) -> ()`, which only the program can use",
            ],
        );
        // An effect for the program itself can carry anything.
        accepts("effect Start(job: fn() -> i64) -> fn();", "()");
    }

    #[test]
    fn an_effect_that_nothing_handles_is_reported_where_it_is_performed() {
        rejects(
            "effect Ask() -> i64; effect Tell(n: i64);
             fn f() -> i64 / {Ask, Tell} { perform Tell!(1); perform Ask!() }
             let g = || f();
             perform Print!(1);
             let x = g();
             perform Ask!();
             if x > 1 { perform Tell!(2) }",
            &["E0411 ‹g()› this performs `Ask` and `Tell`, and nothing handles them"],
        );
        let mut repl = Repl::new();
        repl.accepts("effect Ask() -> i64; let ask = || perform Ask!();", "()");
        repl.rejects(
            "perform Print!(1); ask()",
            &["E0411 ‹ask()› this performs `Ask`, and nothing handles it"],
        );
    }

    #[test]
    fn an_unhandled_effect_comes_with_help() {
        assert_eq!(
            rendered("effect Ask(question: str) -> i64;\nperform Ask!(\"age\")"),
            "\
error[E0411]: unhandled effect `Ask`
 --> job.vzl:2:1
  |
2 | perform Ask!(\"age\")
  | ^^^^^^^^^^^^^^^^^^^ this performs `Ask`, and nothing handles it
  |
  = help: handle it, as in `handle { .. } with { Ask!(_, resume) -> .. }`
"
        );
    }
}

mod handles {
    use super::*;

    const EFFECTS: &str = "effect Get() -> i64; effect Put(v: i64); effect Fail(why: str) -> !;
        host effect Ask(q: str) -> str; ";

    #[track_caller]
    fn handle_accepts(source: &str, expected: &str) {
        accepts(&format!("{EFFECTS}{source}"), expected);
    }

    #[track_caller]
    fn handle_rejects(source: &str, expected: &[&str]) {
        rejects(&format!("{EFFECTS}{source}"), expected);
    }

    #[test]
    fn a_handle_has_the_type_of_its_body_and_its_clauses() {
        handle_accepts(
            "handle { perform Get!() + 1 } with { Get!(resume) -> resume(1) }",
            "i64",
        );
        handle_accepts("handle { 1 } with {}", "i64");
        handle_accepts(
            "handle { perform Put!(1); perform Get!() } with {
                 Put!(v, resume) -> { resume(()); v }
                 Get!(resume) -> resume(1) + resume(2)
             }",
            "i64",
        );
        handle_accepts(
            "handle { perform Ask!(\"a\") } with { Ask!(q, resume) -> resume(q) }",
            "str",
        );
        handle_rejects(
            "handle { 1 } with { Get!(resume) -> \"a\" }",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        handle_rejects(
            "handle { perform Get!() } with { Get!(resume) -> resume(\"a\") }",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        handle_rejects(
            "handle { perform Put!(1) } with { Put!(v, resume) -> resume() }",
            &["E0061 ‹resume()› `resume` takes 1 argument, got 0"],
        );
        handle_rejects(
            "|| handle { perform Fail!(\"a\") } with { Get!(resume) -> resume }",
            &["E0644 ‹resume› this needs a type that contains itself"],
        );
    }

    #[test]
    fn a_return_clause_makes_the_result_from_the_value_of_the_body() {
        handle_accepts(
            "handle { perform Get!() } with { Get!(resume) -> resume(1), return(x) -> (x, true) }",
            "(i64, bool)",
        );
        handle_accepts(
            "handle { perform Fail!(\"a\") } with {
                 return(x) -> Option::Some(x),
                 Fail!(why) -> Option::None
             }",
            "Option<!>",
        );
        handle_accepts(
            "handle { perform Get!() } with {
                 Get!(resume) -> match resume(1) { Option::Some(n) => Option::Some(n + 1), Option::None => Option::None },
                 return(x) -> Option::Some(x)
             }",
            "Option<i64>",
        );
        handle_rejects(
            "handle { perform Get!() } with { Get!(resume) -> 1, return(x) -> \"a\" }",
            &["E0308 ‹1› expected `str`, found `i64`"],
        );
        handle_rejects(
            "handle { \"a\" } with { return(x) -> x - 1 }",
            &["E0369 ‹x› `-` does not take `str`"],
        );
    }

    #[test]
    fn a_handle_can_pass_a_state_on() {
        // No annotation says what the clauses return or what `s` is.
        handle_accepts(
            "effect Inc(); effect Read() -> i64;
             let n = handle { perform Inc!(); perform Inc!(); perform Read!() } with {
                 Inc!(resume) -> |s| resume(())(s + 1),
                 Read!(resume) -> |s| resume(s)(s),
                 return(x) -> |s| x
             }(0);
             n",
            "i64",
        );
        handle_accepts(
            "let n = handle {
                 perform Put!(10);
                 let x = perform Get!();
                 perform Put!(x * 2);
                 perform Get!()
             } with {
                 Put!(v, resume) -> |s| resume(())(v),
                 Get!(resume) -> |s| resume(s)(s),
                 return(x) -> |s| x
             }(0);
             n",
            "i64",
        );
        // The body, the clauses and the functions that they return may each
        // perform something.
        handle_accepts(
            "handle { perform Print!(1); perform Get!() } with {
                 Get!(resume) -> |s| resume(s)(s),
                 return(x) -> |s| x
             }",
            "fn(i64) -> i64 / {Print} / {Print}",
        );
        handle_accepts(
            "let n = handle { perform Get!() } with {
                 Get!(resume) -> |s| { perform Print!(s); resume(s)(s) },
                 return(x) -> |s| { perform Gc!(); x }
             }(0);
             n",
            "i64 / {Print, Gc}",
        );
    }

    #[test]
    fn a_handle_performs_what_it_does_not_handle() {
        handle_accepts(
            "handle { perform Print!(1); perform Get!() } with { Get!(resume) -> resume(1) }",
            "i64 / {Print}",
        );
        handle_accepts(
            "handle { perform Get!() } with { Get!(resume) -> { perform Print!(1); resume(1) } }",
            "i64 / {Print}",
        );
        handle_accepts(
            "handle { perform Get!() } with {
                 Get!(resume) -> resume(1),
                 return(x) -> { perform Print!(x); x }
             }",
            "i64 / {Print}",
        );
        handle_accepts(
            "handle { perform Ask!(\"a\") } with { Get!(resume) -> \"b\" }",
            "str / {Ask}",
        );
        handle_accepts(
            "|| handle { perform Put!(1); perform Get!() } with { Get!(resume) -> resume(1) }",
            "fn() -> i64 / {Put}",
        );
        handle_accepts(
            "fn f() -> i64 / {Put} {
                 handle { perform Put!(1); perform Get!() } with { Get!(resume) -> resume(1) }
             }
             || f()",
            "fn() -> i64 / {Put}",
        );
    }

    #[test]
    fn a_clause_runs_outside_of_its_own_handler() {
        handle_accepts(
            "handle {
                 handle { perform Get!() } with { Get!(resume) -> resume(perform Get!() + 1) }
             } with { Get!(resume) -> resume(1) }",
            "i64",
        );
        handle_rejects(
            "handle { perform Get!() } with { Get!(resume) -> resume(perform Get!() + 1) }",
            &["E0411 ‹perform Get!()› this performs `Get`, and nothing handles it"],
        );
        handle_rejects(
            "handle { perform Get!() } with { Get!(resume) -> resume(1), return(x) -> perform Get!() }",
            &["E0411 ‹perform Get!()› this performs `Get`, and nothing handles it"],
        );
    }

    #[test]
    fn an_unhandled_effect_is_reported_inside_of_the_handle() {
        handle_rejects(
            "handle {
                 handle { perform Put!(1); perform Get!() } with { Get!(resume) -> resume(1) }
             } with { Fail!(why) -> 0 }",
            &["E0411 ‹perform Put!(1)› this performs `Put`, and nothing handles it"],
        );
        handle_rejects(
            "fn f() -> i64 / {Print} {
                 handle { perform Print!(1); perform Put!(1); perform Get!() } with {
                     Get!(resume) -> { perform Gc!(); resume(1) }
                 }
             }",
            &[
                "E0401 ‹perform Put!(1)› `f` does not declare `Put`",
                "E0401 ‹perform Gc!()› `f` does not declare `Gc`",
            ],
        );
    }

    #[test]
    fn a_resume_performs_what_the_handle_leaves() {
        handle_accepts(
            "let ks = [];
             handle { let a = perform Get!(); perform Print!(a); a } with {
                 Get!(resume) -> { ks.push(resume); 0 }
             };
             ks",
            "Vec<fn(i64) -> i64 / {Print}> / {Print}",
        );
        handle_rejects(
            "struct Job { run: fn(i64) -> i64 }
             let jobs: Vec<Job> = [];
             handle { let a = perform Get!(); perform Print!(a); a } with {
                 Get!(resume) -> { jobs.push(Job { run: resume }); 0 }
             }",
            &["E0308 ‹resume› expected `fn(i64) -> i64`, found `fn(i64) -> i64 / {Print, .._}`"],
        );
        // Here the type of `resume` is decided before the effect is met.
        handle_rejects(
            "struct Job { run: fn(i64) -> i64 }
             let jobs: Vec<Job> = [];
             handle { perform Get!() } with {
                 Get!(resume) -> { jobs.push(Job { run: resume }); 0 }
                 Put!(v, resume) -> { perform Print!(v); 0 }
             }",
            &[
                "E0401 ‹perform Print!(v)› `resume` is used as a function that does not perform `Print`",
            ],
        );
        // A resume can be called when its function has returned.
        handle_accepts(
            "fn start(ks: Vec<fn(i64) -> i64 / {Print}>) -> i64 / {Print} {
                 handle { let a = perform Get!(); perform Print!(a); a } with {
                     Get!(resume) -> { ks.push(resume); 0 }
                 }
             }
             let ks = [];
             start(ks);
             ks[0](1)",
            "i64 / {Print}",
        );
    }

    #[test]
    fn a_resume_does_not_perform_what_is_handled_around_its_call() {
        // A call under another handler for `Get` does not make the resume
        // perform `Get`.
        handle_accepts(
            "let ks = [];
             handle { perform Get!() } with { Get!(resume) -> { ks.push(resume); 0 } };
             let again = || handle { ks[0](1) + perform Get!() } with { Get!(resume) -> resume(1) };
             fn pure() -> i64 { ks[0](1) }
             (again(), pure())",
            "(i64, i64)",
        );
    }

    #[test]
    fn a_handle_leaves_the_row_of_a_function_that_it_calls() {
        handle_accepts(
            "fn or<T, effect E>(f: fn() -> T / {Fail, ..E}, other: T) -> T / E {
                 handle { f() } with { Fail!(why) -> other }
             }
             or(|| { perform Print!(1); if true { perform Fail!(\"a\") } else { 1 } }, 2)",
            "i64 / {Print}",
        );
        handle_accepts(
            "|f| handle { f() + 0 } with { Get!(resume) -> resume(1) }",
            "fn(fn() -> i64 / {Get, .._}) -> i64 / _",
        );
        handle_accepts(
            "|f: fn() -> i64 / {Get, Print}| handle { f() } with { Get!(resume) -> resume(1) }",
            "fn(fn() -> i64 / {Print, Get}) -> i64 / {Print}",
        );
        handle_rejects(
            "fn or<effect E>(f: fn() -> i64 / {Fail, ..E}) -> i64 {
                 handle { f() } with { Fail!(why) -> 1 }
             }",
            &["E0401 ‹f()› `or` does not declare `..E`"],
        );
        // The nearest handler catches every `perform` of `Fail`.
        handle_accepts(
            "fn or(f: fn() -> i64 / {Fail, Fail}) -> i64 {
                 handle { f() } with { Fail!(why) -> 1 }
             }
             or(|| perform Fail!(\"a\"))",
            "i64",
        );
    }

    #[test]
    fn a_body_that_leaves_does_not_make_the_handle_leave() {
        handle_accepts(
            "handle { perform Fail!(\"a\") } with { Fail!(why) -> why }",
            "str",
        );
        handle_accepts(
            "handle { perform Fail!(\"a\"); } with { Fail!(why) -> why }",
            "str",
        );
        handle_rejects(
            "fn f() -> i64 { handle { perform Fail!(\"a\") } with { Fail!(why) -> 1 }; }",
            &["E0308 ‹}› expected `i64`, found `()`"],
        );
        // This one has no value from any side.
        handle_accepts(
            "fn f() -> i64 / {Fail} {
                 handle { perform Fail!(\"a\") } with { Get!(resume) -> perform Fail!(\"b\") }
             }",
            "()",
        );
        handle_accepts(
            "fn f() -> i64 / {Fail} {
                 handle { perform Get!() } with { Get!(resume) -> perform Fail!(\"b\") }
             }",
            "()",
        );
    }

    #[test]
    fn nothing_leaves_a_handle_but_its_value() {
        let leaves = |word: &str| format!("E0267 ‹{word}› this would leave the `handle`");
        let (ret, brk, cont) = (leaves("return 1"), leaves("break"), leaves("continue"));
        handle_rejects(
            "fn f() -> i64 { handle { return 1 } with { Get!(resume) -> resume(1) } }",
            &[&ret],
        );
        handle_rejects(
            "fn f() -> i64 { handle { perform Get!() } with { Get!(resume) -> return 1 } }",
            &[&ret],
        );
        handle_rejects(
            "fn f() -> i64 { handle { perform Get!() } with { return(x) -> return 1 }; 1 }",
            &["E0401 ‹perform Get!()› `f` does not declare `Get`", &ret],
        );
        handle_rejects(
            "while true { handle { break } with { Get!(resume) -> { continue } } }",
            &[&brk, &cont],
        );
        handle_accepts(
            "handle {
                 let mut n = 0;
                 while true { n = n + 1; if n > 3 { break } else { continue } }
                 let f = |x| { if x > 1 { return x } x + 1 };
                 f(n)
             } with { Get!(resume) -> { for i in 0..3 { if i > 1 { break } } resume(1) } }",
            "i64",
        );
    }

    #[test]
    fn a_clause_takes_the_parameters_and_then_resume() {
        handle_rejects(
            "handle { perform Put!(1); 1 } with { Put!(resume) -> resume(()) }",
            &["E0050 ‹Put› a clause for `Put` takes 2 parameters, got 1"],
        );
        handle_rejects(
            "handle { perform Fail!(\"a\") } with { Fail!(why, resume) -> resume(1) }",
            &["E0050 ‹Fail› a clause for `Fail` takes 1 parameter, got 2"],
        );
        handle_accepts(
            "handle { perform Put!(1); 1 } with { Put!(_, _) -> 2 }",
            "i64",
        );
    }

    #[test]
    fn a_handler_has_one_clause_for_an_effect_that_it_can_handle() {
        handle_rejects(
            "handle { 1 } with { Get!(resume) -> resume(1), Get!(resume) -> resume(2) }",
            &["E0201 ‹Get› a second clause for `Get`"],
        );
        handle_rejects(
            "handle { perform Nope!() } with { Nope!(resume) -> resume(1) }",
            &[
                "E0405 ‹Nope› unknown effect `Nope`",
                "E0405 ‹Nope› unknown effect `Nope`",
            ],
        );
        for effect in ["Print", "Fork", "ForkWith", "Join"] {
            handle_rejects(
                &format!("handle {{ 1 }} with {{ {effect}!(x, resume) -> resume(x) }}"),
                &[&format!(
                    "E0407 ‹{effect}› only the runtime handles `{effect}`"
                )],
            );
        }
        handle_accepts(
            "handle { perform Gc!(); perform Snapshot!(\"a\") } with {
                 Gc!(resume) -> resume(()),
                 Snapshot!(key, resume) -> resume(SnapshotState::Saved)
             }",
            "SnapshotState",
        );
    }

    #[test]
    fn mistakes_in_a_handle_are_explained() {
        assert_eq!(
            rendered(
                "effect Get(key: str) -> i64;\nhandle { perform Get!(\"a\") } with {\n    Get!(resume) -> resume(1)\n}"
            ),
            "\
error[E0050]: wrong number of parameters
 --> job.vzl:3:5
  |
3 |     Get!(resume) -> resume(1)
  |     ^^^ a clause for `Get` takes 2 parameters, got 1
  |
  = help: write `Get!(_, resume) -> ..`
"
        );
        assert_eq!(
            rendered(
                "effect Fail() -> !;\nhandle { perform Fail!() } with {\n    Fail!(resume) -> resume(1)\n}"
            ),
            "\
error[E0050]: wrong number of parameters
 --> job.vzl:3:5
  |
3 |     Fail!(resume) -> resume(1)
  |     ^^^^ a clause for `Fail` takes 0 parameters, got 1
  |
  = help: write `Fail!() -> ..`, because `Fail` returns `!` and nothing resumes it
"
        );
        assert_eq!(
            rendered(
                "effect Get() -> i64;\nfn f() -> i64 {\n    handle { return 1 } with { Get!(resume) -> resume(1) }\n}"
            ),
            "\
error[E0267]: `return` cannot leave a `handle`
 --> job.vzl:3:14
  |
3 |     handle { return 1 } with { Get!(resume) -> resume(1) }
  |     ------   ^^^^^^^^ this would leave the `handle`
  |     |
  |     this `handle`
  |
  = help: a `resume` can run this when the code around the `handle` has ended, so end with a value instead
"
        );
    }
}

mod handler_values {
    use super::*;

    const EFFECTS: &str = "effect Get() -> i64; effect Put(v: i64); effect Fail(why: str) -> !;
        host effect Ask(q: str) -> str; ";

    #[track_caller]
    fn handler_accepts(source: &str, expected: &str) {
        accepts(&format!("{EFFECTS}{source}"), expected);
    }

    #[track_caller]
    fn handler_rejects(source: &str, expected: &[&str]) {
        rejects(&format!("{EFFECTS}{source}"), expected);
    }

    #[test]
    fn a_handler_is_a_value_with_a_type() {
        handler_accepts(
            "handler { Get!(resume) -> resume(1) }",
            "Handler<_, _, {Get}, _>",
        );
        handler_accepts(
            "handler { Get!(resume) -> resume(1), Put!(v, resume) -> 1, return(x) -> x * 2 }",
            "Handler<i64, i64, {Get, Put}, _>",
        );
        handler_accepts(
            "handler { Fail!(why) -> { perform Print!(why); Option::None } return(x) -> Option::Some(x) }",
            "Handler<_, Option<_>, {Fail}, {Print, .._}>",
        );
        handler_accepts("handler {}", "Handler<_, _, {}, _>");
        handler_accepts(
            "let h = handler { Get!(resume) -> resume(42) }; handle { perform Get!() } with h",
            "i64",
        );
        handler_accepts("handle { 1 } with handler { return(x) -> \"a\" }", "str");
    }

    #[test]
    fn a_let_bound_handler_is_generic() {
        handler_accepts(
            "let h = handler { Get!(resume) -> resume(42) };
             (handle { perform Get!() } with h, handle { perform Get!(); \"a\" } with h)",
            "(i64, str)",
        );
        // Each use has a row of its own.
        handler_accepts(
            "let h = handler { Get!(resume) -> resume(42) };
             fn pure() -> i64 { handle { perform Get!() } with h }
             fn log() -> i64 / {Print} { handle { perform Print!(1); perform Get!() } with h }
             pure()",
            "i64",
        );
        // What is in a `Vec` has one type.
        handler_accepts(
            "let hs = [handler { Get!(resume) -> resume(42) }];
             handle { perform Get!() } with hs[0];
             hs",
            "Vec<Handler<i64, i64, {Get}, {}>>",
        );
        handler_rejects(
            "let hs = [handler { Get!(resume) -> resume(42) }];
             handle { perform Get!() } with hs[0];
             handle { \"a\" } with hs[0]",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn a_handler_can_pass_a_state_on() {
        handler_accepts(
            "let state = handler {
                 Put!(v, resume) -> |s| resume(())(v),
                 Get!(resume) -> |s| resume(s)(s),
                 return(x) -> |s| (x, s)
             };
             fn twice() -> i64 / {Get, Put} { perform Put!(perform Get!() * 2); perform Get!() }
             let run = handle { twice() } with state;
             let log = handle { perform Print!(1); twice(); \"a\" } with state;
             (run(1), log(2))",
            "((i64, i64), (str, i64)) / {Print}",
        );
    }

    #[test]
    fn a_caller_adds_nothing_to_the_result_of_a_handler() {
        // The function that a `handle` returns performs what the parts of the
        // `handle` do, and no caller adds to that.
        handler_accepts(
            "let state = handler { Get!(resume) -> |s| resume(s)(s), return(x) -> |s| x };
             let run = handle { perform Get!() } with state;
             fn log() -> i64 / {Print} { run(1) }
             fn pure() -> i64 { run(1) }
             pure()",
            "i64",
        );
    }

    #[test]
    fn a_body_has_exactly_the_row_of_its_handler() {
        // Allowing the effects around the `handle` in its body would give
        // `resume` a row without `Print`, although it performs that.
        handler_rejects(
            "fn run(h: Handler<i64, i64, {Get}, {}>) -> i64 / {Print} {
                 handle { let a = perform Get!(); perform Print!(a); a } with h
             }",
            &["E0401 ‹perform Print!(a)› the handler does not allow `Print` here"],
        );
        handler_accepts(
            "fn run(h: Handler<i64, i64, {Get}, {Print}>) -> i64 / {Print, Gc} {
                 perform Gc!();
                 handle { let a = perform Get!(); perform Print!(a); a } with h
             }",
            "()",
        );
        handler_accepts(
            "let ks = [];
             let h = handler { Get!(resume) -> { ks.push(resume); 0 } };
             handle { let a = perform Get!(); perform Print!(a); a } with h;
             ks",
            "Vec<fn(i64) -> i64 / {Print}> / {Print}",
        );
        handler_rejects(
            "let ks: Vec<fn(i64) -> i64> = [];
             let h = handler { Get!(resume) -> { ks.push(resume); 0 } };
             handle { let a = perform Get!(); perform Print!(a); a } with h;",
            &["E0401 ‹perform Print!(a)› the handler does not allow `Print` here"],
        );
        // The row of the handler counts even if the body is pure.
        handler_rejects(
            "fn run(h: Handler<i64, i64, {Get}, {Print}>) -> i64 { handle { 1 } with h }",
            &["E0401 ‹handle { 1 } with h› `run` does not declare `Print`"],
        );
    }

    #[test]
    fn a_handler_is_checked_against_a_written_type() {
        handler_accepts(
            "struct Holder { h: Handler<i64, str, {Get}, {Print}> }
             fn make(n: i64) -> Handler<i64, str, {Get}, {Print}> {
                 handler { Get!(resume) -> { perform Print!(n); resume(n) } return(x) -> \"a\" }
             }
             let all: Vec<Holder> = [
                 Holder { h: make(1) },
                 Holder { h: handler { Get!(resume) -> \"b\", return(x) -> \"c\" } },
             ];
             handle { perform Get!() } with all[1].h",
            "str / {Print}",
        );
        handler_rejects(
            "let h: Handler<i64, i64, {Get}, {}> = handler {
                 Get!(resume) -> { perform Print!(1); resume(\"a\") }
             };",
            &[
                "E0401 ‹perform Print!(1)› this handler must not perform `Print`",
                "E0308 ‹\"a\"› expected `i64`, found `str`",
            ],
        );
        handler_rejects(
            "let h: Handler<i64, i64, {Get}, {}> = handler { Get!(resume) -> \"a\" };",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        handler_rejects(
            "let h: Handler<i64, str, {Get}, {}> = handler { Get!(resume) -> \"a\" };",
            &[
                "E0308 ‹handler { Get!(resume) -> \"a\" }› expected `Handler<i64, str, {Get}, {}>`, found `Handler<i64, i64, {Get}, {}>`",
            ],
        );
        handler_rejects(
            "let h: Handler<i64, i64, {Get, Put}, {}> = handler { Get!(resume) -> 1 };",
            &[
                "E0308 ‹handler { Get!(resume) -> 1 }› expected `Handler<i64, i64, {Get, Put}, {}>`, found `Handler<i64, i64, {Get}, _>`",
            ],
        );
    }

    #[test]
    fn two_handler_types_are_equal_or_do_not_fit() {
        handler_rejects(
            "fn run(h: Handler<i64, i64, {Get}, {Print}>) -> i64 / {Print} {
                 handle { perform Get!() } with h
             }
             |h: Handler<i64, i64, {Get}, {}>| run(h)",
            &[
                "E0308 ‹h› expected `Handler<i64, i64, {Get}, {Print}>`, found `Handler<i64, i64, {Get}, {}>`",
            ],
        );
        handler_rejects(
            "|h: Handler<i64, i64, {Get, Put}, {}>| { let g: Handler<i64, i64, {Get}, {}> = h; }",
            &[
                "E0308 ‹h› expected `Handler<i64, i64, {Get}, {}>`, found `Handler<i64, i64, {Get, Put}, {}>`",
            ],
        );
    }

    #[test]
    fn a_function_can_be_generic_over_the_row_of_a_handler() {
        handler_accepts(
            "fn run<T, effect E>(h: Handler<T, T, {Get}, E>, body: fn() -> T / {Get, ..E}) -> T / E {
                 handle { body() } with h
             }
             let a = run(handler { Get!(resume) -> resume(1) }, || perform Get!());
             let b = run(
                 handler { Get!(resume) -> { perform Gc!(); resume(1) } },
                 || { perform Print!(1); perform Get!() }
             );
             (a, b)",
            "(i64, i64) / {Print, Gc}",
        );
        handler_rejects(
            "fn run<effect E>(h: Handler<i64, i64, {Get}, E>) -> i64 / E {
                 handle { perform Print!(1); perform Get!() } with h
             }",
            &["E0401 ‹perform Print!(1)› the handler does not allow `Print` here"],
        );
    }

    #[test]
    fn only_a_handler_handles() {
        handler_rejects(
            "handle { 1 } with (1)",
            &["E0308 ‹(1)› expected a handler, found `i64`"],
        );
        handler_rejects(
            "|h| handle { 1 } with h",
            &["E0282 ‹h› the type must be known here"],
        );
        handler_rejects(
            "handle { 1 } with nope",
            &["E0425 ‹nope› unknown name `nope`"],
        );
        handler_rejects(
            "[handler { Get!(resume) -> resume(1) }]",
            &[
                "E0282 ‹handler { Get!(resume) -> resume(1) }› cannot tell what this handler takes and returns",
            ],
        );
    }

    #[test]
    fn a_handler_type_names_each_effect_once() {
        handler_rejects(
            "fn f(h: Handler<i64, i64, {Get, Get}, {}>) {}",
            &["E0201 ‹Get› a second `Get`"],
        );
        handler_rejects(
            "fn f(h: Handler<i64, i64, {Print, Nope}, {Nope}>) {}",
            &[
                "E0407 ‹Print› only the runtime handles `Print`",
                "E0405 ‹Nope› unknown effect `Nope`",
                "E0405 ‹Nope› unknown effect `Nope`",
            ],
        );
        handler_accepts("fn f(h: Handler<i64, i64, {Get}, {Get}>) {}", "()");
    }

    #[test]
    fn nothing_leaves_a_handler() {
        handler_rejects(
            "fn f() -> i64 { let h = handler { Get!(resume) -> return 1 }; 1 }",
            &["E0267 ‹return 1› this would leave the `handler`"],
        );
        handler_rejects(
            "fn f(h: Handler<i64, i64, {Get}, {}>) -> i64 { handle { return 1 } with h }",
            &["E0267 ‹return 1› this would leave the `handle`"],
        );
        // The clauses decide whether the `handle` ends.
        handler_rejects(
            "fn f(h: Handler<!, i64, {Fail}, {}>) -> i64 { handle { perform Fail!(\"a\") } with h; }",
            &["E0308 ‹}› expected `i64`, found `()`"],
        );
    }

    #[test]
    fn mistakes_with_a_handler_are_explained() {
        assert_eq!(
            rendered(
                "effect Get() -> i64;\nfn run(h: Handler<i64, i64, {Get}, {}>) -> i64 / {Print} {\n    handle { perform Print!(1); perform Get!() } with h\n}"
            ),
            "\
error[E0401]: missing effect `Print`
 --> job.vzl:3:14
  |
3 |     handle { perform Print!(1); perform Get!() } with h
  |              ^^^^^^^^^^^^^^^^^                        - this is a `Handler<i64, i64, {Get}, {}>`
  |              |
  |              the handler does not allow `Print` here
  |
  = help: `resume` runs this body, so the type of the handler must be `Handler<i64, i64, {Get}, {Print}>`
"
        );
        assert_eq!(
            rendered(
                "effect Get() -> i64;\nlet h: Handler<i64, i64, {Get}, {}> = handler {\n    Get!(resume) -> { perform Print!(1); resume(1) }\n};"
            ),
            "\
error[E0401]: missing effect `Print`
 --> job.vzl:3:23
  |
2 | let h: Handler<i64, i64, {Get}, {}> = handler {
  |        ---------------------------- expected because of this type
3 |     Get!(resume) -> { perform Print!(1); resume(1) }
  |                       ^^^^^^^^^^^^^^^^^ this handler must not perform `Print`
"
        );
        let error = rendered(
            "effect Get() -> i64; let h: Handler<i64, str, {Get}, {}> = handler { Get!(k) -> k(1) };",
        );
        assert!(
            error.contains("help: add a clause that makes the `str`, as in `return(x) -> ..`"),
            "{error}"
        );
    }
}

mod sessions {
    use super::*;

    #[test]
    fn later_programs_see_earlier_ones() {
        let mut repl = Repl::new();
        repl.accepts("let mut n = 1; fn double(x: i64) -> i64 { x * 2 }", "()");
        repl.accepts("let id = |x| x;", "()");
        repl.accepts("n = double(n); (id(n), id(\"a\"))", "(i64, str)");
        repl.rejects(
            "double(\"a\")",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        repl.rejects("id = id;", &["E0384 ‹id› `id` is not mutable"]);
    }

    #[test]
    fn a_later_program_shadows_the_names_of_an_earlier_one() {
        let mut repl = Repl::new();
        repl.accepts("let x = 1; let g = || x;", "()");
        repl.accepts("let x = \"a\"; x", "str");
        repl.accepts("(g(), x)", "(i64, str)");
        repl.accepts("fn g() -> str { x } g()", "str");
    }

    #[test]
    fn a_rejected_program_leaves_nothing_behind() {
        let mut repl = Repl::new();
        repl.rejects(
            "let x = 1; let y = x + \"a\";",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        repl.rejects("x", &["E0425 ‹x› unknown name `x`"]);
        repl.accepts("let x = \"a\"; x", "str");
    }

    #[test]
    fn later_programs_use_the_types_of_earlier_ones() {
        let mut repl = Repl::new();
        repl.accepts(
            "struct Cell<T> { mut v: T } enum E { A, B(Cell<i64>) } let c = Cell { v: 1 };",
            "()",
        );
        repl.accepts("c.v = 2; E::B(c)", "E");
        repl.accepts("struct Two { a: E, b: Cell<str> }", "()");
        repl.rejects(
            "Two { a: E::A, b: c }",
            &["E0308 ‹c› expected `Cell<str>`, found `Cell<i64>`"],
        );
        repl.rejects("c.w", &["E0599 ‹w› `Cell<i64>` has no field `w`"]);
        repl.rejects(
            "enum E { A }",
            &["E0428 ‹E› an earlier program already declares `E`"],
        );
        repl.rejects(
            "struct New { x: i64 } New { x: true }",
            &["E0308 ‹true› expected `i64`, found `bool`"],
        );
        repl.rejects("|n: New| n", &["E0412 ‹New› unknown type `New`"]);
        repl.accepts("struct New { x: bool } New { x: true }", "New");
    }

    #[test]
    fn every_expression_of_an_accepted_program_has_a_known_type() {
        every_expression_has_a_known_type(
            "let xs = []; let f = |x| { xs.push(x); xs.len() }; f(1)",
        );
    }

    #[test]
    fn every_part_of_a_struct_an_enum_and_a_map_has_a_known_type() {
        every_expression_has_a_known_type(
            "struct Job { mut run: fn(i64) -> i64, state: State }
             enum State { New, Done(i64), Failed { why: str } }
             let job = Job { run: |x| x, state: State::Failed { why: \"a\" } };
             job.run = |x| x + 1;
             let m = Map::new();
             m.insert(\"a\", State::Done(job.run(1)));
             match m.get(\"b\") { Option::Some(state) => state, Option::None => State::New }",
        );
    }

    #[track_caller]
    fn every_expression_has_a_known_type(source: &str) {
        let mut repl = Repl::new();
        let program = Parser::with_strings(source, repl.strings.clone())
            .and_then(Parser::parse_program)
            .unwrap();
        let checked = repl.check(source).unwrap();
        let names = Names {
            declarations: checked.session.declarations(),
            strings: &repl.strings,
        };
        for index in 0..program.arena.exprs.len() as u32 {
            let ty = checked.types.of(vuzol::ExprId(index)).expect("a type");
            assert!(!names.of(ty).to_string().contains('_'), "{}", names.of(ty));
        }
    }
}

mod reports {
    use super::*;

    #[test]
    fn independent_errors_are_all_reported_in_source_order() {
        rejects(
            "fn f() -> i64 { \"a\" }
             let x: str = 1;
             y;
             let z = |a: i64| a + true;
             x + 1",
            &[
                "E0308 ‹\"a\"› expected `i64`, found `str`",
                "E0308 ‹1› expected `str`, found `i64`",
                "E0425 ‹y› unknown name `y`",
                "E0308 ‹true› expected `i64`, found `bool`",
                "E0308 ‹1› expected `str`, found `i64`",
            ],
        );
    }

    /// The effects of a body are compared with its row at the end of the body.
    #[test]
    fn a_missing_effect_is_reported_in_source_order_too() {
        rejects(
            "fn f() -> i64 { perform Print!(1); let x: i64 = \"a\"; x }",
            &[
                "E0401 ‹perform Print!(1)› `f` does not declare `Print`",
                "E0308 ‹\"a\"› expected `i64`, found `str`",
            ],
        );
    }

    #[test]
    fn one_mistake_is_reported_once() {
        rejects(
            "let x = missing; let y = x + 1; let z = [x, y]; z[0].len(); x(1); y",
            &["E0425 ‹missing› unknown name `missing`"],
        );
        rejects(
            "let f = |x| x.go(); f(1); f(\"a\")",
            &["E0282 ‹x› the type must be known here"],
        );
        rejects(
            "let x = 1 + \"a\"; x.len() + x",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
    }

    #[test]
    fn an_annotation_explains_the_expected_type() {
        assert_eq!(
            rendered("let ready = true;\nlet x: i64 = \"approve?\";\n"),
            r#"error[E0308]: mismatched types
 --> job.vzl:2:14
  |
2 | let x: i64 = "approve?";
  |        ---   ^^^^^^^^^^ expected `i64`, found `str`
  |        |
  |        expected because of this type
"#
        );
    }

    #[test]
    fn a_missing_effect_comes_with_the_new_signature() {
        assert_eq!(
            rendered(
                "fn deploy<T>(plan: T, n: i64) -> i64 / {Gc} {\n    perform Print!(\"deploy\");\n    n\n}"
            ),
            r#"error[E0401]: missing effect `Print`
 --> job.vzl:2:5
  |
1 | fn deploy<T>(plan: T, n: i64) -> i64 / {Gc} {
  |    ------ declared here
2 |     perform Print!("deploy");
  |     ^^^^^^^^^^^^^^^^^^^^^^^^ `deploy` does not declare `Print`
  |
  = help: change the signature to `fn deploy<T>(plan: T, n: i64) -> i64 / {Print, Gc}`
"#
        );
        let signature = |source: &str| {
            let error = rendered(source);
            let (_, help) = error
                .split_once("change the signature to ")
                .expect("a help");
            help.trim_end().to_string()
        };
        assert_eq!(
            signature("fn run<T, effect E>(f: fn() -> T / E) -> T { f() }"),
            "`fn run<T, effect E>(f: fn() -> T / E) -> T / E`"
        );
        assert_eq!(
            signature("fn run<effect E>(f: fn() / E) / {Print} { f() }"),
            "`fn run<effect E>(f: fn() -> () / E) -> () / {Print, ..E}`"
        );
    }

    #[test]
    fn an_effect_that_a_callee_lists_twice_is_declared_once() {
        // The function that `handle` gives lists `Print` twice.
        accepts(
            "effect Get() -> i64;
             fn run() -> i64 / {Print} {
                 let state = handler {
                     Get!(k) -> |s| { perform Print!(s); k(s)(s) },
                     return(x) -> |s| x,
                 };
                 (handle { perform Print!(1); perform Get!() } with state)(4)
             }
             run()",
            "i64 / {Print}",
        );
        accepts(
            "effect Get() -> i64;
             fn ask() -> i64 / {Get, Get} { perform Get!() + perform Get!() }
             let once: fn() -> i64 / {Get} = ask;
             handle { once() + ask() } with { Get!(k) -> k(2) }",
            "i64",
        );
        rejects(
            "effect Get() -> i64;
             fn ask() -> i64 / {Get, Get} { perform Get!() }
             fn run() -> i64 { ask() }",
            &["E0401 ‹ask()› `run` does not declare `Get`"],
        );
        // Rows inside of a type are still equal or not.
        rejects(
            "effect Get();
             fn ask() / {Get, Get} {}
             let all: Vec<fn() / {Get}> = [ask]; let more: Vec<fn() / {Get, Get}> = all;",
            &[
                "E0308 ‹all› expected `Vec<fn() -> () / {Get, Get}>`, found `Vec<fn() -> () / {Get}>`",
            ],
        );
    }

    #[test]
    fn a_dropped_value_comes_with_help() {
        let error = rendered("fn total(a: i64) -> i64 {\n    a + 1;\n}");
        assert!(error.contains("help: remove the last `;`"), "{error}");
        let error = rendered("fn total(a: i64) {\n    a + 1\n}");
        assert!(error.contains("-> i64"), "{error}");
        let error = rendered("let x: f64 = 1;");
        assert!(error.contains("`1.0`"), "{error}");
        let error = rendered("let n = 1; let x: f64 = n;");
        assert!(error.contains("`as f64`"), "{error}");
    }
}

mod declarations {
    use super::*;

    #[test]
    fn a_type_can_refer_to_itself_and_to_later_ones() {
        accepts(
            "let t = Tree::Node(Forest { trees: [Tree::Leaf(1)] });
             struct Forest { trees: Vec<Tree> }
             enum Tree { Leaf(i64), Node(Forest) }
             t",
            "Tree",
        );
        accepts(
            "enum List<T> { Nil, Cons(T, List<T>) }
             List::Cons(1, List::Cons(2, List::Nil))",
            "List<i64>",
        );
        accepts(
            "enum Tree<T> { Leaf(T), Node(Forest<T>) }
             struct Forest<T> { trees: Vec<Tree<T>> }
             Forest { trees: [Tree::Leaf(\"a\")] }",
            "Forest<str>",
        );
    }

    #[test]
    fn the_types_in_a_declaration_must_exist() {
        rejects("struct P { x: Foo }", &["E0412 ‹Foo› unknown type `Foo`"]);
        rejects("enum E { A(i64, T) }", &["E0412 ‹T› unknown type `T`"]);
        rejects(
            "struct P<T> { x: T } struct Q { p: P }",
            &["E0107 ‹P› `P` takes 1 type argument, got 0"],
        );
        rejects(
            "enum E { A } fn f(e: E<i64>) {}",
            &["E0107 ‹E<i64>› `E` takes 0 type arguments, got 1"],
        );
        rejects(
            "struct S { run: fn() / {Nope} }",
            &["E0405 ‹Nope› unknown effect `Nope`"],
        );
    }

    #[test]
    fn names_are_declared_once() {
        rejects(
            "struct A { x: i64 } enum A { B }",
            &["E0428 ‹A› the type `A` is already declared"],
        );
        rejects(
            "enum Option { Some, None }",
            &["E0428 ‹Option› every program has the type `Option`"],
        );
        rejects(
            "struct P { x: i64, x: str }",
            &["E0124 ‹x› the field `x` is already declared"],
        );
        rejects(
            "enum E { A { x: i64, x: str } }",
            &["E0124 ‹x› the field `x` is already declared"],
        );
        rejects(
            "enum E { A, B, A(i64) }",
            &["E0428 ‹A› the variant `A` is already declared"],
        );
        rejects(
            "struct P<T, T> { x: T }",
            &["E0403 ‹T› `T` is already a parameter of this type"],
        );
    }

    #[test]
    fn some_names_are_reserved() {
        for name in [
            "i64", "f64", "bool", "str", "Vec", "Map", "Fiber", "Handler", "Math",
        ] {
            rejects(
                &format!("struct {name} {{ x: i64 }} Math::PI"),
                &[&format!("E0410 ‹{name}› `{name}` is a built-in name")],
            );
        }
        rejects(
            "enum _ { A }",
            &["E0410 ‹_› `_` cannot name a type, an effect, a variant or a field"],
        );
        rejects(
            "enum E { _ }",
            &["E0410 ‹_› `_` cannot name a type, an effect, a variant or a field"],
        );
    }

    #[test]
    fn a_type_has_only_type_parameters_and_an_enum_has_no_mutable_fields() {
        rejects(
            "struct Job<effect E> { run: fn() / E }",
            &["E0406 ‹E› a `struct` or `enum` takes no effect row"],
        );
        rejects(
            "enum E { A { mut x: i64 } }",
            &["E0406 ‹x› the field `x` of an enum variant cannot be `mut`"],
        );
    }

    #[test]
    fn a_recursive_type_keeps_its_parameters() {
        rejects(
            "enum Nest<T> { Flat(T), Deep(Nest<Vec<T>>) }",
            &["E0320 ‹Nest<Vec<T>>› `Nest` contains itself here, so this must be `Nest<T>`"],
        );
        rejects(
            "struct Pair<A, B> { a: A, b: B, swapped: Option<Pair<B, A>> }",
            &["E0320 ‹Pair<B, A>› `Pair` contains itself here, so this must be `Pair<A, B>`"],
        );
        rejects(
            "struct A<T> { b: Vec<B<(T, T)>> } struct B<U> { a: Option<A<U>> }",
            &["E0320 ‹B<(T, T)>› `A` contains itself here, so this must be `B<T>`"],
        );
        rejects(
            "struct A<T> { b: B } struct B { a: Vec<A<i64>> }",
            &["E0320 ‹B› `A` contains itself here, so `B` must have the same type parameters"],
        );
        // Another type can take anything.
        accepts(
            "struct Wrap<T> { x: T } struct W<T> { a: Wrap<Vec<T>>, next: Option<W<T>> }
             W { a: Wrap { x: [1] }, next: Option::None }",
            "W<i64>",
        );
    }

    /// Every question about such a type must end, also after the report.
    #[test]
    fn an_irregular_type_does_not_hang_the_checker() {
        rejects(
            "enum Nest<T> { Flat(T), Deep(Nest<(T, T)>) }
             fn same(a: Nest<i64>, b: Nest<i64>) -> bool { a == b }
             fn f(n: Nest<i64>) -> i64 { match n { Nest::Deep(Nest::Deep(d)) => 1, _ => 2 } }
             let n = Nest::Deep(Nest::Flat((1, 2)));
             n == n",
            &["E0320 ‹Nest<(T, T)>› `Nest` contains itself here, so this must be `Nest<T>`"],
        );
    }

    #[test]
    fn a_wrong_declaration_is_reported_once() {
        rejects(
            "struct P { x: Foo } let p = P { x: 1 }; p.x + 1; p == p",
            &["E0412 ‹Foo› unknown type `Foo`"],
        );
        rejects(
            "struct P<T> { x: Foo<T> } struct Q<T> { p: P<T> }
             let q = Q { p: P { x: 1 } };
             let f = |p| match p { P { x } => x };",
            &["E0412 ‹Foo› unknown type `Foo`"],
        );
        rejects(
            "struct A { x: i64 } struct A { y: i64 } A { y: 1 }.y",
            &["E0428 ‹A› the type `A` is already declared"],
        );
    }
}

mod structs {
    use super::*;

    const POINT: &str = "struct Point { mut x: i64, y: i64 } ";

    #[track_caller]
    fn point_accepts(source: &str, expected: &str) {
        accepts(&format!("{POINT}{source}"), expected);
    }

    #[track_caller]
    fn point_rejects(source: &str, expected: &[&str]) {
        rejects(&format!("{POINT}{source}"), expected);
    }

    #[test]
    fn a_literal_gives_every_field_once() {
        point_accepts("Point { x: 1, y: 2 }", "Point");
        point_accepts("Point { y: 2, x: 1 }", "Point");
        point_accepts("let x = 1; let y = 2; Point { x, y }", "Point");
        accepts("struct Empty {} Empty {}", "Empty");
        point_rejects(
            "Point { x: 1.0, y: 2 }",
            &["E0308 ‹1.0› expected `i64`, found `f64`"],
        );
        point_rejects("Point { x: 1 }", &["E0063 ‹Point› missing field `y`"]);
        point_rejects("Point {}", &["E0063 ‹Point› missing fields `x` and `y`"]);
        point_rejects(
            "Point { x: 1, z: 3, y: 2 }",
            &["E0560 ‹z› `Point` has no field `z`"],
        );
        point_rejects(
            "Point { x: 1, y: 2, x: 3 }",
            &["E0062 ‹x› `x` is given twice"],
        );
    }

    #[test]
    fn a_literal_names_a_struct() {
        rejects("Nope { x: 1 }", &["E0412 ‹Nope› unknown type `Nope`"]);
        rejects(
            "enum E { A } E { x: 1 }",
            &["E0574 ‹E› `E` is an enum, not a struct"],
        );
        rejects("i64 { x: 1 }", &["E0574 ‹i64› `i64` is not a struct"]);
        rejects(
            "fn f<T>() { T { x: 1 }; }",
            &["E0574 ‹T› `T` is not a struct"],
        );
    }

    #[test]
    fn a_field_has_its_declared_type() {
        point_accepts("Point { x: 1, y: 2 }.x", "i64");
        accepts(
            "struct Line { from: P } struct P { name: str } |l: Line| l.from.name.len()",
            "fn(Line) -> i64",
        );
        point_rejects(
            "Point { x: 1, y: 2 }.z",
            &["E0599 ‹z› `Point` has no field `z`"],
        );
        point_rejects(
            "Point { x: 1, y: 2 }.z()",
            &["E0599 ‹z› `Point` has no field `z`"],
        );
        rejects(
            "Option::Some(1).x",
            &["E0599 ‹x› `Option<i64>` has no field `x`"],
        );
        rejects("|p| p.x", &["E0282 ‹p› the type must be known here"]);
    }

    #[test]
    fn a_generic_struct_takes_the_types_of_its_fields() {
        let pair = "struct Pair<A, B> { a: A, b: B } ";
        accepts(
            &format!("{pair} Pair {{ a: 1, b: \"x\" }}"),
            "Pair<i64, str>",
        );
        accepts(&format!("{pair} Pair {{ a: 1, b: \"x\" }}.b"), "str");
        accepts(
            &format!(
                "{pair} fn swap<A, B>(p: Pair<A, B>) -> Pair<B, A> {{ Pair {{ a: p.b, b: p.a }} }} swap(Pair {{ a: 1, b: \"x\" }})"
            ),
            "Pair<str, i64>",
        );
        rejects(
            &format!("{pair} let p: Pair<i64, i64> = Pair {{ a: 1, b: \"x\" }};"),
            &["E0308 ‹\"x\"› expected `i64`, found `str`"],
        );
        rejects(
            &format!("{pair} let p = Pair {{ a: 1, b: \"x\" }}; let q: Pair<i64, i64> = p;"),
            &["E0308 ‹p› expected `Pair<i64, i64>`, found `Pair<i64, str>`"],
        );
        rejects(
            "struct Tag<T> { id: i64 } let mut t = Tag { id: 1 };",
            &["E0282 ‹Tag { id: 1 }› cannot tell what `T` is"],
        );
    }

    #[test]
    fn only_a_mutable_field_can_be_assigned() {
        point_accepts("let p = Point { x: 1, y: 2 }; p.x = 3;", "()");
        point_accepts("fn f(p: Point) { p.x = 3; }", "()");
        point_rejects(
            "let mut p = Point { x: 1, y: 2 }; p.y = 3;",
            &["E0384 ‹y› the field `y` is not mutable"],
        );
        point_rejects(
            "let p = Point { x: 1, y: 2 }; p.x = \"a\";",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        point_rejects(
            "let p = Point { x: 1, y: 2 }; p.z = 1;",
            &["E0599 ‹z› `Point` has no field `z`"],
        );
        rejects(
            "|p| { p.x = 1; }",
            &["E0282 ‹p› the type must be known here"],
        );
    }

    #[test]
    fn a_function_in_a_field_has_the_effects_that_the_field_says() {
        let job = "struct Job { mut run: fn(i64) -> i64 / {Print} } ";
        accepts(
            &format!("{job} let job = Job {{ run: |x| x + 1 }}; job.run(1)"),
            "i64 / {Print}",
        );
        accepts(
            &format!(
                "{job} let add = |x: i64| x + 1; let job = Job {{ run: add }}; job.run = add; (job.run)(1)"
            ),
            "i64 / {Print}",
        );
        rejects(
            &format!("{job} Job {{ run: |x| {{ perform Gc!(); x }} }}"),
            &["E0401 ‹perform Gc!()› this closure must not perform `Gc`"],
        );
        rejects(
            &format!("{job} fn f(job: Job) -> i64 {{ job.run(1) }}"),
            &["E0401 ‹job.run(1)› `f` does not declare `Print`"],
        );
        rejects(
            &format!("{job} |job: Job| job.run()"),
            &["E0061 ‹job.run()› `run` takes 1 argument, got 0"],
        );
        point_rejects(
            "Point { x: 1, y: 2 }.x()",
            &["E0618 ‹Point { x: 1, y: 2 }.x› `i64` is not a function"],
        );
        rejects(
            "struct Job { run: fn() / E }",
            &["E0412 ‹E› unknown effect row `E`"],
        );
    }

    /// Two uses of a cell must agree, because one can write what the other reads.
    #[test]
    fn a_struct_with_a_mutable_field_is_not_generic() {
        let cell = "struct Cell<T> { mut v: Option<T> } struct Fixed<T> { v: Option<T> } ";
        rejects(
            &format!(
                "{cell} let c = Cell {{ v: Option::None }};
                 c.v = Option::Some(1);
                 match c.v {{ Option::Some(s) => {{ let t: str = s; }} Option::None => {{}} }}"
            ),
            &["E0308 ‹s› expected `str`, found `i64`"],
        );
        rejects(
            &format!(
                "{cell} let c = Cell {{ v: Option::None }};
                 let a: Cell<i64> = c;
                 let b: Cell<str> = c;"
            ),
            &["E0308 ‹c› expected `Cell<str>`, found `Cell<i64>`"],
        );
        for (hidden, ty) in [
            ("Option::Some(Cell { v: Option::None })", "Option<Cell<_>>"),
            (
                "Fixed { v: Option::Some(Cell { v: Option::None }) }",
                "Fixed<Cell<_>>",
            ),
            ("(Cell { v: Option::None }, 1)", "(Cell<_>, i64)"),
        ] {
            let [ints, strs] = ["i64", "str"].map(|arg| ty.replace('_', arg));
            rejects(
                &format!("{cell} let c = {hidden}; let a: {ints} = c; let b: {strs} = c;"),
                &[&format!("E0308 ‹c› expected `{strs}`, found `{ints}`")],
            );
        }
        accepts(
            &format!(
                "{cell} let c = Fixed {{ v: Option::None }};
                 let a: Fixed<i64> = c;
                 let b: Fixed<str> = c;"
            ),
            "()",
        );
        accepts(
            &format!(
                "{cell} let new = || Cell {{ v: Option::None }};
                 let a: Cell<i64> = new();
                 let b: Cell<str> = new();"
            ),
            "()",
        );
    }

    #[test]
    fn a_missing_field_is_explained() {
        assert_eq!(
            rendered("struct P { x: i64, y: i64 }\nlet p = P { x: 1 };\n"),
            r#"error[E0063]: missing field `y`
 --> job.vzl:2:9
  |
2 | let p = P { x: 1 };
  |         ^ missing field `y`
  |
  = help: add `y: ..`
"#
        );
    }

    #[test]
    fn a_field_explains_the_type_it_expects() {
        assert_eq!(
            rendered("struct P { x: i64 }\nlet p = P { x: \"a\" };\n"),
            r#"error[E0308]: mismatched types
 --> job.vzl:2:16
  |
1 | struct P { x: i64 }
  |               --- expected because of this field
2 | let p = P { x: "a" };
  |                ^^^ expected `i64`, found `str`
"#
        );
    }

    #[test]
    fn an_assignment_to_a_field_is_explained() {
        assert_eq!(
            rendered("struct P { x: i64 }\nfn f(p: P) { p.x = 1; }\n"),
            r#"error[E0384]: cannot assign to `x`
 --> job.vzl:2:16
  |
1 | struct P { x: i64 }
  |            - declared here
2 | fn f(p: P) { p.x = 1; }
  |                ^ the field `x` is not mutable
  |
  = help: declare it as `mut x`
"#
        );
    }
}

mod enums {
    use super::*;

    const SHAPE: &str = "enum Shape { Dot, Circle(i64), Rect { w: i64, h: i64 } } ";

    #[track_caller]
    fn shape_accepts(source: &str, expected: &str) {
        accepts(&format!("{SHAPE}{source}"), expected);
    }

    #[track_caller]
    fn shape_rejects(source: &str, expected: &[&str]) {
        rejects(&format!("{SHAPE}{source}"), expected);
    }

    #[test]
    fn a_variant_is_built_in_the_form_it_declares() {
        shape_accepts("Shape::Dot", "Shape");
        shape_accepts("Shape::Circle(1)", "Shape");
        shape_accepts("Shape::Rect { w: 1, h: 2 }", "Shape");
        shape_rejects(
            "Shape::Circle(\"a\")",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        shape_rejects(
            "Shape::Circle(1, 2)",
            &["E0061 ‹Shape::Circle(1, 2)› `Shape::Circle` takes 1 argument, got 2"],
        );
        shape_rejects(
            "Shape::Rect { w: 1 }",
            &["E0063 ‹Shape::Rect› missing field `h`"],
        );
        shape_rejects(
            "Shape::Dot()",
            &["E0533 ‹Shape::Dot› `Shape::Dot` has no payload"],
        );
        shape_rejects(
            "Shape::Dot { w: 1 }",
            &["E0533 ‹Shape::Dot› `Shape::Dot` has no payload"],
        );
        shape_rejects(
            "Shape::Rect(1, 2)",
            &["E0533 ‹Shape::Rect› `Shape::Rect` has named fields"],
        );
        shape_rejects(
            "Shape::Circle { w: 1 }",
            &["E0533 ‹Shape::Circle› `Shape::Circle` has a payload in parentheses"],
        );
    }

    #[test]
    fn a_variant_must_exist() {
        shape_rejects(
            "Shape::Line",
            &["E0599 ‹Line› `Shape` has no variant `Line`"],
        );
        shape_rejects(
            "Shape::Line(1)",
            &["E0599 ‹Line› `Shape` has no variant `Line`"],
        );
        rejects("Nope::A", &["E0425 ‹Nope::A› unknown name `Nope::A`"]);
        rejects(
            "struct P {} P::new()",
            &["E0599 ‹P::new› `P` is a struct, so it has no variants"],
        );
    }

    #[test]
    fn a_variant_with_a_payload_is_no_function() {
        shape_rejects(
            "Shape::Rect",
            &["E0533 ‹Shape::Rect› `Shape::Rect` has named fields"],
        );
        assert_eq!(
            rendered("fn f(g: fn(i64) -> Option<i64>) {}\nf(Option::Some);\n"),
            r#"error[E0533]: `Option::Some` is not a value
 --> job.vzl:2:3
  |
2 | f(Option::Some);
  |   ^^^^^^^^^^^^ `Option::Some` has a payload in parentheses
  |
  = help: write `Option::Some(..)`, or `|a| Option::Some(a)` for a function
"#
        );
    }

    #[test]
    fn an_unqualified_variant_comes_with_its_full_name() {
        assert_eq!(
            rendered("let x = None;\n"),
            r#"error[E0425]: unknown name `None`
 --> job.vzl:1:9
  |
1 | let x = None;
  |         ^^^^ unknown name `None`
  |
  = help: write `Option::None`
"#
        );
    }

    #[test]
    fn a_generic_enum_takes_the_types_of_its_payload() {
        accepts("Option::Some(1)", "Option<i64>");
        accepts("[Option::None, Option::Some(1)]", "Vec<Option<i64>>");
        accepts(
            "let r: Result<i64, str> = Result::Ok(1); r",
            "Result<i64, str>",
        );
        accepts(
            "fn f(ok: bool) -> Result<i64, str> { if ok { Result::Ok(1) } else { Result::Err(\"no\") } } f(true)",
            "Result<i64, str>",
        );
        accepts(
            "let job: Option<fn() / {Print}> = Option::Some(|| ()); job",
            "Option<fn() -> () / {Print}>",
        );
        rejects(
            "let mut x = Option::None;",
            &["E0282 ‹Option::None› cannot tell what `T` is"],
        );
        accepts(
            "let mut x = Option::None; x = Option::Some(\"a\"); x",
            "Option<str>",
        );
    }

    #[test]
    fn a_variant_of_values_is_generic() {
        accepts(
            "let none = Option::None;
             let a: Option<i64> = none;
             let b: Option<str> = none;",
            "()",
        );
        accepts(
            "let id = Option::Some(|x| x);
             match id { Option::Some(f) => (f(1), 2), Option::None => (0, 0) }",
            "(i64, i64)",
        );
        accepts(
            "enum List<T> { Nil, Cons { head: T, tail: List<T> } }
             let ids = List::Cons { head: |x| x, tail: List::Nil };
             let a: List<fn(i64) -> i64> = ids;
             let b: List<fn(str) -> str> = ids;",
            "()",
        );
        rejects(
            "let xs = Option::Some([]);
             let a: Option<Vec<i64>> = xs;
             let b: Option<Vec<str>> = xs;",
            &["E0308 ‹xs› expected `Option<Vec<str>>`, found `Option<Vec<i64>>`"],
        );
        rejects(
            "fn make<T>() -> Option<T> { Option::None }
             let x = Option::Some(make());
             let a: Option<Option<i64>> = x;
             let b: Option<Option<str>> = x;",
            &["E0308 ‹x› expected `Option<Option<str>>`, found `Option<Option<i64>>`"],
        );
    }
}

mod nominal_equality {
    use super::*;

    #[test]
    fn structs_and_enums_of_comparable_parts_have_equality() {
        accepts("Option::Some(1) == Option::None", "bool");
        accepts(
            "struct P { x: i64, name: Option<(str, bool)> }
             P { x: 1, name: Option::None } != P { x: 2, name: Option::None }",
            "bool",
        );
        accepts(
            "enum List<T> { Nil, Cons(T, List<T>) } List::Cons(1, List::Nil) == List::Nil",
            "bool",
        );
        accepts(
            "struct Node { mut next: Option<Node> } |a: Node, b: Node| a == b",
            "fn(Node, Node) -> bool",
        );
        // No value of this type holds a `T`.
        accepts(
            "struct Tag<T> { id: i64 } |a: Tag<Vec<i64>>| a == a",
            "fn(Tag<Vec<i64>>) -> bool",
        );
        rejects(
            "Option::Some(1) == Option::Some(\"a\")",
            &["E0308 ‹Option::Some(\"a\")› expected `Option<i64>`, found `Option<str>`"],
        );
    }

    #[test]
    fn a_part_without_equality_takes_it_from_the_whole() {
        for (ty, part) in [
            ("Vec<i64>", "Vec<i64>"),
            ("Map<str, i64>", "Map<str, i64>"),
            ("fn(i64)", "fn(i64) -> ()"),
            ("Option<Vec<i64>>", "Vec<i64>"),
        ] {
            let source =
                format!("struct S {{ x: i64, part: {ty} }}\nfn f(a: S, b: S) -> bool {{ a == b }}");
            assert_eq!(
                rendered(&source).lines().last(),
                Some(&*format!(
                    "  = help: `S` contains `{part}`, which has no `==`"
                ))
            );
        }
        rejects(
            "|a: Option<Vec<i64>>| a == Option::None",
            &["E0369 ‹a› `==` does not take `Option<Vec<i64>>`"],
        );
        rejects(
            "fn f<T>(a: Option<T>) -> bool { a == a }",
            &["E0369 ‹a› `==` does not take `Option<T>`"],
        );
        rejects(
            "enum List<T> { Nil, Cons(T, List<T>) } |a: List<fn()>| a == a",
            &["E0369 ‹a› `==` does not take `List<fn() -> ()>`"],
        );
        rejects(
            "Option::Some(1) < Option::Some(2)",
            &["E0369 ‹Option::Some(1)› `<` does not take `Option<i64>`"],
        );
    }

    #[test]
    fn a_comparison_waits_until_the_parts_are_known() {
        accepts(
            "let f = |a, b| { let same = Option::Some(a) == b; a + 1; same }; f(1, Option::None)",
            "bool",
        );
        rejects(
            "Option::None == Option::None",
            &["E0282 ‹Option::None› cannot tell the type of this operand"],
        );
    }
}

mod nominal_matches {
    use super::*;

    const SHAPE: &str = "enum Shape { Dot, Circle(i64), Rect { w: i64, h: bool } } ";

    #[track_caller]
    fn on_shape(arms: &str, expected: &[&str]) {
        let source = format!("{SHAPE}fn f(s: Shape) -> i64 {{ match s {{ {arms} }} }}");
        match expected {
            [] => accepts(&source, "()"),
            expected => rejects(&source, expected),
        }
    }

    #[test]
    fn a_pattern_binds_the_parts() {
        on_shape(
            "Shape::Dot => 0, Shape::Circle(r) => r, Shape::Rect { w, h } => if h { w } else { 0 }",
            &[],
        );
        on_shape(
            "Shape::Rect { h: true, .. } => 1, Shape::Rect { w: size, h: _ } => size, _ => 0",
            &[],
        );
        accepts(
            "struct P<T> { x: T, y: str } match (P { x: 1, y: \"a\" }) { P { x, y } => (y, x) }",
            "(str, i64)",
        );
        accepts(
            "|o| match o { Option::Some(x) => x + 1, Option::None => 0 }",
            "fn(Option<i64>) -> i64",
        );
        on_shape(
            "Shape::Circle(\"a\") => 1, _ => 0",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        rejects(
            "match 1 { Option::Some(x) => x, _ => 0 }",
            &["E0308 ‹Option::Some(x)› expected `i64`, found `Option<_>`"],
        );
        rejects(
            "struct P { x: i64 } match (P { x: 1 }) { P { x: a } => a, P { x: a, x: b } => a }",
            &["E0025 ‹x› `x` is given twice"],
        );
    }

    #[test]
    fn a_pattern_has_the_form_of_its_variant() {
        on_shape(
            "Shape::Dot(x) => 1, _ => 0",
            &["E0532 ‹Shape::Dot(x)› `Shape::Dot` has no payload"],
        );
        on_shape(
            "Shape::Circle => 1, _ => 0",
            &["E0532 ‹Shape::Circle› `Shape::Circle` has a payload in parentheses"],
        );
        on_shape(
            "Shape::Rect(w, h) => w, _ => 0",
            &["E0532 ‹Shape::Rect(w, h)› `Shape::Rect` has named fields"],
        );
        on_shape(
            "Shape::Circle(a, b) => a, _ => 0",
            &["E0023 ‹Shape::Circle(a, b)› `Shape::Circle` holds 1 value, got 2"],
        );
        on_shape(
            "Shape::Line => 1, _ => 0",
            &["E0599 ‹Line› `Shape` has no variant `Line`"],
        );
        rejects(
            "match 1 { Nope::A => 1, Nope { x } => x, _ => 0 }",
            &[
                "E0425 ‹Nope::A› unknown name `Nope::A`",
                "E0412 ‹Nope› unknown type `Nope`",
            ],
        );
    }

    #[test]
    fn a_struct_pattern_names_every_field_or_says_that_it_does_not() {
        on_shape(
            "Shape::Rect { w } => w, _ => 0",
            &["E0027 ‹Shape::Rect { w }› missing field `h`"],
        );
        on_shape(
            "Shape::Rect { z, .. } => z, _ => 0",
            &["E0026 ‹z› `Shape::Rect` has no field `z`"],
        );
        assert_eq!(
            rendered("struct P { x: i64, y: i64 }\n|p| match p { P { x } => x }\n"),
            r#"error[E0027]: missing field `y`
 --> job.vzl:2:15
  |
2 | |p| match p { P { x } => x }
  |               ^^^^^^^ missing field `y`
  |
  = help: name it, or end the pattern with `..`
"#
        );
    }

    #[test]
    fn a_name_that_looks_like_a_variant_is_refused() {
        assert_eq!(
            rendered(
                "fn f(o: Option<i64>) -> i64 {\n    match o { None => 0, Option::Some(x) => x }\n}\n"
            ),
            r#"error[E0170]: `None` names a variant, but this pattern binds it
 --> job.vzl:2:15
  |
2 |     match o { None => 0, Option::Some(x) => x }
  |               ^^^^ this matches every value
  |
  = help: write `Option::None` to match the variant, or pick another name
"#
        );
        on_shape(
            "Shape::Circle(Dot) => 1, _ => 0",
            &["E0170 ‹Dot› this matches every value"],
        );
        // The type of the value picks the enum.
        assert_eq!(
            rendered("enum Mine { None, Other }\n|m: Mine| match m { None => 1, _ => 2 }")
                .lines()
                .last(),
            Some("  = help: write `Mine::None` to match the variant, or pick another name")
        );
    }

    #[test]
    fn a_match_covers_every_variant() {
        on_shape("Shape::Dot => 0, _ => 1", &[]);
        on_shape(
            "Shape::Dot => 0, Shape::Circle(1) => 1",
            &["E0004 ‹s› `Shape::Circle(_)` and `Shape::Rect { w: _, h: _ }` are not covered"],
        );
        on_shape(
            "Shape::Dot => 0, Shape::Circle(_) => 1, Shape::Rect { h: true, .. } => 2",
            &["E0004 ‹s› `Shape::Rect { w: _, h: false }` is not covered"],
        );
        on_shape(
            "Shape::Dot => 0, Shape::Circle(r) if r > 0 => 1, Shape::Rect { .. } => 2",
            &["E0004 ‹s› `Shape::Circle(_)` is not covered"],
        );
    }

    #[test]
    fn coverage_looks_into_nested_generic_enums() {
        let nested = |arms: &str| {
            format!(
                "fn f(r: Result<Option<Result<i64, str>>, Option<bool>>) -> i64 {{ match r {{ {arms} }} }}"
            )
        };
        accepts(
            &nested(
                "Result::Ok(Option::Some(Result::Ok(n))) => n,
                 Result::Ok(Option::Some(Result::Err(_))) => 1,
                 Result::Ok(Option::None) => 2,
                 Result::Err(Option::Some(true)) => 3,
                 Result::Err(Option::Some(false)) => 4,
                 Result::Err(Option::None) => 5",
            ),
            "()",
        );
        rejects(
            &nested(
                "Result::Ok(Option::Some(Result::Ok(n))) => n,
                 Result::Ok(Option::None) => 2,
                 Result::Err(Option::Some(true)) => 3,
                 Result::Err(Option::None) => 5",
            ),
            &[
                "E0004 ‹r› `Result::Ok(Option::Some(Result::Err(_)))` and `Result::Err(Option::Some(false))` are not covered",
            ],
        );
        accepts(
            "enum List<T> { Nil, Cons(T, List<T>) }
             fn f(l: List<Option<i64>>) -> i64 {
                 match l {
                     List::Nil => 0,
                     List::Cons(Option::Some(x), _) => x,
                     List::Cons(Option::None, List::Nil) => 1,
                     List::Cons(Option::None, List::Cons(_, rest)) => f(rest),
                 }
             }",
            "()",
        );
    }

    #[test]
    fn an_arm_below_its_variant_is_never_reached() {
        let source =
            "|o| match o { Option::Some(_) => 1, Option::Some(2) => 2, Option::None => 3 }";
        let checked = Repl::new().check(source).expect("a warning is no error");
        assert_eq!(
            summaries(&checked.warnings, source),
            ["W0001 ‹Option::Some(2)› the arms above match every value that this one does"]
        );
    }

    #[test]
    fn a_type_without_values_needs_no_arm() {
        accepts("enum Never {} fn f(n: Never) -> i64 { match n {} }", "()");
        accepts(
            "enum Never {} fn f(r: Result<i64, Never>) -> i64 { match r { Result::Ok(n) => n, Result::Err(e) => match e {} } }",
            "()",
        );
        accepts("enum Never {} |n: Never| match n {}", "fn(Never) -> _");
        rejects(
            "|o: Option<i64>| match o {}",
            &["E0004 ‹o› `Option::Some(_)` and `Option::None` are not covered"],
        );
        rejects("match 1 {}", &["E0004 ‹1› `_` is not covered"]);
        rejects("|x| match x {}", &["E0282 ‹x› the type must be known here"]);
    }
}

mod maps {
    use super::*;

    #[test]
    fn a_map_has_one_type_of_keys_and_one_of_values() {
        accepts("let m = Map::new(); m.insert(\"a\", 1); m", "Map<str, i64>");
        accepts("let m: Map<i64, str> = Map::new(); m", "Map<i64, str>");
        accepts(
            "|m: Map<str, i64>| (m.insert(\"a\", 1), m.get(\"a\"), m.remove(\"a\"))",
            "fn(Map<str, i64>) -> (Option<i64>, Option<i64>, Option<i64>)",
        );
        accepts(
            "|m: Map<bool, i64>| (m.contains_key(true), m.len(), m.keys())",
            "fn(Map<bool, i64>) -> (bool, i64, Vec<bool>)",
        );
        rejects(
            "let m = Map::new(); m.insert(\"a\", 1); m.insert(2, 1);",
            &["E0308 ‹2› expected `str`, found `i64`"],
        );
        rejects(
            "let m = Map::new(); m.insert(\"a\", 1); m.get(\"a\") + 1",
            &["E0369 ‹m.get(\"a\")› `+` does not take `Option<i64>`"],
        );
        rejects(
            "let m = Map::new();",
            &["E0282 ‹Map::new()› cannot tell the types of the keys and the values"],
        );
        rejects(
            "|m: Map<str, i64>| m.push(1)",
            &["E0599 ‹push› `Map<str, i64>` has no method `push`"],
        );
        rejects(
            "|m: Map<str, i64>| m[\"a\"]",
            &["E0608 ‹m› `Map<str, i64>` has no index"],
        );
    }

    #[test]
    fn a_key_is_a_bool_an_integer_or_a_string() {
        rejects(
            "fn f(m: Map<f64, i64>) {}",
            &["E0277 ‹f64› `f64` cannot be the key of a `Map`"],
        );
        rejects(
            "struct Index<K> { places: Map<K, i64> }",
            &["E0277 ‹K› `K` cannot be the key of a `Map`"],
        );
        rejects(
            "let m = Map::new(); m.insert((1, 2), 3);",
            &["E0277 ‹Map::new()› `(i64, i64)` cannot be the key of a `Map`"],
        );
        rejects(
            "fn f<T>(x: T) { let m = Map::new(); m.insert(x, 1); }",
            &["E0277 ‹Map::new()› `T` cannot be the key of a `Map`"],
        );
        rejects(
            "let m: Map<f64, i64> = Map::new();",
            &["E0277 ‹f64› `f64` cannot be the key of a `Map`"],
        );
    }

    /// A generic function could be used with keys that a map does not take.
    #[test]
    fn a_key_is_not_generic() {
        rejects(
            "let one = |k| { let m = Map::new(); m.insert(k, 1); m }; one(1); one(\"a\");",
            &["E0308 ‹\"a\"› expected `i64`, found `str`"],
        );
        accepts(
            "let new = || Map::new();
             let a: Map<str, i64> = new();
             let b: Map<str, bool> = new();",
            "()",
        );
        rejects(
            "let m = Map::new(); let a: Map<str, i64> = m; let b: Map<str, bool> = m;",
            &["E0308 ‹m› expected `Map<str, bool>`, found `Map<str, i64>`"],
        );
    }

    #[test]
    fn a_new_map_is_a_call() {
        rejects(
            "Map::new(1)",
            &["E0061 ‹Map::new(1)› `Map::new` takes 0 arguments, got 1"],
        );
        rejects("Map::new", &["E0533 ‹Map::new› `Map::new` is not a value"]);
        rejects("Map::of()", &["E0425 ‹Map::of› unknown name `Map::of`"]);
    }
}

mod fibers {
    use super::*;

    const EFFECTS: &str = "effect Get() -> i64; host effect Ask(question: str) -> i64;
        host effect Send(to: str) -> ();\n";

    #[track_caller]
    fn fiber_accepts(source: &str, expected: &str) {
        accepts(&format!("{EFFECTS}{source}"), expected);
    }

    #[track_caller]
    fn fiber_rejects(source: &str, expected: &[&str]) {
        rejects(&format!("{EFFECTS}{source}"), expected);
    }

    /// The host effects that the host must grant, and the place of each.
    #[track_caller]
    fn needs(source: &str) -> Vec<String> {
        let source = format!("{EFFECTS}{source}");
        let mut repl = Repl::new();
        let checked = repl
            .check(&source)
            .unwrap_or_else(|diagnostics| panic!("{:#?}", summaries(&diagnostics, &source)));
        let names = Names {
            declarations: checked.session.declarations(),
            strings: &repl.strings,
        };
        checked
            .host_uses
            .iter()
            .map(|used| format!("{} ‹{}›", names.of(&used.effect), used.span.text(&source)))
            .collect()
    }

    #[test]
    fn a_fork_makes_a_fiber_of_what_the_function_returns() {
        fiber_accepts("perform Fork!(|| 1)", "Fiber<i64> / {Fork}");
        fiber_accepts(
            "perform ForkWith!(|| \"a\", ForkOptions { fuel: Option::Some(5) })",
            "Fiber<str> / {ForkWith}",
        );
        fiber_accepts(
            "let f = perform Fork!(|| (1, true)); perform Join!(f)",
            "Result<(i64, bool), Fault> / {Fork, Join}",
        );
        fiber_accepts(
            "match perform Join!(perform Fork!(|| 1)) { Result::Ok(n) => n, Result::Err(_) => 0 }",
            "i64 / {Fork, Join}",
        );
        fiber_accepts("perform Fork!(|| { while true {} })", "Fiber<!> / {Fork}");
        fiber_accepts(
            "perform Fork!(|| perform Fork!(|| 1))",
            "Fiber<Fiber<i64>> / {Fork}",
        );
    }

    #[test]
    fn each_fork_and_join_has_its_own_type() {
        fiber_accepts(
            "fn f() -> (Fiber<i64>, Fiber<str>) / {Fork} {
                 (perform Fork!(|| 1), perform Fork!(|| \"a\"))
             }
             f()",
            "(Fiber<i64>, Fiber<str>) / {Fork}",
        );
        fiber_accepts(
            "let start = |x| perform Fork!(|| x); (start(1), start(\"a\"))",
            "(Fiber<i64>, Fiber<str>) / {Fork}",
        );
        fiber_accepts(
            "fn wait<T>(f: Fiber<T>, other: T) -> T / {Join} {
                 match perform Join!(f) { Result::Ok(x) => x, Result::Err(_) => other }
             }
             wait(perform Fork!(|| true), false)",
            "bool / {Fork, Join}",
        );
    }

    #[test]
    fn a_fiber_is_a_value() {
        fiber_accepts(
            "struct Job { name: str, run: Fiber<i64> }
             let jobs = [Job { name: \"a\", run: perform Fork!(|| 1) }];
             jobs.push(Job { name: \"b\", run: perform Fork!(|| 2) });
             let first = perform Join!(jobs[0].run);
             perform Join!(jobs[0].run)",
            "Result<i64, Fault> / {Fork, Join}",
        );
        fiber_accepts(
            "let waiting: Map<str, Fiber<i64>> = Map::new();
             waiting.insert(\"a\", perform Fork!(|| 1));
             waiting.get(\"a\")",
            "Option<Fiber<i64>> / {Fork}",
        );
        fiber_rejects(
            "perform Fork!(|| 1) == perform Fork!(|| 1)",
            &["E0369 ‹perform Fork!(|| 1)› `==` does not take `Fiber<i64>`"],
        );
        fiber_rejects(
            "let m: Map<Fiber<i64>, i64> = Map::new();",
            &["E0277 ‹Fiber<i64>› `Fiber<i64>` cannot be the key of a `Map`"],
        );
        fiber_rejects(
            "host effect Give(f: Fiber<i64>) -> ();",
            &["E0204 ‹Fiber<i64>› only the program can use a `Fiber<i64>`"],
        );
        fiber_rejects(
            "fn f(x: Fiber) {}",
            &["E0107 ‹Fiber› `Fiber` takes 1 type argument, got 0"],
        );
    }

    #[test]
    fn the_arguments_of_a_fork_and_a_join_are_checked() {
        fiber_rejects(
            "perform Fork!()",
            &["E0061 ‹perform Fork!()› `Fork!` takes 1 argument, got 0"],
        );
        fiber_rejects(
            "perform Fork!(1)",
            &["E0308 ‹1› expected `fn() -> _ / _`, found `i64`"],
        );
        fiber_rejects(
            "perform Fork!(|x: i64| x)",
            &["E0308 ‹|x: i64| x› expected `fn() -> _ / _`, found `fn(i64) -> i64`"],
        );
        fiber_rejects(
            "perform ForkWith!(|| 1, 5)",
            &["E0308 ‹5› expected `ForkOptions`, found `i64`"],
        );
        fiber_rejects(
            "perform Join!(1)",
            &["E0308 ‹1› expected `Fiber<_>`, found `i64`"],
        );
        fiber_rejects(
            "let f = perform Fork!(|| 1); let r: Result<str, Fault> = perform Join!(f);",
            &["E0308 ‹perform Join!(f)› expected `Result<str, Fault>`, found `Result<i64, Fault>`"],
        );
        fiber_rejects(
            "fn f() -> Fiber<i64> { perform Fork!(|| 1) }",
            &["E0401 ‹perform Fork!(|| 1)› `f` does not declare `Fork`"],
        );
    }

    #[test]
    fn a_fiber_handles_the_effects_of_the_program_itself() {
        fiber_accepts(
            "perform Fork!(|| handle { perform Get!() } with { Get!(resume) -> resume(1) })",
            "Fiber<i64> / {Fork}",
        );
        fiber_rejects(
            "perform Fork!(|| perform Get!())",
            &["E0411 ‹perform Get!()› the fiber performs `Get`, and nothing in it handles it"],
        );
        // The fiber starts outside of every `handle`.
        fiber_rejects(
            "handle { perform Fork!(|| 1 + perform Get!()) } with { Get!(resume) -> resume(1) }",
            &["E0411 ‹perform Get!()› the fiber performs `Get`, and nothing in it handles it"],
        );
        fiber_rejects(
            "fn get() -> i64 / {Get, Print} { perform Get!() }
             handle { perform Fork!(get) } with { Get!(resume) -> resume(1) };
             perform ForkWith!(|| { handle { get() } with { Ask!(_, k) -> k(1) } }, ForkOptions { fuel: Option::None })",
            &[
                "E0411 ‹Fork› the fiber performs `Get`, and nothing in it handles it",
                "E0411 ‹get()› the fiber performs `Get`, and nothing in it handles it",
            ],
        );
    }

    #[test]
    fn what_a_fiber_performs_can_be_known_later() {
        fiber_accepts(
            "let run = |f| perform Fork!(f);
             run(|| perform Print!(1));
             run(|| ())",
            "Fiber<()> / {Fork}",
        );
        fiber_rejects(
            "let run = |f| perform Fork!(f);
             run(|| 1);
             run(|| perform Get!())",
            &["E0411 ‹Fork› the fiber performs `Get`, and nothing in it handles it"],
        );
        // The `handle` allows `Get`, but that does not make `f` perform it.
        fiber_accepts(
            "let run = |f| {
                 let fiber = perform Fork!(f);
                 handle { f() } with { Get!(resume) -> resume(1) }
             };
             run(|| 1)",
            "i64 / {Fork}",
        );
        fiber_rejects(
            "let run = |f| {
                 let fiber = perform Fork!(f);
                 handle { f() } with { Get!(resume) -> resume(1) }
             };
             run(|| perform Get!())",
            &[
                "E0411 ‹Fork› the fiber performs `Get`, and nothing in it handles it",
                "E0411 ‹run(|| perform Get!())› this performs `Get`, and nothing handles it",
            ],
        );
    }

    #[test]
    fn a_fiber_cannot_have_a_row_parameter() {
        fiber_rejects(
            "fn start<effect E>(f: fn() -> i64 / E) -> Fiber<i64> / {Fork} { perform Fork!(f) }",
            &["E0411 ‹Fork› the fiber performs `..E`, which may need a `handle`"],
        );
        fiber_rejects(
            "fn start<effect E>(f: fn() -> i64 / {Print, ..E}) -> Fiber<i64> / {Fork} {
                 perform Fork!(|| f() + 1)
             }",
            &["E0411 ‹f()› the fiber performs `..E`, which may need a `handle`"],
        );
        fiber_accepts(
            "fn start(f: fn() -> i64 / {Print, Ask}) -> Fiber<i64> / {Fork} { perform Fork!(f) }
             start(|| 1)",
            "Fiber<i64> / {Fork}",
        );
    }

    #[test]
    fn a_program_needs_the_host_effects_of_its_fibers_too() {
        assert_eq!(needs("1"), [""; 0]);
        assert_eq!(
            needs("perform Send!(\"a\"); perform Ask!(\"b\"); perform Ask!(\"c\")"),
            ["Send ‹perform Send!(\"a\")›", "Ask ‹perform Ask!(\"b\")›"]
        );
        assert_eq!(
            needs("perform Fork!(|| { perform Print!(1); perform Ask!(\"a\") })"),
            ["Ask ‹perform Ask!(\"a\")›"]
        );
        // A `handle` around the `Fork` does not answer the fiber.
        assert_eq!(
            needs(
                "handle { perform Fork!(|| perform Ask!(\"a\")); perform Ask!(\"b\") } with {
                     Ask!(_, resume) -> resume(1)
                 }"
            ),
            ["Ask ‹perform Ask!(\"a\")›"]
        );
        // Nothing calls `idle`, but it can fork a fiber that asks.
        assert_eq!(
            needs(
                "fn ask() -> i64 / {Ask} { perform Ask!(\"a\") }
                 fn idle() -> Fiber<i64> / {Fork} { perform Fork!(ask) }"
            ),
            ["Ask ‹Fork›"]
        );
        assert_eq!(
            needs("fn ask() -> i64 / {Ask} { perform Ask!(\"a\") }"),
            [""; 0]
        );
        assert_eq!(
            needs("fn ask() -> i64 / {Ask} { perform Ask!(\"a\") } ask()"),
            ["Ask ‹ask()›"]
        );
    }

    #[test]
    fn mistakes_in_a_fork_are_explained() {
        assert_eq!(
            rendered(
                "effect Get() -> i64;\nhandle {\n    perform Fork!(|| perform Get!())\n} with { Get!(resume) -> resume(1) }"
            ),
            "\
error[E0411]: a fiber cannot perform `Get`
 --> job.vzl:3:22
  |
3 |     perform Fork!(|| perform Get!())
  |             ----     ^^^^^^^^^^^^^^ the fiber performs `Get`, and nothing in it handles it
  |             |
  |             the fiber starts here
  |
  = help: a `handle` around the `Fork` does not count, so write the `handle` inside of the function
"
        );
        assert_eq!(
            rendered(
                "fn start<effect E>(f: fn() -> i64 / E) -> Fiber<i64> / {Fork} {\n    perform Fork!(f)\n}"
            ),
            "\
error[E0411]: a fiber cannot perform `..E`
 --> job.vzl:2:13
  |
2 |     perform Fork!(f)
  |             ^^^^ the fiber performs `..E`, which may need a `handle`
  |
  = help: write the effects out, as in `fn() -> i64 / {Print}`
"
        );
    }
}
