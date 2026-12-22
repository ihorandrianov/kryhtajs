//! Evidence that an accepted program has no kind fault.
//!
//! The test writes many random programs, runs the ones that the checker
//! accepts, and fails on any fault that a type system should prevent. It also
//! compares every value that a program ends in with its checked type.
//!
//! The generator aims at a type for each expression, so that most programs
//! make sense. In some programs it now and then writes an expression of
//! another type. It takes few names, so that blocks and closures shadow and
//! capture each other all the time.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::slice;

use vuzol::object::ObjectKind;
use vuzol::parser::Parser;
use vuzol::string_pool::StringPool;
use vuzol::typecheck::diagnostics::Severity;
use vuzol::typecheck::{Checked, Session};
use vuzol::types::{EffectRow, Type};
use vuzol::{JSValue, RunOutcome, Runtime};

const SEED: u64 = 0x05ee_d0fa_5afe;
const PROGRAMS: usize = 6_000;
const FUEL: u64 = 40_000;
const MEMORY: u64 = 4 * 1024 * 1024;

/// Faults that depend on the values and not on their types.
const ALLOWED_FAULTS: [&str; 4] = [
    "i64 overflow in ",
    "division by zero in ",
    " is out of range for an array of length ",
    " does not fit i64",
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
    Fn(Vec<Ty>, Box<Ty>, Row),
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Row {
    Pure,
    Gc,
}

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
    Cell,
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
    /// `(Vec<T>, fn(T) -> U / E) -> Vec<U> / E`. Never a closure, because a
    /// closure cannot say that its parameter is a `Vec` of any type.
    Map,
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
            Ty::Fn(params, ret, row) => {
                let ret = match **ret {
                    Ty::Fn(..) => format!("({})", ret.text()),
                    _ => ret.text(),
                };
                format!("fn({}) -> {ret}{}", list(params), row.text())
            }
        }
    }
}

impl Loose {
    /// An expression that gives `value` to the name and gets a value of the same
    /// type back.
    fn apply(self, name: &str, value: &str) -> String {
        match self {
            Loose::Cell => format!("({{ {name}.push({value}); {name}[0] }})"),
            Loose::Function { .. } => format!("{name}({value})"),
        }
    }
}

impl Row {
    fn text(self) -> &'static str {
        match self {
            Row::Pure => "",
            Row::Gc => " / {Gc}",
        }
    }
}

/// Names that programs give to variables, functions, and parameters.
const NAMES: [&str; 7] = ["a", "b", "c", "d", "e", "f", "g"];

struct Scope {
    names: Vec<(String, Entry)>,
}

/// What `return` takes here, and whether `break` has a loop.
struct Function {
    ret: Option<Ty>,
    row: Row,
    in_loop: bool,
}

struct Generator {
    random: Random,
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
        Self {
            random,
            scopes: vec![Scope { names: vec![] }],
            functions: vec![Function {
                ret: None,
                row: Row::Gc,
                in_loop: false,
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

    /// A name that the innermost scope does not have yet, nearly always.
    fn new_name(&mut self) -> String {
        for _ in 0..20 {
            let name = *self.random.pick(&NAMES);
            let scope = self.scopes.last().expect("the global scope");
            if self.random.percent(4) || scope.names.iter().all(|(taken, _)| taken != name) {
                return name.to_string();
            }
        }
        self.counters += 1;
        format!("x{}", self.counters)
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
        let row = if self.random.percent(30) {
            Row::Gc
        } else {
            Row::Pure
        };
        match self.random.below(if depth == 0 { 9 } else { 14 }) {
            0..=3 => Ty::I64,
            4 => Ty::F64,
            5 | 6 => Ty::Str,
            7 => Ty::Bool,
            8 => Ty::Unit,
            9 | 10 => Ty::Vec(Box::new(self.ty(depth - 1))),
            11 => {
                let count = 1 + self.random.below(3);
                Ty::Tuple((0..count).map(|_| self.ty(depth - 1)).collect())
            }
            _ => {
                let count = self.random.below(3);
                let params = (0..count).map(|_| self.ty(depth - 1)).collect();
                Ty::Fn(params, Box::new(self.ty(depth - 1)), row)
            }
        }
    }

    // Expressions

    fn expr(&mut self, ty: &Ty, depth: usize) -> String {
        if self.mistakes > 0 && self.random.below(1000) < self.mistakes {
            let other = self.ty(1);
            // An operator after a closure would belong to the body of the closure.
            return format!("({})", self.right_expr(&other, depth));
        }
        self.right_expr(ty, depth)
    }

    fn right_expr(&mut self, ty: &Ty, depth: usize) -> String {
        if depth == 0 || self.random.percent(35) {
            return self.small_expr(ty);
        }
        match self.random.below(17) {
            16 => self.loose_use(ty, depth - 1),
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
            Ty::Fn(params, ret, row) => self.closure(params, ret, *row, 0),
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
                        let operand = self.random.pick(&kinds).clone();
                        let op = *self.random.pick(&["==", "!="]);
                        self.binary(&operand, op, depth)
                    }
                }
            }
            Ty::I64 => match self.random.below(6) {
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
            Ty::Fn(params, ret, row) => self.closure(params, ret, *row, depth),
        }
    }

    fn binary(&mut self, operand: &Ty, op: &str, depth: usize) -> String {
        format!(
            "({} {op} {})",
            self.expr(operand, depth),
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
            return format!("({})", self.expr(ty, depth));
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
        let subject = match self.random.below(4) {
            0 => Ty::Bool,
            1 => Ty::Tuple(vec![self.ty(1), self.ty(0)]),
            2 => Ty::Vec(Box::new(self.ty(1))),
            _ => self.ty(1),
        };
        let mut text = format!("(match {} {{ ", self.expr(&subject, depth));
        let arms = self.random.below(3);
        for _ in 0..arms {
            self.arm(&subject, ty, depth, &mut text);
        }
        match subject {
            Ty::Bool if self.random.percent(70) => {
                let (yes, no) = (self.expr(ty, depth), self.expr(ty, depth));
                write!(text, "true => {yes}, false => {no}").unwrap();
            }
            _ if self.random.percent(98) => {
                write!(text, "_ => {}", self.expr(ty, depth)).unwrap();
            }
            _ => {}
        }
        text + " })"
    }

    fn arm(&mut self, subject: &Ty, ty: &Ty, depth: usize, text: &mut String) {
        self.scopes.push(Scope { names: vec![] });
        let pattern = self.pattern(subject);
        write!(text, "{pattern} ").unwrap();
        if self.random.percent(25) {
            write!(text, "if {} ", self.expr(&Ty::Bool, depth)).unwrap();
        }
        write!(text, "=> {}, ", self.expr(ty, depth)).unwrap();
        self.scopes.pop();
    }

    fn pattern(&mut self, subject: &Ty) -> String {
        match (subject, self.random.below(10)) {
            (_, 0..=2) => {
                let name = self.new_name();
                self.declare_value(&name, subject, false);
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
            (Ty::Fn(..), _) => "_".into(),
        }
    }

    fn call(&mut self, ty: &Ty, depth: usize) -> String {
        let may = self.function().row;
        let functions = self.variables(|found, _| match found {
            Ty::Fn(_, ret, row) => **ret == *ty && (*row == Row::Pure || may == Row::Gc),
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
        let arg = self.expr(&param, depth);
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
            (Shape::Same, _) => self.expr(ty, depth),
            (Shape::Wrap, Ty::Vec(item)) => self.expr(item, depth),
            (Shape::Swap, Ty::Tuple(items)) if items.len() == 2 => {
                let (first, second) = (self.expr(&items[1], depth), self.expr(&items[0], depth));
                format!("{first}, {second}")
            }
            (Shape::Apply, _) => {
                let param = self.ty(0);
                let arg = self.expr(&param, depth);
                format!("{}, {arg}", self.closure(&[param], ty, row, depth))
            }
            (Shape::Map, Ty::Vec(item)) => {
                let param = self.ty(0);
                let xs = self.expr(&Ty::Vec(Box::new(param.clone())), depth);
                format!("{xs}, {}", self.closure(&[param], item, row, depth))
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
        let in_loop = self.function().in_loop;
        let way = match self.function().ret.clone() {
            _ if in_loop && self.random.percent(60) => {
                self.random.pick(&["break", "continue"]).to_string()
            }
            Some(ret) => format!("return {}", self.expr(&ret, depth)),
            None => return value,
        };
        if self.random.percent(50) {
            format!("(if {test} {{ {way} }} else {{ {value} }})")
        } else {
            format!("(match {test} {{ true => {value}, _ => {way} }})")
        }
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
            ret: Some(ret.clone()),
            row,
            in_loop: false,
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
        let choice = self.random.below(5) + if falls_off { 5 } else { 0 };
        let end = if self.random.percent(50) { ";" } else { "" };
        let text = match choice {
            0 | 1 => format!("return {value}"),
            2 => format!("if {test} {{ return {value}; }} else {{ return {value}; }}"),
            3 => format!("while true {{ if {test} {{ return {value}; }} return {value}; }}"),
            4 => format!("match {test} {{ true => return {value}, _ => {{ return {value}; }} }}"),
            5 => format!("if {test} {{ return {value}; }}"),
            6 => format!("if {test} {{ return {value}; }} else {{ }}"),
            7 => format!("while true {{ if {test} {{ break; }} return {value}; }}"),
            8 => format!("while {test} {{ return {value}; }}"),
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
                Ty::Fn(params, ret, Row::Pure) => {
                    let args: Vec<_> = params.iter().map(|ty| self.small_expr(ty)).collect();
                    probe(&format!("{name}({})", args.join(", ")), &ret, text);
                }
                ty => probe(&name, &ty, text),
            }
        }
    }

    /// An expression of type `()` that changes something.
    fn action(&mut self, depth: usize) -> String {
        match self.random.below(8) {
            0..=2 => {
                let targets = self.variables(|_, mutable| mutable);
                if targets.is_empty() {
                    return "()".into();
                }
                let (name, ty) = self.random.pick(&targets).clone();
                format!("({name} = {})", self.expr(&ty, depth))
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
            6 if self.function().row == Row::Gc => "perform Gc!()".into(),
            6 if self.mistakes > 0 && self.random.percent(20) => "perform Gc!()".into(),
            _ => self.call(&Ty::Unit, depth),
        }
    }

    fn statement(&mut self, depth: usize, text: &mut String) {
        match self.random.below(22) {
            20 | 21 => self.loose_statement(depth, text),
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
                    probe(&name, &ty, text);
                }
            }
            18 => {
                let ty = self.ty(1);
                write!(text, "{}; ", self.expr(&ty, depth)).unwrap();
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
        let name = self.new_name();
        let mutable = self.random.percent(40);
        let keyword = if mutable { "let mut" } else { "let" };
        // Nothing else may tell the element type of a `[]`.
        let hard_to_infer = matches!(ty, Ty::Vec(_) | Ty::Fn(..) | Ty::Tuple(_));
        if self.random.percent(if hard_to_infer { 80 } else { 40 }) {
            write!(text, "{keyword} {name}: {} = {init}; ", ty.text()).unwrap();
        } else {
            write!(text, "{keyword} {name} = {init}; ").unwrap();
        }
        self.declare_value(&name, &ty, mutable);
    }

    /// Declares a name that is not generic and has no written type.
    fn loose_statement(&mut self, depth: usize, text: &mut String) {
        let ty = self.ty(1);
        let cells: Vec<_> = self
            .loose_names(&ty)
            .into_iter()
            .filter(|(_, kind)| *kind == Loose::Cell)
            .collect();
        let variables = self.variables(|found, mutable| mutable && *found == ty);
        let mut name = self.new_name();
        let (mut kind, init) = match self.random.below(4) {
            0 => (Loose::Cell, "[]".to_string()),
            1 if !variables.is_empty() => {
                let variable = &self.random.pick(&variables).0;
                let init = format!("|x| {{ {variable} = x; {variable} }}");
                (Loose::Function { mutable: false }, init)
            }
            2 if !cells.is_empty() => {
                let cell = &self.random.pick(&cells).0;
                let init = format!("|x| {{ {cell}.push(x); {cell}[0] }}");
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
        if kind == Loose::Cell && self.random.percent(50) {
            let function = self.new_name();
            let init = format!("|x| {{ {name}.push(x); {name}[0] }}");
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
            let value = self.expr(&ty, depth);
            probe(&kind.apply(&name, &value), &ty, text);
        }
        if kind == (Loose::Function { mutable: true }) && self.random.percent(50) {
            let closure = self.closure(slice::from_ref(&ty), &ty, Row::Pure, depth);
            write!(text, "{name} = {closure}; ").unwrap();
            if self.mistakes > 0 && self.random.percent(30) {
                let other = self.ty(0);
                let value = self.expr(&other, depth);
                probe(&kind.apply(&name, &value), &other, text);
            }
        }
    }

    /// The test of a loop is not part of any loop.
    fn loop_test(&mut self, depth: usize) -> String {
        let outer = std::mem::replace(&mut self.function().in_loop, false);
        let test = self.expr(&Ty::Bool, depth);
        self.function().in_loop = outer;
        test
    }

    fn loop_body(&mut self, depth: usize) -> String {
        let outer = std::mem::replace(&mut self.function().in_loop, true);
        let body = self.block(&Ty::Unit, depth);
        self.function().in_loop = outer;
        body
    }

    fn for_statement(&mut self, depth: usize, text: &mut String) {
        let (head, item) = if self.random.percent(50) {
            let end = self.random.below(4);
            (format!("0..{end}"), Ty::I64)
        } else {
            let item = self.ty(1);
            (self.expr(&Ty::Vec(Box::new(item.clone())), depth), item)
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
            let row = if self.random.percent(30) {
                Row::Gc
            } else {
                Row::Pure
            };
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
                ret: Some(ret.clone()),
                row,
                in_loop: false,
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
            Shape::Map,
        ];
        let shape = *self.random.pick(&shapes);
        let as_closure = shape != Shape::Map && self.random.percent(50);
        // The code before the value sees everything around the function.
        self.scopes.push(Scope { names: vec![] });
        self.functions.push(Function {
            ret: None,
            row: Row::Pure,
            in_loop: false,
        });
        let mut before = String::new();
        if self.random.percent(30) {
            self.statement(depth.min(1), &mut before);
        }
        self.functions.pop();
        self.scopes.pop();

        let name = self.new_name();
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
            Shape::Map => (
                "",
                "<T, U, effect E>(x: Vec<T>, y: fn(T) -> U / E) -> Vec<U> / E {
                    let out: Vec<U> = []; @ for item in x { out.push(y(item)); } out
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
                Shape::Same | Shape::Apply => one,
                Shape::Wrap | Shape::Map => Ty::Vec(Box::new(one)),
                Shape::Swap => Ty::Tuple(vec![one, other]),
            };
            let call = self.call_of(&generic, &ty, depth.min(1));
            probe(&call.expect("the type fits the shape"), &ty, text);
        }
    }

    /// A program for the same session as the ones before it. It ends in a tuple
    /// of variables, so that their values can be compared with their types.
    fn program(&mut self) -> String {
        self.written.clear();
        let mut text = String::new();
        for _ in 0..2 + self.random.below(5) {
            self.statement(3, &mut text);
            text.push('\n');
        }
        let names: Vec<String> = self
            .variables(|_, _| true)
            .into_iter()
            .map(|(name, ty)| match ty {
                Ty::Fn(params, ..) if params.is_empty() => format!("{name}()"),
                _ => name,
            })
            .collect();
        if names.is_empty() {
            return text;
        }
        text + &format!("({},)", names.join(", "))
    }
}

/// Compares a value with its type down to the last element.
fn conforms(runtime: &Runtime, value: JSValue, ty: &Type) -> bool {
    let object = |id: vuzol::ObjId| {
        let object = runtime.interpreter.objects.get(id.into_arena_id());
        &object.expect("a live value").kind
    };
    match (value, ty) {
        (JSValue::Unit, Type::Unit)
        | (JSValue::Bool(_), Type::Bool)
        | (JSValue::Int(_), Type::I64)
        | (JSValue::Float(_), Type::F64)
        | (JSValue::String(_), Type::Str)
        | (JSValue::Function(_) | JSValue::Native(_), Type::Fn(_)) => true,
        (JSValue::Array(id), Type::Vec(item)) => match object(id) {
            ObjectKind::Array(data) => data
                .elements
                .iter()
                .all(|element| conforms(runtime, *element, item)),
            _ => false,
        },
        (JSValue::Tuple(id), Type::Tuple(items)) => match object(id) {
            ObjectKind::Tuple(elements) => {
                elements.len() == items.len()
                    && elements
                        .iter()
                        .zip(items)
                        .all(|(element, item)| conforms(runtime, *element, item))
            }
            _ => false,
        },
        _ => false,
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

/// A statement that faults if `value` is not a `ty`.
fn probe(value: &str, ty: &Ty, text: &mut String) {
    let probe = match ty {
        Ty::Unit => format!("{value} == ()"),
        Ty::Bool => format!("!{value}"),
        Ty::I64 => format!("{value} % 7"),
        Ty::F64 => format!("{value} + 0.5"),
        Ty::Str => format!("{value} + \"\""),
        Ty::Vec(_) => format!("{value}.len()"),
        Ty::Tuple(items) => format!("match {value} {{ ({}) => 0 }}", "_, ".repeat(items.len())),
        Ty::Fn(..) => return,
    };
    write!(text, "{probe}; ").unwrap();
}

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

/// Whether a run of `source` performs `Gc`. The value of a program here is a
/// tuple or `()`, so a string can only come from the handler.
fn performs_gc(source: &str) -> bool {
    let mut runtime = Runtime::new();
    runtime.set_fuel(Some(FUEL)).unwrap();
    runtime.set_memory_limit(Some(MEMORY)).unwrap();
    let handled = format!("handle {{ {source} }} with {{ Gc!(resume) -> \"performed\" }}");
    let outcome = runtime.eval_hosted(&handled);
    matches!(outcome, Ok(RunOutcome::Done(JSValue::String(_))))
}

/// Runs one session of up to three programs.
fn run_session(seed: u64, tally: &mut Tally) {
    let mut generator = Generator::new(seed);
    let mut strings = StringPool::new();
    let mut session = Session::new(&mut strings);
    let mut runtime = Runtime::new();
    runtime.set_fuel(Some(FUEL)).unwrap();
    runtime.set_memory_limit(Some(MEMORY)).unwrap();
    let mut history = String::new();

    for _ in 0..1 + generator.random.below(3) {
        let source = generator.program();
        let parser = Parser::with_strings(&source, strings.clone());
        let program = parser
            .and_then(Parser::parse_program)
            .unwrap_or_else(|error| panic!("seed {seed}: {error}\n{source}"));
        strings = program.strings.clone();

        tally.programs += 1;
        let clean = generator.mistakes == 0;
        tally.clean.1 += usize::from(clean);
        let Checked {
            session: next,
            value,
            effects,
            ..
        } = match session.check(&program) {
            Ok(checked) => checked,
            Err(diagnostics) => {
                let errors = diagnostics
                    .iter()
                    .filter(|diagnostic| diagnostic.severity() == Severity::Error);
                let first = errors.min_by_key(|diagnostic| diagnostic.primary.span.start);
                let first = first.unwrap_or_else(|| panic!("seed {seed}: rejected for no error"));
                let code = first.code.to_string();
                *tally.rejections.entry(code).or_default() += 1;
                return;
            }
        };
        tally.accepted += 1;
        tally.clean.0 += usize::from(clean);
        note_features(&source, &generator.written, tally);
        session = next;
        if history.is_empty() && effects == EffectRow::pure() && source.contains("perform Gc!") {
            tally.pure_with_effects += 1;
            assert!(!performs_gc(&source), "seed {seed}: is not pure\n{source}");
        }
        write!(history, "{source}\n\n").unwrap();

        match runtime.eval_hosted(&source) {
            Ok(RunOutcome::Done(result)) => {
                tally.finished += 1;
                assert!(
                    conforms(&runtime, result, &value.ty),
                    "seed {seed}: {result:?} is no {:?}\n{history}",
                    value.ty
                );
            }
            Ok(RunOutcome::OutOfFuel { .. } | RunOutcome::OutOfMemory { .. }) => {
                tally.unfinished += 1;
                return;
            }
            Ok(RunOutcome::Pending(calls)) => {
                panic!("seed {seed}: waits for {calls:?}\n{history}")
            }
            Err(fault) => {
                let fault = fault.to_string();
                assert!(
                    ALLOWED_FAULTS.iter().any(|allowed| fault.contains(allowed)),
                    "seed {seed}: an accepted program faults with `{fault}`\n{history}"
                );
                tally.faulted += 1;
                return;
            }
        }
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
            share >= 10,
            "only {share}% of the accepted programs have a {feature}"
        );
    }
}

#[test]
fn accepted_programs_have_no_kind_faults() {
    assert_useful(&run(PROGRAMS));
}

/// The same with many more programs: `cargo test --release --test soundness --
/// --ignored`.
#[test]
#[ignore = "takes minutes"]
fn many_accepted_programs_have_no_kind_faults() {
    assert_useful(&run(100 * PROGRAMS));
}
