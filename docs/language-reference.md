# Vuzol Language Reference

Status: implementation reference for Vuzol `0.1`. This document describes
the behavior of the current interpreter; it is not yet a frozen compatibility
specification.

Vuzol is a compact language for durable workflows. Blocks, functions,
closures, and `match` are written as in Rust. Its defining features are
algebraic effects, cooperative fibers, serializable execution state,
deterministic replay, and host-controlled capabilities.

Vuzol code should orchestrate decisions, concurrency, external effects, and
recovery. Networking, databases, AI inference, and heavy computation belong in
the embedding host.

A source file ends in `.vzl` by convention. The CLI runs a file with any
name.

`vuzol --check file.vzl` checks types, `mut`, and effects without running the
program. It prints each mistake to stderr and exits with 1, or exits with 0 if
there is none. A normal run does not check first and finds a mistake only when
it gets there. See [Types](#types).

## First program

```vuzol
fn factorial(n: i64) -> i64 {
    match n {
        0 => 1,
        1 => 1,
        x => x * factorial(x - 1),
    }
}

perform Print!("6! =", factorial(6));
factorial(6)
```

A program is a block without its braces, so its value is the value of its last
expression. The CLI prints that value unless it is `()`, the unit value.

## Source text

Identifiers are ASCII letters, digits, and `_`; the first character cannot be
a digit. Both line and block comments are supported:

```vuzol
// A line comment
let answer = 40 + 2;

/* A block comment */
answer
```

These words are reserved: `as`, `break`, `continue`, `effect`, `else`, `enum`,
`false`, `fn`, `for`, `handle`, `handler`, `if`, `in`, `let`, `match`, `mut`,
`perform`, `return`, `struct`, `true`, `while`, `with`. The words `const`, `do`,
`function`, `null`, `this`, `throw`, `try`, `typeof`, `undefined`, and `var`
mean nothing in Vuzol, and each is a syntax error.

A number literal is decimal. `1` is an `i64`, a signed 64-bit integer.
`1.0`, `1e16`, and `2.5e-3` are `f64`, a 64-bit float. A float literal has a
fraction, an exponent, or both, and the point needs a digit on both sides, so
`1.` and `.5` are syntax errors. A literal outside the range of its type is a
syntax error too. The smallest `i64` is written `-9223372036854775808`.

A string is written in double quotes on one line. Escape sequences are not
decoded yet: backslashes remain part of the stored string. `\"` keeps the
string going, and the backslash stays in the text.

A list in source holds at most 65535 entries. That covers call and `perform`
arguments, parameters, array, tuple, and struct literals, their patterns,
match arms, and handler clauses. A longer list is a syntax error that names
the limit. Every list takes a trailing comma.

A syntax error gives the line and the column of the token that does not fit.
Columns count characters and start at 1.

## Values

The value kinds are:

- unit, written `()`
- booleans
- `i64`, a signed 64-bit integer
- `f64`, a 64-bit IEEE 754 float
- strings
- tuples
- arrays
- maps
- structs
- enums
- functions
- handlers
- continuations, which effect clauses receive

No value is truthy or falsy. A condition must be `true` or `false`, and any
other value faults the fiber. For example, `if 1 {}` faults with
`condition must be a boolean, got i64`. Operators never convert a value to
another kind.

`i64` and `f64` are separate kinds, and a number never changes kind by
itself. `1 + 1.0` faults with `cannot add i64 and f64`, and `1 == 1.0` faults
with `cannot compare i64 with f64`. A cast converts explicitly, as in
`1 as f64 + 1.0`. An array index, a range bound, fuel, and a `Join!`
fiber id must be an `i64`, so `scores[2.0]` faults.

`()` is the only unit value. A block without a last expression, `return`
without a value, a loop, `Print!`, and `Gc!` produce it. Nothing produces `()`
to stand for a missing value. Reading an index out of range faults, and
`Option::None` stands for a value that may be absent.

## Blocks and statements

A block is an expression. It runs its statements in order, and its value is
its last expression when no `;` follows it. Otherwise the value is `()`:

```vuzol
let area = {
    let width = 6;
    let height = 7;
    width * height
};
let nothing = { area; };

area == 42 && nothing == ()
```

The body of a function, of a closure, and of a `handle` is a block with the
same rule. So is the whole program: `1 + 1` has the value `2`, and `1 + 1;`
has the value `()`.

A statement ends with `;`. A statement that is an `if`, `match`, `while`,
`for`, `handle`, or a plain block needs none, and neither does a function
declaration. Such a statement ends at its closing brace, so a line after it
that starts with `-` or `(` is a new statement. Only a `.` goes on with the
expression. To use one of these as the left operand of a statement, put it in
parentheses, as in `(match n { 0 => 1, _ => 2 }) + 3`. Anywhere else, such as
after `let x =`, no parentheses are needed.

## Bindings and scope

```vuzol
let mut total = 1;
total = total + 1;

let named: i64 = 40;

{
    let local = 2;
    total = total + local;
}

total + named
```

- `let` creates a binding and requires an initializer, so `let x;` is a
  syntax error. It binds one name.
- `let mut` marks a binding that the program assigns to. Only `vuzol --check`
  reports an assignment to a binding without `mut`. A run accepts it. Do not
  rely on that.
- The type after the name is optional.
- A second `let` of a name shadows the first one for the statements after it.
  Closures made before it keep the binding they saw.
- Function declarations that follow each other form a run and see each other,
  so they can call each other in any order. `struct`, `enum` and `effect`
  declarations between them do not end the run. A function sees what was bound
  before its run, and nothing before the run sees the function.
- Blocks create lexical scopes, and closures capture their surrounding
  environment.
- Resuming a handler twice runs the rest of its body twice. Each run has its
  own variables, except for those bound before the `perform`, which both share.
- Assignment updates the nearest enclosing binding. Assigning to a name with
  no binding faults the fiber with `cannot assign to undeclared name`.
- Reading a name with no binding faults the fiber with `unknown name`.
- Later evaluations in the same runtime, such as REPL lines, run in the scope
  that the top level of the earlier ones left. They can shadow its names too.

## Tuples

A tuple groups a fixed number of values. `(1, "a")` is a pair, `(1,)` is a
tuple of one, and `(1)` is just `1`. `()` is the unit value.

```vuzol
fn divide(a: i64, b: i64) -> (i64, i64) {
    (a / b, a % b)
}

match divide(17, 5) {
    (quotient, rest) => quotient == 3 && rest == 2,
}
```

A tuple cannot change. A pattern reads its elements; `pair.0` is a syntax
error. `==` compares two tuples element by element, with the rules that `==`
has for each element, and tuples of different lengths fault.

## Arrays

```vuzol
let scores = [81, 82, 0];
scores[2] = 75;
scores.push(90);

scores[1] + scores.len()
```

An array index must be an `i64` from `0` to the length minus one, for a read
and for a write. Anything else faults, as in
`index 5 is out of range for an array of length 3`.

Arrays and strings have methods:

- `xs.push(value)` adds one element at the end of an array and returns `()`.
- `xs.len()` counts the elements of an array.
- `s.len()` counts the characters of a string.

A call to any other method faults, as in
`` array has no method `pop` ``. A method is not a field, so `xs.len`
without the parentheses faults.

Two names can refer to one array, and a change through one of them shows
through the other. `==` does not compare arrays.

## Structs

`struct` declares a type with named fields:

```vuzol
struct Route {
    name: str,
    distance: i64,
    mut selected: bool,
}

let name = "Borealis";
let route = Route { name, distance: 23, selected: false };
route.selected = true;

route.selected && route.distance == 23
```

A struct literal writes the name of the struct and gives every field exactly
once, in any order. A field alone, as `name` above, takes the value of the
variable with that name. There is no `..base`.

Fields are read with `value.field`. Only a field that is declared `mut` can be
assigned, as in `route.selected = true`. That does not need a `let mut`,
because the assignment changes the struct and not the binding. Two names can
refer to one struct, and a change through one of them shows through the other.
`value.field(..)` calls the function in a field.

A type can use itself and other types of the program, before or after their
declaration. It can have type parameters, as in `struct Pair<A, B>`. All
declarations stand at the top level of a program.

A name is declared once in the life of a runtime, across evaluations. `i64`,
`f64`, `bool`, `str`, `Vec`, `Map`, `Fiber`, `Handler`, `Math`, and the
types that every program has cannot be declared again.

## Enums

`enum` declares a type with several variants. A variant holds nothing, values
in a row, or named fields:

```vuzol
enum Shape {
    Dot,
    Circle(i64),
    Rect { width: i64, height: i64 },
}

fn area(shape: Shape) -> i64 {
    match shape {
        Shape::Dot => 0,
        Shape::Circle(radius) => 3 * radius * radius,
        Shape::Rect { width, height } => width * height,
    }
}

area(Shape::Circle(2)) + area(Shape::Rect { width: 5, height: 6 })
```

A variant is always written with its enum, as in `Shape::Dot`. What it holds
cannot be assigned. A variant is not a function value. To pass one, write a
closure, as in `|radius| Shape::Circle(radius)`.

Every program has these types:

```vuzol,no_run
enum Option<T> { Some(T), None }
enum Result<T, E> { Ok(T), Err(E) }
enum SnapshotState { Saved, Restored }
enum Fault {
    OutOfFuel,
    OutOfMemory,
    IndexOutOfBounds,
    DivisionByZero,
    Overflow,
    InvalidCast,
    NoMatch,
    HostError(str),
    Internal(str),
}
struct ForkOptions { fuel: Option<i64> }
```

## Maps

A map holds values under keys:

```vuzol
let stock = Map::new();
stock.insert("bolts", 40);
stock.insert("nuts", 25);
stock.insert("bolts", 41);

let bolts = match stock.get("bolts") {
    Option::Some(count) => count,
    Option::None => 0,
};

bolts + stock.len()
```

A key is a `bool`, an `i64`, or a `str`. Any other key faults. The methods are:

- `m.insert(key, value)` puts `value` under `key`. It returns `Option::Some`
  of the value that the key had before, or `Option::None`.
- `m.get(key)` returns `Option::Some` of the value, or `Option::None`.
- `m.remove(key)` takes the key out and returns what `get` would have.
- `m.contains_key(key)` returns a boolean.
- `m.len()` counts the keys.
- `m.keys()` returns the keys in a new array.

A map keeps the order in which its keys came. A new value for a key leaves it
in its place, and a key that was removed and comes back is the last one. There
is no `m[key]`. `==` does not compare maps.

## Functions

`fn` declares a function with a name. A closure is a function value: its
parameters stand between bars, and its body is one expression.

```vuzol
fn make_counter(start: i64) -> fn() -> i64 {
    let mut value = start;
    || {
        value = value + 1;
        value
    }
}

let square = |x: i64| x * x;
let halve = |x: i64| -> i64 { x / 2 };
let counter = make_counter(10);

counter() + square(4) + halve(6)
```

The body of a function is a block, and so is the body of a closure that
declares its return type. A function returns the value of its body, so
`fn f() { 5; }` returns `()`. `return value` leaves the function early, and
`return` alone returns `()`.

A function can declare any number of parameters, and a call must pass exactly
that many arguments. Too few or too many arguments fault the fiber, and the
message names the function and both counts. For example, `make_counter()`
faults with `` `make_counter` takes 1 argument, got 0 ``. A closure appears as
`function` in the message.

Parameter names must be distinct, so `fn f(a, a) {}` is a syntax error. The
one exception is `_`, which marks a parameter the body ignores and may repeat,
as in `|_, _| 1`. Reading `_` is a syntax error.

Functions capture their lexical environment. A function can call itself by its
name. A closure has no name of its own.

`||` is a closure without parameters where an expression starts, and the
logical OR operator after an operand, so `a || b` and `f(|| b)` both read as
they look.

## Control flow

```vuzol
fn sign(n: i64) -> str {
    if n > 0 {
        "positive"
    } else if n < 0 {
        "negative"
    } else {
        "zero"
    }
}

let mut countdown = 3;
while countdown > 0 {
    countdown = countdown - 1;
}

let mut sum = 0;
for i in 1..5 {
    if i == 3 { continue; }
    sum = sum + i;
}
for item in [10, 20] {
    sum = sum + item;
}

sign(-4) == "negative" && countdown == 0 && sum == 37
```

- `if` is an expression with the value of the block it runs. Without `else`,
  a false condition gives `()`.
- `while` runs its block as long as its condition is `true`.
- `for x in xs` walks an array. It visits the elements that the array had when
  the loop started.
- `for i in a..b` counts from `a` up to `b`, without `b` itself. Both bounds
  are evaluated once and must be `i64`. When `a` is not less than `b`, the
  body does not run. A range is not a value, so it appears only here.
- Each turn of a `for` binds a new variable, so a closure that captures it
  keeps the value of its own turn.
- A loop has the value `()`.

Every condition must be a boolean.

In the head of an `if`, `while`, `match`, or `for`, a name followed by a brace
is not a struct literal, so `if ready { .. }` reads `ready` as the condition.
To use a struct literal there, put it in parentheses.

`return`, `break`, and `continue` are expressions. They can stand anywhere a
value can, and they leave the unfinished work around them behind:

```vuzol
fn first_even(numbers: Vec<i64>) -> i64 {
    for n in numbers {
        let even = if n % 2 == 0 { n } else { continue };
        return even;
    }
    -1
}

first_even([3, 5, 8, 10])
```

`break` and `continue` act on the innermost loop of the function they are
written in. Outside of a loop they are syntax errors.

## Operators

Operators, from lower to higher precedence:

| Group | Operators |
|---|---|
| Assignment | `=` |
| Logical OR | `||` |
| Logical AND | `&&` |
| Equality | `==`, `!=` |
| Comparison | `<`, `<=`, `>`, `>=` |
| Additive | `+`, `-` |
| Multiplicative | `*`, `/`, `%` |
| Cast | `as` |
| Prefix | `-`, `!` |
| Access and call | `.`, `[]`, `()` |

The binary operators group to the left. A cast binds looser than a sign, so
`-1 as f64` is `-1.0`. The left side of an assignment is a variable, a
field, or an index. An assignment has the value `()`.

Operators never convert their operands. An operand of the wrong kind faults
the fiber, and the message names the operator or the kinds involved:

- `!` takes a boolean. `&&` and `||` take booleans and return a boolean. They
  short-circuit, so `false && x` and `true || x` do not evaluate `x`. When
  the right operand is evaluated, it must be a boolean too.
- `+` adds two `i64`, adds two `f64`, or joins two strings. Any other pair
  faults, so `"total: " + 3` faults with `cannot add string and i64`. To print
  text next to a number, pass both to `Print!`, as in
  `perform Print!("total:", 3)`.
- `-`, `*`, `/`, and `%` take two `i64` or two `f64` and return the same kind.
  For example, `2.0 * 3` faults with
  `` `*` takes two i64 or two f64, got f64 and i64 ``. Unary `-` takes either
  kind.
- `x as i64` and `x as f64` convert a number. A cast to `i64` drops the
  fraction. It faults when the value is NaN, infinite, or outside the `i64`
  range, as in `NaN does not fit i64`. A cast to `f64` rounds to the nearest
  `f64`, because integers past 2^53 may have no exact `f64`. `-1.5 as i64` is
  `-1`, and `a * b as f64` casts only `b`.
- `<`, `<=`, `>`, and `>=` take two `i64`, two `f64`, or two strings. Strings
  compare by Unicode code point, so `"10" < "9"` is `true`.
- `==` and `!=` take two values of the same kind. Numbers compare by value,
  strings by content, tuples element by element, and structs and enums of one
  type field by field. Values of different kinds
  fault instead of comparing unequal: `1 == "1"` faults with
  `cannot compare i64 with string`. `() == ()` is `true`, and `() == 0`
  faults with `cannot compare unit with i64`. Arrays, maps, functions,
  handlers, and continuations have no `==`, so `[1] == [1]` faults with
  `cannot compare array with array`.

```vuzol
let total = 2 + 3;
perform Print!("total:", total);
"a" + "b" == "ab" && "10" < "9" && 1 as f64 == 1.0
```

`i64` arithmetic is exact or it faults. A result outside the range faults, as
in `i64 overflow in 9223372036854775807 + 1`. `/` drops the fraction, so
`7 / 2` is `3` and `-7 / 2` is `-3`. `%` takes the sign of its left operand, so
`-7 % 2` is `-1`. Dividing by zero faults, as in `division by zero in 1 / 0`.
The smallest `i64` divided by `-1` does not fit, so `/` and `%` both fault on
that pair.

`f64` arithmetic follows IEEE 754 and never faults. `1.0 / 0.0` is infinity
and `0.0 / 0.0` is NaN. NaN is not equal to any value, including itself, and
every ordering against it is `false`.

```vuzol
let items = 7;
let batches = items / 2;
let average = items as f64 / 2.0;
batches == 3 && average == 3.5 && average as i64 == batches
```

There are no compound assignments such as `+=`, no increment operator, and no
bitwise operators. `Math::pow(x, y)` raises to a power.

## Pattern matching

`match` is an expression:

```vuzol
fn outcome(value: Result<Vec<i64>, str>) -> i64 / {Print} {
    match value {
        Result::Ok([first, second]) => first + second,
        Result::Err(reason) => {
            perform Print!("failed:", reason);
            0
        }
        _ => -1,
    }
}

outcome(Result::Ok([20, 22]))
```

A comma ends an arm. An arm whose body ends in a brace needs none, and neither
does the last arm.

Patterns may be:

- `_`, which matches anything without binding it
- an identifier, which matches anything and binds the value
- a `()`, boolean, number, or string literal, and a number may have a minus
  sign
- a tuple pattern such as `(x, y)` or `(x,)`
- an exact-length array pattern such as `[head, tail]`
- a struct pattern such as `Point { x, y: 0 }` or `Point { x, .. }`
- a variant pattern such as `Shape::Dot`, `Shape::Circle(radius)`, or
  `Shape::Rect { width, .. }`

A literal pattern matches a value of the same kind that `==` finds equal. A
value of another kind does not fault. It fails to match, and the next arm is
tried, so `match 1 { 1.0 => "float", 1 => "integer" }` is `"integer"`.

A struct pattern names every field, or it ends in `..`, which leaves the others
out. A field alone binds its own name, and `field: pattern` matches the value
of the field. Array and tuple patterns must have exactly the same length as the
value. Arms are tried in order.
Failure to match any arm faults the current fiber and names the value's kind,
as in `no match arm matched i64`.

A guard is a condition after the pattern. It sees the names that the pattern
binds. When it is false, matching goes on with the next arm. A guard may
perform effects:

```vuzol
fn label(reading: i64) -> str {
    match reading {
        0 => "zero",
        n if n > 0 => "positive",
        -1 => "minus one",
        _ => "negative",
    }
}

label(-1) == "minus one" && label(-4) == "negative"
```

## Algebraic effects

An effect requests an operation without choosing its implementation:

```vuzol
effect Read() -> i64;
effect Write(value: i64);

let result = handle {
    let x = perform Read!();
    perform Write!(x + 1);
    perform Read!()
} with {
    Read!(resume) -> resume(41),
    Write!(value, resume) -> {
        perform Print!("write:", value);
        resume(())
    }
};

result
```

The syntax is `perform EffectName!(arguments...)`. The `!` makes effects
visually distinct from ordinary function calls.

`effect` declares the parameters and the result of an effect, and
`host effect` declares one that the host answers. Without a result the effect
returns `()`. Declarations stand at the top level of a program, and all of it
sees them. An effect is declared once in the life of a runtime, across
evaluations, and the names of the [runtime effects](#runtime-effects) are
taken. A type and an effect can have the same name. Performing an effect that
nothing declares faults the fiber with `unknown effect`.

A handler clause names the effect arguments followed by its continuation
parameter, conventionally `resume`. The clause declares one parameter for each
`perform` argument, plus the continuation. A different count faults at the
`perform`, and the message names the effect and both counts. Calling
`resume(value)` continues the handled computation as if the `perform`
expression had produced `value`. The continuation takes exactly one argument,
so `resume()` faults. To resume without a meaningful value, pass `()`.
Not calling `resume` aborts the handled block and makes the clause body's value
the result of the entire `handle` expression. Calling it more than once runs
the rest of the block once for each call.

An effect that returns `!` never gets an answer, so its clause has no
continuation parameter:

```vuzol
effect Fail(reason: str) -> !;

fn half(n: i64) -> i64 / {Fail} {
    if n % 2 == 0 { n / 2 } else { perform Fail!("odd") }
}

let result = handle { half(3) } with { Fail!(reason) -> reason.len() };

result == 3
```

The host always answers, so a `host effect` cannot return `!`.

A comma ends a clause, unless its body ends in a brace. A handler has at most
one `return` clause, which transforms normal completion:

```vuzol
effect Read() -> i64;

let doubled = handle {
    perform Read!()
} with {
    Read!(resume) -> resume(21),
    return(value) -> value * 2,
};

doubled
```

Handlers can also be first-class values that capture lexical state:

```vuzol
effect Read() -> i64;

fn constant_reader(value: i64) -> Handler<i64, i64, {Read}, {}> {
    handler {
        Read!(resume) -> resume(value),
    }
}

let reader = constant_reader(42);
handle { perform Read!() } with reader
```

Effect lookup starts with the nearest enclosing language handler. If none
handles the name, the request reaches the runtime. Runtime built-ins and
host-granted effects are described below; any other unhandled effect faults
the fiber.

Handlers are dynamically scoped within one fiber. `Fork!` starts a child with
the function's captured lexical environment but does not copy the parent's
dynamic handler continuation. Install the handler inside the child or pass a
first-class handler value to it.

## Failure model

A failure is a value, an effect, or a fault. There are no exceptions:

- Expected failures are ordinary values, typically a `Result`, inspected with
  `match`.
- Recoverable failures are effects. A handler may resume with a fallback or
  abort the handled block by returning without calling `resume`.
- Faults include calling a non-function, failing to match, applying an
  operator to a value of the wrong kind, testing a condition that is not a
  boolean, and performing an unhandled effect. A fault kills the current
  fiber.

A root-fiber fault ends the run. A child-fiber fault is contained and appears
as `Result::Err(fault)` when joined. The variant of `Fault` says what went
wrong:

| Variant | The fiber |
|---|---|
| `Fault::OutOfFuel` | used up its own fuel |
| `Fault::OutOfMemory` | needed more memory than it may have |
| `Fault::IndexOutOfBounds` | used an index outside of an array |
| `Fault::DivisionByZero` | divided an `i64` by zero |
| `Fault::Overflow` | computed an `i64` that is out of range |
| `Fault::InvalidCast` | cast an `f64` that does not fit `i64` |
| `Fault::NoMatch` | found no arm for a value |
| `Fault::HostError(text)` | asked the host for something that failed |
| `Fault::Internal(text)` | failed in another way, which `text` describes |

## Fibers

Fibers are cooperative tasks managed by the runtime scheduler:

```vuzol
let left = perform Fork!(|| 20);
let right = perform Fork!(|| 22);

let a = perform Join!(left);
let b = perform Join!(right);

match (a, b) {
    (Result::Ok(x), Result::Ok(y)) => x + y,
    _ => 0,
}
```

`Fork!` returns an `i64` fiber id immediately. `Join!` waits if necessary,
then answers `Result::Ok(value)` or `Result::Err(fault)` and reaps that fiber.
Fibers may share mutable values through captured lexical environments.

The scheduler preempts a fiber after a deterministic quantum, currently
10,000 interpreter steps by default. This prevents an effect-free loop from
starving sibling fibers and garbage collection.

A child can receive an isolated fuel carve:

```vuzol
let bounded = perform ForkWith!(|| {
    let mut total = 0;
    for i in 0..10 {
        total = total + i;
    }
    total
}, ForkOptions { fuel: Option::Some(5000) });

perform Join!(bounded)
```

The carve is deducted from its parent immediately. Unspent fuel is refunded
when the child is joined. Exhaustion faults only the carved child and is
reported through `Join!` as `Fault::OutOfFuel`. With `fuel: Option::None` the
child shares the fuel of its parent, as it does with `Fork!`.

## Runtime effects

The standard runtime handles these effects when no language handler intercepts
them:

| Effect | Result | Meaning |
|---|---|---|
| `Print!(...values)` | `()` | Convert and print values separated by spaces. |
| `Fork!(function)` | `i64` | Start a child fiber. |
| `ForkWith!(function, options)` | `i64` | Start a child fiber with `ForkOptions`. `fuel` creates a fuel carve. |
| `Join!(fiberId)` | `Result` | Wait for and reap a child, returning its value or its `Fault`. |
| `Gc!()` | `()` | Request a full garbage collection. |
| `Snapshot!(key)` | `SnapshotState` | Store the whole runtime and return `SnapshotState::Saved`; restoration sees `SnapshotState::Restored`. |

A printed `f64` always has a point or an exponent, so `2.0` prints as `2.0` and
`10000000000000000.0` as `1e16`. The special values print as `NaN`, `Infinity`, and
`-Infinity`. The CLI prints a program result with the same rules.

Each runtime effect takes the arguments that its row shows. A different count
faults the fiber at the `perform`. The function passed to `Fork!` or
`ForkWith!` must declare no parameters.

A language handler with the same effect name takes precedence over the
runtime implementation. `vuzol --check` takes such a handler only for `Gc!`
and `Snapshot!`.

## Durable execution

`Snapshot!` captures the entire running machine: AST, lexical environments,
objects, continuations, handlers, fibers, scheduler queues, resource meters,
and pending host calls.

```vuzol,no_run
match perform Snapshot!("runs/job-42/checkpoint") {
    SnapshotState::Saved => {}
    SnapshotState::Restored => perform Print!("recovered at the checkpoint"),
}
```

The configured `DurableStorage` interprets the argument as an opaque key. The
default filesystem backend treats it as a path. A restored run is
self-contained and does not need its original source file.

Deterministic replay logs are configured by the host rather than guest syntax.
They embed source, capabilities, runtime configuration, host answers, resume
operations, and the final result. See the repository README for recording,
recovery, fuel, memory, and storage APIs.

## Host effects

A program declares what it asks its host for with `host effect`, and an embedder
grants the names, such as `Fetch`, `AskHuman`, or `CallModel`.
When an unhandled granted effect reaches the runtime, its fiber blocks and the
host receives a pending call. Other ready fibers continue.

```vuzol,no_run
host effect AskHuman(question: str) -> str;

let approval = perform AskHuman!("Deploy release 42?");
match approval {
    "approved" => perform Print!("deploying"),
    _ => perform Print!("cancelled"),
}
```

Values crossing the host boundary may contain `()`, booleans, numbers,
strings, tuples, arrays, maps, structs, and enums. A tuple crosses as
`HostValue::Tuple`, in both directions. Structs and enums cross with the names
of their type, variant, and fields as text. An answer that names a type, a
variant, or a field that the program does not declare is an error for the host,
and the call stays pending. An `i64` crosses as `HostValue::Int` and an `f64`
as `HostValue::Float`, in both directions and without conversion. JSON does
not separate the two, so a host that decodes JSON decides which one the
program sees. `()` crosses as `HostValue::Unit`. Vuzol has no
null, so a host whose data holds a JSON `null` decides what the program sees:
`HostValue::Unit` when the null only means "nothing", or `Option::None` when
the value is absent. Functions, handlers, continuations, values that contain
themselves, and values nested deeper than 256 cannot cross. Ungranted
effects fault at the `perform` site, making grants an explicit capability
boundary.

## Math

These paths name builtin constants and functions:

- constants: `Math::PI`, `Math::E`
- one-argument functions: `floor`, `ceil`, `round`, `abs`, `sqrt`, `sin`,
  `cos`, `log`, `exp`, `trunc`, `sign`
- two-argument functions: `pow`, `min`, `max`

A call with a different number of arguments faults the fiber. Every argument
must be an `f64`, and every result is an `f64`. `round` takes a half up, so
`Math::round(2.5)` is `3.0` and `Math::round(-2.5)` is `-2.0`.
`Math::floor(3)` faults with
`` `Math::floor` takes f64 arguments, got i64 ``. To get an integer, cast the
result, as in `Math::floor(x) as i64`.

There is no ambient clock, randomness, filesystem, network, or process API.
Those operations must be explicit host effects, which keeps execution
deterministic and auditable.

## Types

A program can state its types. `vuzol --check` holds the program to them, and
a run ignores them. The check reports `Fork`, `ForkWith`, `Join`, and the
type `Fiber<T>` as not supported yet.

```vuzol
fn twice<T, effect E>(value: T, f: fn(T) -> T / E) -> T / E {
    f(f(value))
}

fn report(label: str, reading: (i64, f64)) / {Print} {
    perform Print!(label, reading);
}

let limit: i64 = 40;
report("limit", (limit, 0.5));
twice(limit, |n: i64| -> i64 { n + 1 })
```

A type is one of:

- a name, such as `i64`, `f64`, `bool`, `str`, or a type parameter
- a name with type arguments, such as `Vec<Vec<i64>>`, `Map<str, i64>`, or
  `Option<Route>`
- `()`, the unit type, and `!`, the type of an expression that never has a
  value
- a tuple type such as `(i64, str)` or `(i64,)`
- a function type such as `fn(i64, str) -> bool / {Print}`
- `Handler<In, Out, {Handled}, Residual>`, the type of a handler that takes
  the value `In` of a block, makes an `Out` of it, handles the effects
  `{Handled}`, and leaves the effects `Residual`

An effect row follows the `/` after a result type. `{Print, Read}` lists
effects, `{Print, ..E}` adds the effects of a parameter `E`, and `E` alone is
short for `{..E}`. In `fn() -> fn() -> i64 / E` the row belongs to the inner
function type; parentheses move it, as in `fn() -> (fn() -> i64) / E`.

A function can have type parameters and effect parameters, as in
`<T, effect E>`. A closure can state the types of its parameters and its
result, but not a row.

The check holds structs, enums, and maps to these rules:

- A `struct` or `enum` has type parameters only. A function in a field states
  its whole row, as in `run: fn() / {Print}`.
- A type that contains itself, directly or through other types, does so with
  its own type parameters in order. `enum Nest<T> { Deep(Nest<Vec<T>>) }` is
  refused.
- The key of a `Map` is `bool`, `i64`, or `str`. A type parameter is no key.
- `==` takes a struct or an enum if it takes the type of every part.
- A `match` covers every variant. `match x {}` is complete when the type of `x`
  is an enum without variants.
- A pattern cannot bind the name of a variant, because `None` alone would match
  every value. Write `Option::None`.
- `let none = Option::None;` can be used as an `Option<i64>` and as an
  `Option<str>`. A struct with a `mut` field has one type everywhere, because
  one use can write what another reads.

It holds effects and handlers to these rules:

- A function performs only what its row lists.
- The program handles every effect that it declares with `effect`. It can leave
  a `host effect` to the host.
- The clauses of a `handle` have one type, which is the type of the `handle`.
  Without a `return` clause the block has that type too.
- A `handle` performs what its clauses perform, and what its block performs
  besides the effects of the clauses. So does `resume`, which runs the rest of
  the block. A program can store a `resume` and call it anywhere that allows
  those effects.
- `return`, `break`, and `continue` cannot leave a `handle` or a `handler`. A
  `resume` can run when the function or the loop around it has ended.
- `handle { .. } with h` takes a block that performs only the effects
  `{Handled}` and `Residual` of `h`, even where more effects are allowed.

This handler passes a state along. Each clause evaluates to a function of the
state:

```vuzol
effect Next() -> i64;

fn count<T, effect E>(body: fn() -> T / {Next, ..E}) -> T / E {
    let counter = handler {
        Next!(resume) -> |n| resume(n)(n + 1),
        return(value) -> |n| value,
    };
    (handle { body() } with counter)(0)
}

count(|| [perform Next!(), perform Next!(), perform Next!()])
```

## Current stability caveats

Before treating source or snapshots as a long-term public contract, account
for these `0.1` limitations:

- Source semantics and public Rust APIs are not frozen.
- Snapshot and replay formats are versioned but do not yet have migrations.
- Types, effect rows, and `mut` are checked only by `vuzol --check`, and it does
  not cover fibers yet.
- String escapes are retained rather than decoded.
- There are no modules, imports, or string interpolation, and a program cannot
  define methods.

These behaviors are documented so programs can avoid depending on them.
Tightening them may be intentionally breaking before `1.0`.
