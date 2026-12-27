//! Evidence that an accepted program has no kind fault.
//!
//! The test writes many random programs, runs the ones that the checker
//! accepts, and fails on any fault that a type system should prevent. It also
//! compares every value that a program ends in with its checked type.
//!
//! The generator aims at a type for each expression, so that most programs
//! make sense. In some programs it now and then writes an expression of
//! another type. It takes few names, so that blocks and closures shadow and
//! capture each other all the time. Every session declares structs and enums
//! of its own.
//!
//! An effect that a row does not list shows in three ways. One that only a
//! handler handles faults at the root. The host refuses to answer one that the
//! program does not list. And functions, such as a stored `resume`, are called
//! inside of a handler for every effect that their row does not list.
//!
//! The programs of a session run in one runtime, which can refuse one, end one
//! partway and be restored from a snapshot in between. The test uses the
//! session of that runtime, so it sees what the next program is checked with. The
//! host has only some of the grants, and at times it answers with a value of
//! another type, which the runtime must refuse.
//!
//! A fault in a fiber is a value for the fiber that joins it. So every program
//! joins through `joined`, which keeps the texts of such faults for the test.
//!
//! Another test records such programs twice, once without a stop and once with
//! pauses and restores. Both logs must be the same.

#[path = "common/storage.rs"]
mod storage_double;

use std::collections::{BTreeMap, BTreeSet, HashSet};
use std::fmt::Write as _;
use std::slice;

use storage_double::{MemoryStorage, shared};
use vuzol::error::FaultKind;
use vuzol::object::ObjectKind;
use vuzol::parser::Parser;
use vuzol::runtime::{FiberId, FiberStatus};
use vuzol::snapshot::write_runtime;
use vuzol::typecheck::Checked;
use vuzol::typecheck::diagnostics::{Code, Diagnostic, Severity};
use vuzol::types::{Declarations, Names, Type, TypeBody, TypeDefId, VariantIndex};
use vuzol::{
    DurableStorage, HostKey, HostPayload, HostValue, JSError, JSValue, ObjId, PendingCall,
    RunOutcome, Runtime,
};

const SEED: u64 = 0x05ee_d0fa_5afe;
const SESSIONS: usize = 2_500;
const FUEL: u64 = 40_000;
const MEMORY: u64 = 4 * 1024 * 1024;

/// Faults of the kind `Internal` that depend on the values and not on their types.
const ALLOWED_FAULTS: [&str; 5] = [
    "Join: this fiber was joined before, or its program ended",
    "Join: this fiber waits for the one that joins it",
    "insufficient fuel",
    "host boundary: a value inside itself (cyclic) cannot cross",
    "host boundary: a value nested deeper than 256 cannot cross",
];

/// Splitmix64, from Steele, Lea and Flood, "Fast splittable pseudorandom
/// number generators" (2014).
struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    }

    fn below(&mut self, limit: usize) -> usize {
        (self.next() % limit as u64) as usize
    }

    fn percent(&mut self, chance: usize) -> bool {
        self.below(100) < chance
    }

    fn pick<'a, T>(&mut self, items: &'a [T]) -> &'a T {
        &items[self.below(items.len())]
    }
}

/// The type that the generator aims at.
#[derive(Debug, Clone, PartialEq)]
enum Ty {
    Unit,
    Bool,
    I64,
    F64,
    Str,
    Tuple(Vec<Ty>),
    Vec(Box<Ty>),
    Map(Box<Ty>, Box<Ty>),
    Named(TypeNumber, Vec<Ty>),
    /// A type parameter inside the declaration of a type.
    Param(usize),
    Fn(Vec<Ty>, Box<Ty>, Row),
    Fiber(Box<Ty>),
    /// What a handler takes, what it makes of it, which effects it handles, and
    /// which it performs.
    Handler(Box<Ty>, Box<Ty>, Row, Row),
}

/// Place of a struct or enum in `Generator::types`.
#[derive(Debug, Clone, Copy, PartialEq)]
struct TypeNumber(usize);

const OPTION: TypeNumber = TypeNumber(0);
const RESULT: TypeNumber = TypeNumber(1);
const FAULT: TypeNumber = TypeNumber(2);
/// `struct Cell<P0> { mut v: Option<P0> }`, which every session declares.
const CELL: TypeNumber = TypeNumber(3);
/// `struct Kept<P0> { v: Vec<P0> }`, which every session declares.
const KEPT: TypeNumber = TypeNumber(4);

#[derive(Debug, Clone)]
struct TypeDecl {
    params: usize,
    body: Body,
}

#[derive(Debug, Clone)]
enum Body {
    Struct(Vec<Field>),
    /// The first variant does not contain the type itself.
    Enum(Vec<Variant>),
}

#[derive(Debug, Clone)]
struct Field {
    name: &'static str,
    ty: Ty,
    mutable: bool,
}

#[derive(Debug, Clone)]
struct Variant {
    name: &'static str,
    payload: Payload,
}

#[derive(Debug, Clone)]
enum Payload {
    Unit,
    Tuple(Vec<Ty>),
    Named(Vec<Field>),
}

/// A set of effects.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Row(u16);

/// Every session also declares a `host effect Load`, with types of its own.
const DECLARED_EFFECTS: &str = "host effect Ask(n: i64) -> i64; effect Get() -> i64;
effect Put(n: i64); effect Fail(n: i64) -> !;\n";

/// What a runtime has before the first program of a session.
const JOINED: &str = "let faults: Vec<str> = [];
fn joined<T>(ended: Result<T, Fault>) -> Result<T, Fault> {
    match ended {
        Result::Err(Fault::Internal(text)) => { faults.push(text); }
        Result::Err(Fault::HostError(text)) => { faults.push(text); }
        _ => {}
    }
    ended
}";

/// Stands in a clause that must never run.
const ALARM: &str = "a function performs an effect that its row does not list";

/// The index that ends a program on purpose. No random index is that large.
const PLANTED: &str = "777777";

/// What a name in scope is.
#[derive(Debug, Clone)]
enum Entry {
    Value {
        ty: Ty,
        mutable: bool,
    },
    Generic(Shape, Declared),
    /// A name whose type the program leaves to inference. One wrong use of it
    /// is a mistake that only shows far away.
    Loose {
        kind: Loose,
        ty: Ty,
    },
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Loose {
    /// `let xs = [];`
    List,
    /// `let c = Cell { v: Option::None };`
    Cell,
    /// `let m = Map::new();`, used with one key
    Table,
    /// `let o = Option::Some([]);`
    Held,
    /// `let k = Kept { v: [] };`
    Kept,
    /// A closure from any type to that type that is not generic, because it can
    /// be assigned or because it uses a variable around it.
    Function { mutable: bool },
}

/// Generic functions, declared with `fn` or as a closure.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Shape {
    /// `T -> T`
    Same,
    /// `T -> Vec<T>`
    Wrap,
    /// `(T, U) -> (U, T)`
    Swap,
    /// `(fn(T) -> U / E, T) -> U / E`
    Apply,
    /// `T -> Option<T>`
    Hold,
    /// `(Option<T>, T) -> T`
    Open,
    /// `T -> Cell<T>`
    Fill,
    /// `Option<T>`, the value `Option::None`. No function, so it is always
    /// declared with `let`.
    Nothing,
    /// `(Vec<T>, fn(T) -> U / E) -> Vec<U> / E`. Never a closure, because a
    /// closure cannot say that its parameter is a `Vec` of any type.
    Map,
    /// `fn() -> T / {Get, ..E} -> T / E`
    Supply,
    /// `(fn() -> T / {Fail, ..E}, T) -> T / E`
    Catch,
    /// `Handler<T, T, {Get}, E>`, or a function that makes one.
    Answer,
    /// `Handler<T, Option<T>, {Fail}, E>`, or a function that makes one.
    Attempt,
    /// `(Handler<T, U, {Get}, E>, fn() -> T / {Get, ..E}) -> U / E`. Never a
    /// closure, because the type of the handler must be written.
    Run,
}

#[derive(Debug, Clone, Copy)]
enum Declared {
    Fn,
    Closure,
}

#[derive(Debug, Clone)]
struct Generic {
    name: String,
    shape: Shape,
    declared: Declared,
}

impl Ty {
    fn text(&self) -> String {
        let list =
            |items: &[Ty]| -> String { items.iter().map(Ty::text).collect::<Vec<_>>().join(", ") };
        match self {
            Ty::Unit => "()".into(),
            Ty::Bool => "bool".into(),
            Ty::I64 => "i64".into(),
            Ty::F64 => "f64".into(),
            Ty::Str => "str".into(),
            Ty::Tuple(items) => format!("({},)", list(items)),
            Ty::Vec(item) => format!("Vec<{}>", item.text()),
            Ty::Fiber(item) => format!("Fiber<{}>", item.text()),
            Ty::Map(key, value) => format!("Map<{}, {}>", key.text(), value.text()),
            Ty::Named(number, args) if args.is_empty() => number.name(),
            Ty::Named(number, args) => format!("{}<{}>", number.name(), list(args)),
            Ty::Param(index) => format!("P{index}"),
            Ty::Fn(params, ret, row) => {
                let ret = match **ret {
                    Ty::Fn(..) => format!("({})", ret.text()),
                    _ => ret.text(),
                };
                format!("fn({}) -> {ret}{}", list(params), row.text())
            }
            Ty::Handler(input, output, handled, row) => format!(
                "Handler<{}, {}, {}, {}>",
                input.text(),
                output.text(),
                handled.set(),
                row.set()
            ),
        }
    }
}

impl Ty {
    /// Whether every value shows the whole type.
    fn is_plain(&self) -> bool {
        match self {
            Ty::Unit | Ty::Bool | Ty::I64 | Ty::F64 | Ty::Str => true,
            Ty::Tuple(items) => items.iter().all(Ty::is_plain),
            Ty::Named(_, args) => args.is_empty(),
            Ty::Vec(_)
            | Ty::Map(..)
            | Ty::Param(_)
            | Ty::Fn(..)
            | Ty::Fiber(_)
            | Ty::Handler(..) => false,
        }
    }

    fn option(self) -> Ty {
        Ty::Named(OPTION, vec![self])
    }

    /// What `Join` gives for a fiber of this type.
    fn fate(self) -> Ty {
        Ty::Named(RESULT, vec![self, Ty::Named(FAULT, vec![])])
    }

    /// A part of a declared type, where the type has the arguments `args`.
    fn at(&self, args: &[Ty]) -> Ty {
        let all = |items: &[Ty]| items.iter().map(|item| item.at(args)).collect();
        match self {
            Ty::Param(index) => args[*index].clone(),
            Ty::Tuple(items) => Ty::Tuple(all(items)),
            Ty::Vec(item) => Ty::Vec(Box::new(item.at(args))),
            Ty::Fiber(item) => Ty::Fiber(Box::new(item.at(args))),
            Ty::Map(key, value) => Ty::Map(Box::new(key.at(args)), Box::new(value.at(args))),
            Ty::Named(number, items) => Ty::Named(*number, all(items)),
            Ty::Fn(params, ret, row) => Ty::Fn(all(params), Box::new(ret.at(args)), *row),
            Ty::Handler(input, output, handled, row) => Ty::Handler(
                Box::new(input.at(args)),
                Box::new(output.at(args)),
                *handled,
                *row,
            ),
            Ty::Unit | Ty::Bool | Ty::I64 | Ty::F64 | Ty::Str => self.clone(),
        }
    }
}

impl TypeNumber {
    fn name(self) -> String {
        match self {
            OPTION => "Option".into(),
            RESULT => "Result".into(),
            FAULT => "Fault".into(),
            CELL => "Cell".into(),
            KEPT => "Kept".into(),
            TypeNumber(number) => format!("N{number}"),
        }
    }
}

impl Field {
    fn text(&self) -> String {
        let keyword = if self.mutable { "mut " } else { "" };
        format!("{keyword}{}: {}", self.name, self.ty.text())
    }
}

impl TypeDecl {
    fn parts(&self) -> Vec<Ty> {
        match &self.body {
            Body::Struct(fields) => field_types(fields),
            Body::Enum(variants) => {
                let payloads = variants.iter().map(|variant| variant.payload.types());
                payloads.flatten().collect()
            }
        }
    }

    fn text(&self, number: TypeNumber) -> String {
        let fields = |fields: &[Field]| -> String {
            let fields: Vec<_> = fields.iter().map(Field::text).collect();
            fields.join(", ")
        };
        let params: Vec<_> = (0..self.params).map(|index| format!("P{index}")).collect();
        let head = match params.as_slice() {
            [] => number.name(),
            params => format!("{}<{}>", number.name(), params.join(", ")),
        };
        match &self.body {
            Body::Struct(parts) => format!("struct {head} {{ {} }}\n", fields(parts)),
            Body::Enum(variants) => {
                let variants: Vec<_> = variants
                    .iter()
                    .map(|Variant { name, payload }| match payload {
                        Payload::Unit => name.to_string(),
                        Payload::Tuple(types) => {
                            let types: Vec<_> = types.iter().map(Ty::text).collect();
                            format!("{name}({})", types.join(", "))
                        }
                        Payload::Named(parts) => format!("{name} {{ {} }}", fields(parts)),
                    })
                    .collect();
                format!("enum {head} {{ {} }}\n", variants.join(", "))
            }
        }
    }
}

impl Loose {
    const CONTAINERS: [Loose; 5] = [
        Loose::List,
        Loose::Cell,
        Loose::Table,
        Loose::Held,
        Loose::Kept,
    ];

    fn is_container(self) -> bool {
        Self::CONTAINERS.contains(&self)
    }

    /// How a container starts. Nothing in it tells what it will hold.
    fn empty(self) -> &'static str {
        match self {
            Loose::List => "[]",
            Loose::Cell => "Cell { v: Option::None }",
            Loose::Table => "Map::new()",
            Loose::Held => "Option::Some([])",
            Loose::Kept => "Kept { v: [] }",
            Loose::Function { .. } => unreachable!("a function holds nothing"),
        }
    }

    /// An expression that gives `value` to the name and gets a value of the same
    /// type back. A container gives back the oldest value that it has, because
    /// that one shows whether two uses agree.
    fn apply(self, name: &str, value: &str) -> String {
        match self {
            Loose::List => format!("({{ {name}.push({value}); {name}[0] }})"),
            Loose::Kept => format!("({{ {name}.v.push({value}); {name}.v[0] }})"),
            Loose::Cell => format!(
                "({{ let y = {value};
                    let z = match {name}.v {{ Option::Some(z) => z, Option::None => y }};
                    {name}.v = Option::Some(z); z }})"
            ),
            Loose::Table => format!(
                "({{ let y = {value};
                    let z = match {name}.get(0) {{ Option::Some(z) => z, Option::None => y }};
                    {name}.insert(0, z); z }})"
            ),
            Loose::Held => format!(
                "({{ let y = {value};
                    match {name} {{ Option::Some(z) => {{ z.push(y); z[0] }} Option::None => y }} }})"
            ),
            Loose::Function { .. } => format!("{name}({value})"),
        }
    }
}

impl Row {
    const PURE: Row = Row(0);
    const GC: Row = Row(1);
    const ASK: Row = Row(2);
    const GET: Row = Row(4);
    const PUT: Row = Row(8);
    const FAIL: Row = Row(16);
    const LOAD: Row = Row(32);
    const FORK: Row = Row(64);
    const FORK_WITH: Row = Row(128);
    const JOIN: Row = Row(256);
    const EACH: [Row; 9] = [
        Row::GC,
        Row::ASK,
        Row::GET,
        Row::PUT,
        Row::FAIL,
        Row::LOAD,
        Row::FORK,
        Row::FORK_WITH,
        Row::JOIN,
    ];
    /// What a `handle` can handle.
    const HANDLED: Row = Row(63);
    /// What only a `handle` can handle.
    const USER: Row = Row(4 + 8 + 16);
    const FORKS: Row = Row(64 + 128);
    /// What a program or a fiber may perform outside of every handler.
    const ROOT: Row = Row(511 - 4 - 8 - 16);

    fn with(self, other: Row) -> Row {
        Row(self.0 | other.0)
    }

    fn without(self, other: Row) -> Row {
        Row(self.0 & !other.0)
    }

    fn only(self, other: Row) -> Row {
        Row(self.0 & other.0)
    }

    fn fits(self, around: Row) -> bool {
        self.without(around) == Row::PURE
    }

    fn each(self) -> impl Iterator<Item = Row> {
        Row::EACH
            .into_iter()
            .filter(move |effect| effect.fits(self))
    }

    /// The name of a single effect.
    fn name(self) -> &'static str {
        match self {
            Row::GC => "Gc",
            Row::ASK => "Ask",
            Row::GET => "Get",
            Row::PUT => "Put",
            Row::FAIL => "Fail",
            Row::LOAD => "Load",
            Row::FORK => "Fork",
            Row::FORK_WITH => "ForkWith",
            Row::JOIN => "Join",
            _ => unreachable!("{self:?} is not one effect"),
        }
    }

    /// Whether a `perform` of a single effect evaluates to anything.
    fn resumes(self) -> bool {
        self != Row::FAIL
    }

    /// Whether a single effect takes an argument. Not for one that no `handle`
    /// can handle.
    fn takes_argument(self) -> bool {
        !matches!(self, Row::GC | Row::GET)
    }

    /// The effect and the parameters of a clause for it that uses none of them.
    fn clause_head(self) -> String {
        let count = usize::from(self.takes_argument()) + usize::from(self.resumes());
        format!("{}!({})", self.name(), vec!["_"; count].join(", "))
    }

    fn set(self) -> String {
        let names: Vec<_> = self.each().map(Row::name).collect();
        format!("{{{}}}", names.join(", "))
    }

    fn text(self) -> String {
        match self {
            Row::PURE => String::new(),
            _ => format!(" / {}", self.set()),
        }
    }
}

/// Names that programs give to variables, functions, parameters, and fields.
const NAMES: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];
const VARIANTS: [&str; 3] = ["A", "B", "C"];

struct Scope {
    names: Vec<(String, Entry)>,
}

/// What the generator writes the inside of.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Inside {
    Function,
    /// The body or a clause of a `handle`.
    Handle,
    /// A clause of a `handler`.
    Handler,
}

/// Where the innermost loop of a function is.
#[derive(Debug, Clone, Copy, PartialEq)]
enum Loop {
    None,
    /// The code is in the test of a loop. To the parser that is outside of every
    /// loop.
    Test,
    Body,
}

/// What `return` takes here, and whether `break` has a loop.
struct Function {
    inside: Inside,
    /// The effects that a `handle` around its body handles.
    handled: Row,
    ret: Option<Ty>,
    row: Row,
    innermost: Loop,
}

/// How a `match` makes sure that some arm takes the value.
#[derive(Clone, Copy, PartialEq)]
enum Ending {
    /// An arm for each case.
    Cover,
    /// A last arm `_`.
    Default,
    /// Not at all, unless the arms before happen to do it.
    Nothing,
}

/// A pattern and the names that it declares.
#[derive(Default)]
struct Pattern {
    text: String,
    names: Vec<(String, Ty)>,
}

/// One program of a session.
struct Source {
    types: String,
    body: String,
}

impl Source {
    fn text(&self) -> String {
        format!("{}{}", self.types, self.body)
    }
}

/// A type with its own parameters as arguments.
fn own_type(number: usize, params: usize) -> Ty {
    Ty::Named(TypeNumber(number), (0..params).map(Ty::Param).collect())
}

fn field_types(fields: &[Field]) -> Vec<Ty> {
    fields.iter().map(|field| field.ty.clone()).collect()
}

impl Payload {
    fn types(&self) -> Vec<Ty> {
        match self {
            Payload::Unit => vec![],
            Payload::Tuple(types) => types.clone(),
            Payload::Named(fields) => field_types(fields),
        }
    }
}

/// What the programs before the current one declared.
struct Mark {
    names: usize,
    types: usize,
    declared_types: usize,
    declared_effects: bool,
}

struct Generator {
    random: Random,
    /// The types of the session so far, and the ones that every program has.
    types: Vec<TypeDecl>,
    /// How many of them are declared in the text.
    declared_types: usize,
    declared_effects: bool,
    /// What the host effect `Load` takes and answers.
    load: (Ty, Ty),
    /// How many global names there are where the current program ends on purpose.
    planted: Option<usize>,
    scopes: Vec<Scope>,
    functions: Vec<Function>,
    /// Chance in 1000 for an expression of a wrong type.
    mistakes: usize,
    counters: usize,
    /// Features of the current program that its text does not show.
    written: BTreeSet<&'static str>,
}

impl Generator {
    fn new(seed: u64) -> Self {
        let mut random = Random(seed);
        let mistakes = if random.percent(50) {
            0
        } else {
            1 + random.below(20)
        };
        let variant = |name, payload| Variant { name, payload };
        let holds = |index| Payload::Tuple(vec![Ty::Param(index)]);
        let types = vec![
            TypeDecl {
                params: 1,
                body: Body::Enum(vec![
                    variant("None", Payload::Unit),
                    variant("Some", holds(0)),
                ]),
            },
            TypeDecl {
                params: 2,
                body: Body::Enum(vec![variant("Ok", holds(0)), variant("Err", holds(1))]),
            },
            TypeDecl {
                params: 0,
                body: Body::Enum(vec![
                    variant("OutOfFuel", Payload::Unit),
                    variant("OutOfMemory", Payload::Unit),
                    variant("IndexOutOfBounds", Payload::Unit),
                    variant("DivisionByZero", Payload::Unit),
                    variant("Overflow", Payload::Unit),
                    variant("InvalidCast", Payload::Unit),
                    variant("NoMatch", Payload::Unit),
                    variant("HostError", Payload::Tuple(vec![Ty::Str])),
                    variant("Internal", Payload::Tuple(vec![Ty::Str])),
                ]),
            },
            TypeDecl {
                params: 1,
                body: Body::Struct(vec![Field {
                    name: "v",
                    ty: Ty::Param(0).option(),
                    mutable: true,
                }]),
            },
            TypeDecl {
                params: 1,
                body: Body::Struct(vec![Field {
                    name: "v",
                    ty: Ty::Vec(Box::new(Ty::Param(0))),
                    mutable: false,
                }]),
            },
        ];
        Self {
            random,
            types,
            declared_types: CELL.0,
            declared_effects: false,
            load: (Ty::Unit, Ty::Unit),
            planted: None,
            scopes: vec![Scope { names: vec![] }],
            functions: vec![Function {
                inside: Inside::Function,
                handled: Row::PURE,
                ret: None,
                row: Row::ROOT,
                innermost: Loop::None,
            }],
            mistakes,
            counters: 0,
            written: BTreeSet::new(),
        }
    }

    fn function(&mut self) -> &mut Function {
        self.functions.last_mut().expect("the program is one")
    }

    // Names

    fn row_here(&self) -> Row {
        self.functions.last().expect("the program is one").row
    }

    /// A name that the innermost scope does not have yet, nearly always.
    fn new_name(&mut self) -> String {
        let twice = self.random.percent(2);
        for _ in 0..20 {
            let name = *self.random.pick(&NAMES);
            let scope = self.scopes.last().expect("the global scope");
            if twice || scope.names.iter().all(|(taken, _)| taken != name) {
                return name.to_string();
            }
        }
        self.counters += 1;
        format!("x{}", self.counters)
    }

    /// A name for a `let`, which may shadow any other.
    fn let_name(&mut self) -> String {
        self.random.pick(&NAMES).to_string()
    }

    fn declare(&mut self, name: &str, entry: Entry) {
        let scope = self.scopes.last_mut().expect("the global scope");
        scope.names.push((name.to_string(), entry));
    }

    fn declare_value(&mut self, name: &str, ty: &Ty, mutable: bool) {
        let ty = ty.clone();
        self.declare(name, Entry::Value { ty, mutable });
    }

    /// Every name in scope with what it means here.
    fn visible(&self) -> Vec<(String, Entry)> {
        let mut seen: Vec<(String, Entry)> = vec![];
        for scope in self.scopes.iter().rev() {
            for (name, entry) in scope.names.iter().rev() {
                if seen.iter().all(|(taken, _)| taken != name) {
                    seen.push((name.clone(), entry.clone()));
                }
            }
        }
        seen
    }

    fn variables(&self, fits: impl Fn(&Ty, bool) -> bool) -> Vec<(String, Ty)> {
        self.visible()
            .into_iter()
            .filter_map(|(name, entry)| match entry {
                Entry::Value { ty, mutable } if fits(&ty, mutable) => Some((name, ty)),
                _ => None,
            })
            .collect()
    }

    fn generics(&self) -> Vec<Generic> {
        self.visible()
            .into_iter()
            .filter_map(|(name, entry)| match entry {
                Entry::Generic(shape, declared) => Some(Generic {
                    name,
                    shape,
                    declared,
                }),
                _ => None,
            })
            .collect()
    }

    /// Loose names for a value of type `ty`. In a program with mistakes the
    /// type may be another one.
    fn loose_names(&mut self, ty: &Ty) -> Vec<(String, Loose)> {
        let any = self.mistakes > 0 && self.random.percent(20);
        self.visible()
            .into_iter()
            .filter_map(|(name, entry)| match entry {
                Entry::Loose { kind, ty: aimed } if any || aimed == *ty => Some((name, kind)),
                _ => None,
            })
            .collect()
    }

    // Types

    fn ty(&mut self, depth: usize) -> Ty {
        let row = self.row();
        match self.random.below(if depth == 0 { 10 } else { 22 }) {
            // Elsewhere nothing can make one.
            21 if self.function().row.only(Row::FORKS) != Row::PURE => {
                Ty::Fiber(Box::new(self.ty(depth - 1)))
            }
            20 => {
                let handled = self.handled();
                let output = self.ty(depth - 1);
                let input = if self.random.percent(50) {
                    self.ty(depth - 1)
                } else {
                    output.clone()
                };
                Ty::Handler(Box::new(input), Box::new(output), handled, row)
            }
            0..=3 => Ty::I64,
            4 => Ty::F64,
            5 | 6 => Ty::Str,
            7 => Ty::Bool,
            8 => Ty::Unit,
            9 | 14..=16 => self.named_ty(depth.saturating_sub(1)),
            10 | 11 => Ty::Vec(Box::new(self.ty(depth - 1))),
            12 => {
                let count = 1 + self.random.below(3);
                Ty::Tuple((0..count).map(|_| self.ty(depth - 1)).collect())
            }
            13 => {
                let key = self.key_ty();
                Ty::Map(Box::new(key), Box::new(self.ty(depth - 1)))
            }
            _ => {
                let count = self.random.below(3);
                let params = (0..count).map(|_| self.ty(depth - 1)).collect();
                Ty::Fn(params, Box::new(self.ty(depth - 1)), row)
            }
        }
    }

    /// Mostly no effects.
    fn row(&mut self) -> Row {
        if self.random.percent(65) {
            return Row::PURE;
        }
        self.some_effects(Row::ROOT.with(Row::GET).with(Row::PUT).with(Row::FAIL))
    }

    /// One or two of `effects`, or none if there are none.
    fn some_effects(&mut self, effects: Row) -> Row {
        let effects: Vec<Row> = effects.each().collect();
        if effects.is_empty() {
            return Row::PURE;
        }
        let one = *self.random.pick(&effects);
        one.with(*self.random.pick(&effects))
    }

    /// The effects of a new handler.
    fn handled(&mut self) -> Row {
        self.some_effects(Row::HANDLED)
    }

    fn named_ty(&mut self, depth: usize) -> Ty {
        let number = self.random.below(self.types.len());
        let args = (0..self.types[number].params)
            .map(|_| self.ty(depth))
            .collect();
        Ty::Named(TypeNumber(number), args)
    }

    /// `ty` with another type somewhere inside.
    fn near_ty(&mut self, ty: &Ty) -> Ty {
        let mut near = ty.clone();
        if let Ty::Fn(_, _, row) | Ty::Handler(_, _, _, row) = &mut near {
            *row = self.row();
            return near;
        }
        let parts: Vec<&mut Ty> = match &mut near {
            Ty::Tuple(items) | Ty::Named(_, items) => items.iter_mut().collect(),
            Ty::Vec(item) | Ty::Fiber(item) => vec![item],
            Ty::Map(key, value) if self.random.percent(50) => vec![key, value],
            Ty::Map(_, value) => vec![value],
            _ => vec![],
        };
        let count = parts.len();
        if count == 0 {
            return self.ty(1);
        }
        let other = self.key_ty();
        *parts
            .into_iter()
            .nth(self.random.below(count))
            .expect("one of them") = other;
        near
    }

    fn key_ty(&mut self) -> Ty {
        if self.mistakes > 0 && self.random.percent(3) {
            return Ty::F64;
        }
        self.random.pick(&[Ty::I64, Ty::Str, Ty::Bool]).clone()
    }

    /// Declares one or two types, which can contain themselves and each other.
    fn declare_types(&mut self) {
        let first = self.types.len();
        let count = 1 + self.random.below(2);
        let params = *self.random.pick(&[0, 0, 1, 1, 2]);
        let mut declared = vec![];
        for number in first..first + count {
            let group = (first, count);
            let body = if self.random.percent(50) {
                Body::Struct(self.fields(params, group, 40))
            } else {
                let count = 1 + self.random.below(3);
                let variants = VARIANTS[..count].iter().enumerate();
                let variants = variants.map(|(index, name)| {
                    let payload = match self.random.below(3) {
                        0 => Payload::Unit,
                        1 => {
                            let mistake = usize::from(self.mistakes > 0);
                            Payload::Named(self.fields(params, group, mistake))
                        }
                        _ => {
                            let count = 1 + self.random.below(2);
                            let types = (0..count).map(|_| {
                                if index > 0 && self.random.percent(15) {
                                    own_type(number, params)
                                } else {
                                    self.part_ty(params, group)
                                }
                            });
                            Payload::Tuple(types.collect())
                        }
                    };
                    Variant { name, payload }
                });
                Body::Enum(variants.collect())
            };
            declared.push(TypeDecl { params, body });
        }
        self.types.extend(declared);
    }

    /// Fields of which about `mutable` in 100 are `mut`.
    fn fields(&mut self, params: usize, group: (usize, usize), mutable: usize) -> Vec<Field> {
        let mut names = NAMES.to_vec();
        (0..1 + self.random.below(3))
            .map(|_| Field {
                name: names.remove(self.random.below(names.len())),
                ty: self.part_ty(params, group),
                mutable: self.random.percent(mutable),
            })
            .collect()
    }

    /// The type of a field or a part of a payload. `group` is the number of the
    /// first type that is declared with this one, and how many there are. Only an
    /// `Option` of them can stand here, so that small values exist.
    fn part_ty(&mut self, params: usize, (first, count): (usize, usize)) -> Ty {
        if params > 0 && self.mistakes > 0 && self.random.percent(1) {
            // Irregular: the arguments grow with every level.
            let args = (0..params).map(|index| Ty::Param(index).option()).collect();
            return Ty::Named(TypeNumber(first), args).option();
        }
        match self.random.below(10) {
            0..=3 if params > 0 => Ty::Param(self.random.below(params)),
            4 | 5 => own_type(first + self.random.below(count), params).option(),
            6 if params > 0 => Ty::Vec(Box::new(Ty::Param(self.random.below(params)))),
            _ => self.ty(1),
        }
    }

    /// The text of the types that no program has declared yet.
    fn type_text(&mut self) -> String {
        let new = self.declared_types..self.types.len();
        self.declared_types = self.types.len();
        let mut text: String = new
            .map(|number| self.types[number].text(TypeNumber(number)))
            .collect();
        if !std::mem::replace(&mut self.declared_effects, true) {
            text += DECLARED_EFFECTS;
            self.load = (self.crossing_ty(), self.crossing_ty());
            let (argument, answer) = &self.load;
            writeln!(
                text,
                "host effect Load(x: {}) -> {};",
                argument.text(),
                answer.text()
            )
            .unwrap();
        }
        if self.mistakes > 0 && self.random.percent(3) {
            let number = self.random.below(self.types.len());
            text += &self.types[number].text(TypeNumber(number));
        }
        text
    }

    /// Whether `==` takes values of type `ty`.
    fn comparable(&self, ty: &Ty, seen: &mut Vec<Ty>) -> bool {
        match ty {
            Ty::Unit | Ty::Bool | Ty::I64 | Ty::F64 | Ty::Str => true,
            Ty::Vec(_)
            | Ty::Map(..)
            | Ty::Fn(..)
            | Ty::Fiber(_)
            | Ty::Handler(..)
            | Ty::Param(_) => false,
            Ty::Tuple(items) => items.iter().all(|item| self.comparable(item, seen)),
            Ty::Named(number, args) => {
                if seen.contains(ty) {
                    return true;
                }
                // Only a type that the checker refuses has so many parts.
                if seen.len() > 100 {
                    return false;
                }
                seen.push(ty.clone());
                self.types[number.0]
                    .parts()
                    .iter()
                    .all(|part| self.comparable(&part.at(args), seen))
            }
        }
    }

    /// Whether values of type `ty` can cross to the host.
    fn crosses(&self, ty: &Ty, seen: &mut Vec<Ty>) -> bool {
        match ty {
            Ty::Unit | Ty::Bool | Ty::I64 | Ty::F64 | Ty::Str => true,
            Ty::Fn(..) | Ty::Fiber(_) | Ty::Handler(..) | Ty::Param(_) => false,
            Ty::Vec(item) => self.crosses(item, seen),
            Ty::Map(key, value) => {
                matches!(**key, Ty::Bool | Ty::I64 | Ty::Str) && self.crosses(value, seen)
            }
            Ty::Tuple(items) => items.iter().all(|item| self.crosses(item, seen)),
            Ty::Named(number, args) => {
                if seen.contains(ty) {
                    return true;
                }
                if seen.len() > 100 {
                    return false;
                }
                seen.push(ty.clone());
                args.iter().all(|arg| self.crosses(arg, seen))
                    && self.types[number.0]
                        .parts()
                        .iter()
                        .all(|part| self.crosses(&part.at(args), seen))
            }
        }
    }

    fn crossing_ty(&mut self) -> Ty {
        if self.mistakes > 0 && self.random.percent(1) {
            return Ty::Fn(vec![], Box::new(Ty::I64), Row::PURE);
        }
        for _ in 0..10 {
            let ty = self.ty(2);
            if self.crosses(&ty, &mut vec![]) {
                return ty;
            }
        }
        Ty::I64
    }

    /// A value that the host makes up. It ends, because the first variant of an
    /// enum never contains the enum.
    fn host_value(&mut self, ty: &Ty, depth: usize) -> HostValue {
        let inner = depth.saturating_sub(1);
        match ty {
            Ty::Unit => HostValue::Unit,
            Ty::Bool => HostValue::Bool(self.random.percent(50)),
            Ty::I64 => HostValue::Int(self.random.below(6) as i64),
            Ty::F64 => HostValue::Float(*self.random.pick(&[0.0, 1.5, -2.0])),
            Ty::Str => HostValue::Str(self.random.pick(&["", "a", "bc"]).to_string()),
            Ty::Tuple(items) => {
                let items = items.iter().map(|item| self.host_value(item, inner));
                HostValue::Tuple(items.collect())
            }
            Ty::Vec(item) => {
                let count = self.random.below(3);
                HostValue::Array((0..count).map(|_| self.host_value(item, inner)).collect())
            }
            Ty::Map(key, value) => {
                let mut entries: Vec<(HostKey, HostValue)> = vec![];
                for _ in 0..self.random.below(3) {
                    let key = match self.host_value(key, 0) {
                        HostValue::Bool(key) => HostKey::Bool(key),
                        HostValue::Int(key) => HostKey::Int(key),
                        HostValue::Str(key) => HostKey::Str(key),
                        other => unreachable!("{other:?} is no key"),
                    };
                    if entries.iter().all(|(taken, _)| *taken != key) {
                        entries.push((key, self.host_value(value, inner)));
                    }
                }
                HostValue::Map(entries)
            }
            Ty::Named(number, args) => match self.types[number.0].body.clone() {
                Body::Struct(fields) => HostValue::Struct {
                    name: number.name(),
                    fields: self.host_fields(&fields, args, inner),
                },
                Body::Enum(variants) => {
                    let known = if depth == 0 { 1 } else { variants.len() };
                    let Variant { name, payload } = self.random.pick(&variants[..known]);
                    HostValue::Enum {
                        name: number.name(),
                        variant: name.to_string(),
                        payload: match payload {
                            Payload::Unit => HostPayload::Unit,
                            Payload::Tuple(types) => {
                                let types = types.iter().map(|ty| ty.at(args));
                                let values = types.map(|ty| self.host_value(&ty, inner));
                                HostPayload::Tuple(values.collect())
                            }
                            Payload::Named(fields) => {
                                HostPayload::Struct(self.host_fields(fields, args, inner))
                            }
                        },
                    }
                }
            },
            Ty::Param(_) | Ty::Fn(..) | Ty::Fiber(_) | Ty::Handler(..) => {
                unreachable!("{ty:?} cannot cross")
            }
        }
    }

    fn host_fields(
        &mut self,
        fields: &[Field],
        args: &[Ty],
        depth: usize,
    ) -> Vec<(String, HostValue)> {
        let mut values: Vec<_> = fields
            .iter()
            .map(|field| {
                let value = self.host_value(&field.ty.at(args), depth);
                (field.name.to_string(), value)
            })
            .collect();
        if self.random.percent(50) {
            values.reverse();
        }
        values
    }

    /// Whether `value` is a `ty`. This is not what the runtime uses.
    fn fits(&self, value: &HostValue, ty: &Ty) -> bool {
        let all = |values: &[HostValue], types: &[Ty]| {
            values.len() == types.len()
                && values
                    .iter()
                    .zip(types)
                    .all(|(value, ty)| self.fits(value, ty))
        };
        let named = |values: &[(String, HostValue)], fields: &[Field], args: &[Ty]| {
            values.len() == fields.len()
                && fields.iter().all(|field| {
                    let value = values.iter().find(|(name, _)| name == field.name);
                    value.is_some_and(|(_, value)| self.fits(value, &field.ty.at(args)))
                })
        };
        match (value, ty) {
            (HostValue::Unit, Ty::Unit)
            | (HostValue::Bool(_), Ty::Bool)
            | (HostValue::Int(_), Ty::I64)
            | (HostValue::Float(_), Ty::F64)
            | (HostValue::Str(_), Ty::Str) => true,
            (HostValue::Tuple(values), Ty::Tuple(types)) => all(values, types),
            (HostValue::Array(values), Ty::Vec(item)) => {
                values.iter().all(|value| self.fits(value, item))
            }
            (HostValue::Map(entries), Ty::Map(key, item)) => {
                entries.iter().all(|(found, value)| {
                    let key_fits = matches!(
                        (found, &**key),
                        (HostKey::Bool(_), Ty::Bool)
                            | (HostKey::Int(_), Ty::I64)
                            | (HostKey::Str(_), Ty::Str)
                    );
                    key_fits && self.fits(value, item)
                })
            }
            (HostValue::Struct { name, fields }, Ty::Named(number, args)) => {
                let body = &self.types[number.0].body;
                *name == number.name()
                    && matches!(body, Body::Struct(declared) if named(fields, declared, args))
            }
            (
                HostValue::Enum {
                    name,
                    variant,
                    payload,
                },
                Ty::Named(number, args),
            ) => {
                let Body::Enum(variants) = &self.types[number.0].body else {
                    return false;
                };
                let declared = variants.iter().find(|declared| declared.name == variant);
                *name == number.name()
                    && match (declared.map(|declared| &declared.payload), payload) {
                        (Some(Payload::Unit), HostPayload::Unit) => true,
                        (Some(Payload::Tuple(types)), HostPayload::Tuple(values)) => {
                            let types: Vec<Ty> = types.iter().map(|ty| ty.at(args)).collect();
                            all(values, &types)
                        }
                        (Some(Payload::Named(declared)), HostPayload::Struct(fields)) => {
                            named(fields, declared, args)
                        }
                        _ => false,
                    }
            }
            _ => false,
        }
    }

    // Structs, enums, and maps

    /// A value of a declared type. Without a `depth` it is a small one.
    fn construct(&mut self, number: TypeNumber, args: &[Ty], depth: Option<usize>) -> String {
        let name = number.name();
        match self.types[number.0].body.clone() {
            Body::Struct(fields) => {
                self.written.insert("struct literal");
                format!("{name} {}", self.given_fields(&fields, args, depth))
            }
            Body::Enum(variants) => {
                self.written.insert("enum value");
                let count = match depth {
                    None if number != OPTION => 1,
                    // Small values of a type that contains itself must end.
                    None if matches!(args, [Ty::Named(..)]) && self.random.percent(80) => 1,
                    _ => variants.len(),
                };
                let Variant {
                    name: variant,
                    payload,
                } = &variants[self.random.below(count)];
                if self.mistakes > 0 && self.random.percent(1) {
                    return format!("{name}::{variant}");
                }
                let mut types = match payload {
                    Payload::Unit => return format!("{name}::{variant}"),
                    Payload::Named(fields) => {
                        let fields = self.given_fields(fields, args, depth);
                        return format!("{name}::{variant} {fields}");
                    }
                    Payload::Tuple(types) => types.clone(),
                };
                if self.mistakes > 0 && self.random.percent(1) {
                    types.push(Ty::I64);
                }
                let parts = types.iter().map(|ty| self.part(&ty.at(args), depth));
                let parts: Vec<_> = parts.collect();
                format!("{name}::{variant}({})", parts.join(", "))
            }
        }
    }

    fn part(&mut self, ty: &Ty, depth: Option<usize>) -> String {
        match depth {
            Some(depth) => self.expr(ty, depth),
            None => self.small_expr(ty),
        }
    }

    /// The fields of a literal in any order.
    fn given_fields(&mut self, fields: &[Field], args: &[Ty], depth: Option<usize>) -> String {
        let mut left = fields.to_vec();
        let mut given = vec![];
        if self.mistakes > 0 && self.random.percent(2) {
            if self.random.percent(50) {
                left.pop();
            } else {
                // Unknown, or given twice.
                given.push(format!("{}: 1", self.random.pick(&NAMES)));
            }
        }
        while !left.is_empty() {
            let field = left.remove(self.random.below(left.len()));
            let ty = field.ty.at(args);
            let short = self.variables(|found, _| *found == ty);
            given.push(if short.iter().any(|(name, _)| name == field.name) {
                field.name.to_string()
            } else {
                format!("{}: {}", field.name, self.part(&ty, depth))
            });
        }
        format!("{{ {} }}", given.join(", "))
    }

    /// The variables and the fields of the ones that are structs, with whether
    /// they can be assigned.
    fn places(&self, fits: impl Fn(&Ty, bool) -> bool) -> Vec<(String, Ty)> {
        let mut places = self.variables(&fits);
        for (path, ty) in self.variables(|ty, _| matches!(ty, Ty::Named(..))) {
            for (field, ty, mutable) in self.fields_of(&ty) {
                if fits(&ty, mutable) {
                    places.push((format!("{path}.{field}"), ty));
                }
            }
        }
        places
    }

    fn fields_of(&self, ty: &Ty) -> Vec<(&'static str, Ty, bool)> {
        let Ty::Named(number, args) = ty else {
            return vec![];
        };
        let Body::Struct(fields) = &self.types[number.0].body else {
            return vec![];
        };
        let fields = fields.iter();
        fields
            .map(|field| (field.name, field.ty.at(args), field.mutable))
            .collect()
    }

    /// A call of a method of a map that gives a `ty`.
    fn map_call(&mut self, ty: &Ty, depth: usize) -> Option<String> {
        let fits = |key: &Ty, value: &Ty| match ty {
            Ty::Bool | Ty::I64 => true,
            Ty::Vec(item) => **item == *key,
            Ty::Named(OPTION, args) => args[0] == *value,
            _ => false,
        };
        let maps = self.variables(|found, _| match found {
            Ty::Map(key, value) => fits(key, value),
            _ => false,
        });
        if maps.is_empty() {
            return None;
        }
        self.written.insert("map");
        let (name, Ty::Map(key, value)) = self.random.pick(&maps).clone() else {
            unreachable!("picked maps");
        };
        Some(match ty {
            Ty::Bool => format!("{name}.contains_key({})", self.expr(&key, depth)),
            Ty::I64 => format!("{name}.len()"),
            Ty::Vec(_) => format!("{name}.keys()"),
            _ => match self.random.below(4) {
                0 => {
                    let key = self.expr(&key, depth);
                    format!("{name}.insert({key}, {})", self.expr(&value, depth))
                }
                1 => format!("{name}.remove({})", self.expr(&key, depth)),
                _ => format!("{name}.get({})", self.small_expr(&key)),
            },
        })
    }

    // Expressions

    fn expr(&mut self, ty: &Ty, depth: usize) -> String {
        if self.mistakes > 0 && self.random.below(1000) < self.mistakes {
            if self.random.percent(40) {
                return self.near_expr(ty, depth);
            }
            let other = self.ty(1);
            // An operator after a closure would belong to the body of the closure.
            return format!("({})", self.right_expr(&other, depth));
        }
        self.right_expr(ty, depth)
    }

    /// An expression of a type that is nearly `ty`.
    fn near_expr(&mut self, ty: &Ty, depth: usize) -> String {
        let near = self.near_ty(ty);
        let value = self.right_expr(&near, depth);
        format!("({{ let z: {} = {value}; z }})", near.text())
    }

    /// An expression in a place that does not tell its type. `Result::Ok(1)`
    /// alone leaves open what an error is.
    fn free_expr(&mut self, ty: &Ty, depth: usize) -> String {
        let value = self.expr(ty, depth);
        if ty.is_plain() || self.random.percent(8) {
            return value;
        }
        format!("({{ let z: {} = {value}; z }})", ty.text())
    }

    fn right_expr(&mut self, ty: &Ty, depth: usize) -> String {
        if depth == 0 || self.random.percent(35) {
            return self.small_expr(ty);
        }
        match self.random.below(30) {
            27 => match self.performable(Row::LOAD) {
                Some(load) if self.load.1 == *ty => format!("({})", self.perform(load, depth - 1)),
                _ => self.own_expr(ty, depth - 1),
            },
            28 | 29 => self.join_value(ty, depth - 1),
            21 | 22 => self.handle(ty, depth - 1),
            23 => self.handle_with(ty, depth - 1),
            24 => self.pass_state(ty, depth - 1),
            25 | 26 => self.call_stored(ty, depth - 1),
            16 => self.loose_use(ty, depth - 1),
            17..=19 => {
                let fields = self.places(|found, _| found == ty);
                let fields: Vec<_> = fields
                    .iter()
                    .filter(|(path, _)| path.contains('.'))
                    .collect();
                if fields.is_empty() {
                    return self.own_expr(ty, depth - 1);
                }
                self.written.insert("field read");
                self.random.pick(&fields).0.clone()
            }
            20 => match self.map_call(ty, depth - 1) {
                Some(call) => call,
                None => self.own_expr(ty, depth - 1),
            },
            0 => self.if_else(ty, depth - 1),
            1 | 2 => self.match_on(ty, depth - 1),
            3 => self.block(ty, depth - 1),
            4 | 5 => self.call(ty, depth - 1),
            6 => self.immediate_call(ty, depth - 1),
            7 | 8 => self.generic_call(ty, depth - 1),
            9 => {
                let item = self.expr(ty, depth - 1);
                let index = if self.mistakes > 0 && self.random.percent(10) {
                    let ty = self.ty(0);
                    self.small_expr(&ty)
                } else {
                    self.random.below(2).to_string()
                };
                format!("[{item}, {}][{index}]", self.expr(ty, 0))
            }
            10 => self.leave(ty, depth - 1),
            _ => self.own_expr(ty, depth - 1),
        }
    }

    /// A variable or a literal.
    fn small_expr(&mut self, ty: &Ty) -> String {
        let variables = self.variables(|found, _| found == ty);
        if !variables.is_empty() && self.random.percent(75) {
            return self.random.pick(&variables).0.clone();
        }
        if matches!(ty, Ty::Named(OPTION, _)) && self.random.percent(50) {
            let generics = self.generics();
            if let Some(nothing) = generics.iter().find(|it| it.shape == Shape::Nothing) {
                self.written.insert("use of a generic value");
                return nothing.name.clone();
            }
        }
        match ty {
            Ty::Unit => "()".into(),
            Ty::Bool => self.random.pick(&["true", "false"]).to_string(),
            Ty::I64 => self.random.below(6).to_string(),
            Ty::F64 => self
                .random
                .pick(&["0.0", "1.5", "2.0", "Math::PI"])
                .to_string(),
            Ty::Str => self.random.pick(&["\"\"", "\"a\"", "\"bc\""]).to_string(),
            Ty::Tuple(items) => {
                let items: Vec<_> = items.iter().map(|item| self.small_expr(item)).collect();
                format!("({},)", items.join(", "))
            }
            Ty::Vec(item) => {
                let count = usize::from(self.random.percent(85)) + self.random.below(2);
                let items: Vec<_> = (0..count).map(|_| self.small_expr(item)).collect();
                format!("[{}]", items.join(", "))
            }
            Ty::Map(..) => "Map::new()".into(),
            Ty::Fiber(item) => match self.performable(Row::FORKS) {
                Some(effect) => format!("({})", self.fork(item, effect, 0)),
                None => format!("({{ let z: Vec<{}> = []; z[0] }})", ty.text()),
            },
            Ty::Named(number, args) => self.construct(*number, args, None),
            Ty::Param(_) => unreachable!("only declarations have parameters"),
            Ty::Fn(params, ret, row) => self.closure(params, ret, *row, 0),
            Ty::Handler(input, output, handled, row) => {
                self.handler(input, output, *handled, *row, 0)
            }
        }
    }

    /// The operators and methods that give a `ty`.
    fn own_expr(&mut self, ty: &Ty, depth: usize) -> String {
        match ty {
            Ty::Unit => self.action(depth),
            Ty::Bool => {
                let choice = self.random.below(4);
                match choice {
                    0 => {
                        let op = *self.random.pick(&["&&", "||"]);
                        format!("({} {op} {})", self.expr(ty, depth), self.expr(ty, depth))
                    }
                    1 => format!("!{}", self.expr(ty, depth)),
                    2 => {
                        let operand = self.random.pick(&[Ty::I64, Ty::F64, Ty::Str]).clone();
                        let op = *self.random.pick(&["<", "<=", ">", ">="]);
                        self.binary(&operand, op, depth)
                    }
                    _ => {
                        let pair = Ty::Tuple(vec![Ty::I64, Ty::Str]);
                        let kinds = [Ty::I64, Ty::Str, Ty::Bool, Ty::Unit, pair];
                        let mut operand = self.random.pick(&kinds).clone();
                        let any = self.mistakes > 0 && self.random.percent(30);
                        for _ in 0..3 {
                            let named = self.named_ty(0);
                            if any || self.comparable(&named, &mut vec![]) {
                                self.written.insert("equality of declared types");
                                operand = named;
                                break;
                            }
                        }
                        let op = *self.random.pick(&["==", "!="]);
                        self.binary(&operand, op, depth)
                    }
                }
            }
            Ty::I64 => match self.random.below(8) {
                6 | 7 => {
                    let answers = Row::ASK.with(Row::GET);
                    match self.performable(answers) {
                        Some(effect) => format!("({})", self.perform(effect, depth)),
                        None => self.small_expr(ty),
                    }
                }
                0 => {
                    let item = self.ty(0);
                    format!("{}.len()", self.receiver(&Ty::Vec(Box::new(item)), depth))
                }
                1 => format!("{}.len()", self.receiver(&Ty::Str, depth)),
                2 => format!("({} as i64)", self.expr(&Ty::F64, depth)),
                3 => format!("-({})", self.expr(ty, depth)),
                _ => {
                    let op = *self.random.pick(&["+", "+", "-", "*", "/", "%"]);
                    self.binary(ty, op, depth)
                }
            },
            Ty::F64 => match self.random.below(4) {
                0 => format!("({} as f64)", self.expr(&Ty::I64, depth)),
                1 => format!("Math::floor({})", self.expr(ty, depth)),
                2 => format!(
                    "Math::max({}, {})",
                    self.expr(ty, depth),
                    self.expr(ty, depth)
                ),
                _ => {
                    let op = *self.random.pick(&["+", "-", "*", "/", "%"]);
                    self.binary(ty, op, depth)
                }
            },
            Ty::Str => self.binary(ty, "+", depth),
            Ty::Tuple(items) => {
                let items: Vec<_> = items.iter().map(|item| self.expr(item, depth)).collect();
                format!("({},)", items.join(", "))
            }
            Ty::Vec(item) => {
                let count = 1 + self.random.below(3);
                let items: Vec<_> = (0..count).map(|_| self.expr(item, depth)).collect();
                format!("[{}]", items.join(", "))
            }
            Ty::Map(key, value) => {
                self.written.insert("map");
                let mut text = format!("({{ let z: {} = Map::new(); ", ty.text());
                for _ in 0..1 + self.random.below(2) {
                    let key = self.expr(key, 0);
                    let value = self.expr(value, depth);
                    write!(text, "z.insert({key}, {value}); ").unwrap();
                }
                text + "z })"
            }
            Ty::Named(RESULT, args)
                if args[1] == Ty::Named(FAULT, vec![])
                    && Row::JOIN.fits(self.function().row)
                    && self.random.percent(60) =>
            {
                self.join(&args[0], depth)
            }
            Ty::Named(number, args) => self.construct(*number, args, Some(depth)),
            Ty::Fiber(item) => match self.performable(Row::FORKS) {
                Some(effect) => format!("({})", self.fork(item, effect, depth)),
                None => self.small_expr(ty),
            },
            Ty::Param(_) => unreachable!("only declarations have parameters"),
            Ty::Fn(params, ret, row) => self.closure(params, ret, *row, depth),
            Ty::Handler(input, output, handled, row) => {
                self.handler(input, output, *handled, *row, depth)
            }
        }
    }

    fn binary(&mut self, operand: &Ty, op: &str, depth: usize) -> String {
        format!(
            "({} {op} {})",
            self.free_expr(operand, depth),
            self.expr(operand, depth)
        )
    }

    /// The type of a receiver must be known, so this is mostly a variable.
    fn receiver(&mut self, ty: &Ty, depth: usize) -> String {
        let wants_vec = matches!(ty, Ty::Vec(_));
        let variables = self.variables(|found, _| match found {
            Ty::Vec(_) => wants_vec,
            Ty::Str => !wants_vec,
            _ => false,
        });
        if variables.is_empty() {
            return format!("({})", self.free_expr(ty, depth));
        }
        self.random.pick(&variables).0.clone()
    }

    fn if_else(&mut self, ty: &Ty, depth: usize) -> String {
        let test = self.expr(&Ty::Bool, depth);
        format!(
            "(if {test} {} else {})",
            self.block(ty, depth),
            self.block(ty, depth)
        )
    }

    fn match_on(&mut self, ty: &Ty, depth: usize) -> String {
        let subject = match self.random.below(8) {
            0 => Ty::Bool,
            1 => Ty::Tuple(vec![self.ty(1), self.ty(0)]),
            2 => Ty::Vec(Box::new(self.ty(1))),
            3..=5 => self.named_ty(1),
            _ => self.ty(1),
        };
        // In parentheses, because a struct literal cannot stand before a `{`.
        let mut text = format!("(match ({}) {{ ", self.free_expr(&subject, depth));
        let ending = match subject {
            Ty::Bool if self.random.percent(70) => Ending::Cover,
            Ty::Named(..) | Ty::Tuple(_) if self.random.percent(70) => Ending::Cover,
            _ if self.random.percent(98) => Ending::Default,
            _ => Ending::Nothing,
        };
        let mut cover = match ending {
            Ending::Cover if self.mistakes > 0 && self.random.percent(4) => {
                let other = self.named_ty(0);
                self.cover(&other, 2)
            }
            Ending::Cover => self.cover(&subject, 2),
            Ending::Default | Ending::Nothing => vec![],
        };
        let leaves_out = cover.len() > 1 && self.mistakes > 0 && self.random.percent(20);
        if leaves_out {
            cover.remove(self.random.below(cover.len()));
        }
        // A guard can change what the match looks at, so that no arm takes it
        // although one arm would take each value. The checker allows that.
        let guards = ending != Ending::Nothing && !leaves_out;
        let arms = self.random.below(3);
        for _ in 0..arms {
            self.arm(&subject, ty, guards, depth, &mut text);
        }
        if cover.len() > 1 {
            self.written.insert("arm for each variant");
        }
        for pattern in cover {
            self.scopes.push(Scope { names: vec![] });
            for (name, ty) in &pattern.names {
                self.declare_value(name, ty, false);
            }
            write!(text, "{} => {}, ", pattern.text, self.expr(ty, depth)).unwrap();
            self.scopes.pop();
        }
        if ending == Ending::Default {
            write!(text, "_ => {}", self.expr(ty, depth)).unwrap();
        }
        text + " })"
    }

    /// Patterns that take every value of `subject` together. Up to `depth`
    /// patterns inside each other can fail.
    fn cover(&mut self, subject: &Ty, depth: usize) -> Vec<Pattern> {
        let any = vec![(String::new(), vec![])];
        let shapes: Vec<(String, Vec<(Option<&'static str>, Ty)>)> = match subject {
            _ if depth == 0 => any,
            Ty::Bool => vec![("true".into(), vec![]), ("false".into(), vec![])],
            Ty::Tuple(items) => {
                let items = items.iter().map(|item| (None, item.clone()));
                vec![(String::new(), items.collect())]
            }
            Ty::Named(number, args) => {
                let named = |fields: &[Field]| -> Vec<_> {
                    let fields = fields.iter();
                    fields
                        .map(|field| (Some(field.name), field.ty.at(args)))
                        .collect()
                };
                let name = number.name();
                match &self.types[number.0].body {
                    Body::Struct(fields) => vec![(name, named(fields))],
                    Body::Enum(variants) => {
                        let variants = variants.iter().map(|variant| {
                            let parts = match &variant.payload {
                                Payload::Unit => vec![],
                                Payload::Tuple(types) => {
                                    types.iter().map(|ty| (None, ty.at(args))).collect()
                                }
                                Payload::Named(fields) => named(fields),
                            };
                            (format!("{name}::{}", variant.name), parts)
                        });
                        variants.collect()
                    }
                }
            }
            _ => any,
        };
        let mut cover = vec![];
        for (head, parts) in shapes {
            if parts.is_empty() {
                let mut pattern = Pattern::default();
                pattern.text = if head.is_empty() {
                    self.binding(subject, &mut pattern.names)
                } else {
                    head
                };
                cover.push(pattern);
                continue;
            }
            // One part is split further, and the others take anything.
            let split = self.random.below(parts.len());
            if depth > 1 && matches!(parts[split].1, Ty::Named(..)) {
                self.written.insert("nested pattern");
            }
            for inner in self.cover(&parts[split].1, depth - 1) {
                let mut names = inner.names;
                let mut texts = vec![];
                for (index, (field, ty)) in parts.iter().enumerate() {
                    let text = if index == split {
                        inner.text.clone()
                    } else {
                        self.binding(ty, &mut names)
                    };
                    texts.push(match field {
                        Some(field) => format!("{field}: {text}"),
                        None => text,
                    });
                }
                let named = parts[0].0.is_some();
                let text = match (texts.join(", "), named) {
                    (texts, true) => format!("{head} {{ {texts} }}"),
                    (texts, false) if head.is_empty() => format!("({texts},)"),
                    (texts, false) => format!("{head}({texts})"),
                };
                cover.push(Pattern { text, names });
            }
        }
        cover
    }

    /// A name or a `_`.
    fn binding(&mut self, ty: &Ty, names: &mut Vec<(String, Ty)>) -> String {
        let name = *self.random.pick(&NAMES);
        if self.random.percent(30) || names.iter().any(|(taken, _)| taken == name) {
            return "_".into();
        }
        let believed = if self.mistakes > 0 && self.random.percent(4) {
            self.ty(0)
        } else {
            ty.clone()
        };
        names.push((name.to_string(), believed));
        name.to_string()
    }

    fn arm(&mut self, subject: &Ty, ty: &Ty, guards: bool, depth: usize, text: &mut String) {
        self.scopes.push(Scope { names: vec![] });
        let pattern = if self.mistakes > 0 && self.random.percent(2) {
            let other = self.ty(1);
            self.pattern(&other)
        } else {
            self.pattern(subject)
        };
        write!(text, "{pattern} ").unwrap();
        if guards && self.random.percent(25) {
            write!(text, "if {} ", self.expr(&Ty::Bool, depth)).unwrap();
        }
        write!(text, "=> {}, ", self.expr(ty, depth)).unwrap();
        self.scopes.pop();
    }

    fn pattern(&mut self, subject: &Ty) -> String {
        match (subject, self.random.below(10)) {
            (_, 0..=2) => {
                let name = self.new_name();
                if self.mistakes > 0 && self.random.percent(4) {
                    let believed = self.ty(0);
                    self.declare_value(&name, &believed, false);
                } else {
                    self.declare_value(&name, subject, false);
                }
                name
            }
            (_, 3) => "_".into(),
            (Ty::Tuple(items), _) => {
                let items: Vec<_> = items.iter().map(|item| self.pattern(item)).collect();
                format!("({},)", items.join(", "))
            }
            (Ty::Vec(item), _) => {
                let count = self.random.below(3);
                let items: Vec<_> = (0..count).map(|_| self.pattern(item)).collect();
                format!("[{}]", items.join(", "))
            }
            (Ty::Unit, _) => "()".into(),
            (Ty::Bool, _) => self.random.pick(&["true", "false"]).to_string(),
            (Ty::I64, _) => self.random.pick(&["0", "1", "-1", "2"]).to_string(),
            (Ty::F64, _) => self.random.pick(&["0.0", "1.5"]).to_string(),
            (Ty::Str, _) => self.random.pick(&["\"\"", "\"a\""]).to_string(),
            (Ty::Named(number, args), _) => self.record_pattern(*number, args),
            (Ty::Map(..) | Ty::Fn(..) | Ty::Fiber(_) | Ty::Handler(..) | Ty::Param(_), _) => {
                "_".into()
            }
        }
    }

    /// A pattern for one variant, or for a struct.
    fn record_pattern(&mut self, number: TypeNumber, args: &[Ty]) -> String {
        let name = number.name();
        let (head, fields) = match self.types[number.0].body.clone() {
            Body::Struct(fields) => (name, fields),
            Body::Enum(variants) => {
                let variant = self.random.pick(&variants);
                let head = format!("{name}::{}", variant.name);
                if self.mistakes > 0 && self.random.percent(5) {
                    return head;
                }
                match &variant.payload {
                    Payload::Unit => return head,
                    Payload::Tuple(types) => {
                        let parts = types.iter().map(|ty| self.pattern(&ty.at(args)));
                        let mut parts: Vec<_> = parts.collect();
                        if self.mistakes > 0 && self.random.percent(5) {
                            parts.push("_".into());
                        }
                        return format!("{head}({})", parts.join(", "));
                    }
                    Payload::Named(fields) => (head, fields.clone()),
                }
            }
        };
        let mut parts = vec![];
        let mut open = false;
        for field in fields {
            let ty = field.ty.at(args);
            let scope = self.scopes.last().expect("the scope of the arm");
            let free = scope.names.iter().all(|(taken, _)| taken != field.name);
            match self.random.below(10) {
                0..=2 => open = true,
                3..=5 if free => {
                    self.declare_value(field.name, &ty, false);
                    parts.push(field.name.to_string());
                }
                _ => parts.push(format!("{}: {}", field.name, self.pattern(&ty))),
            }
        }
        if self.mistakes > 0 && self.random.percent(8) {
            open = !open;
        }
        if open {
            parts.push("..".into());
        }
        format!("{head} {{ {} }}", parts.join(", "))
    }

    fn call(&mut self, ty: &Ty, depth: usize) -> String {
        let may = self.function().row;
        let functions = self.variables(|found, _| match found {
            Ty::Fn(_, ret, row) => **ret == *ty && row.fits(may),
            _ => false,
        });
        if functions.is_empty() {
            return self.small_expr(ty);
        }
        let (name, Ty::Fn(params, ..)) = self.random.pick(&functions).clone() else {
            unreachable!("picked functions");
        };
        let args: Vec<_> = params.iter().map(|param| self.expr(param, depth)).collect();
        format!("{name}({})", args.join(", "))
    }

    fn immediate_call(&mut self, ty: &Ty, depth: usize) -> String {
        let param = self.ty(1);
        let row = self.function().row;
        let arg = self.free_expr(&param, depth);
        format!("({})({arg})", self.closure(&[param], ty, row, depth))
    }

    fn generic_call(&mut self, ty: &Ty, depth: usize) -> String {
        let generics = self.generics();
        if generics.is_empty() {
            return self.small_expr(ty);
        }
        let generic = self.random.pick(&generics).clone();
        match self.call_of(&generic, ty, depth) {
            Some(call) => call,
            None => self.own_expr(ty, depth),
        }
    }

    /// A call that gives a `ty`, if the shape of the function has one.
    fn call_of(&mut self, generic: &Generic, ty: &Ty, depth: usize) -> Option<String> {
        let row = self.function().row;
        let name = &generic.name;
        let args = match (generic.shape, ty) {
            (Shape::Same, _) => self.free_expr(ty, depth),
            (Shape::Wrap, Ty::Vec(item)) => self.free_expr(item, depth),
            (Shape::Swap, Ty::Tuple(items)) if items.len() == 2 => {
                let (first, second) = (
                    self.free_expr(&items[1], depth),
                    self.free_expr(&items[0], depth),
                );
                format!("{first}, {second}")
            }
            (Shape::Apply, _) => {
                let param = self.ty(0);
                let arg = self.free_expr(&param, depth);
                format!("{}, {arg}", self.closure(&[param], ty, row, depth))
            }
            (Shape::Hold, Ty::Named(OPTION, items)) | (Shape::Fill, Ty::Named(CELL, items)) => {
                self.free_expr(&items[0], depth)
            }
            (Shape::Open, _) => {
                let option = self.free_expr(&ty.clone().option(), depth);
                format!("{option}, {}", self.expr(ty, depth))
            }
            (Shape::Nothing, Ty::Named(OPTION, _)) => {
                self.written.insert("use of a generic value");
                return Some(name.clone());
            }
            (Shape::Map, Ty::Vec(item)) => {
                let param = self.ty(0);
                let xs = self.free_expr(&Ty::Vec(Box::new(param.clone())), depth);
                format!("{xs}, {}", self.closure(&[param], item, row, depth))
            }
            (Shape::Supply, _) => self.closure(&[], ty, row.with(Row::GET), depth),
            (Shape::Catch, _) => {
                let body = self.closure(&[], ty, row.with(Row::FAIL), depth);
                format!("{body}, {}", self.free_expr(ty, depth))
            }
            (Shape::Answer, _) => {
                return Some(self.with_generic(generic, ty, Row::GET, depth));
            }
            (Shape::Attempt, Ty::Named(OPTION, items)) => {
                return Some(self.with_generic(generic, &items[0], Row::FAIL, depth));
            }
            (Shape::Run, _) => {
                let input = self.ty(0);
                let handler =
                    Ty::Handler(Box::new(input.clone()), Box::new(ty.clone()), Row::GET, row);
                let handler = self.free_expr(&handler, depth);
                let body = self.closure(&[], &input, row.with(Row::GET), depth);
                format!("{handler}, {body}")
            }
            _ => return None,
        };
        self.written.insert(match generic.declared {
            Declared::Fn => "call of a generic fn",
            Declared::Closure => "call of a generic closure",
        });
        Some(format!("{name}({args})"))
    }

    fn loose_use(&mut self, ty: &Ty, depth: usize) -> String {
        let names = self.loose_names(ty);
        if names.is_empty() {
            return self.own_expr(ty, depth);
        }
        let (name, kind) = self.random.pick(&names).clone();
        let value = self.expr(ty, depth);
        kind.apply(&name, &value)
    }

    /// `return`, `break` or `continue` in one branch, a value in the other.
    fn leave(&mut self, ty: &Ty, depth: usize) -> String {
        let test = self.expr(&Ty::Bool, depth);
        let value = self.expr(ty, depth);
        let in_loop = self.function().innermost == Loop::Body;
        let way = match self.function().ret.clone() {
            _ if in_loop && self.random.percent(60) => {
                self.random.pick(&["break", "continue"]).to_string()
            }
            _ if Row::FAIL.fits(self.function().row) && self.random.percent(60) => {
                self.perform(Row::FAIL, depth)
            }
            Some(ret) => format!("return {}", self.expr(&ret, depth)),
            None => match self.wrong_way(depth) {
                Some(way) => way,
                None => return value,
            },
        };
        if self.random.percent(50) {
            format!("(if {test} {{ {way} }} else {{ {value} }})")
        } else {
            format!("(match {test} {{ true => {value}, _ => {way} }})")
        }
    }

    /// A `return` or a `break` out of the `handle` around, which is a mistake.
    fn wrong_way(&mut self, depth: usize) -> Option<String> {
        if self.mistakes == 0 || self.random.percent(50) {
            return None;
        }
        // To the parser a `handler` is outside of every loop, but not a `handle`.
        let handles = self.functions.iter().rev();
        let handles = handles.take_while(|it| it.inside == Inside::Handle).count();
        let around = self.functions.len() - handles;
        let around = &self.functions[around.saturating_sub(1)..];
        let mut loops = around.iter().rev().map(|it| it.innermost);
        if loops.find(|it| *it != Loop::None) == Some(Loop::Body) {
            return Some("break".into());
        }
        let mut functions = self.functions.iter().rev();
        let function = functions.find(|it| it.inside == Inside::Function)?;
        let ret = function.ret.clone()?;
        Some(format!("return {}", self.expr(&ret, depth)))
    }

    // Handlers

    /// One of `effects` that the code here may perform. In a program with
    /// mistakes it may be another one.
    fn performable(&mut self, effects: Row) -> Option<Row> {
        let any = self.mistakes > 0 && self.random.percent(3);
        let row = self.function().row;
        let effects = effects.each().filter(|effect| any || effect.fits(row));
        let effects: Vec<Row> = effects.collect();
        (!effects.is_empty()).then(|| *self.random.pick(&effects))
    }

    fn perform(&mut self, effect: Row, depth: usize) -> String {
        if effect.fits(Row::FORKS) {
            let item = self.ty(0);
            return self.fork(&item, effect, depth.saturating_sub(1));
        }
        if effect == Row::JOIN {
            let item = self.joinable().unwrap_or(Ty::I64);
            return self.join(&item, depth);
        }
        let arg = if effect.takes_argument() {
            let ty = self.argument(effect);
            self.expr(&ty, depth.min(1))
        } else {
            String::new()
        };
        format!("perform {}!({arg})", effect.name())
    }

    /// The type of the argument of an effect that takes one.
    fn argument(&self, effect: Row) -> Ty {
        match effect {
            Row::LOAD => self.load.0.clone(),
            _ => Ty::I64,
        }
    }

    /// What a `perform` of an effect that a `handle` can handle evaluates to, if
    /// it does.
    fn answer(&self, effect: Row) -> Option<Ty> {
        match effect {
            Row::GC | Row::PUT => Some(Ty::Unit),
            Row::ASK | Row::GET => Some(Ty::I64),
            Row::LOAD => Some(self.load.1.clone()),
            _ => None,
        }
    }

    fn fork(&mut self, item: &Ty, effect: Row, depth: usize) -> String {
        self.written.insert("fork");
        let row = self.thunk_row(depth);
        let thunk = self.thunk(item, row, depth);
        if effect == Row::FORK {
            return format!("perform Fork!({thunk})");
        }
        self.written.insert("fork with options");
        let fuel = match self.random.below(3) {
            0 => "Option::None".to_string(),
            _ => format!("Option::Some({})", 20 + self.random.below(500)),
        };
        format!("perform ForkWith!({thunk}, ForkOptions {{ fuel: {fuel} }})")
    }

    /// What a fiber performs. It starts outside of every `handle`, wherever the
    /// `Fork` is.
    fn thunk_row(&mut self, depth: usize) -> Row {
        if self.mistakes > 0 && self.random.percent(10) {
            return self.some_effects(Row::USER);
        }
        if self.random.percent(30) {
            return Row::PURE;
        }
        self.some_effects(match depth {
            0 => Row::ROOT.only(Row::HANDLED),
            _ => Row::ROOT,
        })
    }

    /// A function for a fiber, which mostly performs each effect of `row`. It says
    /// what it returns if the value does not show it, because a `Fork` does not
    /// pass on the type that the code around it needs.
    fn thunk(&mut self, item: &Ty, row: Row, depth: usize) -> String {
        let is_free = item.is_plain() || self.random.percent(8);
        if is_free && self.random.percent(40) {
            return self.expr(&Ty::Fn(vec![], Box::new(item.clone()), row), depth);
        }
        self.scopes.push(Scope { names: vec![] });
        self.functions.push(Function {
            inside: Inside::Function,
            handled: Row::PURE,
            ret: Some(item.clone()),
            row,
            innermost: Loop::None,
        });
        let mut text = match is_free {
            true => "|| { ".to_string(),
            false => format!("|| -> ({}) {{ ", item.text()),
        };
        for effect in row.each() {
            if self.random.percent(80) {
                self.perform_statement(effect, depth, &mut text);
            }
        }
        let value = self.free_expr(item, depth);
        self.functions.pop();
        self.scopes.pop();
        text + &value + " }"
    }

    /// The type of the result of a fiber that the code here can join.
    fn joinable(&mut self) -> Option<Ty> {
        let fibers = self.variables(|ty, _| matches!(ty, Ty::Fiber(_)));
        if !fibers.is_empty() {
            let Ty::Fiber(item) = self.random.pick(&fibers).1.clone() else {
                unreachable!("picked fibers");
            };
            return Some(*item);
        }
        self.performable(Row::FORKS)?;
        Some(self.ty(0))
    }

    fn join(&mut self, item: &Ty, depth: usize) -> String {
        self.written.insert("join");
        let fiber = self.expr(&Ty::Fiber(Box::new(item.clone())), depth);
        format!("joined(perform Join!({fiber}))")
    }

    /// The result of a fiber, if one of type `ty` can be here.
    fn join_value(&mut self, ty: &Ty, depth: usize) -> String {
        let fiber = Ty::Fiber(Box::new(ty.clone()));
        let is_there = !self.variables(|found, _| *found == fiber).is_empty();
        let row = self.function().row;
        if !Row::JOIN.fits(row) || !is_there && row.only(Row::FORKS) == Row::PURE {
            return self.own_expr(ty, depth);
        }
        let joined = self.join(ty, depth);
        let otherwise = self.small_expr(ty);
        format!("(match {joined} {{ Result::Ok(z) => z, Result::Err(_) => {otherwise} }})")
    }

    /// Forks a fiber, stores it, and joins it, at times twice.
    fn fiber_statement(&mut self, depth: usize, text: &mut String) {
        let Some(effect) = self.performable(Row::FORKS) else {
            return self.let_statement(depth, text);
        };
        let depth = depth.min(1);
        let item = self.ty(1);
        let fiber = Ty::Fiber(Box::new(item.clone()));
        if self.mistakes > 0 && self.random.percent(20) {
            return self.spawner_statement(&item, depth, text);
        }
        let fork = self.fork(&item, effect, depth);
        let (ty, init, place) = match self.random.below(4) {
            0 => (Ty::Vec(Box::new(fiber)), format!("[{fork}]"), "[0]"),
            1 => (
                Ty::Named(KEPT, vec![fiber]),
                format!("Kept {{ v: [{fork}] }}"),
                ".v[0]",
            ),
            _ => (fiber, fork, ""),
        };
        if !place.is_empty() {
            self.written.insert("fiber in a `Vec` or a struct");
        }
        let name = self.let_name();
        if item.is_plain() && self.random.percent(50) {
            write!(text, "let {name} = {init}; ").unwrap();
        } else {
            write!(text, "let {name}: {} = {init}; ", ty.text()).unwrap();
        }
        self.declare_value(&name, &ty, false);
        if Row::JOIN.fits(self.function().row) && self.random.percent(60) {
            self.written.insert("join");
            let join = format!("joined(perform Join!({name}{place}))");
            let fates = Ty::Tuple(vec![item.clone().fate(), item.fate()]);
            let name = self.let_name();
            write!(text, "let {name} = ({join}, {join}); ").unwrap();
            self.declare_value(&name, &fates, false);
        }
    }

    /// Forks through a function that does not know what its argument performs. It
    /// could hide an effect that no host can handle.
    fn spawner_statement(&mut self, item: &Ty, depth: usize, text: &mut String) {
        self.counters += 1;
        let spawn = format!("spawn{}", self.counters);
        if self.random.percent(50) {
            write!(
                text,
                "fn {spawn}<T, effect E>(f: fn() -> T / E) -> Fiber<T> / {{Fork}} {{ perform Fork!(f) }} "
            )
            .unwrap();
        } else {
            write!(text, "let {spawn} = |f| perform Fork!(f); ").unwrap();
        }
        let row = self.thunk_row(depth);
        let thunk = self.thunk(item, row, depth);
        let name = self.let_name();
        let ty = Ty::Fiber(Box::new(item.clone()));
        write!(text, "let {name}: {} = {spawn}({thunk}); ", ty.text()).unwrap();
        self.declare_value(&name, &ty, false);
    }

    /// Writes a part of a `handle` or `handler` in a scope of its own.
    fn part_of(
        &mut self,
        inside: Inside,
        (handled, row): (Row, Row),
        write: impl FnOnce(&mut Self) -> String,
    ) -> String {
        self.scopes.push(Scope { names: vec![] });
        let row = row.with(handled);
        self.functions.push(Function {
            inside,
            handled,
            ret: None,
            row,
            innermost: Loop::None,
        });
        let text = write(self);
        self.functions.pop();
        self.scopes.pop();
        text
    }

    /// A block with the value `ty` that mostly performs each of `handled`. It
    /// says itself what `ty` is if `free`.
    fn handle_body(
        &mut self,
        ty: &Ty,
        free: bool,
        (handled, row): (Row, Row),
        depth: usize,
    ) -> String {
        let around = self.functions.iter().map(|it| it.handled);
        let around = around.fold(Row::PURE, Row::with);
        if handled.0 & around.0 != 0 {
            self.written
                .insert("handle inside of a handle for one effect");
        }
        self.part_of(Inside::Handle, (handled, row), |it| {
            let mut text = String::from("{ ");
            for effect in handled.each().chain(it.some_effects(row).each()) {
                if it.random.percent(80) {
                    it.perform_statement(effect, depth, &mut text);
                }
            }
            if depth > 0 && it.random.percent(40) {
                it.statement(depth - 1, &mut text);
            }
            if it.random.percent(20)
                && let Some(way) = it.wrong_way(depth)
            {
                let test = it.expr(&Ty::Bool, 0);
                write!(text, "if {test} {{ {way}; }} ").unwrap();
            }
            let value = if Row::FAIL.fits(handled) && it.random.percent(20) {
                it.written.insert("handle body that never ends");
                it.handle_never(handled, depth)
            } else if free {
                it.free_expr(ty, depth)
            } else {
                it.expr(ty, depth)
            };
            text + &value + " }"
        })
    }

    /// A block of type `!` for a `handle` for `handled`.
    fn handle_never(&mut self, handled: Row, depth: usize) -> String {
        let fail = self.perform(Row::FAIL, depth);
        let others = handled.without(Row::FAIL).each().next();
        match others {
            Some(other) if self.random.percent(50) => {
                let other = self.perform(other, depth);
                format!("{{ while true {{ {other}; if true {{ {fail}; }} }} }}")
            }
            _ => format!("{{ {fail} }}"),
        }
    }

    fn perform_statement(&mut self, effect: Row, depth: usize, text: &mut String) {
        let (perform, answer) = match effect {
            Row::FORK | Row::FORK_WITH => {
                let item = self.ty(depth.min(1));
                let fork = self.fork(&item, effect, depth.saturating_sub(1));
                (fork, Some(Ty::Fiber(Box::new(item))))
            }
            Row::JOIN => match self.joinable() {
                Some(item) => (self.join(&item, depth), Some(item.fate())),
                None => return,
            },
            _ => (self.perform(effect, depth), self.answer(effect)),
        };
        match answer {
            Some(answer) => {
                let name = self.let_name();
                write!(text, "let {name} = {perform}; ").unwrap();
                self.declare_value(&name, &answer, false);
            }
            None => {
                self.written.insert("effect without an answer");
                let test = self.expr(&Ty::Bool, 0);
                write!(text, "if {test} {{ {perform}; }} ").unwrap();
            }
        }
    }

    /// The clauses of a handler. With an `input` there is a `return` clause.
    fn clauses(
        &mut self,
        inside: Inside,
        input: Option<&Ty>,
        output: &Ty,
        (handled, row): (Row, Row),
        depth: usize,
    ) -> String {
        let mut clauses = vec![];
        if let Some(input) = input {
            clauses.push(self.part_of(inside, (Row::PURE, row), |it| {
                let name = it.new_name();
                it.declare_value(&name, input, false);
                format!("return({name}) -> {}", it.expr(output, depth))
            }));
        }
        for effect in handled.each() {
            let clause = |it: &mut Self| it.clause(effect, output, row, depth);
            clauses.push(self.part_of(inside, (Row::PURE, row), clause));
        }
        if self.mistakes > 0 && self.random.percent(1) {
            let clause = self.random.pick(&clauses).clone();
            if !clause.starts_with("return") {
                clauses.push(clause);
            }
        }
        if self.random.percent(50) {
            clauses.reverse();
        }
        clauses.join(", ")
    }

    fn clause(&mut self, effect: Row, output: &Ty, row: Row, depth: usize) -> String {
        let mut params = vec![];
        if effect.takes_argument() {
            let name = self.new_name();
            let ty = self.argument(effect);
            self.declare_value(&name, &ty, false);
            params.push(name);
        }
        let mut resumes = self.answer(effect);
        if self.mistakes > 0 && self.random.percent(1) {
            // One parameter too many, or too few.
            resumes = match resumes {
                Some(_) => None,
                None => Some(Ty::Unit),
            };
        }
        let value = match resumes {
            None => self.expr(output, depth),
            Some(answer) => {
                let mut name = self.new_name();
                if params.contains(&name) {
                    name = "k".into();
                }
                let resume = Ty::Fn(vec![answer], Box::new(output.clone()), row);
                self.declare_value(&name, &resume, false);
                params.push(name.clone());
                self.clause_value(&name, &resume, depth)
            }
        };
        format!("{}!({}) -> {value}", effect.name(), params.join(", "))
    }

    /// What a clause does with its `resume`.
    fn clause_value(&mut self, name: &str, resume: &Ty, depth: usize) -> String {
        let Ty::Fn(params, output, _) = resume else {
            unreachable!("a `resume` is a function");
        };
        let call = |it: &mut Self| format!("{name}({})", it.expr(&params[0], depth.min(1)));
        match self.random.below(10) {
            0..=3 => call(self),
            4 => {
                self.written.insert("several resumes");
                format!("{{ {}; {} }}", call(self), call(self))
            }
            5..=7 => {
                let stores = self.stores(|it| it == resume);
                if stores.is_empty() {
                    return call(self);
                }
                self.written.insert("stored resume");
                let store = self.random.pick(&stores).0.clone();
                format!("{{ {store}.push({name}); {} }}", self.expr(output, depth))
            }
            8 => format!(
                "{{ let z: {} = {name}; {} }}",
                resume.text(),
                call(self).replacen(name, "z", 1)
            ),
            _ => self.expr(output, depth),
        }
    }

    /// The variables that are a `Vec` of functions, with the function type.
    fn stores(&self, fits: impl Fn(&Ty) -> bool) -> Vec<(String, Ty)> {
        let is_store =
            |ty: &Ty| matches!(ty, Ty::Vec(it) if matches!(**it, Ty::Fn(..)) && fits(it));
        let stores = self.variables(|ty, _| is_store(ty)).into_iter();
        stores
            .map(|(name, ty)| match ty {
                Ty::Vec(item) => (name, *item),
                _ => unreachable!("picked arrays"),
            })
            .collect()
    }

    fn handle(&mut self, ty: &Ty, depth: usize) -> String {
        self.written.insert("handle");
        let rows = (self.handled(), self.function().row);
        let input = self.random.percent(40).then(|| self.ty(1));
        let body = match &input {
            Some(input) => self.handle_body(input, true, rows, depth),
            None => self.handle_body(ty, false, rows, depth),
        };
        let clauses = self.clauses(Inside::Handle, input.as_ref(), ty, rows, depth);
        format!("(handle {body} with {{ {clauses} }})")
    }

    fn handler(&mut self, input: &Ty, output: &Ty, handled: Row, row: Row, depth: usize) -> String {
        self.written.insert("handler value");
        let forgets = self.mistakes > 0 && self.random.percent(5);
        let returns = input != output && !forgets || self.random.percent(30);
        let input = returns.then_some(input);
        let clauses = self.clauses(Inside::Handler, input, output, (handled, row), depth);
        format!("handler {{ {clauses} }}")
    }

    fn handle_with(&mut self, ty: &Ty, depth: usize) -> String {
        let around = self.function().row;
        let generics = self.generics().into_iter();
        let generics: Vec<_> = generics
            .filter(|it| matches!(it.shape, Shape::Answer | Shape::Attempt))
            .collect();
        if !generics.is_empty() && self.random.percent(50) {
            let generic = self.random.pick(&generics).clone();
            if let Some(handle) = self.call_of(&generic, ty, depth) {
                return handle;
            }
        }
        let known = self.places(|found, _| match found {
            Ty::Handler(_, output, _, row) => **output == *ty && row.fits(around),
            _ => false,
        });
        let (name, handler) = if known.is_empty() || self.random.percent(20) {
            let input = if self.random.percent(40) {
                self.ty(1)
            } else {
                ty.clone()
            };
            let (handled, row) = (self.handled(), self.some_effects(around));
            let handler = Ty::Handler(Box::new(input), Box::new(ty.clone()), handled, row);
            (format!("({})", self.free_expr(&handler, depth)), handler)
        } else {
            self.random.pick(&known).clone()
        };
        self.body_with(&name, &handler, depth)
    }

    /// Uses a handler of the type `handler`.
    fn body_with(&mut self, name: &str, handler: &Ty, depth: usize) -> String {
        let Ty::Handler(input, _, handled, row) = handler else {
            unreachable!("picked handlers");
        };
        let around = self.function().row;
        let row = if self.mistakes > 0 && self.random.percent(30) {
            around
        } else {
            *row
        };
        let body = self.handle_body(input, false, (*handled, row), depth);
        format!("(handle {body} with {name})")
    }

    /// Uses a handler of any type and with any row.
    fn with_generic(&mut self, generic: &Generic, ty: &Ty, handled: Row, depth: usize) -> String {
        self.written.insert("use of a generic handler");
        let rows = (handled, self.function().row);
        let body = self.handle_body(ty, true, rows, depth);
        let call = match generic.declared {
            Declared::Fn => "()",
            Declared::Closure => "",
        };
        format!("(handle {body} with {}{call})", generic.name)
    }

    /// A handler whose clauses are functions of a state.
    fn pass_state(&mut self, ty: &Ty, depth: usize) -> String {
        self.written.insert("state passing");
        let row = self.function().row;
        let handled = Row::GET.with(Row::PUT);
        let body = self.handle_body(ty, true, (handled, row), depth);
        // What the functions perform is not part of the first one.
        let before = |it: &mut Self| match it.some_effects(row.only(Row::HANDLED)).each().next() {
            Some(effect) if it.random.percent(40) => {
                it.part_of(Inside::Handle, (Row::PURE, row), |it| {
                    it.perform(effect, 0) + "; "
                })
            }
            _ => String::new(),
        };
        let (one, two, three) = (before(self), before(self), before(self));
        let mut clauses = [
            format!("Get!(k) -> |s| {{ {one}k(s)(s) }}"),
            format!("Put!(v, k) -> |s| {{ {two}k(())(v) }}"),
            format!("return(x) -> |s| {{ {three}x }}"),
        ];
        if self.random.percent(50) {
            clauses.reverse();
        }
        let clauses = clauses.join(", ");
        let state = self.random.below(5);
        if self.random.percent(50) {
            format!("(handle {body} with {{ {clauses} }})({state})")
        } else {
            self.written.insert("handler value");
            format!("({{ let z = handler {{ {clauses} }}; (handle {body} with z)({state}) }})")
        }
    }

    /// Calls a function in a `Vec`, which can be a `resume` whose `handle` has
    /// ended.
    fn call_stored(&mut self, ty: &Ty, depth: usize) -> String {
        let row = self.function().row;
        let stores = self.stores(
            |it| matches!(it, Ty::Fn(_, output, needs) if **output == *ty && needs.fits(row)),
        );
        if stores.is_empty() {
            return self.handle(ty, depth);
        }
        let (name, function) = self.random.pick(&stores).clone();
        let call = self.guarded_call(&format!("{name}[0]"), &function, depth);
        let otherwise = self.small_expr(ty);
        format!("(if {name}.len() > 0 {{ {call} }} else {{ {otherwise} }})")
    }

    /// Calls what the programs before this one have stored.
    fn resume_earlier(&mut self, text: &mut String) {
        let row = self.function().row;
        let stores = self.stores(|it| matches!(it, Ty::Fn(_, _, needs) if needs.fits(row)));
        for (store, function) in stores {
            let Ty::Fn(_, output, _) = &function else {
                unreachable!("picked functions");
            };
            // Other names are arrays of closures.
            if store.starts_with('s') {
                self.written.insert("stored resume of an earlier program");
            }
            let call = self.guarded_call(&format!("{store}[0]"), &function, 1);
            write!(text, "if {store}.len() > 0 {{ ").unwrap();
            self.probe(&call, output, text);
            text.push_str("} ");
        }
    }

    /// Calls `callee` inside of a handler for every effect that `function` does
    /// not list. The program writes the type down, so the checker agrees to it.
    fn guarded_call(&mut self, callee: &str, function: &Ty, depth: usize) -> String {
        let Ty::Fn(params, output, row) = function else {
            unreachable!("picked functions");
        };
        let args: Vec<_> = params
            .iter()
            .map(|ty| self.expr(ty, depth.min(1)))
            .collect();
        let never = Row::HANDLED.without(*row);
        if never == Row::PURE || self.random.percent(30) {
            return format!("{callee}({})", args.join(", "));
        }
        let mut before = format!("let w: {} = {callee}; ", function.text());
        for (index, (arg, ty)) in args.iter().zip(params).enumerate() {
            write!(before, "let w{index}: {} = {arg}; ", ty.text()).unwrap();
        }
        let args: Vec<_> = (0..args.len()).map(|index| format!("w{index}")).collect();
        let clauses: Vec<_> = never
            .each()
            .map(|effect| {
                format!(
                    "{} -> ({{ faults.push(\"{ALARM}\"); let z: Vec<{}> = []; z[0] }})",
                    effect.clause_head(),
                    output.text()
                )
            })
            .collect();
        format!(
            "({{ {before}handle {{ w({}) }} with {{ {} }} }})",
            args.join(", "),
            clauses.join(", ")
        )
    }

    /// Stores a `resume` and calls it when its `handle` has ended, at times in
    /// another handler for the same effect.
    fn stored_statement(&mut self, depth: usize, text: &mut String) {
        self.written.insert("stored resume");
        self.counters += 1;
        let number = self.counters;
        let around = self.function().row;
        let row = self.some_effects(around);
        let effect =
            *self
                .random
                .pick(&[Row::GET, Row::GET, Row::PUT, Row::GC, Row::ASK, Row::LOAD]);
        let answer = self.answer(effect).expect("these have one");
        let ty = self.ty(1);
        let resume = Ty::Fn(vec![answer], Box::new(ty.clone()), row);
        let store = format!("s{number}");
        if self.random.percent(50) {
            write!(text, "let {store}: Vec<{}> = []; ", resume.text()).unwrap();
        } else {
            write!(text, "let {store} = []; ").unwrap();
        }

        let inline = self.random.percent(40);
        let inside = if inline {
            Inside::Handle
        } else {
            Inside::Handler
        };
        let clause = |it: &mut Self| {
            it.part_of(inside, (Row::PURE, row), |it| {
                let params = if effect.takes_argument() { "_, k" } else { "k" };
                let value = it.expr(&ty, depth.min(1));
                format!(
                    "{}!({params}) -> {{ {store}.push(k); {value} }}",
                    effect.name()
                )
            })
        };
        let handler = Ty::Handler(Box::new(ty.clone()), Box::new(ty.clone()), effect, row);
        if !inline {
            let clause = clause(self);
            self.written.insert("handler value");
            let annotation = if self.random.percent(50) {
                format!(": {}", handler.text())
            } else {
                String::new()
            };
            write!(text, "let h{number}{annotation} = handler {{ {clause} }}; ").unwrap();
            self.declare_value(&format!("h{number}"), &handler, false);
        }
        // The body may only perform what the handler lists.
        let wrong = self.mistakes > 0 && self.random.percent(40);
        let rows = (effect, if wrong { around } else { row });
        let handle = |it: &mut Self| {
            let body = it.handle_body(&ty, true, rows, depth.min(1));
            let with = if inline {
                format!("{{ {} }}", clause(it))
            } else if wrong && it.random.percent(50) {
                let (input, output) = (Box::new(ty.clone()), Box::new(ty.clone()));
                let wider = Ty::Handler(input, output, effect, around);
                format!("({{ let z: {} = h{number}; z }})", wider.text())
            } else {
                format!("h{number}")
            };
            let mut text = format!("let r{number} = handle {body} with {with}; ");
            it.probe(&format!("r{number}"), &ty, &mut text);
            text
        };
        // The function or the loop around the `handle` can end before the call.
        match self.random.below(10) {
            0..=3 => {
                self.written.insert("stored resume of an ended function");
                let ret = self.ty(0);
                self.scopes.push(Scope { names: vec![] });
                self.functions.push(Function {
                    inside: Inside::Function,
                    handled: Row::PURE,
                    ret: Some(ret.clone()),
                    row: around,
                    innermost: Loop::None,
                });
                let handle = handle(self);
                let value = self.small_expr(&ret);
                self.functions.pop();
                self.scopes.pop();
                write!(text, "(|| -> ({}) {{ {handle}{value} }})(); ", ret.text()).unwrap();
            }
            4 | 5 => {
                let outer = std::mem::replace(&mut self.function().innermost, Loop::Body);
                self.scopes.push(Scope { names: vec![] });
                let handle = handle(self);
                self.scopes.pop();
                self.function().innermost = outer;
                write!(text, "for _ in 0..1 {{ {handle}}} ").unwrap();
            }
            _ => text.push_str(&handle(self)),
        }
        self.declare_value(&store, &Ty::Vec(Box::new(resume.clone())), false);

        let resumed = format!("{store}[0]");
        let call = if self.random.percent(40) {
            let call = self.part_of(Inside::Handle, (effect, around), |it| {
                it.guarded_call(&resumed, &resume, depth)
            });
            let head = effect.clause_head();
            let value = self.small_expr(&ty);
            format!("(handle {{ {call} }} with {{ {head} -> {value} }})")
        } else {
            self.guarded_call(&resumed, &resume, depth)
        };
        let mut probe = String::new();
        self.probe("z", &ty, &mut probe);
        write!(
            text,
            "if {store}.len() > 0 {{ let z: {} = {call}; {probe}}} ",
            ty.text()
        )
        .unwrap();
    }

    fn closure(&mut self, params: &[Ty], ret: &Ty, row: Row, depth: usize) -> String {
        self.written.insert("closure");
        self.scopes.push(Scope { names: vec![] });
        let annotate = self.random.percent(80);
        let mut written = vec![];
        for param in params {
            let name = self.new_name();
            // Parameters of one name are a syntax error.
            let taken = written
                .iter()
                .any(|other: &String| other.split(':').next() == Some(name.as_str()));
            if taken {
                written.push("_".to_string());
                continue;
            }
            self.declare_value(&name, param, false);
            written.push(if annotate {
                format!("{name}: {}", param.text())
            } else {
                name
            });
        }
        self.functions.push(Function {
            inside: Inside::Function,
            handled: Row::PURE,
            ret: Some(ret.clone()),
            row,
            innermost: Loop::None,
        });
        let body = if self.random.percent(30) {
            let body = self.block(ret, depth);
            format!("-> {} {body}", ret.text())
        } else {
            self.expr(ret, depth)
        };
        self.functions.pop();
        self.scopes.pop();
        format!("|{}| {body}", written.join(", "))
    }

    // Statements

    /// A block with the value `ty`.
    fn block(&mut self, ty: &Ty, depth: usize) -> String {
        self.scopes.push(Scope { names: vec![] });
        let count = self.random.below(3);
        let mut text = String::from("{ ");
        for _ in 0..count {
            self.statement(depth, &mut text);
        }
        if self.random.percent(40) {
            self.probe_names(&mut text);
        }
        let value = self.expr(ty, depth);
        let ending = if self.function().ret.as_ref() == Some(ty) && self.random.percent(30) {
            self.leaving_end(&value, depth)
        } else if *ty == Ty::Unit && self.random.percent(30) {
            format!("{value};")
        } else {
            value
        };
        self.scopes.pop();
        text + &ending + " }"
    }

    /// The end of a function that returns `value` in the middle. In a program
    /// with mistakes the function may also fall off its end.
    fn leaving_end(&mut self, value: &str, depth: usize) -> String {
        let test = self.loop_test(depth);
        let falls_off = self.mistakes > 0 && self.random.percent(40);
        let choice = self.random.below(5) + if falls_off { 6 } else { 0 };
        let end = if self.random.percent(50) { ";" } else { "" };
        let text = match choice {
            0 | 1 => format!("return {value}"),
            2 => format!("if {test} {{ return {value}; }} else {{ return {value}; }}"),
            3 => format!("while true {{ if {test} {{ return {value}; }} return {value}; }}"),
            4 => format!("match {test} {{ true => return {value}, _ => {{ return {value}; }} }}"),
            6 => {
                let body = self.handle_never(Row::FAIL, 0);
                format!("handle {body} with {{ Fail!(_) -> () }}")
            }
            7 if self.random.percent(50) => format!("if {test} {{ return {value}; }}"),
            7 => format!("if {test} {{ return {value}; }} else {{ }}"),
            8 => format!("while true {{ if {test} {{ break; }} return {value}; }}"),
            9 => format!("while {test} {{ return {value}; }}"),
            _ => format!("match {test} {{ true => return {value}, _ => {{ }} }}"),
        };
        text + end
    }

    /// Statements that fault if a name in scope has a value of a wrong kind.
    fn probe_names(&mut self, text: &mut String) {
        for (name, entry) in self.visible() {
            let Entry::Value { ty, .. } = entry else {
                continue;
            };
            if self.random.percent(50) {
                continue;
            }
            match ty {
                Ty::Fn(_, ref ret, row) if row.fits(self.function().row) => {
                    let call = self.guarded_call(&name, &ty, 0);
                    self.probe(&call, ret, text);
                }
                ty => self.probe(&name, &ty, text),
            }
        }
    }

    /// A statement that faults if `value` is not a `ty`.
    fn probe(&self, value: &str, ty: &Ty, text: &mut String) {
        self.probe_parts(value, ty, 2, text);
    }

    /// Looks at the parts of declared types too, up to `depth` levels down.
    fn probe_parts(&self, value: &str, ty: &Ty, depth: usize, text: &mut String) {
        let inner = |ty: Option<&Ty>| {
            let mut text = String::new();
            if let Some(ty) = ty
                && depth > 0
            {
                self.probe_parts("z", ty, depth - 1, &mut text);
            }
            text
        };
        let probe = match ty {
            Ty::Unit => format!("{value} == ()"),
            Ty::Bool => format!("!{value}"),
            Ty::I64 => format!("{value} % 7"),
            Ty::F64 => format!("{value} + 0.5"),
            Ty::Str => format!("{value} + \"\""),
            Ty::Vec(_) | Ty::Map(..) => format!("{value}.len()"),
            Ty::Tuple(items) => {
                format!("match {value} {{ ({}) => 0 }}", "_, ".repeat(items.len()))
            }
            Ty::Named(number, args) => {
                let name = number.name();
                let arms: Vec<_> = match &self.types[number.0].body {
                    Body::Struct(fields) => {
                        let probes = fields.iter().map(|field| {
                            let probe = inner(Some(&field.ty.at(args)));
                            format!("{{ let z = y.{}; {probe} }}", field.name)
                        });
                        let probes: Vec<_> = probes.collect();
                        vec![format!("{name} {{ .. }} => {{ {} }}", probes.join(" "))]
                    }
                    Body::Enum(variants) => {
                        let arms = variants.iter().map(|variant| {
                            let types = variant.payload.types();
                            let probe = inner(types.first().map(|ty| ty.at(args)).as_ref());
                            let parts = match &variant.payload {
                                Payload::Unit => String::new(),
                                Payload::Tuple(types) => {
                                    format!("(z, {})", "_, ".repeat(types.len() - 1))
                                }
                                Payload::Named(fields) => {
                                    format!(" {{ {}: z, .. }}", fields[0].name)
                                }
                            };
                            format!("{name}::{}{parts} => {{ {probe} }}", variant.name)
                        });
                        arms.collect()
                    }
                };
                format!(
                    "{{ let y: {} = {value}; match y {{ {} }}; }}",
                    ty.text(),
                    arms.join(", ")
                )
            }
            Ty::Param(_) => unreachable!("only declarations have parameters"),
            Ty::Fiber(item) if Row::JOIN.fits(self.row_here()) => format!(
                "match joined(perform Join!({value})) {{
                    Result::Ok(z) => {{ {} }}
                    Result::Err(_) => {{}}
                }}",
                inner(Some(item))
            ),
            // It still says what the type of a loose name is.
            Ty::Fn(..) | Ty::Fiber(_) | Ty::Handler(..) => value.to_string(),
        };
        write!(text, "{probe}; ").unwrap();
    }

    /// An expression of type `()` that changes something.
    fn action(&mut self, depth: usize) -> String {
        match self.random.below(10) {
            0..=2 => {
                let any = self.mistakes > 0 && self.random.percent(3);
                let mut targets = self.variables(|_, mutable| mutable || any);
                if targets.is_empty() || self.random.percent(40) {
                    targets = self.places(|_, mutable| mutable || any);
                }
                if targets.is_empty() {
                    return "()".into();
                }
                let (name, ty) = self.random.pick(&targets).clone();
                if name.contains('.') {
                    self.written.insert("field assignment");
                }
                format!("({name} = {})", self.expr(&ty, depth))
            }
            8 | 9 => {
                let targets = self.variables(|ty, _| matches!(ty, Ty::Map(..)));
                if targets.is_empty() {
                    return "()".into();
                }
                self.written.insert("map");
                let (name, Ty::Map(key, value)) = self.random.pick(&targets).clone() else {
                    unreachable!("picked maps");
                };
                let (key, value) = (self.expr(&key, depth), self.expr(&value, depth));
                format!("({{ {name}.insert({key}, {value}); }})")
            }
            3 | 4 => {
                let targets = self.variables(|ty, _| matches!(ty, Ty::Vec(_)));
                if targets.is_empty() {
                    return "()".into();
                }
                let (name, Ty::Vec(item)) = self.random.pick(&targets).clone() else {
                    unreachable!("picked arrays");
                };
                let value = self.expr(&item, depth);
                if self.random.percent(70) {
                    format!("{name}.push({value})")
                } else {
                    format!("({name}[0] = {value})")
                }
            }
            5 => {
                let test = self.expr(&Ty::Bool, depth);
                format!("(if {test} {})", self.block(&Ty::Unit, depth))
            }
            6 => match self.performable(Row::GC.with(Row::PUT)) {
                Some(effect) => format!("({})", self.perform(effect, depth)),
                None => "()".into(),
            },
            _ => self.call(&Ty::Unit, depth),
        }
    }

    fn statement(&mut self, depth: usize, text: &mut String) {
        match self.random.below(34) {
            30..=33 => self.fiber_statement(depth, text),
            26..=29 => self.stored_statement(depth, text),
            20 | 21 => self.loose_statement(depth, text),
            22..=25 => self.data_statement(depth, text),
            0..=6 => self.let_statement(depth, text),
            7..=9 => {
                let action = self.action(depth);
                write!(text, "{action}; ").unwrap();
            }
            10 | 11 => self.for_statement(depth, text),
            12 => self.while_statement(depth, text),
            13..=15 => self.fn_statement(depth, text),
            16 | 17 => self.generic_statement(depth, text),
            18 if self.mistakes > 0 && self.random.percent(30) => {
                let variables = self.variables(|_, mutable| mutable);
                if !variables.is_empty() {
                    let (name, ty) = self.random.pick(&variables).clone();
                    let other = self.ty(0);
                    write!(text, "{name} = {}; ", self.expr(&other, depth)).unwrap();
                    self.probe(&name, &ty, text);
                }
            }
            18 => {
                let ty = self.ty(1);
                write!(text, "{}; ", self.free_expr(&ty, depth)).unwrap();
            }
            _ => {
                let test = self.expr(&Ty::Bool, depth);
                write!(text, "if {test} {} ", self.block(&Ty::Unit, depth)).unwrap();
            }
        }
    }

    fn let_statement(&mut self, depth: usize, text: &mut String) {
        let ty = self.ty(2);
        let init = self.expr(&ty, depth);
        let name = self.let_name();
        let mutable = self.random.percent(40);
        let keyword = if mutable { "let mut" } else { "let" };
        // Nothing else may tell the element type of a `[]`.
        if self.random.percent(if ty.is_plain() { 40 } else { 92 }) {
            write!(text, "{keyword} {name}: {} = {init}; ", ty.text()).unwrap();
        } else {
            write!(text, "{keyword} {name} = {init}; ").unwrap();
        }
        self.declare_value(&name, &ty, mutable);
    }

    /// Declares a struct or a map, and changes it.
    fn data_statement(&mut self, depth: usize, text: &mut String) {
        let structs: Vec<_> = (0..self.types.len())
            .filter(|number| matches!(self.types[*number].body, Body::Struct(_)))
            .collect();
        let ty = if self.random.percent(75) {
            let number = *self.random.pick(&structs);
            let args = (0..self.types[number].params).map(|_| self.ty(1)).collect();
            Ty::Named(TypeNumber(number), args)
        } else {
            Ty::Map(Box::new(self.key_ty()), Box::new(self.ty(1)))
        };
        let init = if self.mistakes > 0 && self.random.percent(5) {
            self.near_expr(&ty, depth.min(1))
        } else {
            self.own_expr(&ty, depth.min(1))
        };
        let name = self.let_name();
        write!(text, "let {name}: {} = {init}; ", ty.text()).unwrap();
        self.declare_value(&name, &ty, false);
        for (field, ty, mutable) in self.fields_of(&ty) {
            let path = format!("{name}.{field}");
            let wrong = self.mistakes > 0 && self.random.percent(4);
            if wrong || mutable && self.random.percent(60) {
                self.written.insert("field assignment");
                write!(text, "{path} = {}; ", self.expr(&ty, depth.min(1))).unwrap();
            }
            if self.random.percent(40) {
                self.written.insert("field read");
                let believed = if self.mistakes > 0 && self.random.percent(4) {
                    self.ty(0)
                } else {
                    ty
                };
                self.probe(&path, &believed, text);
            }
        }
        if let Ty::Map(key, value) = &ty
            && self.random.percent(50)
        {
            let methods = [
                ("get", value.as_ref().clone().option()),
                ("remove", value.as_ref().clone().option()),
                ("contains_key", Ty::Bool),
            ];
            let (method, answer) = self.random.pick(&methods).clone();
            let init = format!("{name}.{method}({})", self.small_expr(key));
            let name = self.let_name();
            write!(text, "let {name} = {init}; ").unwrap();
            self.declare_value(&name, &answer, false);
        }
    }

    /// Declares a name that is not generic and has no written type.
    fn loose_statement(&mut self, depth: usize, text: &mut String) {
        let ty = self.ty(1);
        let cells: Vec<_> = self
            .loose_names(&ty)
            .into_iter()
            .filter(|(_, kind)| kind.is_container())
            .collect();
        let variables = self.variables(|found, mutable| mutable && *found == ty);
        let mut name = self.let_name();
        let is_key = matches!(ty, Ty::Bool | Ty::I64 | Ty::Str);
        let (mut kind, init) = match self.random.below(8) {
            0 | 4..=6 => {
                let kind = *self.random.pick(&Loose::CONTAINERS);
                (kind, kind.empty().to_string())
            }
            7 if is_key || self.mistakes > 0 => {
                let init = "|x| { let z = Map::new(); z.insert(x, 0); x }".to_string();
                (Loose::Function { mutable: false }, init)
            }
            1 if !variables.is_empty() => {
                let variable = &self.random.pick(&variables).0;
                let init = format!("|x| {{ {variable} = x; {variable} }}");
                (Loose::Function { mutable: false }, init)
            }
            2 if !cells.is_empty() => {
                let (cell, kind) = self.random.pick(&cells);
                let init = format!("|x| {}", kind.apply(cell, "x"));
                (Loose::Function { mutable: false }, init)
            }
            _ => (Loose::Function { mutable: true }, "|x| x".to_string()),
        };
        let keyword = match kind {
            Loose::Function { mutable: true } => "let mut",
            _ => "let",
        };
        write!(text, "{keyword} {name} = {init}; ").unwrap();
        self.declare(
            &name,
            Entry::Loose {
                kind,
                ty: ty.clone(),
            },
        );
        // Its type is still open when the second name captures it.
        if kind.is_container() && self.random.percent(50) {
            let function = self.let_name();
            let init = format!("|x| {}", kind.apply(&name, "x"));
            write!(text, "let {function} = {init}; ").unwrap();
            name = function;
            kind = Loose::Function { mutable: false };
            self.declare(
                &name,
                Entry::Loose {
                    kind,
                    ty: ty.clone(),
                },
            );
        }
        // One use at least, or nothing tells what the type is.
        let mut uses = vec![ty.clone()];
        if self.mistakes > 0 && self.random.percent(30) {
            uses.push(self.ty(0));
        }
        for ty in uses {
            let value = self.free_expr(&ty, depth);
            self.probe(&kind.apply(&name, &value), &ty, text);
        }
        if kind == (Loose::Function { mutable: true }) && self.random.percent(50) {
            let closure = self.closure(slice::from_ref(&ty), &ty, Row::PURE, depth);
            write!(text, "{name} = {closure}; ").unwrap();
            if self.mistakes > 0 && self.random.percent(30) {
                let other = self.ty(0);
                let value = self.free_expr(&other, depth);
                self.probe(&kind.apply(&name, &value), &other, text);
            }
        }
    }

    /// The test of a loop is not part of any loop.
    fn loop_test(&mut self, depth: usize) -> String {
        let outer = std::mem::replace(&mut self.function().innermost, Loop::Test);
        let test = self.expr(&Ty::Bool, depth);
        self.function().innermost = outer;
        test
    }

    fn loop_body(&mut self, depth: usize) -> String {
        let outer = std::mem::replace(&mut self.function().innermost, Loop::Body);
        let body = self.block(&Ty::Unit, depth);
        self.function().innermost = outer;
        body
    }

    fn for_statement(&mut self, depth: usize, text: &mut String) {
        let (head, item) = if self.random.percent(50) {
            let end = self.random.below(4);
            (format!("0..{end}"), Ty::I64)
        } else {
            let item = self.ty(1);
            (
                self.free_expr(&Ty::Vec(Box::new(item.clone())), depth),
                item,
            )
        };
        self.scopes.push(Scope { names: vec![] });
        let name = self.new_name();
        self.declare_value(&name, &item, false);
        write!(text, "for {name} in {head} {} ", self.loop_body(depth)).unwrap();
        self.scopes.pop();
    }

    fn while_statement(&mut self, depth: usize, text: &mut String) {
        self.counters += 1;
        let turns = format!("n{}", self.counters);
        let test = self.loop_test(depth);
        let body = self.loop_body(depth);
        write!(
            text,
            "let mut {turns} = 0; while {turns} < 3 && {test} {{ {turns} = {turns} + 1; {body} }} "
        )
        .unwrap();
    }

    /// One function, or two that can call each other.
    fn fn_statement(&mut self, depth: usize, text: &mut String) {
        let count = if self.random.percent(25) { 2 } else { 1 };
        let mut declared = vec![];
        for _ in 0..count {
            let arity = self.random.below(3);
            let params: Vec<Ty> = (0..arity).map(|_| self.ty(1)).collect();
            let ret = self.ty(1);
            let row = self.row();
            let name = self.new_name();
            let ty = Ty::Fn(params.clone(), Box::new(ret.clone()), row);
            self.declare_value(&name, &ty, false);
            declared.push((name, params, ret, row));
        }
        for (name, params, ret, row) in declared {
            self.scopes.push(Scope { names: vec![] });
            let mut written = vec![];
            for (index, param) in params.iter().enumerate() {
                let mut name = self.new_name();
                if written.iter().any(|(taken, _)| *taken == name) {
                    name = format!("p{index}");
                }
                self.declare_value(&name, param, false);
                written.push((name, param.text()));
            }
            let written: Vec<_> = written
                .into_iter()
                .map(|(name, ty)| format!("{name}: {ty}"))
                .collect();
            self.functions.push(Function {
                inside: Inside::Function,
                handled: Row::PURE,
                ret: Some(ret.clone()),
                row,
                innermost: Loop::None,
            });
            let body = self.block(&ret, depth);
            self.functions.pop();
            self.scopes.pop();
            let (params, ret, row) = (written.join(", "), ret.text(), row.text());
            write!(text, "fn {name}({params}) -> ({ret}){row} {body} ").unwrap();
        }
    }

    fn generic_statement(&mut self, depth: usize, text: &mut String) {
        let shapes = [
            Shape::Same,
            Shape::Wrap,
            Shape::Swap,
            Shape::Apply,
            Shape::Hold,
            Shape::Open,
            Shape::Fill,
            Shape::Nothing,
            Shape::Nothing,
            Shape::Nothing,
            Shape::Map,
            Shape::Supply,
            Shape::Catch,
            Shape::Answer,
            Shape::Answer,
            Shape::Attempt,
            Shape::Run,
        ];
        let shape = *self.random.pick(&shapes);
        let as_closure = match shape {
            Shape::Map | Shape::Run => false,
            Shape::Nothing => true,
            _ => self.random.percent(50),
        };
        // The code before the value sees everything around the function.
        self.scopes.push(Scope { names: vec![] });
        self.functions.push(Function {
            inside: Inside::Function,
            handled: Row::PURE,
            ret: None,
            row: Row::PURE,
            innermost: Loop::None,
        });
        let mut before = String::new();
        if self.random.percent(30) {
            self.statement(depth.min(1), &mut before);
        }
        self.functions.pop();
        self.scopes.pop();

        let name = if as_closure {
            self.let_name()
        } else {
            self.new_name()
        };
        // The parameters `x` and `y` are no names that `before` can declare.
        let (closure, function) = match shape {
            Shape::Same => ("|x| { @ x }", "<T>(x: T) -> T { @ x }"),
            Shape::Wrap => ("|x| { @ [x] }", "<T>(x: T) -> Vec<T> { @ [x] }"),
            Shape::Swap => (
                "|x, y| { @ (y, x) }",
                "<T, U>(x: T, y: U) -> (U, T) { @ (y, x) }",
            ),
            Shape::Apply => (
                "|x, y| { @ x(y) }",
                "<T, U, effect E>(x: fn(T) -> U / E, y: T) -> U / E { @ x(y) }",
            ),
            Shape::Hold => (
                "|x| { @ Option::Some(x) }",
                "<T>(x: T) -> Option<T> { @ Option::Some(x) }",
            ),
            Shape::Open => (
                "|x, y| { @ match x { Option::Some(z) => z, Option::None => y } }",
                "<T>(x: Option<T>, y: T) -> T {
                    @ match x { Option::Some(z) => z, Option::None => y }
                }",
            ),
            Shape::Fill => (
                "|x| { @ Cell { v: Option::Some(x) } }",
                "<T>(x: T) -> Cell<T> { @ Cell { v: Option::Some(x) } }",
            ),
            Shape::Nothing => ("Option::None", ""),
            Shape::Map => (
                "",
                "<T, U, effect E>(x: Vec<T>, y: fn(T) -> U / E) -> Vec<U> / E {
                    let out: Vec<U> = []; @ for item in x { out.push(y(item)); } out
                }",
            ),
            Shape::Supply => (
                "|x| { @ handle { x() } with { Get!(k) -> k(4) } }",
                "<T, effect E>(x: fn() -> T / {Get, ..E}) -> T / E {
                    @ handle { x() } with { Get!(k) -> k(4) }
                }",
            ),
            Shape::Catch => (
                "|x, y| { @ handle { x() } with { Fail!(z) -> y } }",
                "<T, effect E>(x: fn() -> T / {Fail, ..E}, y: T) -> T / E {
                    @ handle { x() } with { Fail!(z) -> y }
                }",
            ),
            Shape::Answer => (
                "handler { Get!(k) -> k(3) }",
                "<T, effect E>() -> Handler<T, T, {Get}, E> { @ handler { Get!(k) -> k(3) } }",
            ),
            Shape::Attempt => (
                "handler { Fail!(z) -> Option::None, return(z) -> Option::Some(z) }",
                "<T, effect E>() -> Handler<T, Option<T>, {Fail}, E> {
                    @ handler { return(z) -> Option::Some(z), Fail!(z) -> Option::None }
                }",
            ),
            Shape::Run => (
                "",
                "<T, U, effect E>(x: Handler<T, U, {Get}, E>, y: fn() -> T / {Get, ..E}) -> U / E {
                    @ handle { y() } with x
                }",
            ),
        };
        if as_closure {
            write!(text, "let {name} = {}; ", closure.replace('@', &before)).unwrap();
        } else {
            write!(text, "fn {name}{} ", function.replace('@', &before)).unwrap();
        }
        let declared = if as_closure {
            Declared::Closure
        } else {
            Declared::Fn
        };
        self.declare(&name, Entry::Generic(shape, declared));
        if self.random.percent(30) {
            return;
        }
        let generic = Generic {
            name,
            shape,
            declared,
        };
        for _ in 0..2 {
            let (one, other) = (self.ty(0), self.ty(0));
            let ty = match shape {
                Shape::Same
                | Shape::Apply
                | Shape::Open
                | Shape::Supply
                | Shape::Catch
                | Shape::Answer
                | Shape::Run => one,
                Shape::Hold | Shape::Nothing | Shape::Attempt => one.option(),
                Shape::Fill => Ty::Named(CELL, vec![one]),
                Shape::Wrap | Shape::Map => Ty::Vec(Box::new(one)),
                Shape::Swap => Ty::Tuple(vec![one, other]),
            };
            let call = self.call_of(&generic, &ty, depth.min(1));
            self.probe(&call.expect("the type fits the shape"), &ty, text);
        }
    }

    /// A program for the same session as the ones before it. It ends in a tuple
    /// of variables, so that their values can be compared with their types.
    fn program(&mut self) -> Source {
        self.written.clear();
        if self.declared_types < self.types.len() || self.random.percent(40) {
            self.declare_types();
        }
        let types = self.type_text();
        let mut text = String::new();
        self.resume_earlier(&mut text);
        let count = 3 + self.random.below(5);
        let end = self.random.below(count);
        let ends = self.random.percent(12);
        self.planted = None;
        for index in 0..count {
            if ends && index == end {
                self.planted = Some(self.scopes[0].names.len());
                writeln!(text, "[0][{PLANTED}];").unwrap();
            }
            self.statement(3, &mut text);
            text.push('\n');
        }
        if self.mistakes > 0 && self.random.percent(15) {
            let effect = *self.random.pick(&Row::EACH);
            self.perform_statement(effect, 0, &mut text);
        }
        let names: Vec<String> = self
            .variables(|_, _| true)
            .into_iter()
            .map(|(name, ty)| match ty {
                Ty::Fn(params, _, row) if params.is_empty() && row.fits(Row::ROOT) => {
                    format!("{name}()")
                }
                _ => name,
            })
            .collect();
        if !names.is_empty() {
            write!(text, "({},)", names.join(", ")).unwrap();
        }
        Source { types, body: text }
    }
}

impl Generator {
    fn mark(&self) -> Mark {
        Mark {
            names: self.scopes[0].names.len(),
            types: self.types.len(),
            declared_types: self.declared_types,
            declared_effects: self.declared_effects,
        }
    }

    /// Forgets a program that was refused.
    fn roll_back(&mut self, mark: Mark) {
        self.scopes[0].names.truncate(mark.names);
        self.types.truncate(mark.types);
        self.declared_types = mark.declared_types;
        self.declared_effects = mark.declared_effects;
    }

    /// Forgets the names that a program did not declare before it ended. Without a
    /// planted end, only the runtime knows which those are.
    fn forget_unmade(&mut self, runtime: &Runtime, planted: bool, context: &str) {
        if planted {
            let made = self.planted.expect("the program has a planted end");
            let unmade = self.scopes[0].names.split_off(made);
            let names = &self.scopes[0].names;
            for (name, _) in names {
                assert!(knows(runtime, name), "`{name}` is gone\n{context}");
            }
            for (name, _) in unmade {
                let is_older = names.iter().any(|(known, _)| *known == name);
                assert!(
                    is_older || !knows(runtime, &name),
                    "`{name}` was never made\n{context}"
                );
            }
            return;
        }
        let mut names: Vec<String> = self.visible().into_iter().map(|(name, _)| name).collect();
        while let Some(name) = names.pop() {
            let entries = &mut self.scopes[0].names;
            let Some(last) = entries.iter().rposition(|(known, _)| *known == name) else {
                continue;
            };
            let is_there = match &entries[last].1 {
                Entry::Value { ty, .. } => {
                    let probe = format!("{{ let z: {} = {name}; }}", ty.text());
                    runtime.check(&probe).is_ok()
                }
                Entry::Generic(..) | Entry::Loose { .. } => knows(runtime, &name),
            };
            // A type that no `let` states can be smaller than the generator thinks.
            // So a name with one binding is only gone if the runtime says so.
            let is_shadowing = entries[..last].iter().any(|(known, _)| *known == name);
            if !is_there && (is_shadowing || !knows(runtime, &name)) {
                entries.remove(last);
                names.push(name);
            }
        }
    }

    /// An expression that uses no names.
    fn closed_expr(&mut self, ty: &Ty) -> String {
        let scopes = std::mem::replace(&mut self.scopes, vec![Scope { names: vec![] }]);
        let value = self.small_expr(ty);
        self.scopes = scopes;
        value
    }
}

/// Whether the next program can use `name`.
fn knows(runtime: &Runtime, name: &str) -> bool {
    let unknown = format!("unknown name `{name}`");
    match runtime.check(&format!("{name};")) {
        Err(JSError::Rejected(rejection)) => {
            let mut diagnostics = rejection.diagnostics().iter();
            diagnostics.all(|diagnostic| diagnostic.primary.text != unknown)
        }
        Err(error) => panic!("{error}"),
        Ok(_) => true,
    }
}

/// Compares a value with its type down to the last part.
struct Conformance<'a> {
    runtime: &'a Runtime,
    declarations: &'a Declarations,
    /// Objects that are compared already. A field that can be assigned can make
    /// a value contain itself.
    seen: HashSet<(ObjId, Type)>,
}

impl<'a> Conformance<'a> {
    fn new(runtime: &'a Runtime, declarations: &'a Declarations) -> Self {
        Self {
            runtime,
            declarations,
            seen: HashSet::new(),
        }
    }

    fn holds(&mut self, value: JSValue, ty: &Type) -> bool {
        let id = match (value, ty) {
            (JSValue::Unit, Type::Unit)
            | (JSValue::Bool(_), Type::Bool)
            | (JSValue::Int(_), Type::I64)
            | (JSValue::Float(_), Type::F64)
            | (JSValue::String(_), Type::Str)
            | (
                JSValue::Function(_) | JSValue::Native(_) | JSValue::Continuation(..),
                Type::Fn(_),
            )
            | (JSValue::Handler(_), Type::Handler(_)) => return true,
            (JSValue::Int(id), Type::Fiber(item)) => {
                let mut fibers = self.runtime.fibers.iter();
                let fiber = fibers.find(|fiber| i64::from(fiber.id.0) == id);
                return match fiber.map(|fiber| &fiber.status) {
                    Some(FiberStatus::Completed(value)) => self.holds(*value, item),
                    _ => true,
                };
            }
            (JSValue::Array(id), Type::Vec(_))
            | (JSValue::Tuple(id), Type::Tuple(_))
            | (JSValue::Map(id), Type::Map(..))
            | (JSValue::Struct(id) | JSValue::Enum(id), Type::Nominal(..)) => id,
            _ => return false,
        };
        if !self.seen.insert((id, ty.clone())) {
            return true;
        }
        let object = self.runtime.interpreter.objects.get(id.into_arena_id());
        match (&object.expect("a live value").kind, ty) {
            (ObjectKind::Array(data), Type::Vec(item)) => data
                .elements
                .iter()
                .all(|element| self.holds(*element, item)),
            (ObjectKind::Tuple(elements), Type::Tuple(items)) => {
                self.all_hold(elements, &items.iter().collect::<Vec<_>>())
            }
            (ObjectKind::Map(data), Type::Map(key, value)) => data
                .iter()
                .all(|(k, v)| self.holds(k.value(), key) && self.holds(v, value)),
            (ObjectKind::Struct(data), Type::Nominal(def, args)) => {
                *def == data.def && self.parts_hold(&data.fields, *def, args, None)
            }
            (ObjectKind::Enum(data), Type::Nominal(def, args)) => {
                *def == data.variant.def
                    && self.parts_hold(&data.payload, *def, args, Some(data.variant.index))
            }
            _ => false,
        }
    }

    fn parts_hold(
        &mut self,
        parts: &[JSValue],
        def: TypeDefId,
        args: &[Type],
        variant: Option<VariantIndex>,
    ) -> bool {
        let def = self.declarations.type_def(def);
        let types = match (def.body(), variant) {
            (TypeBody::Struct(fields), None) => fields.iter().map(|field| &field.ty).collect(),
            (TypeBody::Enum(variants), Some(VariantIndex(index))) => {
                variants[index as usize].payload.types()
            }
            _ => return false,
        };
        let at = def.substitution(args);
        let types: Vec<Type> = types.into_iter().map(|ty| ty.substitute(&at)).collect();
        self.all_hold(parts, &types.iter().collect::<Vec<_>>())
    }

    fn all_hold(&mut self, values: &[JSValue], types: &[&Type]) -> bool {
        values.len() == types.len()
            && values
                .iter()
                .zip(types)
                .all(|(value, ty)| self.holds(*value, ty))
    }
}

#[derive(Debug, Default)]
struct Tally {
    programs: usize,
    accepted: usize,
    /// How the accepted programs ended.
    finished: usize,
    faulted: usize,
    unfinished: usize,
    /// Programs that the parser refuses for their depth.
    too_deep: usize,
    /// Programs that waited for the host when the next one came.
    abandoned: usize,
    /// Accepted programs that came after one that ended partway.
    after_a_fault: usize,
    /// Fibers that ended with a fault.
    failed_fibers: usize,
    /// Programs that needed a grant which the runtime did not have.
    ungranted: usize,
    /// Answers of the host, and how many of them had a wrong type.
    answers: (usize, usize),
    /// Restored runtimes, between two programs and inside of one.
    restored: (usize, usize),
    /// Accepted programs that perform an effect somewhere in their text and
    /// have no effect by their type.
    pure_with_effects: usize,
    /// Accepted programs with each feature.
    features: BTreeMap<&'static str, usize>,
    /// The code of the first error of each rejected program.
    rejections: BTreeMap<String, usize>,
    /// Accepted out of the programs without a deliberate mistake.
    clean: (usize, usize),
}

/// Features that show in the text of a program.
const FEATURES: [(&str, &str); 7] = [
    ("assignment", " = "),
    ("push", ".push("),
    ("match", "match "),
    ("guard", " if "),
    ("loop", " in "),
    ("return", "return "),
    ("effect", "perform "),
];

fn note_features(source: &str, written: &BTreeSet<&'static str>, tally: &mut Tally) {
    for feature in written {
        *tally.features.entry(feature).or_default() += 1;
    }
    for (feature, text) in FEATURES {
        let found = match feature {
            // Not the `=` of a `let`.
            "assignment" => {
                source.contains("] = ") || source.contains("(a = ") || {
                    NAMES
                        .iter()
                        .any(|name| source.contains(&format!("({name} = ")))
                }
            }
            "guard" => source.contains(" if ") && source.contains("match "),
            _ => source.contains(text),
        };
        *tally.features.entry(feature).or_default() += usize::from(found);
    }
}

fn new_runtime() -> Runtime {
    let mut runtime = Runtime::new();
    runtime.set_fuel(Some(FUEL)).unwrap();
    runtime.set_memory_limit(Some(MEMORY)).unwrap();
    runtime.eval(JOINED).unwrap();
    runtime
}

fn restored(runtime: &Runtime) -> Runtime {
    let bytes = write_runtime(runtime, &runtime.ready_queue);
    Runtime::from_snapshot(&bytes).unwrap()
}

/// Whether a run of `source` performs `Gc` outside of its fibers. The value of a
/// program here is a tuple or `()`, so a string can only come from the handler.
fn performs_gc(Source { types, body }: &Source, answer: &str) -> bool {
    let mut runtime = new_runtime();
    runtime.grant("Ask").unwrap();
    runtime.grant("Load").unwrap();
    let handled = format!(
        "{types} handle {{ {body} }} with {{
            Gc!(_) -> \"performed\", Ask!(_, k) -> k(3), Load!(_, k) -> k({answer})
        }}"
    );
    let outcome = runtime.eval_hosted(&handled);
    matches!(outcome, Ok(RunOutcome::Done(JSValue::String(_))))
}

/// Whether `source` has more levels than a program can have.
fn is_too_deep(source: &str) -> bool {
    match Parser::new(source).and_then(Parser::parse_program) {
        Err(JSError::SyntaxError(error)) => error.message.contains("nested deeper"),
        _ => false,
    }
}

/// What the checker says about a program.
struct Verdict {
    checked: Checked,
    /// The effects of the program as the program would write them.
    effects: String,
}

/// Checks `source` in the session of `runtime`, as `runtime` will do itself.
fn check(runtime: &Runtime, source: &str) -> Result<Verdict, Vec<Diagnostic>> {
    let strings = runtime.interpreter.strings.clone();
    let program = Parser::with_strings(source, strings)
        .and_then(Parser::parse_program)
        .unwrap_or_else(|error| panic!("{error}\n{source}"));
    let checked = runtime.session().check(&program)?;
    let names = Names {
        declarations: checked.session.declarations(),
        strings: &program.strings,
    };
    let effects = names.of(&checked.effects).to_string();
    Ok(Verdict { checked, effects })
}

/// Fails if a type system should prevent `fault`.
fn assert_allowed(fault: &JSError, context: &str) {
    let allowed = match fault.fault_kind() {
        FaultKind::OutOfFuel
        | FaultKind::OutOfMemory
        | FaultKind::IndexOutOfBounds
        | FaultKind::DivisionByZero
        | FaultKind::Overflow
        | FaultKind::InvalidCast => true,
        FaultKind::NoMatch | FaultKind::HostError => false,
        FaultKind::Internal => is_allowed(&fault.to_string()),
    };
    assert!(
        allowed,
        "an accepted program faults with `{fault}`\n{context}"
    );
}

fn is_allowed(fault: &str) -> bool {
    ALLOWED_FAULTS.iter().any(|allowed| fault.contains(allowed))
}

/// The host answers `call`, at times with a value of a wrong type first.
fn answer(
    runtime: &mut Runtime,
    generator: &mut Generator,
    call: &PendingCall,
    tally: &mut Tally,
    context: &str,
) {
    let ty = match call.effect.as_str() {
        "Ask" => Ty::I64,
        "Load" => generator.load.1.clone(),
        other => panic!("the host gets `{other}`\n{context}"),
    };
    if generator.random.percent(30) {
        let other = if generator.random.percent(60) {
            generator.near_ty(&ty)
        } else {
            generator.ty(1)
        };
        if generator.crosses(&other, &mut vec![]) {
            let value = generator.host_value(&other, 3);
            let fits = generator.fits(&value, &ty);
            let taken = runtime.resume_with(call.id, value.clone());
            assert_eq!(
                taken.is_ok(),
                fits,
                "{value:?} for {}: {taken:?}\n{context}",
                ty.text()
            );
            tally.answers.0 += 1;
            tally.answers.1 += usize::from(!fits);
            if fits {
                return;
            }
        }
    }
    tally.answers.0 += 1;
    let value = generator.host_value(&ty, 3);
    let taken = runtime.resume_with(call.id, value.clone());
    assert!(taken.is_ok(), "{value:?}: {taken:?}\n{context}");
}

/// Fails if the program waits for an effect that the checker did not find in it.
fn assert_listed(runtime: &Runtime, effects: &str, context: &str) {
    for fiber in &runtime.fibers {
        let is_program = fiber.id == FiberId(0);
        assert!(
            is_program || effects.contains("Fork"),
            "a program forks with only {effects}\n{context}"
        );
        if let FiberStatus::BlockedOnHost { effect, .. } = &fiber.status {
            let effect = runtime.interpreter.strings.get(*effect).unwrap();
            assert!(
                !is_program || effects.contains(effect),
                "`{effect}` is not in {effects}\n{context}"
            );
        }
    }
}

/// How a run ended.
enum End {
    Done(JSValue),
    Fault(JSError),
    /// The host never answered.
    Abandoned,
    /// Nothing can run any more.
    Spent,
}

/// Plays the host until the program ends.
fn finish(
    runtime: &mut Runtime,
    mut outcome: vuzol::Result<RunOutcome>,
    generator: &mut Generator,
    effects: &str,
    tally: &mut Tally,
    context: &str,
) -> End {
    loop {
        assert_listed(runtime, effects, context);
        for fiber in &runtime.fibers {
            if let FiberStatus::Failed(fault) = &fiber.status {
                assert_allowed(fault, context);
                tally.failed_fibers += usize::from(fiber.id != FiberId(0));
            }
        }
        let calls = match outcome {
            Ok(RunOutcome::Done(value)) => return End::Done(value),
            Ok(RunOutcome::OutOfFuel { .. } | RunOutcome::OutOfMemory { .. }) => return End::Spent,
            Ok(RunOutcome::Pending(calls)) => calls,
            Ok(RunOutcome::Paused) => panic!("nothing asked for a pause\n{context}"),
            Err(fault) => return End::Fault(fault),
        };
        if generator.random.percent(4) {
            return End::Abandoned;
        }
        if generator.random.percent(10) {
            tally.restored.1 += 1;
            *runtime = restored(runtime);
            let Ok(RunOutcome::Pending(again)) = runtime.run_resumed() else {
                panic!("a restored run does not wait\n{context}");
            };
            assert_eq!(again.len(), calls.len(), "{context}");
        }
        let first = generator.random.below(calls.len());
        for (index, call) in calls.iter().enumerate() {
            if index == first || generator.random.percent(70) {
                answer(runtime, generator, call, tally, context);
            }
        }
        outcome = runtime.run_hosted_continue();
    }
}

/// Runs one session of a few programs in one runtime.
fn run_session(seed: u64, tally: &mut Tally) {
    let mut generator = Generator::new(seed);
    let mut runtime = new_runtime();
    for effect in ["Ask", "Load"] {
        if generator.random.percent(50) {
            runtime.grant(effect).unwrap();
        }
    }
    let mut history = format!("seed {seed}\n");
    let mut accepted = 0;
    let mut ended_partway = false;

    for _ in 0..2 + generator.random.below(3) {
        let mark = generator.mark();
        let program = generator.program();
        let source = program.text();
        write!(history, "{source}\n\n").unwrap();
        if is_too_deep(&source) {
            assert!(
                matches!(runtime.eval_hosted(&source), Err(JSError::SyntaxError(_))),
                "{history}"
            );
            tally.too_deep += 1;
            generator.roll_back(mark);
            history += "// too deep\n";
            continue;
        }
        let verdict = check(&runtime, &source);
        if generator.random.percent(25) {
            tally.restored.0 += 1;
            history += "// restored\n";
            runtime = restored(&runtime);
            let said = |verdict: &Result<Verdict, Vec<Diagnostic>>| match verdict {
                Ok(verdict) => vec![verdict.effects.clone()],
                Err(found) => found.iter().map(|it| it.primary.text.clone()).collect(),
            };
            assert_eq!(said(&check(&runtime, &source)), said(&verdict), "{history}");
        }

        tally.programs += 1;
        let clean = generator.mistakes == 0;
        tally.clean.1 += usize::from(clean);
        let image = generator
            .random
            .percent(10)
            .then(|| write_runtime(&runtime, &runtime.ready_queue));
        let assert_unchanged = |runtime: &Runtime, history: &str| {
            if let Some(image) = &image {
                let now = write_runtime(runtime, &runtime.ready_queue);
                assert!(now == *image, "a refused program leaves a trace\n{history}");
            }
        };
        let mut outcome = runtime.eval_hosted(&source);
        let verdict = match verdict {
            Ok(verdict) => verdict,
            Err(diagnostics) => {
                assert!(
                    matches!(outcome, Err(JSError::Rejected(_))),
                    "a program with mistakes runs\n{history}"
                );
                assert_unchanged(&runtime, &history);
                let errors = diagnostics
                    .iter()
                    .filter(|diagnostic| diagnostic.severity() == Severity::Error);
                let first = errors.min_by_key(|diagnostic| diagnostic.primary.span.start);
                let first = first.unwrap_or_else(|| panic!("rejected for no error\n{history}"));
                let code = first.code.to_string();
                *tally.rejections.entry(code).or_default() += 1;
                generator.roll_back(mark);
                history += "// refused\n";
                continue;
            }
        };
        if let Err(JSError::Rejected(rejection)) = &outcome {
            let mut diagnostics = rejection.diagnostics().iter();
            assert!(
                diagnostics.all(|diagnostic| diagnostic.code == Code::NotGranted),
                "{rejection}\n{history}"
            );
            assert_unchanged(&runtime, &history);
            tally.ungranted += 1;
            runtime.grant("Ask").unwrap();
            runtime.grant("Load").unwrap();
            outcome = runtime.eval_hosted(&source);
        }
        assert!(
            !matches!(outcome, Err(JSError::Rejected(_))),
            "the runtime refuses what the checker accepts\n{history}"
        );
        accepted += 1;
        tally.accepted += 1;
        tally.clean.0 += usize::from(clean);
        tally.after_a_fault += usize::from(ended_partway);
        note_features(&source, &generator.written, tally);

        let Verdict { checked, effects } = verdict;
        if accepted == 1 && !effects.contains("Gc") && source.contains("perform Gc!") {
            tally.pure_with_effects += 1;
            let load = generator.load.1.clone();
            let answer = generator.closed_expr(&load);
            assert!(!performs_gc(&program, &answer), "performs Gc\n{history}");
        }
        let end = finish(
            &mut runtime,
            outcome,
            &mut generator,
            &effects,
            tally,
            &history,
        );
        match end {
            End::Done(result) => {
                tally.finished += 1;
                let (value, declarations) = (&checked.value.ty, checked.session.declarations());
                assert!(
                    Conformance::new(&runtime, declarations).holds(result, value),
                    "{result:?} is no {value:?}\n{history}"
                );
            }
            End::Fault(fault) => {
                tally.faulted += 1;
                assert_allowed(&fault, &history);
                let planted = fault.to_string().contains(PLANTED);
                generator.forget_unmade(&runtime, planted, &history);
                history += "// ended partway\n";
                ended_partway = true;
            }
            End::Abandoned => {
                tally.abandoned += 1;
                generator.forget_unmade(&runtime, false, &history);
                history += "// abandoned\n";
                ended_partway = true;
            }
            End::Spent => {
                tally.unfinished += 1;
                break;
            }
        }
    }

    // A program could not read them once the fuel is used up.
    let machine = &runtime.interpreter;
    let name = machine.strings.find("faults").expect("a global has a name");
    let found = machine.envs.lookup(machine.envs.top_level(), name);
    let Some(JSValue::Array(faults)) = found else {
        panic!("`faults` is {found:?}\n{history}");
    };
    let faults = machine.objects.get(faults.into_arena_id());
    let ObjectKind::Array(faults) = &faults.expect("a live value").kind else {
        unreachable!("an array");
    };
    for text in &faults.elements {
        let JSValue::String(text) = text else {
            panic!("`faults` has {text:?}\n{history}");
        };
        let fault = machine.strings.get(*text).unwrap();
        assert!(
            is_allowed(fault),
            "a fiber of an accepted program faults with `{fault}`\n{history}"
        );
    }
}

fn run(sessions: usize) -> Tally {
    let mut seeds = Random(SEED);
    let mut tally = Tally::default();
    for _ in 0..sessions {
        run_session(seeds.next(), &mut tally);
    }
    println!("{tally:#?}");
    tally
}

fn assert_useful(tally: &Tally) {
    let share = tally.accepted * 100 / tally.programs;
    assert!(share >= 40, "only {share}% of the programs are accepted");
    let share = tally.finished * 100 / tally.accepted;
    assert!(share >= 50, "only {share}% of the accepted programs finish");
    assert!(tally.pure_with_effects > 0, "no pure row was put to a test");
    for (feature, count) in &tally.features {
        let share = count * 100 / tally.accepted;
        assert!(
            share >= 5,
            "only {share}% of the accepted programs have a {feature}"
        );
    }
    let events = [
        ("a fault", tally.faulted),
        ("no answer of the host", tally.abandoned),
        ("a fault before it", tally.after_a_fault),
        ("a fault in a fiber", tally.failed_fibers),
        ("a missing grant", tally.ungranted),
        ("a wrong answer of the host", tally.answers.1),
        ("a restore before it", tally.restored.0),
        ("a restore inside of it", tally.restored.1),
    ];
    for (event, count) in events {
        assert!(
            count * 100 / tally.programs >= 2,
            "only {count} of {} programs have {event}",
            tally.programs
        );
    }
}

#[test]
fn accepted_programs_have_no_kind_faults() {
    assert_useful(&run(SESSIONS));
}

/// The same with many more programs: `cargo test --release --test soundness --
/// --ignored`.
#[test]
#[ignore = "takes minutes"]
fn many_accepted_programs_have_no_kind_faults() {
    assert_useful(&run(100 * SESSIONS));
}

/// Leaves garbage in the program and in a fiber beside it, because most programs
/// end before a collection. `turns` depends on the order of the two, and `Ask`
/// puts it into the log.
const CHURN: &str = "let mut turns = 0;
let hoard: Vec<(i64, i64)> = [];
fn churn(id: i64, rounds: i64) -> () / {Ask} {
    let mut round = 0;
    while round < rounds {
        turns = (turns * 3 + id) % 1000003;
        hoard.push((round, turns));
        if round % 50 == 49 { perform Ask!(turns); }
        round = round + 1;
    }
}";

const LOG: &str = "log";
const STATE: &str = "state";
const INTERRUPTED_PROGRAMS: usize = 400;

/// How a recorded run is disturbed.
#[derive(Clone, Copy)]
struct Interruptions {
    pause_percent: usize,
    restore_percent: usize,
}

/// What a recorded run left, and what happened in it.
struct Recording {
    source: String,
    storage: MemoryStorage,
    log: Vec<u8>,
    /// The last outcome or the error, with the ids of the values in it.
    end: String,
    crashed: bool,
    forked: bool,
    out_of_memory: bool,
    out_of_fuel: bool,
    pauses: usize,
    restores: usize,
}

/// Saves a recorded run and goes on with the copy.
fn moved(runtime: &mut Runtime, storage: &MemoryStorage, context: &str) {
    runtime.snapshot(STATE).unwrap();
    *runtime = Runtime::load_recorded(shared(storage.clone()), STATE, LOG)
        .unwrap_or_else(|error| panic!("{error}\n{context}"));
}

/// Records the first program of `seed` and plays the host. `None` if the program
/// is refused.
///
/// The program, the limits and the answers depend only on `seed`. The
/// interruptions have random numbers of their own.
fn recorded(seed: u64, interruptions: Interruptions) -> Option<Recording> {
    let mut generator = Generator::new(seed);
    let mut limits = Random(seed ^ 0x11);
    let Source { types, body } = generator.program();
    let (beside, before) = (limits.below(400), limits.below(400));
    // A log has one program, so that one also declares `joined`.
    let source = format!(
        "{JOINED}\n{types}\n{CHURN}
perform Fork!(|| churn(1, {beside}));
churn(2, {before});
{body}"
    );
    let context = format!("seed {seed}\n{source}");
    let mut disturbance = Random(seed ^ 0x22);
    let mut tally = Tally::default();

    let storage = MemoryStorage::default();
    let mut runtime = Runtime::with_storage(shared(storage.clone()));
    runtime.grant("Ask").unwrap();
    runtime.grant("Load").unwrap();
    let fuel = 5_000 + limits.below(100_000) as u64;
    runtime.set_fuel(Some(fuel)).unwrap();
    let quantum = 50 + limits.below(451) as u64;
    runtime.set_quantum(quantum).unwrap();
    let memory = 30_000 + limits.below(170_001) as u64;
    runtime.set_memory_limit(Some(memory)).unwrap();
    let more_memory = 10_000 + limits.below(100_000) as u64;
    let more_fuel = 1 + limits.below(FUEL as usize) as u64;
    runtime.record_to(LOG).unwrap();

    let (mut pauses, mut restores) = (0, 0);
    let (mut out_of_memory, mut out_of_fuel) = (false, false);
    if disturbance.percent(interruptions.pause_percent) {
        runtime.pause_handle().request();
    }
    let mut outcome = runtime.eval_hosted(&source);
    if matches!(outcome, Err(JSError::Rejected(_) | JSError::SyntaxError(_))) {
        return None;
    }
    loop {
        let goes_on = match &outcome {
            Ok(RunOutcome::Pending(_) | RunOutcome::Paused) => true,
            Ok(RunOutcome::OutOfMemory { .. }) => !out_of_memory,
            Ok(RunOutcome::OutOfFuel { .. }) => !out_of_fuel,
            Ok(RunOutcome::Done(_)) | Err(_) => false,
        };
        if !goes_on {
            break;
        }
        if disturbance.percent(interruptions.restore_percent) {
            restores += 1;
            moved(&mut runtime, &storage, &context);
        }
        let is_paused = matches!(outcome, Ok(RunOutcome::Paused));
        assert_eq!(runtime.is_paused(), is_paused, "{context}");
        match outcome {
            Ok(RunOutcome::Pending(calls)) => {
                let waiting = runtime.waiting();
                assert_eq!(format!("{waiting:?}"), format!("{calls:?}"), "{context}");
                let first = generator.random.below(waiting.len());
                for (index, call) in waiting.iter().enumerate() {
                    if index == first || generator.random.percent(70) {
                        answer(&mut runtime, &mut generator, call, &mut tally, &context);
                    }
                }
            }
            Ok(RunOutcome::Paused) => pauses += 1,
            Ok(RunOutcome::OutOfMemory { live, limit }) => {
                out_of_memory = true;
                let limit = live.max(limit) + more_memory;
                runtime.raise_memory_limit(limit).unwrap();
            }
            Ok(RunOutcome::OutOfFuel { .. }) => {
                out_of_fuel = true;
                runtime.add_fuel(more_fuel).unwrap();
            }
            Ok(RunOutcome::Done(_)) | Err(_) => unreachable!("the run has ended"),
        }
        // Also between an answer and the continue.
        if disturbance.percent(interruptions.restore_percent) {
            restores += 1;
            moved(&mut runtime, &storage, &context);
        }
        if disturbance.percent(interruptions.pause_percent) {
            runtime.pause_handle().request();
        }
        outcome = if is_paused {
            runtime.resume_paused()
        } else {
            runtime.run_hosted_continue()
        };
    }
    Some(Recording {
        log: storage.get(LOG).unwrap(),
        end: format!("{outcome:?}"),
        crashed: runtime.crash().is_some(),
        // Besides the root and `churn`.
        forked: runtime.fibers.len() > 2,
        source: context,
        storage,
        out_of_memory,
        out_of_fuel,
        pauses,
        restores,
    })
}

/// A replay ends as the run did and adds nothing to its log.
fn assert_replays(run: &Recording) {
    let storage = shared(run.storage.clone());
    let replayed = Runtime::resume_from_log_with_storage(storage, LOG);
    let end = replayed.map(|(_, outcome)| outcome);
    assert_eq!(format!("{end:?}"), run.end, "a replay\n{}", run.source);
    let log = run.storage.get(LOG).unwrap();
    assert!(log == run.log, "a replay changed the log\n{}", run.source);
}

/// Compares undisturbed runs of `programs` accepted programs with disturbed ones.
fn interrupt(programs: usize) {
    const NEVER: Interruptions = Interruptions {
        pause_percent: 0,
        restore_percent: 0,
    };
    const OFTEN: Interruptions = Interruptions {
        pause_percent: 50,
        restore_percent: 30,
    };
    let mut seeds = Random(SEED);
    let mut runs = 0;
    let mut seen = BTreeMap::<&str, usize>::new();
    while runs < programs {
        let seed = seeds.next();
        let Some(plain) = recorded(seed, NEVER) else {
            continue;
        };
        runs += 1;
        let disturbed = recorded(seed, OFTEN).expect("the same program is accepted");
        let source = &plain.source;
        assert_eq!(plain.end, disturbed.end, "{source}");
        assert!(plain.log == disturbed.log, "the logs differ\n{source}");
        assert_replays(&plain);
        assert_replays(&disturbed);
        for (event, happened) in [
            ("fork", plain.forked),
            ("pause", disturbed.pauses > 0),
            ("restore", disturbed.restores > 0),
            ("lack of memory", plain.out_of_memory),
            ("lack of fuel", plain.out_of_fuel),
            ("crash", plain.crashed),
        ] {
            *seen.entry(event).or_default() += usize::from(happened);
        }
    }
    println!("{runs} programs: {seen:#?}");
    for (event, least) in [
        ("fork", 20),
        ("pause", 20),
        ("restore", 20),
        ("lack of memory", 5),
        ("lack of fuel", 5),
        ("crash", 5),
    ] {
        let share = seen[event] * 100 / runs;
        assert!(share >= least, "only {share}% of the runs have a {event}");
    }
}

#[test]
fn interruptions_leave_the_same_log() {
    interrupt(INTERRUPTED_PROGRAMS);
}

#[test]
#[ignore = "takes minutes"]
fn many_interruptions_leave_the_same_log() {
    interrupt(100 * INTERRUPTED_PROGRAMS);
}
