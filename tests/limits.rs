//! No program text may overflow the stack or make the checker take exponential
//! time or memory.
//!
//! Each program runs on a thread with the stack of a test thread, so an overflow
//! ends the whole test. The same tests pass in a release build.

use std::thread;

use vuzol::parser::{MAX_NESTING, Parser};
use vuzol::string_pool::StringPool;
use vuzol::typecheck::Session;
use vuzol::typecheck::diagnostics::Diagnostic;

/// The stack of a Rust thread, unless the program asks for more.
const STACK: usize = 2 * 1024 * 1024;

enum Answer {
    Accepted,
    /// The text of a syntax error.
    Syntax(String),
    Rejected(Vec<Diagnostic>),
}

impl Answer {
    fn is_too_deep(&self) -> bool {
        matches!(self, Answer::Syntax(text) if text.contains("nested deeper than"))
    }

    fn describe(&self) -> String {
        match self {
            Answer::Accepted => "accepted".to_string(),
            Answer::Syntax(text) => text.clone(),
            Answer::Rejected(diagnostics) => {
                let first = &diagnostics[0];
                let text: String = first.message.chars().take(200).collect();
                format!("{}: {text}", first.code)
            }
        }
    }
}

fn check(source: String) -> Answer {
    let checked = thread::Builder::new()
        .stack_size(STACK)
        .spawn(move || {
            let mut strings = StringPool::new();
            let session = Session::new(&mut strings);
            let parsed = Parser::with_strings(&source, strings).and_then(Parser::parse_program);
            match parsed {
                Err(error) => Answer::Syntax(error.to_string()),
                Ok(program) => match session.check(&program) {
                    Ok(_) => Answer::Accepted,
                    Err(diagnostics) => Answer::Rejected(diagnostics),
                },
            }
        })
        .expect("a new thread");
    checked.join().expect("the checker does not panic")
}

/// `open` and `close` each `depth` times around `inside`.
fn nested(depth: usize, open: &str, inside: &str, close: &str) -> String {
    format!("{}{inside}{}", open.repeat(depth), close.repeat(depth))
}

const DECLARATIONS: &str = "enum Tree { Leaf, Node(Tree), Named { at: Tree } }
effect Get() -> i64; effect Fail() -> !;
fn id<T>(x: T) -> T { x }
fn never() -> ! / {Fail} { perform Fail!() }
";

/// Every way in which a program can nest: the text around, what is repeated
/// before the inside, the inside, and what is repeated after it.
const NESTS: [(&str, &str, &str, &str, &str); 51] = [
    ("", "(", "1", ")", ""),
    ("", "!", "true", "", ""),
    ("", "- ", "1", "", ""),
    ("", "[", "1", "]", ""),
    ("", "(", "1", ",)", ""),
    ("", "(1, ", "1", ")", ""),
    ("", "{", "1", "}", ""),
    ("", "{ let x = ", "1", "; x }", ""),
    ("", "{ ", "1;", " }", ""),
    ("", "id(", "1", ")", ""),
    ("", "Option::Some(", "1", ")", ""),
    ("", "Tree::Named { at: ", "Tree::Leaf", " }", ""),
    ("", "[1][", "0", "]", ""),
    ("", "1 + (", "1", ")", ""),
    ("", "true && (", "true", ")", ""),
    ("", "1 == 1 && (", "true", ")", ""),
    ("", "|| ", "1", "", ""),
    ("", "|x: i64| -> i64 { ", "1", " }", ""),
    ("", "(|| ", "1", ")()", ""),
    ("", "if true { ", "1", " } else { 2 }", ""),
    ("", "if ", "true", " { true } else { false }", ""),
    ("", "if false { 1 } else ", "{ 2 }", "", ""),
    ("", "while true { ", "", " }", ""),
    ("", "while ", "true", " { }", ""),
    ("", "for x in 0..1 { ", "", " }", ""),
    ("", "for x in 0..(", "1", ") { }", ""),
    ("", "match 1 { _ => ", "1", " }", ""),
    ("", "match ", "1", " { x => x }", ""),
    ("", "match 1 { x if ", "true", " => true, _ => false }", ""),
    ("|| ", "return ", "1", "", ""),
    ("", "perform Print!(", "1", ")", ""),
    ("", "handle { ", "1", " } with { Get!(k) -> k(1) }", ""),
    ("", "handle { 1 } with { Get!(k) -> ", "1", " }", ""),
    (
        "",
        "handle { 1 } with { return(x) -> ",
        "1",
        ", Get!(k) -> k(1) }",
        "",
    ),
    ("", "handle { 1 } with ", "handler { Get!(k) -> 1 }", "", ""),
    ("let mut a = (); ", "a = ", "()", "", ""),
    ("fn f() { ", "fn f() { ", "", " }", " }"),
    ("fn f() { ", "let x = || { ", "", " };", " }"),
    ("let f: ", "Vec<", "i64", ">", " = 1;"),
    ("let f: ", "(", "i64", ")", " = 1;"),
    ("let f: ", "(", "i64", ",)", " = 1;"),
    ("let f: ", "fn(", "i64", ")", " = 1;"),
    ("let f: ", "fn() -> ", "i64", "", " = 1;"),
    ("let f: ", "Map<i64, ", "i64", ">", " = 1;"),
    ("let f: ", "Handler<i64, ", "i64", ", {Get}, {}>", " = 1;"),
    ("struct Deep { x: ", "Option<", "i64", ">", " }"),
    ("match 1 { ", "(", "x", ")", " => 1 }"),
    ("match 1 { ", "(", "x", ",)", " => 1 }"),
    ("match [] { ", "[", "x", "]", " => 1 }"),
    (
        "match Tree::Leaf { ",
        "Tree::Node(",
        "x",
        ")",
        " => 1, _ => 2 }",
    ),
    (
        "match Tree::Leaf { ",
        "Tree::Named { at: ",
        "x",
        " }",
        " => 1, _ => 2 }",
    ),
];

/// What makes a tree deep although the text does not nest.
const CHAINS: [(&str, &str); 4] = [
    ("let f = || 1; f", "()"),
    ("let xs = [1]; xs", "[0]"),
    ("let p = 1; p", ".x"),
    ("1", " as i64"),
];

#[test]
fn deep_nesting_is_a_syntax_error() {
    let limit = MAX_NESTING as usize;
    let mut wrong = vec![];
    for (before, open, inside, close, after) in NESTS {
        for depth in [limit / 8, limit / 3, limit, limit + 1, 100 * limit] {
            let nest = nested(depth, open, inside, close);
            let answer = check(format!("{DECLARATIONS}{before}{nest}{after}"));
            // A level can count for more than one, but not for many.
            let fits = match depth {
                _ if depth > limit => answer.is_too_deep(),
                _ if depth <= limit / 8 => !matches!(answer, Answer::Syntax(_)),
                _ => true,
            };
            if !fits {
                wrong.push(format!("`{open}` {depth} times: {}", answer.describe()));
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_long_chain_of_calls_is_a_syntax_error() {
    let limit = MAX_NESTING as usize;
    for (start, link) in CHAINS {
        for (length, too_deep) in [(limit / 2, false), (limit + 1, true), (500 * limit, true)] {
            let answer = check(format!("{DECLARATIONS}{start}{}", link.repeat(length)));
            assert_eq!(
                answer.is_too_deep(),
                too_deep,
                "`{link}` {length} times: {}",
                answer.describe()
            );
        }
    }
    // Chains inside of each other, each of them short enough.
    let mut chain = "1".to_string();
    for _ in 0..20 {
        chain = format!("({chain}){}", " as i64".repeat(limit / 10));
    }
    assert!(check(format!("{DECLARATIONS}{chain}")).is_too_deep());
}

/// The levels that need the most stack, with a deep type or pattern in the
/// innermost one.
#[test]
fn the_deepest_programs_fit_on_the_stack() {
    let limit = MAX_NESTING as usize;
    let wide = [
        ("let x = || { ", " };", "let y"),
        ("handle { 1 } with { Get!(k) -> ", " }", "|y"),
        ("(|| ", ")()", "|y"),
        ("id(", ")", "|y"),
    ];
    let deep_types = [
        ("Vec<", ">"),
        ("fn() -> (", ")"),
        ("Handler<i64, ", ", {Get}, {}>"),
    ];
    for (open, close, name) in wide {
        // The deepest that the parser takes.
        let deepest = (1..=limit)
            .rev()
            .find(|depth| !check(nested(*depth, open, "1", close)).is_too_deep())
            .expect("one level is fine");
        for (type_open, type_close) in deep_types {
            for around in [deepest, deepest / 2] {
                for levels in [limit / 2, limit - 1] {
                    let ty = nested(levels, type_open, "i64", type_close);
                    let inside = match name {
                        "let y" => format!("let y: {ty} = 1;"),
                        _ => format!("|y: {ty}| 1"),
                    };
                    let nest = nested(around, open, &inside, close);
                    check(format!("{DECLARATIONS}{nest}"));
                }
            }
        }
        for around in [deepest, deepest / 2] {
            let pattern = nested(limit / 2, "Tree::Node(", "z", ")");
            let inside = format!("match Tree::Leaf {{ {pattern} => 1, _ => 2 }}");
            check(format!(
                "{DECLARATIONS}{}",
                nested(around, open, &inside, close)
            ));
        }
    }
}

#[test]
fn a_long_chain_of_operators_is_fine() {
    for (operand, operator) in [
        ("1", " + "),
        ("1.5", " * "),
        ("\"a\"", " + "),
        ("true", " && "),
        ("true", " || "),
        ("true", " == "),
    ] {
        let source = vec![operand; 50_000].join(operator);
        let answer = check(source);
        assert!(
            matches!(answer, Answer::Accepted),
            "`{operator}`: {}",
            answer.describe()
        );
    }
    let source = format!("|x, y| x{}", " + y".repeat(10_000));
    assert!(matches!(check(source), Answer::Rejected(_)));
}
