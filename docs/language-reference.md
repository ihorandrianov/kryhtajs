# Vuzol Language Reference

Status: implementation reference for Vuzol `0.1`. This document describes
the behavior of the current interpreter; it is not yet a frozen compatibility
specification.

Vuzol is a compact, JavaScript-shaped language for durable workflows. It uses
familiar expressions, objects, functions, and control flow, but it is not an
ECMAScript implementation. Its defining features are algebraic effects,
cooperative fibers, serializable execution state, deterministic replay, and
host-controlled capabilities.

Vuzol code should orchestrate decisions, concurrency, external effects, and
recovery. Networking, databases, AI inference, and heavy computation belong in
the embedding host.

The parser does not depend on a filename extension. Existing examples use
`.js` for historical reasons; `.vzl` is recommended for new applications that
want to make the compatibility boundary explicit.

## First program

```vuzol
function factorial(n) {
    return match (n) {
        0 => 1,
        1 => 1,
        x => x * factorial(x - 1)
    };
}

perform Print!("6! =", factorial(6));
factorial(6)
```

The value of a program is the value produced by its final statement. The CLI
prints the final value unless it is `()`, the unit value.

## Source text

Identifiers are ASCII letters, digits, `_`, and `$`; the first character
cannot be a digit. Both line and block comments are supported:

```vuzol
// A line comment
let answer = 40 + 2;

/* A block comment */
answer
```

Semicolons are optional in many statement positions, but Vuzol does not
implement JavaScript's complete automatic-semicolon-insertion rules. Use
semicolons when two adjacent constructs could be ambiguous.

A number literal is decimal. `1` is an `i64`, a signed 64-bit integer, and
`1.0` is an `f64`, a 64-bit float. A float literal needs a digit on both sides
of the point, so `1.` and `.5` are syntax errors. A literal outside the range
of its type is a syntax error too. The smallest `i64` is written
`-9223372036854775808`. Exponent notation, hexadecimal, binary, numeric
separators, and bigint literals are not supported.

Strings use single or double quotes. Template literals and interpolation are
not supported. Escape sequences are not decoded yet: backslashes remain part
of the stored string.

A list in source holds at most 65535 entries. That covers call and `perform`
arguments, parameters, array and object literals, array and object patterns,
match arms, and handler clauses. A longer list is a syntax error that names
the limit.

## Values

The guest-visible value kinds are:

- unit, written `()`
- booleans
- `i64`, a signed 64-bit integer
- `f64`, a 64-bit IEEE 754 float
- strings
- objects
- arrays
- functions
- handlers
- captured continuations supplied to effect clauses

No value is truthy or falsy. A condition must be `true` or `false`, and any
other value faults the fiber. For example, `if (1) {}` faults with
`condition must be a boolean, got i64`. Operators never convert a value to
another kind.

`i64` and `f64` are separate kinds, and a number never changes kind by
itself. `1 + 1.0` faults with `cannot add i64 and f64`, and `1 == 1.0` faults
with `cannot compare i64 with f64`. A cast converts explicitly, as in
`1 as f64 + 1.0`. An array index, `Fork!` fuel, and a `Join!` fiber id must be
an `i64`, so `scores[2.0]` faults.

`()` is the only unit value. Statements, `return;`, a function that ends
without `return`, `Print!`, and `Gc!` produce it. There is no `undefined` and
no `null`. Each is a syntax error whose message points to `()`. The `??`
operator is a syntax error too. Nothing produces `()` to stand for a missing
value: reading a missing property or an index out of range faults instead.

There is no `typeof` operator and no `this`. Both are syntax errors.

## Bindings and scope

```vuzol
let mutable = 1;
mutable = mutable + 1;

const named = 40;

{
    let local = 2;
    mutable = mutable + local;
}

mutable + named
```

- `let` creates a lexical binding and requires an initializer, so `let x;`
  is a syntax error.
- `const` creates a lexical binding and requires an initializer.
- `var` is a syntax error. Use `let`.
- A function declaration binds its name in the enclosing block or function
  when execution reaches it. Declarations are not hoisted, and a function
  declared inside another function is not visible outside it.
- Blocks create lexical scopes, and closures capture their surrounding
  environment.
- Assignment updates the nearest enclosing binding. Assigning to a name with
  no binding faults the fiber with `cannot assign to undeclared name`.
- Reading a name with no binding faults the fiber with `unknown name`.
- Top-level bindings live in the runtime's global scope, so later evaluations
  in the same runtime, such as REPL lines, still see them.

Important current limitation: `const` is not immutable yet. It behaves like
an initialized `let` after declaration. Do not rely on reassignment being
rejected until the binding representation tracks mutability.

Declaration destructuring and comma-separated declarations are not supported.

## Objects and arrays

```vuzol
let route = {
    name: "Borealis",
    metrics: { distance: 23, risk: 2 }
};
route.selected = true;

let scores = [81, 82, 0];
scores[2] = 75;
scores[3] = 90;

route.metrics.distance + scores[1] + scores.length
```

Object literal keys may be identifiers or quoted strings and always require a
colon and value. Object shorthand, computed literal keys, methods, getters,
setters, and spread syntax are not supported.

Properties can be read and written with `object.name` or `object[key]`. The
key must be a string, and any other key faults. Reading a missing property
faults and names it, as in `` object has no property `speed` ``. Reading a
property of a number, boolean, string, or `()` faults too. The one exception
is `.length` on a string, which counts its characters.

An array index must be an `i64`. Reads take an index from `0` to the length
minus one, and anything else faults, as in
`index 5 is out of range for an array of length 3`. A string or `f64` key such
as `scores["length"]` or `scores[2.0]` faults. Writing at the length
appends one element, and writing further out faults, so an array has no
holes. `.length` reads the element count. An array has no named properties.
Writing one faults, as in `` cannot set property `label` of an array ``, and
so does writing `.length`. Reading any named property other than `.length`
faults with `` array has no property `label` ``. Standard JavaScript array
methods are not provided.

Functions have no properties. Writing one faults, as in
`` cannot set property `label` of a function ``.

To ask whether an object has a key, match it against an object pattern:

```vuzol
let config = { retries: 3 };
let timeout = match (config) {
    {timeout} => timeout,
    _ => 30
};

timeout
```

Objects and arrays have identity: equality compares references, not their
contents. Prototype mutation exists internally for serialization but the
language currently has no `new`, class, or prototype API.

## Functions

Declarations, expressions, and arrow functions are supported:

```vuzol
function makeCounter(start) {
    let value = start;
    return function() {
        value++;
        return value;
    };
}

let square = (x) => x * x;
let counter = makeCounter(10);

counter() + square(4)
```

Functions are lexical closures. A function can declare any number of
parameters, and a call must pass exactly that many arguments. Too few or too
many arguments fault the fiber, and the message names the function and both
counts. For example, `makeCounter()` faults with
`` `makeCounter` takes 1 argument, got 0 ``. Arrow functions and unnamed
function expressions appear as `function` in the message. There is no
`arguments` object, rest parameter, default parameter, generator, or async
function.

Parameter names must be distinct, so `function f(a, a) {}` is a syntax error.
The one exception is `_`, which marks a parameter the body ignores and may
repeat, as in `(_, _) => 1`. Reading `_` is a syntax error.

Named function declarations and expressions support recursion. A function
expression's name is bound only inside its own body, so
`let f = function g(n) { return n == 0 ? 0 : g(n - 1) }` recurses through
`g`, while `g` is unknown outside it. Arrow bodies
may be expressions or blocks. An expression body returns its value. A block
body returns a value only through `return value`. `return;` and reaching the
end of the block both return `()`, so `function f() { 5; }` returns `()`.

## Control flow and block expressions

Vuzol supports `if`/`else`, `while`, classic three-part `for`, `break`,
`continue`, `return`, and the conditional expression `test ? yes : no`.
Each test must be a boolean. Any part of a `for` header may be empty, and an
empty test means `true`, so `for (;;)` runs until `break` or `return`.
`for...in` and `for...of` are not supported.

`do` turns a block into an expression. Its final unterminated expression is
the block's value, and a block without one produces `()`:

```vuzol
let total = do {
    let sum = 0;
    for (let i = 1; i <= 5; i++) {
        sum = sum + i;
    }
    sum
};

total
```

Ordinary `{ ... }` blocks are statements. Effect-handler bodies and clauses
also use block-expression behavior.

## Operators

Supported operators, from lower to higher precedence, are:

| Group | Operators |
|---|---|
| Assignment | `=` |
| Conditional | `? :` |
| Logical OR | `||` |
| Logical AND | `&&` |
| Equality | `==`, `!=` |
| Comparison | `<`, `<=`, `>`, `>=` |
| Additive | `+`, `-` |
| Multiplicative | `*`, `/`, `%`, `**` |
| Cast | `as` |
| Prefix | `-`, `!`, `++`, `--` |
| Postfix | `++`, `--` |
| Access and call | `.`, `[]`, `()` |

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
- `**` takes two `f64`. `++` and `--` take a variable that holds an `i64`.
- `x as i64` and `x as f64` convert a number. A cast to `i64` drops the
  fraction. It faults when the value is NaN, infinite, or outside the `i64`
  range, as in `NaN does not fit i64`. A cast to `f64` rounds to the nearest
  `f64`, because integers past 2^53 may have no exact `f64`. `-1.5 as i64` is
  `-1`, and `a * b as f64` casts only `b`.
- `<`, `<=`, `>`, and `>=` take two `i64`, two `f64`, or two strings. Strings
  compare by Unicode code point, so `"10" < "9"` is `true`.
- `==` and `!=` take two values of the same kind. Numbers compare by value and
  strings by content. Objects, arrays,
  functions, handlers, and continuations compare by identity. Values of
  different kinds fault instead of comparing unequal: `1 == "1"` faults with
  `cannot compare i64 with string`. `() == ()` is `true`, and `() == 0`
  faults with `cannot compare unit with i64`.

`===`, `!==`, unary `+`, and `~` are syntax errors. Use `==` and `!=`.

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

Unlike JavaScript, `**` currently shares precedence and left associativity
with `*`, `/`, and `%`. Use parentheses when chaining exponentiation.

Compound assignments, bitwise operators, shifts, nullish coalescing, optional
chaining, and the comma operator are not currently parsed. Applying `++` or
`--` to anything but a variable name, such as `point.x++`, is a syntax error.

## Pattern matching

`match` is an expression:

```vuzol
function outcome(value) {
    return match (value) {
        {ok: [first, second]} => first + second,
        {err} => "failed: " + err,
        _ => "unknown"
    };
}

outcome({ok: [20, 22]})
```

Patterns may be:

- `_`, which matches anything without binding it
- an identifier, which matches anything and binds the value
- a `()`, boolean, number, or string literal
- an exact-length array pattern such as `[head, tail]`
- a structural object pattern such as `{ok}` or `{point: {x, y}}`

A literal pattern matches a value of the same kind that `==` finds equal. A
value of another kind does not fault. It fails to match, and the next arm is
tried, so `match (1) { 1.0 => "float", 1 => "integer" }` is `"integer"`.

Object patterns require every named property to exist but allow additional
properties. This makes `{ok}` and `{err}` useful discriminators, and an object
pattern is how a program asks whether a key exists. Array patterns
must have exactly the same length as the value. Arms are tried from left to
right. Failure to match any arm faults the current fiber and names the
value's kind, as in `no match arm matched i64`.

An arm cannot carry a guard. `n if n > 0 => ...` is a syntax error. Test the
condition inside the arm body instead:

```vuzol
let reading = -4;
let label = match (reading) {
    0 => "zero",
    n => n > 0 ? "positive" : "negative"
};

label == "negative"
```

## Algebraic effects

An effect requests an operation without choosing its implementation:

```vuzol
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

A handler clause names the effect arguments followed by its continuation
parameter, conventionally `resume`. The clause declares one parameter for each
`perform` argument, plus the continuation. A different count faults at the
`perform`, and the message names the effect and both counts. Calling
`resume(value)` continues the handled computation as if the `perform`
expression had produced `value`. The continuation takes exactly one argument,
so `resume()` faults. To resume without a meaningful value, pass `()`.
Not calling `resume` aborts the handled block and makes the clause body's value
the result of the entire `handle` expression.

An optional return clause transforms normal completion:

```vuzol
let doubled = handle {
    perform Read!()
} with {
    Read!(resume) -> resume(21),
    return(value) -> value * 2
};

doubled
```

Handlers can also be first-class values that capture lexical state:

```vuzol
function constantReader(value) {
    return handler {
        Read!(resume) -> resume(value)
    };
}

let reader = constantReader(42);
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

Vuzol intentionally has no `try`, `catch`, or `throw`:

- Expected failures are ordinary values, typically `{ok: value}` or
  `{err: reason}`, inspected with `match`.
- Recoverable failures are effects. A handler may resume with a fallback or
  abort the handled block by returning without calling `resume`.
- Faults include calling a non-function, failing to match, applying an
  operator to a value of the wrong kind, testing a condition that is not a
  boolean, and performing an unhandled effect. A fault kills the current
  fiber.

A root-fiber fault ends the run. A child-fiber fault is contained and appears
as `{err: reason}` when joined.

## Fibers

Fibers are cooperative tasks managed by the runtime scheduler:

```vuzol
let left = perform Fork!(() => 20);
let right = perform Fork!(() => 22);

let a = perform Join!(left);
let b = perform Join!(right);

match ([a, b]) {
    [{ok: x}, {ok: y}] => x + y,
    _ => 0
}
```

`Fork!` returns an `i64` fiber id immediately. `Join!` waits if necessary,
then returns `{ok: result}` or `{err: reason}` and reaps that fiber. Fibers may
share mutable objects through captured lexical environments.

The scheduler preempts a fiber after a deterministic quantum, currently
10,000 interpreter steps by default. This prevents an effect-free loop from
starving sibling fibers and garbage collection.

A child can receive an isolated fuel carve:

```vuzol
let bounded = perform Fork!(function() {
    let total = 0;
    for (let i = 0; i < 10; i++) {
        total = total + i;
    }
    return total;
}, {fuel: 5000});

perform Join!(bounded)
```

The carve is deducted from its parent immediately. Unspent fuel is refunded
when the child is joined. Exhaustion faults only the carved child and is
reported through `Join!`.

## Runtime effects

The standard runtime handles these effects when no language handler intercepts
them:

| Effect | Result | Meaning |
|---|---|---|
| `Print!(...values)` | `()` | Convert and print values separated by spaces. |
| `Fork!(function[, options])` | `i64` | Start a child fiber. `options.fuel` creates a fuel carve. |
| `Join!(fiberId)` | object | Wait for and reap a child, returning `{ok}` or `{err}`. |
| `Gc!()` | `()` | Request a full garbage collection. |
| `Snapshot!(key)` | string | Store the whole runtime and return `"saved"`; restoration sees `"restored"`. |

A printed `f64` always has a point or an exponent, so `2.0` prints as `2.0` and
`10.0 ** 16.0` as `1e16`. The special values print as `NaN`, `Infinity`, and
`-Infinity`. The CLI prints a program result with the same rules.

Each runtime effect takes the arguments that its row shows. A different count
faults the fiber at the `perform`. The function passed to `Fork!` must declare
no parameters.

A language handler with the same effect name takes precedence over the
runtime implementation.

## Durable execution

`Snapshot!` captures the entire running machine: AST, lexical environments,
objects, continuations, handlers, fibers, scheduler queues, resource meters,
and pending host calls.

```vuzol,no_run
let timeline = perform Snapshot!("runs/job-42/checkpoint");

if (timeline == "restored") {
    perform Print!("recovered at the checkpoint");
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

An embedder may grant effect names such as `Fetch`, `AskHuman`, or `CallModel`.
When an unhandled granted effect reaches the runtime, its fiber blocks and the
host receives a pending call. Other ready fibers continue.

```vuzol,no_run
let approval = perform AskHuman!("Deploy release 42?");
match (approval) {
    "approved" => perform Print!("deploying"),
    _ => perform Print!("cancelled")
}
```

Values crossing the host boundary may contain `()`, booleans, numbers,
strings, arrays, and objects. An `i64` crosses as `HostValue::Int` and an `f64`
as `HostValue::Float`, in both directions and without conversion. JSON does
not separate the two, so a host that decodes JSON decides which one the
program sees. `()` crosses as `HostValue::Unit`. Vuzol has no
null, so a host whose data holds a JSON `null` decides what the program sees:
`HostValue::Unit` when the null only means "nothing", or an object without
that key, which the program can test with an object pattern. Functions,
handlers, continuations, and cyclic object graphs cannot cross. Ungranted
effects fault at the `perform` site, making grants an explicit capability
boundary.

## Math

The `Math` global currently provides:

- constants: `Math.PI`, `Math.E`
- one-argument functions: `floor`, `ceil`, `round`, `abs`, `sqrt`, `sin`,
  `cos`, `log`, `exp`, `trunc`, `sign`
- two-argument functions: `pow`, `min`, `max`

These properties are read-only. Writing one faults, as in
`` cannot set read-only property `PI` ``.

A call with a different number of arguments faults the fiber. Every argument
must be an `f64`, and every result is an `f64`. `round` takes a half up, so
`Math.round(2.5)` is `3.0` and `Math.round(-2.5)` is `-2.0`. `Math.floor(3)` faults with
`` `Math.floor` takes f64 arguments, got i64 ``. To get an integer, cast the
result, as in `Math.floor(x) as i64`.

There is no ambient clock, randomness, filesystem, network, or process API.
Those operations must be explicit host effects, which keeps execution
deterministic and auditable.

## JavaScript compatibility boundary

The following table is a product boundary, not merely a missing-feature list:

| Area | Current status |
|---|---|
| Primitive expressions and familiar control flow | Supported subset |
| Objects, arrays, closures, recursion | Supported subset |
| Pattern matching, algebraic effects, handlers | Vuzol extensions |
| Match guards | Not supported; a guarded arm is a syntax error |
| Fibers, snapshots, host capabilities | Vuzol runtime extensions |
| Exceptions | Intentionally replaced by values, effects, and fiber faults |
| Modules and imports | Not supported |
| npm and JavaScript standard library compatibility | Not supported |
| Promises and `async`/`await` | Not supported |
| Classes, constructors, prototypes | Not supported |
| `var`, `this`, `typeof` | Removed; each is a syntax error |
| `undefined`, `null`, `??` | Removed; each is a syntax error, and `()` is the unit value |
| `let` without an initializer | Removed; a syntax error |
| Reading a missing property or an index out of range | Removed; each faults the fiber |
| Array holes and non-integer array keys | Removed; writing past the end or using such a key faults |
| Named properties on arrays, writing `.length` | Removed; each faults the fiber |
| Implicit globals and reading undeclared names | Removed; each faults the fiber |
| Missing and extra call arguments | Removed; a count mismatch faults the fiber |
| Truthiness | Removed; conditions, `!`, `&&`, and `||` take booleans |
| Implicit conversion in operators | Removed; an operand of the wrong kind faults the fiber |
| One `number` type | Replaced by `i64` and `f64`, which only a cast converts |
| `===`, `!==`, unary `+`, `~` | Removed; each is a syntax error |
| Properties on functions | Removed; writing one faults the fiber |
| Destructuring declarations, spread, rest | Not supported |
| Template strings, regex literals, symbols, bigint | Not supported |
| Optional chaining and nullish coalescing | Not supported |
| `switch`, `for...in`, `for...of` | Not supported |
| Browser and Node APIs | Not supported |

New features should earn their place by improving durable orchestration,
determinism, sandboxing, or auditability. Vuzol does not aim to grow into a
general-purpose JavaScript engine.

## Current stability caveats

Before treating source or snapshots as a long-term public contract, account
for these `0.1` limitations:

- Source semantics and public Rust APIs are not frozen.
- Snapshot and replay formats are versioned but do not yet have migrations.
- `const` immutability is not enforced.
- There is no `Option` type yet. Model an absent value with object keys, such
  as `{ok}` against `{err}`, and match on them. Do not use `()` for it.
- String escapes are retained rather than decoded.
- Full ECMAScript numeric and operator syntax is not supported.

These behaviors are documented so programs can avoid depending on accidental
compatibility. Tightening them may be intentionally breaking before `1.0`.
