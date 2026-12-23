//! The guards of the machine itself.
//!
//! The checker refuses every program here, so no program reaches these guards.
//! A crafted snapshot can put the machine in the same states, so each program
//! also runs unchecked.

use crate::error::JSError;
use crate::host::RunOutcome;
use crate::runtime::Runtime;

/// Each program can use these.
const TYPES: &str = "
    struct Point { x: i64, y: i64 }
    struct Counter { name: str, mut count: i64 }
    enum Shape { Dot, Circle(i64), Line(i64, i64), Rect { w: i64, h: i64 } }
";

/// Under each program is what the checker says about its first mistake, and then
/// the fault or the value that the machine ends with.
const CASES: &str = r#"
# Names
nobody
    checker: unknown name `nobody`
    machine: unknown name `nobody`
fn leak() { ghost = 5; } leak()
    checker: unknown name `ghost`
    machine: cannot assign to undeclared name `ghost`
Math::flor(1.5)
    checker: unknown name `Math::flor`
    machine: unknown path `Math::flor`

# Operators
1 + true
    checker: expected `i64`, found `bool`
    machine: cannot add i64 and boolean
"6" - 1
    checker: `-` does not take `str`
    machine: `-` takes two i64 or two f64, got string and i64
2 * "3"
    checker: expected `i64`, found `str`
    machine: `*` takes two i64 or two f64, got i64 and string
true / 1
    checker: `/` does not take `bool`
    machine: `/` takes two i64 or two f64, got boolean and i64
-"1"
    checker: `-` does not take `str`
    machine: `-` takes a number, got string
1 == "1"
    checker: expected `i64`, found `str`
    machine: cannot compare i64 with string
1 == 1.0
    checker: expected `i64`, found `f64`
    machine: cannot compare i64 with f64
2 != 2.5
    checker: expected `i64`, found `f64`
    machine: cannot compare i64 with f64
true && 1
    checker: expected `bool`, found `i64`
    machine: `&&` takes booleans, got i64
1 && true
    checker: expected `bool`, found `i64`
    machine: `&&` takes booleans, got i64
false || "x"
    checker: expected `bool`, found `str`
    machine: `||` takes booleans, got string
"a" + 1
    checker: expected `str`, found `i64`
    machine: cannot add string and i64
!0
    checker: expected `bool`, found `i64`
    machine: `!` takes a boolean, got i64
1 + "a"
    checker: expected `i64`, found `str`
    machine: cannot add i64 and string
!""
    checker: expected `bool`, found `str`
    machine: `!` takes a boolean, got string
Shape::Dot == Option::None
    checker: expected `Shape`, found `Option<_>`
    machine: cannot compare `Shape` with `Option`
"7" as i64
    checker: `as i64` does not take `str`
    machine: `as i64` takes a number, got string
true as f64
    checker: `as f64` does not take `bool`
    machine: `as f64` takes a number, got boolean
(1, 2) == (1, 2, 3)
    checker: expected `(i64, i64)`, found `(i64, i64, i64)`
    machine: cannot compare a tuple of 2 with a tuple of 3
[1] == [1]
    checker: `==` does not take `Vec<i64>`
    machine: cannot compare array with array
Math::floor == Math::floor
    checker: `==` does not take `fn(f64) -> f64`
    machine: cannot compare function with function
effect A() -> i64; let h = handler { A!(k) -> k(1) }; h == h
    checker: `==` does not take `Handler<_, _, {A}, _>`
    machine: cannot compare handler with handler
Map::new() == Map::new()
    checker: `==` does not take `Map<_, _>`
    machine: cannot compare map with map
(1, [1]) == (2, [1])
    checker: `==` does not take `(i64, Vec<i64>)`
    machine: cannot compare array with array
Option::Some([1]) == Option::Some([1])
    checker: `==` does not take `Option<Vec<i64>>`
    machine: cannot compare array with array

# Conditions and loops
if 1 { 2; }
    checker: expected `bool`, found `i64`
    machine: condition must be a boolean, got i64
if "" { 2; }
    checker: expected `bool`, found `str`
    machine: condition must be a boolean, got string
for i in 0..2.0 {}
    checker: expected `i64`, found `f64`
    machine: a range counts over i64, got f64
for i in "a"..2 {}
    checker: expected `i64`, found `str`
    machine: a range counts over i64, got string
for x in 5 {}
    checker: expected `Vec<_>`, found `i64`
    machine: `for` walks an array, got i64
for x in Map::new() {}
    checker: expected `Vec<_>`, found `Map<_, _>`
    machine: `for` walks an array, got map

# Fields, indexes and methods
fn f() { 1; } f.x = 1
    checker: `fn() -> ()` has no field `x`
    machine: function has no field `x`
let a = [1]; a.foo = 2
    checker: `Vec<i64>` has no field `foo`
    machine: array has no field `foo`
let g = || 1; g["y"] = 2
    checker: `fn() -> i64` has no index
    machine: cannot index function
let a = [1, 2]; a.length = 0
    checker: `Vec<i64>` has no field `length`
    machine: array has no field `length`
let a = [9, 8]; a["length"]
    checker: expected `i64`, found `str`
    machine: array index must be an i64, got string
let a = [1, 2]; a["x"] = 1
    checker: expected `i64`, found `str`
    machine: array index must be an i64, got string
let a = [9, 8]; a[0.5]
    checker: expected `i64`, found `f64`
    machine: array index must be an i64, got f64
struct S { a: i64 } let s = S { a: 1 }; s["a"]
    checker: `S` has no index
    machine: cannot index struct
let m = Map::new(); m[1]
    checker: cannot tell the types of the keys and the values
    machine: cannot index map
struct S { a: i64 } let s = S { a: 1 }; s.b
    checker: `S` has no field `b`
    machine: `S` has no field `b`
Map::new().insert(1.0, 1)
    checker: `f64` cannot be the key of a `Map`
    machine: the key of a map is a bool, an i64 or a str, got f64
Map::new
    checker: `Map::new` is not a value
    machine: `Map::new` is written `Map::new()`
Map::new().get((1, 2))
    checker: cannot tell the types of the keys and the values
    machine: the key of a map is a bool, an i64 or a str, got tuple
Map::new().contains_key(())
    checker: cannot tell the types of the keys and the values
    machine: the key of a map is a bool, an i64 or a str, got unit
Map::from()
    checker: unknown name `Map::from`
    machine: unknown path `Map::from`
Map::new().push(1)
    checker: cannot tell the types of the keys and the values
    machine: map has no method `push`
[1].insert(1, 2)
    checker: `Vec<i64>` has no method `insert`
    machine: array has no method `insert`
struct S { a: i64 } let s = S { a: 1 }; s.f(1)
    checker: `S` has no field `f`
    machine: `S` has no field `f`
[1].pop()
    checker: `Vec<i64>` has no method `pop`
    machine: array has no method `pop`
struct S { a: i64 } let s = S { a: 1 }; s.a(1)
    checker: `i64` is not a function
    machine: TypeError: not a function
struct Ops { n: i64 } Ops { n: 1 }.f(1)
    checker: `Ops` has no field `f`
    machine: `Ops` has no field `f`
let c = Counter { name: "a", count: 1 }; c.name = "b";
    checker: the field `name` is not mutable
    machine: the field `name` of `Counter` is not `mut`
struct Ops { n: i64 } Ops { n: 1 }.n(1)
    checker: `i64` is not a function
    machine: TypeError: not a function
"a".push("b")
    checker: `str` has no method `push`
    machine: string has no method `push`
[1].push()
    checker: `push` takes 1 argument, got 0
    machine: `push` takes 1 argument, got 0

# Calls
fn add(a: i64, b: i64) -> i64 { a + b } add(1)
    checker: `add` takes 2 arguments, got 1
    machine: `add` takes 2 arguments, got 1
let pick = |a, b| a; pick(1, 2, 3)
    checker: `pick` takes 2 arguments, got 3
    machine: function takes 2 arguments, got 3
Math::floor("3")
    checker: expected `f64`, found `str`
    machine: `Math::floor` takes f64 arguments, got string
Math::max(1.0, "2")
    checker: expected `f64`, found `str`
    machine: `Math::max` takes f64 arguments, got string
Math::abs(true)
    checker: expected `f64`, found `bool`
    machine: `Math::abs` takes f64 arguments, got boolean

# Patterns
match 1 { x if x => 1, _ => 2 }
    checker: expected `bool`, found `i64`
    machine: condition must be a boolean, got i64
match 1 { x if false => 1, 1 if x_is_unused() => 2 }
    checker: `_` is not covered
    machine: unknown name `x_is_unused`
match 1 { x if false => 1 }
    checker: `_` is not covered
    machine: no match arm matched i64
match [1, 2] { [a, b] if false => 0, _ => a }
    checker: unknown name `a`
    machine: unknown name `a`
match 5 { 1 => "one" }
    checker: `_` is not covered
    machine: no match arm matched i64
match "a" { "b" => 1 }
    checker: `_` is not covered
    machine: no match arm matched string
(match 1 { "1" => "text", 1 => "number" }) == "number"
    checker: expected `i64`, found `str`
    value: true
let r = match 1 { () => "unit", _ => "other" }; r == "other"
    checker: expected `i64`, found `()`
    value: true
match (Point { x: 1, y: 2 }) { Pt { .. } => 1 }
    checker: unknown type `Pt`
    machine: unknown type `Pt`
match (Point { x: 1, y: 2 }) { Point { x } => x }
    checker: missing field `y`
    machine: `Point` needs its field `y`
match (Point { x: 1, y: 2 }) { Point { x, x: 1, .. } => x }
    checker: `x` is given twice
    machine: the field `x` is given twice
match Shape::Dot { Shape::Oval => 1 }
    checker: `Shape` has no variant `Oval`
    machine: `Shape` has no variant `Oval`
match Shape::Dot { Shape::Circle => 1 }
    checker: `Shape::Circle` has a payload in parentheses
    machine: `Shape::Circle` is written `Shape::Circle(..)`
match Shape::Dot { Shape::Dot { .. } => 1 }
    checker: `Shape::Dot` has no payload
    machine: `Shape::Dot` holds no values
match 1 { 1.0 => 10, 1 => 20 }
    checker: expected `i64`, found `f64`
    value: 20
match 1.0 { 1 => 10, 1.0 => 20 }
    checker: expected `f64`, found `i64`
    value: 20
match 1.0 { 1 => 10, _ => 30 }
    checker: expected `f64`, found `i64`
    value: 30

# Structs and enums
Pt { x: 1 }
    checker: unknown type `Pt`
    machine: unknown type `Pt`
Point { x: 1 }
    checker: missing field `y`
    machine: `Point` needs its field `y`
Point {}
    checker: missing fields `x` and `y`
    machine: `Point` needs its field `x`
Point { x: 1, x: 2, y: 3 }
    checker: `x` is given twice
    machine: the field `x` is given twice
Shape { x: 1 }
    checker: `Shape` is an enum, not a struct
    machine: `Shape` is an enum, name one of its variants
Point::Origin { x: 1 }
    checker: `Point` is a struct, so it has no variants
    machine: `Point` is a struct and has no variants
Shape::Oval
    checker: `Shape` has no variant `Oval`
    machine: `Shape` has no variant `Oval`
Shape::Oval(1)
    checker: `Shape` has no variant `Oval`
    machine: `Shape` has no variant `Oval`
Shape::Circle
    checker: `Shape::Circle` has a payload in parentheses
    machine: `Shape::Circle` is written `Shape::Circle(..)`
Shape::Dot()
    checker: `Shape::Dot` has no payload
    machine: `Shape::Dot` holds no values
Shape::Dot {}
    checker: `Shape::Dot` has no payload
    machine: `Shape::Dot` holds no values
Point::Dot
    checker: `Point` is a struct, so it has no variants
    machine: `Point` is a struct and has no variants
Nothing::Dot
    checker: unknown name `Nothing::Dot`
    machine: unknown path `Nothing::Dot`

# Effects and handlers
host effect Ask(value: i64) -> i64; perform Ask!(|x| x)
    checker: expected `i64`, found `fn(_) -> _`
    machine: host boundary: cannot convert code (function/handler/continuation) to a host value
effect Nope(x: i64) -> (); perform Nope!(1)
    checker: this performs `Nope`, and nothing handles it
    machine: effect 'Nope' is not handled and not granted
effect A() -> i64; fn f() -> i64 { handle { return 1; } with { A!(k) -> k(2) } } f(); perform A!()
    checker: this would leave the `handle`
    machine: effect 'A' is not handled and not granted
effect A() -> i64; while true { handle { break; } with { A!(k) -> k(2) } } perform A!()
    checker: this would leave the `handle`
    machine: effect 'A' is not handled and not granted
effect A() -> i64; for i in 0..3 { handle { continue; } with { A!(k) -> k(2) } } perform A!()
    checker: this would leave the `handle`
    machine: effect 'A' is not handled and not granted
effect A() -> i64; match perform Join!(perform Fork!(|| handle { return 7; } with { A!(k) -> k(1) })) { Result::Ok(v) => v, Result::Err(_) => -1 }
    checker: this would leave the `handle`
    value: 7
fn f() -> i64 { handle { return 1; } with { return(x) -> 50 } } f()
    checker: this would leave the `handle`
    value: 1
struct Pair { a: i64, b: i64 } fn sum(a: i64, b: i64, c: i64) -> i64 { a + b + c } fn f() -> i64 { handle { sum(1, return 5, 3); 0 } with { return(v) -> 9 } } f() * 10 + 1
    checker: this would leave the `handle`
    value: 51
perform Nope!()
    checker: unknown effect `Nope`
    machine: unknown effect `Nope`
effect A(x: i64) -> i64; perform A!()
    checker: `A!` takes 1 argument, got 0
    machine: `A!` takes 1 argument, got 0
handle { perform Nope!() } with { Nope!(resume) -> resume(1) }
    checker: unknown effect `Nope`
    machine: unknown effect `Nope`
effect A() -> i64; handle { perform A!(1) } with { A!(x, resume) -> x }
    checker: `A!` takes 0 arguments, got 1
    machine: `A!` takes 0 arguments, got 1
effect A(x: i64) -> i64; handle { perform A!(1) } with { A!(resume) -> resume(1) }
    checker: a clause for `A` takes 2 parameters, got 1
    machine: `A!` handler takes 0 arguments, got 1
effect Fail(x: i64) -> !; handle { perform Fail!(1) } with { Fail!(x, resume) -> x }
    checker: a clause for `Fail` takes 1 parameter, got 2
    machine: `Fail!` handler takes 2 arguments, got 1
host effect Ask(question: str) -> str; perform Ask!()
    checker: `Ask!` takes 1 argument, got 0
    machine: `Ask!` takes 1 argument, got 0
effect Ask(a: i64, b: i64) -> i64; handle { perform Ask!(1, 2) } with { Ask!(x, resume) -> resume(x) }
    checker: a clause for `Ask` takes 3 parameters, got 2
    machine: `Ask!` handler takes 1 argument, got 2
effect Ask() -> i64; handle { perform Ask!() } with { Ask!(x, resume) -> resume(x) }
    checker: a clause for `Ask` takes 1 parameter, got 2
    machine: `Ask!` handler takes 1 argument, got 0
effect Stop() -> i64; handle { perform Stop!() } with { Stop!() -> 0 }
    checker: a clause for `Stop` takes 1 parameter, got 0
    machine: `Stop!` handler has no resume parameter
effect Ask() -> i64; handle { perform Ask!() } with { Ask!(resume) -> resume() }
    checker: `resume` takes 1 argument, got 0
    machine: continuation takes 1 argument, got 0
effect Ask() -> i64; handle { perform Ask!() } with { Ask!(resume) -> resume(1, 2) }
    checker: `resume` takes 1 argument, got 2
    machine: continuation takes 1 argument, got 2
perform Snapshot!(42)
    checker: expected `str`, found `i64`
    machine: TypeError: Snapshot: expected storage key string
host effect Ask(pair: (i64, i64)) -> i64; perform Ask!((1, Math::floor))
    checker: expected `i64`, found `fn(f64) -> f64`
    machine: host boundary: cannot convert code (function/handler/continuation) to a host value
effect Save() -> (); struct Saved { mut resume: Option<fn(()) -> ()> } let saved = Saved { resume: Option::None }; while true { handle { perform Save!(); break } with { Save!(resume) -> { saved.resume = Option::Some(resume); } } break; } match saved.resume { Option::Some(resume) => resume(()), Option::None => () }
    checker: this would leave the `handle`
    machine: `break` ran after its loop had ended

# Fibers
perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some("lots") })
    checker: expected `i64`, found `str`
    machine: ForkWith: `fuel` must be an `Option` of an i64 that is not negative
perform Fork!()
    checker: `Fork!` takes 1 argument, got 0
    machine: `Fork!` takes 1 argument, got 0
perform Fork!(1)
    checker: expected `fn() -> _ / _`, found `i64`
    machine: Fork: expected function
perform ForkWith!(|| 1)
    checker: `ForkWith!` takes 2 arguments, got 1
    machine: `ForkWith!` takes 2 arguments, got 1
perform ForkWith!(1, ForkOptions { fuel: Option::None })
    checker: expected `fn() -> _ / _`, found `i64`
    machine: ForkWith: expected function
perform ForkWith!(|| 1, 5)
    checker: expected `ForkOptions`, found `i64`
    machine: ForkWith: the options must be a `ForkOptions`, got i64
struct Other { fuel: i64 } perform ForkWith!(|| 1, Other { fuel: 5 })
    checker: expected `ForkOptions`, found `Other`
    machine: ForkWith: the options must be a `ForkOptions`, got Other
perform ForkWith!(|| 1, ForkOptions { fuel: 5 })
    checker: expected `Option<i64>`, found `i64`
    machine: ForkWith: `fuel` must be an `Option` of an i64 that is not negative
perform Fork!(|x| x)
    checker: expected `fn() -> _ / _`, found `fn(_) -> _`
    machine: function takes 1 argument, got 0
perform ForkWith!(|| 1, ForkOptions { fuel: Option::Some(5000.0) })
    checker: expected `i64`, found `f64`
    machine: ForkWith: `fuel` must be an `Option` of an i64 that is not negative
perform Join!(1.0)
    checker: expected `Fiber<_>`, found `f64`
    machine: TypeError: Join: expected fiber id
"#;

fn runtime() -> Runtime {
    let mut runtime = Runtime::new();
    runtime.grant("Ask").unwrap();
    runtime
}

fn checker(source: &str) -> String {
    match runtime().eval_hosted(source) {
        Err(JSError::Rejected(rejection)) => rejection.diagnostics()[0].primary.text.clone(),
        other => panic!("{source}: expected a rejection, got {other:?}"),
    }
}

fn machine(source: &str) -> String {
    let mut runtime = runtime();
    match runtime.eval_unchecked(source) {
        Err(fault) => format!("machine: {fault}"),
        Ok(RunOutcome::Done(value)) => format!("value: {}", runtime.interpreter.to_source(value)),
        Ok(other) => panic!("{source}: {other:?}"),
    }
}

#[test]
fn the_machine_has_its_own_guards() {
    let mut lines = CASES.lines().peekable();
    while let Some(program) = lines.next() {
        if program.is_empty() || program.starts_with('#') {
            continue;
        }
        let source = format!("{TYPES}{program}");
        let found = [
            format!("    checker: {}", checker(&source)),
            format!("    {}", machine(&source)),
        ];
        let expected = [lines.next(), lines.next()].map(Option::unwrap_or_default);
        assert_eq!(found, expected, "{program}");
    }
}

/// A `Fiber` is an `i64` in the machine.
#[test]
fn a_fiber_id_past_u32_names_no_fiber() {
    // Both truncate to fiber 1, which is the forked child.
    for id in [1 + (1_i64 << 32), 1 - (1_i64 << 32)] {
        let source = format!("perform Fork!(|| 7); perform Join!({id})");
        let fate = machine(&source);
        assert!(fate.contains("was joined before"), "{id}: {fate}");
    }
}
