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

Vuzol checks the types and the effects of a program before it runs. A program
with a mistake does not start. See [Checking](#checking).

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

## Checking

Every program is checked before its first step. The check covers names, types,
`mut`, effects, and whether each `match` covers every value. In this program the
mistake is in the last line, and the `Print!` before it does not run either:

```vuzol,refused
let scores = [81, 82];
perform Print!("first:", scores[0]);
"total: " + scores[1]
```

```text
error[E0308]: mismatched types
 --> <program>:3:13
  |
3 | "total: " + scores[1]
  | ---------   ^^^^^^^^^ expected `str`, found `i64`
  | |
  | expected because of this value
```

An error has a code, the place of the mistake, and often other places and a
`help` line. All mistakes are reported together, and the first 50 are printed. A
syntax error is reported alone, because nothing after it can be read.

A warning does not stop a program. The only one is `W0001`, for an arm of a
`match` that no value reaches. The CLI prints warnings to stderr.

A program that passes the check never faults for a value of the wrong type, an
unknown name, or an effect that nothing handles. It can still fault for what a
value is, such as an index out of range. See [Failure model](#failure-model).

`vuzol --check file.vzl` checks a file and runs nothing. It exits with 1 if there
is a mistake and with 0 if there is none. It does not report the host effects
that a program needs, because they depend on the host.

### Limits

The check refuses a program that is too large to check:

- Source nests at most 100 levels deep. This is a syntax error.
- A type has at most 1000 parts and nests at most 100 levels deep. `==` takes a
  type with at most 10,000 different parts. A `match` must not take too many steps
  to check. These have the code `E0275`.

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
- fibers, which `Fork!` returns

A handler clause also gets a `resume`, which is a function.

No value is truthy or falsy. A condition is a `bool`, so `if 1 {}` is an error.
Operators never convert a value to another type.

`i64` and `f64` are separate types, and a number never changes its type by
itself. `1 + 1.0` and `1 == 1.0` are errors. A cast converts explicitly, as in
`1 as f64 + 1.0`. An array index, a range bound, and an amount of fuel are
`i64`, so `scores[2.0]` is an error.

`()` is the only unit value. A block without a last expression, `return`
without a value, a loop, `Print!`, and `Gc!` produce it. Nothing produces `()`
to stand for a missing value. Reading an index out of range faults, and
`Option::None` stands for a value that may be absent.

## Types

A type is one of:

- `i64`, `f64`, `bool`, `str`, or a type parameter
- `()`, the unit type, and `!`, the type of an expression that never has a
  value, such as `return`
- a tuple type such as `(i64, str)` or `(i64,)`
- `Vec<T>`, an array, and `Map<K, V>`, a map
- a struct or an enum, such as `Route` or `Option<Route>`
- a function type such as `fn(i64, str) -> bool / {Print}`
- `Handler<In, Out, {Handled}, Residual>`, the type of a handler that takes
  the value `In` of a block, makes an `Out` of it, handles the effects
  `{Handled}`, and leaves the effects `Residual`
- `Fiber<T>`, a fiber whose function returns a `T`

What follows the `/` is an [effect row](#effect-rows).

### Where to write a type

A `fn` states the type of each parameter and of its result, and an `effect`, a
`struct`, and an `enum` state theirs. A `fn` without a result type returns `()`.

A `let` and a closure can leave types out. The check finds them from how the
values are used. These places need a type because nothing else decides it:

- An empty `[]` or `Map::new()` that nothing fills, as in
  `let names: Vec<str> = [];`.
- A parameter of a closure that the closure adds, compares, or takes apart, when
  only a later call shows its type. `let add = |a, b| a + b;` is an error, and
  `let add = |a: i64, b: i64| a + b;` is not.
- A function value inside of a call of a generic function or of a `Fork!`, when
  its type must list more effects than the function performs. The type that a
  `let` states does not reach the inside of such a call.

Here the closure says what it returns, because `|| 1` alone is a `fn() -> i64`:

```vuzol
let step: Fiber<fn() -> i64 / {Print}> =
    perform Fork!(|| -> (fn() -> i64 / {Print}) { || 1 });

match perform Join!(step) {
    Result::Ok(run) => run(),
    Result::Err(_) => 0,
}
```

### Type parameters

A function can have type parameters and effect parameters:

```vuzol
fn twice<T, effect E>(value: T, f: fn(T) -> T / E) -> T / E {
    f(f(value))
}

let limit: i64 = 40;
twice(limit, |n| n + 1)
```

A `struct` and an `enum` can have type parameters, and no effect parameters. The
body of a generic function knows nothing about a `T`, so it cannot add, compare,
or use one as the key of a `Map`.

A `let` can be generic too. After `let none = Option::None;` the name can be used
as an `Option<i64>` and as an `Option<str>`. The same holds for a closure such as
`|x| x`. A struct with a `mut` field, an array, and a map have one type
everywhere, because one use can write what another reads.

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
- `let mut` marks a binding that the program can assign to. Assigning to any
  other binding or to a parameter is an error.
- The type after the name is optional. See
  [Where to write a type](#where-to-write-a-type).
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
- Assignment updates the nearest enclosing binding, and the new value has the
  type of the old one.
- Reading or assigning to a name with no binding is an error.

### Programs in one runtime

A runtime can run several programs one after the other, such as the lines of the
REPL. Each one is checked against what the earlier ones left:

- It sees their types, effects, and top-level bindings, and it can shadow the
  bindings.
- The name of a type or of an effect is declared once in the life of a runtime.
- A program that is refused changes nothing.
- When a program faults partway, its declarations and the bindings that it made
  before the fault stay. A binding that it did not reach does not exist, so an
  older one with that name is visible again. The same holds when the host starts
  another program instead of continuing one that waits or is out of fuel.
- A snapshot carries all of this, so it holds after a restore too.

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
has for each element. Tuples of different lengths have different types, so
comparing them is an error.

## Arrays

```vuzol
let scores = [81, 82, 0];
scores[2] = 75;
scores.push(90);

scores[1] + scores.len()
```

All elements have one type, and `Vec<T>` is the type of the array. An index is an
`i64`. It must be from `0` to the length minus one, for a read and for a write.
Any other index faults, as in
`index 5 is out of range for an array of length 3`.

Arrays and strings have methods:

- `xs.push(value)` adds one element at the end of an array and returns `()`.
- `xs.len()` counts the elements of an array.
- `s.len()` counts the characters of a string.

There are no other methods. A method is not a field, so `xs.len` without the
parentheses is an error.

Two names can refer to one array, and a change through one of them shows
through the other. A change of an element does not need a `let mut`. `==` does
not compare arrays.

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

- A type that contains itself, directly or through other types, does so with
  its own type parameters in order. `enum Nest<T> { Deep(Nest<Vec<T>>) }` is an
  error.
- A function in a field states its whole row, as in `run: fn() / {Print}`.
- `==` compares two structs of one type field by field, if it can compare every
  field.

`i64`, `f64`, `bool`, `str`, `Vec`, `Map`, `Fiber`, `Handler`, `Math`, and
the types that every program has cannot be declared again.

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
closure, as in `|radius| Shape::Circle(radius)`. `==` compares two values of one
enum if it can compare what every variant holds.

Every program has these types:

```vuzol,ignore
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

All keys have one type, and so do all values. A key is a `bool`, an `i64`, or a
`str`. The methods are:

- `m.insert(key, value)` puts `value` under `key`. It returns `Option::Some`
  of the value that the key had before, or `Option::None`.
- `m.get(key)` returns `Option::Some` of the value, or `Option::None`.
- `m.remove(key)` takes the key out and returns what `get` would have.
- `m.contains_key(key)` returns a `bool`.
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

A call passes one argument for each parameter, of the type of that parameter.

A `fn` that performs effects lists them after its result, as in
`fn report(n: i64) / {Print}`. A closure cannot state a row. The check finds it.
See [Effect rows](#effect-rows).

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

- `if` is an expression with the value of the block it runs, and both blocks
  have one type. Without `else`, the block and the `if` have the value `()`.
- `while` runs its block as long as its condition is `true`.
- `for x in xs` walks an array. It visits the elements that the array had when
  the loop started.
- `for i in a..b` counts from `a` up to `b`, without `b` itself. Both bounds
  are `i64` and are evaluated once. When `a` is not less than `b`, the
  body does not run. A range is not a value, so it appears only here.
- Each turn of a `for` binds a new variable, so a closure that captures it
  keeps the value of its own turn.
- The body and the loop have the value `()`.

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
written in. Outside of a loop they are syntax errors, and `return` outside of a
function is an error. None of the three can leave a `handle` or a `handler`,
because a `resume` can run when the function or the loop around it has ended.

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

Operators never convert their operands, and both operands of a binary operator
have one type:

- `!` takes a `bool`. `&&` and `||` take two and return one. They
  short-circuit, so `false && x` and `true || x` do not evaluate `x`.
- `+` adds two `i64`, adds two `f64`, or joins two `str`. `"total: " + 3` is an
  error. To print text next to a number, pass both to `Print!`, as in
  `perform Print!("total:", 3)`.
- `-`, `*`, `/`, and `%` take two `i64` or two `f64` and return the same type.
  Unary `-` takes either type.
- `x as i64` and `x as f64` convert a number. A cast to `i64` drops the
  fraction. It faults when the value is NaN, infinite, or outside the `i64`
  range, as in `NaN does not fit i64`. A cast to `f64` rounds to the nearest
  `f64`, because integers past 2^53 may have no exact `f64`. `-1.5 as i64` is
  `-1`, and `a * b as f64` casts only `b`.
- `<`, `<=`, `>`, and `>=` take two `i64`, two `f64`, or two strings. Strings
  compare by Unicode code point, so `"10" < "9"` is `true`.
- `==` and `!=` take two values of one type. Numbers compare by value, strings by
  content, tuples element by element, and structs and enums field by field.
  `() == ()` is `true`. Arrays, maps, functions, handlers, fibers, and values of
  a type parameter have no `==`, and neither has a type that contains one of
  them.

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

Every pattern has the type of the value, and so `match 1 { 1.0 => .. }` is an
error. A literal matches a value that `==` finds equal. A struct pattern names
every field, or it ends in `..`, which leaves the others out. A field alone binds
its own name, and `field: pattern` matches the value of the field. An array
pattern matches an array of exactly its length.

An identifier cannot be the name of a variant, because `None` alone would match
every value. Write `Option::None`.

Arms are tried in order, and all of them have one type. Together they must cover
every value. A `match` that misses one is an error that names it. An array can
have any length, so a `match` with array patterns also needs an arm such as
`_ => ..`. `match x {}` is complete when the type of `x` is an enum without
variants.

A guard is a condition after the pattern. It sees the names that the pattern
binds. When it is false, matching goes on with the next arm. An arm with a guard
does not count as covering its pattern. A guard may perform effects:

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
sees them. The names of the [runtime effects](#runtime-effects) are taken. A
type and an effect can have the same name.

A handler clause declares one parameter for each argument of the effect,
followed by its continuation, conventionally `resume`. Calling `resume(value)`
continues the handled computation as if the `perform` expression had produced
`value`, so `value` has the result type of the effect. To resume an effect that
returns `()`, pass `()`. Not calling `resume` aborts the handled block and makes
the clause body's value the result of the entire `handle` expression. Calling it
more than once runs the rest of the block once for each call.

The clauses of a `handle` have one type, which is the type of the `handle`.
Without a `return` clause the block has that type too.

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

The nearest `handle` around a `perform` that has a clause for the effect handles
it. If there is none, the request reaches the runtime, which handles the
[runtime effects](#runtime-effects) and passes a `host effect` to the host.

### Effect rows

An effect row lists the effects that a function can perform. It follows the `/`
after a result type:

- `{Print, Read}` lists effects. The order does not matter.
- `{Print, ..E}` adds the effects of an effect parameter `E`.
- `E` alone is short for `{..E}`.
- No row means that the function performs nothing.

In `fn() -> fn() -> i64 / E` the row belongs to the inner function type.
Parentheses move it, as in `fn() -> (fn() -> i64) / E`.

The check holds a program to these rules:

- A `fn` performs only what its row lists. That includes what the functions that
  it calls perform, and leaves out what a `handle` in it handles.
- The program handles every effect that it declares with `effect`. It can leave
  the runtime effects to the runtime and a `host effect` to the host.
- A `handle` performs what its clauses perform, and what its block performs
  besides the effects of the clauses. So does `resume`, which runs the rest of
  the block. A program can store a `resume` and call it anywhere that allows
  those effects.
- `handle { .. } with h` takes a block that performs only the effects
  `{Handled}` and `Residual` of `h`, even where more effects are allowed.

This function does not say that it writes to the log:

```vuzol,refused
effect Log(line: str);

fn half(n: i64) -> i64 {
    perform Log!("half");
    n / 2
}

handle { half(4) } with { Log!(line, resume) -> resume(()) }
```

```text
error[E0401]: missing effect `Log`
 --> <program>:4:5
  |
3 | fn half(n: i64) -> i64 {
  |    ---- declared here
4 |     perform Log!("half");
  |     ^^^^^^^^^^^^^^^^^^^^ `half` does not declare `Log`
  |
  = help: change the signature to `fn half(n: i64) -> i64 / {Log}`
```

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

## Failure model

A program with a mistake in its types or effects does not run. A program that
runs can fail in three ways, and none of them is an exception:

- An expected failure is a value, typically a `Result`, that the program takes
  apart with `match`.
- A recoverable failure is an effect. A handler can resume with a fallback, or
  abort the handled block by returning without calling `resume`.
- A fault ends the fiber. It comes from a value or from a limit, not from a type.

A fault in the root fiber ends the run. A fault in a child fiber comes back as
`Result::Err(fault)` when it is joined. The variant of `Fault` says what went
wrong:

| Variant | The fiber |
|---|---|
| `Fault::OutOfFuel` | used up its own fuel |
| `Fault::OutOfMemory` | needed more memory than it may have |
| `Fault::IndexOutOfBounds` | used an index outside of an array |
| `Fault::DivisionByZero` | divided an `i64` by zero |
| `Fault::Overflow` | computed an `i64` that is out of range |
| `Fault::InvalidCast` | cast an `f64` that does not fit `i64` |
| `Fault::NoMatch` | found no arm for a value, because a guard changed the value |
| `Fault::HostError(text)` | could not store a snapshot |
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

`Fork!` takes a function without parameters and returns immediately. If the
function returns a `T`, the result is a `Fiber<T>`. A program can store a fiber
in a struct or an array, and give it to a function. `Join!` takes a `Fiber<T>`,
waits if necessary, and returns a `Result<T, Fault>`. Fibers may share mutable
values through captured lexical environments.

A fiber gives its result once. A second `Join!` of it returns
`Result::Err(Fault::Internal(text))`, and so does the `Join!` of a fiber that
waits for the one that joins it, or of a fiber from an earlier program.

A fiber starts outside of every `handle`, wherever the `Fork!` is. Its function
can perform the runtime effects and host effects. It must handle the effects that
the program declares with `effect` itself:

```vuzol
effect Read() -> i64;

let child = perform Fork!(|| handle {
    perform Read!() + 1
} with {
    Read!(resume) -> resume(41),
});

perform Join!(child)
```

- A function that forks has `Fork` or `ForkWith` in its row. The effects of the
  child are not in that row, because the child performs them.
- A host effect that only a fiber performs needs a grant too.
- The row of the forked function must be known. A `fn` that forks a parameter
  with the row `{..E}` is an error, because `E` could be an effect that nothing
  handles. Write the effects out, as in `fn() -> T / {Print}`.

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

The runtime handles these effects:

| Effect | Result | Meaning |
|---|---|---|
| `Print!(...values)` | `()` | Convert and print values separated by spaces. |
| `Fork!(function)` | `Fiber<T>` | Start a child fiber. |
| `ForkWith!(function, options)` | `Fiber<T>` | Start a child fiber with `ForkOptions`. `fuel` creates a fuel carve. |
| `Join!(fiber)` | `Result<T, Fault>` | Wait for a child and take its value or its `Fault`. |
| `Gc!()` | `()` | Request a full garbage collection. |
| `Snapshot!(key)` | `SnapshotState` | Store the whole runtime and return `SnapshotState::Saved`; restoration sees `SnapshotState::Restored`. |

A printed `f64` always has a point or an exponent, so `2.0` prints as `2.0` and
`10000000000000000.0` as `1e16`. The special values print as `NaN`, `Infinity`, and
`-Infinity`. The CLI prints a program result with the same rules.

`Print!` takes any number of values of any type. The key of `Snapshot!` is a
`str`.

A `handle` can have a clause for `Gc!` and for `Snapshot!`, and then the runtime
does not see them. A clause for one of the others is an error.

## Durable execution

`Snapshot!` captures the entire running machine: AST, lexical environments,
objects, continuations, handlers, fibers, scheduler queues, resource meters,
pending host calls, and the types of the session. A restored runtime checks the
next program and the next host answer against the same types.

```vuzol,no_run
match perform Snapshot!("runs/job-42/checkpoint") {
    SnapshotState::Saved => {}
    SnapshotState::Restored => perform Print!("recovered at the checkpoint"),
}
```

The configured `DurableStorage` interprets the argument as an opaque key. The
default filesystem backend treats it as a path. A restored run is
self-contained and does not need its original source file. A runtime reads only
the snapshots and logs of its own format version, and refuses any other with an
error that names both versions.

A host can choose to ignore `Snapshot!`. Then nothing is stored, and the effect
returns `SnapshotState::Saved`.

Deterministic replay logs are configured by the host rather than guest syntax.
They embed source, capabilities, runtime configuration, host answers, resume
operations, and the final result or the error of a crash. See the repository README
for recording, recovery, pausing, fuel, memory, and storage APIs.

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

A program does not start if it needs a host effect that is not granted. The error
`E0413` points at the `perform` or at the `Fork!` that needs it. This holds
for a `perform` that would never run too. A program that handles the effect itself
needs no grant.

The parameters and the result of a `host effect` are types that can cross the
boundary: `()`, `bool`, `i64`, `f64`, `str`, and tuples, arrays, maps, structs,
and enums of them. A function, a handler, and a fiber cannot cross. The host
always answers, so the result is not `!`.

The runtime checks an answer against the declared result, down to every field and
element. A wrong answer is an error for the host, such as
``host answer to `Fetch!`: at `.status`: expected `i64`, found a str``. The
program does not see it, the log does not record it, and the call stays pending,
so the host can answer again.

| Type | `HostValue` |
|---|---|
| `()` | `Unit` |
| `bool` | `Bool` |
| `i64` | `Int` |
| `f64` | `Float` |
| `str` | `Str` |
| `Vec<T>` | `Array` |
| `(A, B)` | `Tuple` |
| `Map<K, V>` | `Map`, in insertion order |
| a struct | `Struct`, with the names of the type and its fields |
| an enum | `Enum`, with the names of the type, the variant, and its fields |

An `i64` and an `f64` do not stand in for each other. JSON does not separate the
two, so a host that decodes JSON chooses by the declared type. Vuzol has no null.
For a JSON `null`, a host sends what the declared type has for it, such as
`Option::None`.

A value that contains itself, or that nests deeper than 256, cannot cross.
Performing a host effect with one faults the fiber.

## Math

These paths name builtin constants and functions:

- constants: `Math::PI`, `Math::E`
- one-argument functions: `floor`, `ceil`, `round`, `abs`, `sqrt`, `sin`,
  `cos`, `log`, `exp`, `trunc`, `sign`
- two-argument functions: `pow`, `min`, `max`

Every argument and every result is an `f64`, so `Math::floor(3)` is an error.
`round` takes a half up, so `Math::round(2.5)` is `3.0` and
`Math::round(-2.5)` is `-2.0`. To get an integer, cast the result, as in
`Math::floor(x) as i64`.

There is no ambient clock, randomness, filesystem, network, or process API.
Those operations must be explicit host effects, which keeps execution
deterministic and auditable.

## Current stability caveats

Before treating source or snapshots as a long-term public contract, account
for these `0.1` limitations:

- Source semantics and public Rust APIs are not frozen.
- Snapshot and replay formats are versioned but do not yet have migrations.
- A type that a `let` states does not reach a closure inside of a call of a
  generic function. See [Where to write a type](#where-to-write-a-type).
- String escapes are retained rather than decoded.
- There are no modules, imports, or string interpolation, and a program cannot
  define methods.

These behaviors are documented so programs can avoid depending on them.
Tightening them may be intentionally breaking before `1.0`.
