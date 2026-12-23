//! No program text may overflow the stack or make the checker take exponential
//! time or memory.
//!
//! Each program runs on a thread with the stack of a test thread, so an overflow
//! ends the whole test. The same tests pass in a release build.

use std::thread;

use vuzol::parser::{MAX_NESTING, Parser};
use vuzol::string_pool::StringPool;
use vuzol::typecheck::Session;
use vuzol::typecheck::diagnostics::{Code, Diagnostic};
use vuzol::typecheck::unify::{MAX_TYPE_DEPTH, MAX_TYPE_SIZE};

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

    fn is_too_large(&self) -> bool {
        matches!(self, Answer::Rejected(diagnostics)
            if diagnostics.iter().any(|diagnostic| diagnostic.code == Code::TooLarge))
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

/// The levels that need the most stack, with something in the innermost one that
/// needs more of it.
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
        // As many elements as the search for missing values takes, and more.
        let elements = |count: usize| {
            let elements = "1, ".repeat(count);
            format!("match [1] {{ [{elements}] => 1, _ => 2 }}")
        };
        let deep_value = format!(
            "{{ let a = 1; {}a == a }}",
            "let a = (a,); ".repeat(MAX_TYPE_DEPTH - 1)
        );
        for inside in [elements(190), elements(210), deep_value] {
            for around in [deepest - 3, deepest / 2] {
                let nest = nested(around, open, &inside, close);
                let answer = check(format!("{DECLARATIONS}{nest}"));
                assert!(!answer.is_too_deep(), "{open}: {}", answer.describe());
            }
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

/// `text` for each number below `count`, with `#` as that number and `$` as the
/// next one.
fn numbered(count: usize, text: &str) -> String {
    (0..count)
        .map(|index| {
            text.replace('#', &index.to_string())
                .replace('$', &(index + 1).to_string())
        })
        .collect()
}

/// `Wide0<T>` contains `Wide1<(T, T)>`, and so on.
fn doubling_structs(count: usize) -> String {
    let structs = numbered(count, "struct Wide#<T> { x: Wide$<(T, T)> }\n");
    format!("{structs}struct Wide{count}<T> {{ x: T }}\n")
}

/// A `match` on whether `holes + 1` pigeons fit into `holes` holes. They never
/// do, but there is no short way to see that from its arms.
fn pigeons(holes: usize) -> String {
    let columns = holes * (holes + 1);
    let arm = |wanted: &dyn Fn(usize) -> Option<bool>| {
        let cells: Vec<String> = (0..columns)
            .map(|column| wanted(column).map_or("_".to_string(), |value| value.to_string()))
            .collect();
        format!("    ({}) => 1,\n", cells.join(", "))
    };
    let mut arms = String::new();
    for pigeon in 0..=holes {
        arms += &arm(&|column| (column / holes == pigeon).then_some(false));
    }
    for hole in 0..holes {
        for first in 0..=holes {
            for second in first + 1..=holes {
                arms += &arm(&|column| {
                    let pigeon = column / holes;
                    let is_pair = pigeon == first || pigeon == second;
                    (column % holes == hole && is_pair).then_some(true)
                });
            }
        }
    }
    let subject = vec!["true"; columns].join(", ");
    format!("match ({subject}) {{\n{arms}}}")
}

/// Programs whose types or matches grow much faster than their text.
fn growing_programs() -> Vec<(&'static str, String)> {
    let twice = "fn two<T>(x: T) -> (T, T) { (x, x) }\n";
    let names = |letter: &str, count: usize| -> Vec<String> {
        (0..count).map(|index| format!("{letter}{index}")).collect()
    };
    let pairs = |letter: &str| -> Vec<String> {
        (1..60)
            .map(|index| format!("({letter}{index}, {letter}{index})"))
            .collect()
    };
    let params = [names("p", 60), names("q", 60)].concat().join(", ");
    vec![
        (
            "a tuple of two tuples",
            format!("let a = 1; {}", "let a = (a, a); ".repeat(60)),
        ),
        (
            "a tuple in a tuple",
            format!("let a = 1; {}", "let a = (a,); ".repeat(5_000)),
        ),
        (
            "calls inside of each other",
            format!("{twice}{}", nested(60, "two(", "1", ")")),
        ),
        (
            "closures that call the one before twice",
            format!(
                "let f0 = |x| (x, x); {}",
                numbered(60, "let f$ = |x| f#(f#(x)); ")
            ),
        ),
        ("a function that takes itself", {
            format!("{DECLARATIONS}id{}", "(id)".repeat(60))
        }),
        (
            "parameters that are known only later",
            format!(
                "|{}| {{ {} }}",
                names("p", 61).join(", "),
                numbered(60, "[p#, (p$, p$)]; ")
            ),
        ),
        (
            "two types that grow while they are compared",
            format!(
                "|{params}| [({}, {}, p0), ({}, {}, q0)]",
                names("p", 59).join(", "),
                names("q", 59).join(", "),
                pairs("p").join(", "),
                pairs("q").join(", "),
            ),
        ),
        (
            "fields of fields",
            format!(
                "{}fn f(a: Wide0<i64>) {{ a{}; }}",
                doubling_structs(60),
                ".x".repeat(60)
            ),
        ),
        (
            "`==` on fields of fields",
            format!(
                "{}fn f(a: Wide0<i64>) -> bool {{ a == a }}",
                doubling_structs(60)
            ),
        ),
        (
            "`==` on many different types",
            format!(
                "{}struct Fork60<T> {{ x: T }}\nfn f(a: Fork0<i64>) -> bool {{ a == a }}",
                numbered(
                    60,
                    "struct Fork#<T> { l: Fork$<(T, i64)>, r: Fork$<(i64, T)> }\n"
                )
            ),
        ),
        (
            "a function with many parameters",
            format!("fn f({}) {{ }}", numbered(5_000, "p#: i64, ")),
        ),
        ("a written type", {
            format!("fn f(a: ({})) {{ }}", "i64, ".repeat(5_000))
        }),
        ("a match without a short proof", pigeons(12)),
        (
            "a pattern with many elements",
            format!("match [1] {{ [{}] => 1, _ => 2 }}", "1, ".repeat(5_000)),
        ),
    ]
}

#[test]
fn types_that_grow_too_fast_are_reported() {
    let mut wrong = vec![];
    for (name, source) in growing_programs() {
        let answer = check(source);
        if !answer.is_too_large() {
            wrong.push(format!("{name}: {}", answer.describe()));
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

#[test]
fn a_program_that_is_too_large_is_reported_once() {
    for (name, source) in growing_programs() {
        if let Answer::Rejected(diagnostics) = check(source) {
            let count = diagnostics.iter().filter(|it| it.code == Code::TooLarge);
            assert_eq!(count.count(), 1, "{name}");
        }
    }
}

#[test]
fn a_type_can_be_as_large_as_the_limit() {
    let tuple = |count: usize| format!("let a = ({});", "1, ".repeat(count));
    let deep = |depth: usize| format!("let a = 1; {}", "let a = (a,); ".repeat(depth));
    // The tuple itself and the `i64` inside count too.
    assert!(matches!(check(tuple(MAX_TYPE_SIZE - 1)), Answer::Accepted));
    assert!(check(tuple(MAX_TYPE_SIZE)).is_too_large());
    assert!(matches!(check(deep(MAX_TYPE_DEPTH - 1)), Answer::Accepted));
    assert!(check(deep(MAX_TYPE_DEPTH)).is_too_large());
}

#[test]
fn long_programs_are_fine() {
    let last = "struct Last { x: i64 }\n";
    let chain = numbered(20_000, "struct Link# { x: Option<Link$> }\n");
    for (name, source) in [
        ("bindings", "let a = 1; ".repeat(20_000)),
        // One handler catches both, so the row has the effect once.
        (
            "the same effect in each type",
            format!(
                "effect A() -> ();\nfn more<effect E>(f: fn() -> () / E) -> fn() -> () / {{A, ..E}} {{ f }}
let f = || (); {}",
                "let f = more(f); ".repeat(2_000)
            ),
        ),
        ("generic bindings", "let f = |x| x; ".repeat(2_000)),
        ("elements", format!("[{}]", "1, ".repeat(50_000))),
        (
            "a chain of structs",
            format!(
                "{chain}struct Link20000 {{ x: i64 }}\n{last}host effect Send(x: Link0) -> ();"
            ),
        ),
        (
            "arms",
            format!("match 1 {{ {} _ => 1 }}", numbered(2_000, "# => 1, ")),
        ),
        (
            "ignored elements",
            format!("match [1] {{ [{}] => 1, _ => 2 }}", "_, ".repeat(5_000)),
        ),
    ] {
        let answer = check(source);
        assert!(
            matches!(answer, Answer::Accepted),
            "{name}: {}",
            answer.describe()
        );
    }
}
