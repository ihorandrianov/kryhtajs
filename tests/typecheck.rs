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
    fn a_name_is_declared_once_in_a_scope() {
        rejects(
            "let x = 1; let x = 2;",
            &["E0428 ‹x› `x` is already declared in this block"],
        );
        rejects(
            "fn f() {} let f = 1;",
            &["E0428 ‹f› `f` is already declared in this block"],
        );
        rejects(
            "fn f() {} fn f() {}",
            &["E0428 ‹f› `f` is already declared in this block"],
        );
        accepts("let x = 1; { let x = \"a\"; x }", "str");
        accepts("fn f(x: i64) -> str { let x = \"a\"; x } f(1)", "str");
        accepts("let _ = 1; let _ = \"a\";", "()");
    }

    /// The machine looks a captured name up when the closure runs. The later
    /// `x` would then stand in for the one that the closure was checked with.
    #[test]
    fn a_closure_cannot_capture_a_name_that_its_block_declares_later() {
        rejects(
            "let x = 1; { let g = || x + 1; let x = \"a\"; g() }",
            &["E0402 ‹x› this block declares `x` later"],
        );
        rejects(
            "let x = 1; { let x = || x; }",
            &["E0402 ‹x› this block declares `x` later"],
        );
        rejects(
            "let x = 1; { fn g() -> i64 { x } let x = \"a\"; g() }",
            &["E0402 ‹x› this block declares `x` later"],
        );
        // Read at once, the name still means the outer variable.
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
        accepts("perform Snapshot!(\"key\")", "str / {Snapshot}");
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
    fn a_row_cannot_contain_itself() {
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
        rejects(
            &format!("{traced} |g| {{ traced(g); swept(g); }}"),
            &["E0282 ‹swept(g)› cannot tell this `Gc` from the effects of a parameter"],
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
    fn a_global_is_declared_once_across_programs() {
        let mut repl = Repl::new();
        repl.accepts("let x = 1; let g = || x;", "()");
        repl.rejects(
            "let x = \"a\";",
            &["E0428 ‹x› an earlier program already declares `x`"],
        );
        repl.accepts("g() + { let x = 2; x }", "i64");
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
    fn every_expression_of_an_accepted_program_has_a_known_type() {
        let source = "let xs = []; let f = |x| { xs.push(x); xs.len() }; f(1)";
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

mod unsupported {
    use super::*;

    #[track_caller]
    fn assert_unsupported(source: &str, marked: &[&str]) {
        let Err(diagnostics) = Repl::new().check(source) else {
            panic!("{source}: accepted");
        };
        let found: Vec<_> = diagnostics
            .iter()
            .map(|diagnostic| {
                assert_eq!(
                    diagnostic.code.to_string(),
                    "E0658",
                    "{source}: {diagnostic:?}"
                );
                assert!(
                    diagnostic
                        .message
                        .ends_with("not supported by the checker yet"),
                    "{}",
                    diagnostic.message
                );
                diagnostic.primary.span.text(source)
            })
            .collect();
        assert_eq!(found, marked, "{source}");
    }

    #[test]
    fn what_the_checker_cannot_check_is_never_accepted() {
        assert_unsupported("struct P { x: i64 }", &["P"]);
        assert_unsupported("enum E { A, B }", &["E"]);
        assert_unsupported("effect Ask() -> i64;", &["Ask"]);
        assert_unsupported("host effect Ask() -> i64;", &["Ask"]);
        assert_unsupported("let o = { a: 1 };", &["{ a: 1 }"]);
        assert_unsupported(
            "handle { 1 } with { A!(k) -> k(1) }",
            &["handle { 1 } with { A!(k) -> k(1) }"],
        );
        assert_unsupported(
            "let h = handler { A!(k) -> k(1) };",
            &["handler { A!(k) -> k(1) }"],
        );
        assert_unsupported("perform Fork!(|| 1);", &["perform Fork!(|| 1)"]);
        assert_unsupported("fn f(x: Map<str, i64>) {}", &["Map<str, i64>"]);
        assert_unsupported("fn f(x: Fiber<i64>) {}", &["Fiber<i64>"]);
        assert_unsupported("match 1 { {a} => a, _ => 1 }", &["{a}"]);
        assert_unsupported("|x| x.y", &["y"]);
        assert_unsupported("|x| { x.y = 1; }", &["y"]);
    }

    #[test]
    fn an_unsupported_declaration_is_reported_once() {
        assert_unsupported(
            "struct P { x: i64 }
             effect Ask() -> i64;
             fn f(p: P) -> i64 / {Ask} { p.x + perform Ask!() }
             f(P { x: 1 })",
            &["P", "Ask"],
        );
        assert_unsupported(
            "let o = { a: 1 }; o.a + o.b; o.f(1); o[\"a\"]; match o { {a} => a }",
            &["{ a: 1 }"],
        );
    }
}
