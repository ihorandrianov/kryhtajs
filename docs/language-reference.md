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
prints a final value unless it is `undefined`.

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

Numeric literals currently support decimal integers and decimal fractions.
Exponent notation, hexadecimal, binary, numeric separators, and bigint
literals are not supported. Integral values inside the signed 32-bit range are
stored as integers; other numeric results use 64-bit floating point.

Strings use single or double quotes. Template literals and interpolation are
not supported. Escape sequences are not decoded yet: backslashes remain part
of the stored string.

## Values

The guest-visible value kinds are:

- `undefined`
- `null`
- booleans
- signed 32-bit integers and 64-bit floating-point numbers
- strings
- objects
- arrays
- functions
- handlers
- captured continuations supplied to effect clauses

The following values are falsy: `undefined`, `null`, `false`, numeric zero,
`NaN`, and the empty string. All objects, arrays, functions, handlers, and
continuations are truthy.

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

- `let` creates a lexical binding. An omitted initializer produces
  `undefined`.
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

route.metrics.distance + scores[1]
```

Object literal keys may be identifiers or quoted strings and always require a
colon and value. Object shorthand, computed literal keys, methods, getters,
setters, and spread syntax are not supported.

Properties can be read and written with `object.name` or `object[key]` when
the key is a string. Missing properties return `undefined`. Arrays support
integer indexing and `.length`. Writing beyond the end grows an array and
fills intermediate positions with `undefined`. Standard JavaScript array
methods are not provided.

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

Named function declarations and expressions support recursion. Arrow bodies
may be expressions or blocks. A function that reaches the end of a block
without `return` produces `undefined`.

## Control flow and block expressions

Vuzol supports `if`/`else`, `while`, classic three-part `for`, `break`,
`continue`, `return`, and the conditional expression `test ? yes : no`.
`for...in` and `for...of` are not supported.

`do` turns a block into an expression. Its final unterminated expression is
the block's value:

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
| Equality | `==`, `===`, `!=`, `!==` |
| Comparison | `<`, `<=`, `>`, `>=` |
| Additive | `+`, `-` |
| Multiplicative | `*`, `/`, `%`, `**` |
| Prefix | `+`, `-`, `!`, `~`, `++`, `--` |
| Postfix | `++`, `--` |
| Access and call | `.`, `[]`, `()` |

`&&` and `||` short-circuit and return operand values. `+` concatenates when
either operand is a string and performs numeric addition otherwise. Other
arithmetic and relational operators convert operands to numbers.

Both loose-looking and strict-looking equality spellings currently perform
the same strict comparison: `==` is identical to `===`, and `!=` is identical
to `!==`. Integers and floats compare numerically with one another, but values
of unrelated kinds are never coerced for equality.

Unlike JavaScript, `**` currently shares precedence and left associativity
with `*`, `/`, and `%`. Use parentheses when chaining exponentiation.

Compound assignments, binary bitwise operators, shifts, nullish coalescing,
optional chaining, and the comma operator are not currently parsed. Unary
bitwise NOT (`~`) is supported. Increment and decrement mutate identifiers;
using them on another expression computes a value without updating the source.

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
- an `undefined`, `null`, boolean, number, or string literal
- an exact-length array pattern such as `[head, tail]`
- a structural object pattern such as `{ok}` or `{point: {x, y}}`

Object patterns require every named property to exist but allow additional
properties. This makes `{ok}` and `{err}` useful discriminators. Array patterns
must have exactly the same length as the value. Arms are tried from left to
right. Failure to match any arm faults the current fiber.

Match guards are recognized by the parser but are not enforced by the current
evaluator. Treat guarded arms as unsupported for now.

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
        resume(undefined)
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
so `resume()` faults. To resume without a meaningful value, pass `undefined`.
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
- Faults include calling a non-function, failing to match, and performing an
  unhandled effect. A fault kills the current fiber.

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

`Fork!` returns an integer fiber id immediately. `Join!` waits if necessary,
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
| `Print!(...values)` | `undefined` | Convert and print values separated by spaces. |
| `Fork!(function[, options])` | integer | Start a child fiber. `options.fuel` creates a fuel carve. |
| `Join!(fiberId)` | object | Wait for and reap a child, returning `{ok}` or `{err}`. |
| `Gc!()` | `undefined` | Request a full garbage collection. |
| `Snapshot!(key)` | string | Store the whole runtime and return `"saved"`; restoration sees `"restored"`. |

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

if (timeline === "restored") {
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

Values crossing the host boundary may contain `undefined`, `null`, booleans,
numbers, strings, arrays, and objects. Functions, handlers, continuations, and
cyclic object graphs cannot cross. Ungranted effects fault at the `perform`
site, making grants an explicit capability boundary.

## Math

The `Math` global currently provides:

- constants: `Math.PI`, `Math.E`
- one-argument functions: `floor`, `ceil`, `round`, `abs`, `sqrt`, `sin`,
  `cos`, `log`, `exp`, `trunc`, `sign`
- two-argument functions: `pow`, `min`, `max`

A call with a different number of arguments faults the fiber.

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
| Fibers, snapshots, host capabilities | Vuzol runtime extensions |
| Exceptions | Intentionally replaced by values, effects, and fiber faults |
| Modules and imports | Not supported |
| npm and JavaScript standard library compatibility | Not supported |
| Promises and `async`/`await` | Not supported |
| Classes, constructors, prototypes | Not supported |
| `var`, `this`, `typeof` | Removed; each is a syntax error |
| Implicit globals and reading undeclared names | Removed; each faults the fiber |
| Missing and extra call arguments | Removed; a count mismatch faults the fiber |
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
- Match guards are parsed but ignored.
- String escapes are retained rather than decoded.
- Full ECMAScript numeric and operator syntax is not supported.

These behaviors are documented so programs can avoid depending on accidental
compatibility. Tightening them may be intentionally breaking before `1.0`.
