//! Static checking of types, effects, and patterns.
//!
//! A [`Session`] checks one program after another, because a runtime evaluates
//! them that way and later programs use the names of earlier ones.
//!
//! The rules follow the machine. See [`scope`] for what a name means there.

pub mod diagnostics;
pub mod exhaustiveness;
pub mod unify;

mod context;
mod declare;
mod effect;
mod encode;
mod expr;
mod handle;
mod item;
mod lower;
mod map;
mod nominal;
mod operator;
mod pattern;
mod report;
mod scope;

use std::collections::{HashMap, HashSet};

use crate::ast::{AstArena, Expr, ExprId, Stmt, StmtId};
use crate::env::{EnvArena, TopLevelDepth};
use crate::parser::ParsedProgram;
use crate::span::Span;
use crate::string_pool::{StrId, StringPool};
use crate::surface::Surface;
use crate::type_table::{RecordId, TypeTable, parse_prelude, prelude};
use crate::types::{
    BuiltInSignature, Declarations, EffectDefId, EffectOrigin, EffectRow, Generics, RowTail,
    Scheme, Signature, Type,
};
use context::{Body, Owner};
use declare::{NominalUse, Place};
use diagnostics::{Code, Diagnostic, Severity};
use effect::{Fork, Performed};
use map::PendingKey;
use operator::PendingOperator;
use scope::{GenericName, Global, Scopes};
use unify::Solver;

/// What the programs so far declared, for checking the next one.
///
/// Names are ids of one string pool. Every program must be parsed with the pool
/// that [`Session::new`] got, as it grew since.
#[derive(Debug, Clone)]
pub struct Session {
    declarations: Declarations,
    /// The names and shapes of the types in `declarations`, under the same ids,
    /// for the machine.
    types: TypeTable,
    effects: HashMap<StrId, Effect>,
    /// In the order of their frames. A program sees the last one of each name,
    /// but if the machine never makes that one, it sees the one before.
    globals: Vec<Global>,
    /// The last frame that the top level has once every program ran to its end.
    depth: TopLevelDepth,
    /// `_`, the name of a generic parameter that the checker made up.
    unnamed: StrId,
}

/// What an effect name stands for.
#[derive(Debug, Clone, Copy)]
enum Effect {
    Known(EffectDefId),
    /// Its declaration was reported, so its uses are not.
    Reported,
}

/// The result of checking a program that has no errors.
#[derive(Debug, Clone)]
pub struct Checked {
    /// The session for the next program.
    pub session: Session,
    pub types: ExprTypes,
    /// The type of the program's value.
    pub value: Scheme,
    /// What the program may perform when it runs, each effect once. The effects
    /// of the fibers that it forks are not here, because those run on their own.
    pub effects: EffectRow,
    /// The host effects that the program or one of its fibers may perform, each
    /// once and in the order of the source.
    pub host_uses: Vec<HostUse>,
    pub warnings: Vec<Diagnostic>,
}

/// A host effect that a program needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HostUse {
    pub effect: EffectDefId,
    /// The first place that performs it, or the `Fork` of a fiber that does.
    pub span: Span,
}

/// The type of each expression that one parse made.
#[derive(Debug, Clone)]
pub struct ExprTypes {
    first: usize,
    types: Vec<Option<Type>>,
}

impl ExprTypes {
    fn new(surface: &Surface) -> Self {
        let mut ids = surface.expr_ids().peekable();
        Self {
            first: ids.peek().map_or(0, |id| id.index()),
            types: vec![None; ids.count()],
        }
    }

    /// `None` for an expression of another parse.
    pub fn of(&self, id: ExprId) -> Option<&Type> {
        self.types
            .get(id.index().checked_sub(self.first)?)?
            .as_ref()
    }

    fn set(&mut self, id: ExprId, ty: Type) {
        self.types[id.index() - self.first] = Some(ty);
    }
}

impl Session {
    pub fn new(strings: &mut StringPool) -> Self {
        let mut session = Self {
            declarations: Declarations::default(),
            types: TypeTable::without_prelude(strings),
            effects: HashMap::new(),
            globals: vec![],
            depth: TopLevelDepth::ROOT,
            unnamed: strings.intern("_"),
        };
        let program = parse_prelude(std::mem::replace(strings, StringPool::new()));
        let mut checker = Checker::new(session, &program);
        checker.declarations();
        debug_assert!(checker.diagnostics.is_empty(), "the prelude is fine");
        session = checker.session;
        *strings = program.strings;

        let output = session.declarations.declare_type_param(strings.intern("T"));
        let performed = session.declarations.declare_row_param(strings.intern("E"));
        let fork = |options: Vec<Type>| {
            let row = EffectRow::new([], RowTail::Param(performed));
            let function = Type::function(vec![], Type::Param(output), row);
            BuiltInSignature::Generic {
                generics: Generics {
                    types: vec![output],
                    rows: vec![performed],
                },
                signature: Signature {
                    params: [vec![function], options].concat(),
                    ret: Type::fiber(Type::Param(output)),
                },
            }
        };
        for (name, signature) in [
            ("Print", BuiltInSignature::Variadic { ret: Type::Unit }),
            (
                "Gc",
                BuiltInSignature::Monomorphic(Signature {
                    params: vec![],
                    ret: Type::Unit,
                }),
            ),
            (
                "Snapshot",
                BuiltInSignature::Monomorphic(Signature {
                    params: vec![Type::Str],
                    ret: Type::Nominal(prelude::SNAPSHOT_STATE, vec![]),
                }),
            ),
            ("Fork", fork(vec![])),
            (
                "ForkWith",
                fork(vec![Type::Nominal(prelude::FORK_OPTIONS, vec![])]),
            ),
            (
                "Join",
                BuiltInSignature::Generic {
                    generics: Generics {
                        types: vec![output],
                        rows: vec![],
                    },
                    signature: Signature {
                        params: vec![Type::fiber(Type::Param(output))],
                        ret: Type::Nominal(
                            prelude::RESULT,
                            vec![Type::Param(output), Type::Nominal(prelude::FAULT, vec![])],
                        ),
                    },
                },
            ),
        ] {
            let name = strings.intern(name);
            let id = session.declarations.declare_effect(name);
            let origin = EffectOrigin::BuiltIn(signature);
            session.declarations.define_effect(id, origin);
            session.effects.insert(name, Effect::Known(id));
        }
        session
    }

    /// Forgets the globals after `depth`, because the program that declares them
    /// ended before it made them. Shadowed ones go too, because no program can
    /// see them again.
    pub(crate) fn keep_globals(&mut self, depth: TopLevelDepth) {
        debug_assert!(depth <= self.depth, "the machine made a frame too many");
        self.globals.retain(|global| global.frame <= depth);
        self.depth = depth;
        let mut last = HashMap::new();
        for global in &self.globals {
            last.insert(global.name, global.frame);
        }
        self.globals
            .retain(|global| last[&global.name] == global.frame);
    }

    pub(crate) fn depth(&self) -> TopLevelDepth {
        self.depth
    }

    /// Whether every global that the machine made up to now is in its frame.
    pub(crate) fn fits_top_level(&self, envs: &EnvArena) -> bool {
        let depth = envs.top_level_depth();
        let mut made = self.globals.iter().filter(|global| global.frame <= depth);
        depth <= self.depth && made.all(|global| envs.top_level_binds(global.name, global.frame))
    }

    /// The signature of the host effect `name`.
    pub(crate) fn host_signature(&self, name: StrId) -> Option<&Signature> {
        let Effect::Known(id) = self.effects.get(&name)? else {
            return None;
        };
        match self.declarations.effect_def(*id).origin() {
            EffectOrigin::Host(signature) => Some(signature),
            EffectOrigin::User(_) | EffectOrigin::BuiltIn(_) => None,
        }
    }

    /// Every name that the session holds. Nothing else keeps them alive.
    pub(crate) fn names(&self) -> impl Iterator<Item = StrId> + '_ {
        let params = self.declarations.type_param_names().iter();
        let params = params.chain(self.declarations.row_param_names()).copied();
        let globals = self.globals.iter().map(|global| global.name);
        let names = self.types.names().chain(params).chain(globals);
        names.chain([self.unnamed])
    }

    pub fn declarations(&self) -> &Declarations {
        &self.declarations
    }

    pub fn types(&self) -> &TypeTable {
        &self.types
    }

    /// Checks a program without changing this session. The diagnostics are in
    /// source order, and at least one of them is an error.
    pub fn check(&self, program: &ParsedProgram) -> Result<Checked, Vec<Diagnostic>> {
        self.clone().into_checked(program)
    }

    /// The session with only the declarations of `program`, mistakes left out.
    #[cfg(test)]
    pub(crate) fn declaring(self, program: &ParsedProgram) -> Self {
        let mut checker = Checker::new(self, program);
        checker.declarations();
        checker.session
    }

    pub(crate) fn into_checked(self, program: &ParsedProgram) -> Result<Checked, Vec<Diagnostic>> {
        Checker::new(self, program).run()
    }
}

impl Checked {
    /// An error for each host effect that the program needs and
    /// `is_granted` refuses.
    pub(crate) fn ungranted(
        &self,
        strings: &StringPool,
        is_granted: impl Fn(StrId) -> bool,
    ) -> Vec<Diagnostic> {
        let mut diagnostics = vec![];
        for HostUse { effect, span } in &self.host_uses {
            let name = self.session.declarations.effect_def(*effect).name;
            if is_granted(name) {
                continue;
            }
            let name = strings.get(name).unwrap_or("?");
            diagnostics.push(
                Diagnostic::new(
                    Code::NotGranted,
                    format!("the host effect `{name}` is not granted"),
                    *span,
                    format!("this needs the host effect `{name}`, which is not granted"),
                )
                .with_help(format!(
                    "a host calls `grant(\"{name}\")` and then runs the program with `eval_hosted`"
                )),
            );
        }
        diagnostics
    }
}

/// Checks one program.
struct Checker<'p> {
    arena: &'p AstArena,
    surface: &'p Surface,
    strings: &'p StringPool,
    session: Session,
    solver: Solver,
    scopes: Scopes,
    /// How many globals earlier programs declared.
    known_globals: usize,
    /// The generic parameters of each `fn` around the current place.
    generics: Vec<HashMap<StrId, GenericName>>,
    /// Types whose declaration was reported, so their uses are not.
    reported_types: HashSet<StrId>,
    /// Where this program declares the parts of its structs and variants.
    places: HashMap<RecordId, Vec<Place>>,
    /// The structs and enums in the types written so far.
    nominal_uses: Vec<NominalUse>,
    /// The program and then each function and each part of a `handle` around the
    /// current place.
    bodies: Vec<Body>,
    pending: Vec<PendingOperator>,
    keys: Vec<PendingKey>,
    forks: Vec<Fork>,
    /// What each closure performs that is written as the function of a fork.
    forked_closures: HashMap<ExprId, Vec<Performed>>,
    unknowns: Vec<Unknown>,
    /// Expected types that met a `!`, which solves nothing.
    met_never: Vec<Type>,
    types: ExprTypes,
    diagnostics: Vec<Diagnostic>,
}

/// A place that made a type variable. The program must decide what it is.
#[derive(Debug, Clone)]
struct Unknown {
    ty: Type,
    span: Span,
    origin: UnknownOrigin,
}

#[derive(Debug, Clone, Copy)]
enum UnknownOrigin {
    Elements,
    /// The keys and the values of a new map.
    Entries,
    Parameter(StrId),
    /// The generic parameter of an item, at one use of the item.
    Generic(StrId),
    Handler,
}

impl<'p> Checker<'p> {
    fn new(session: Session, program: &'p ParsedProgram) -> Self {
        Self {
            arena: &program.arena,
            surface: &program.surface,
            strings: &program.strings,
            scopes: Scopes::new(&session.globals),
            known_globals: session.globals.len(),
            session,
            solver: Solver::default(),
            generics: vec![],
            reported_types: HashSet::new(),
            places: HashMap::new(),
            nominal_uses: vec![],
            bodies: vec![Body::new(Owner::Program)],
            pending: vec![],
            keys: vec![],
            forks: vec![],
            forked_closures: HashMap::new(),
            unknowns: vec![],
            met_never: vec![],
            types: ExprTypes::new(&program.surface),
            diagnostics: vec![],
        }
    }

    fn run(mut self) -> Result<Checked, Vec<Diagnostic>> {
        let root = self.arena.root;
        self.declarations();
        self.statements(self.arena.get_stmt_list(root.stmts_start, root.stmts_count));
        let value = match root.value {
            Some(value) => {
                let ty = self.infer(value);
                self.settle_operators(0);
                // As generic as in a `let`, so that `|x| x` is a program.
                self.bound_type(value, ty)
            }
            None if self.body().diverges => Scheme::monomorphic(Type::Never),
            None => Scheme::monomorphic(Type::Unit),
        };
        self.check_sizes();
        self.decide_unknowns();
        let (effects, host_uses) = self.program_effects();

        self.diagnostics
            .sort_by_key(|diagnostic| diagnostic.primary.span.start);
        if self
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity() == Severity::Error)
        {
            return Err(self.diagnostics);
        }
        Ok(self.finish(value, effects, host_uses))
    }

    /// Reports a type that got too large after its expression was checked. The
    /// solver leaves out a part of such a type, so the program must not pass.
    fn check_sizes(&mut self) {
        let mut types = self.surface.expr_ids().map(|id| (id, self.types.of(id)));
        let grown = types.find(|(_, ty)| ty.is_some_and(|ty| !self.solver.fits(ty)));
        if let Some((id, _)) = grown {
            self.report_too_large(self.span(id));
        }
        debug_assert!(
            !self.solver.was_cut() || !self.diagnostics.is_empty(),
            "a type is only too large if an expression has it"
        );
    }

    /// Reports the type variables that nothing decided.
    fn decide_unknowns(&mut self) {
        for ty in std::mem::take(&mut self.met_never) {
            let ty = self.solver.resolve(&ty);
            if let Type::Var(_) = ty {
                self.solve(&ty, &Type::Never);
            }
        }
        for unknown in std::mem::take(&mut self.unknowns) {
            if !self.solver.free_vars(&unknown.ty).types.is_empty() {
                self.report_unknown(&unknown);
                self.poison(&unknown.ty);
            }
        }
        // A variable that no place above made is still a type nobody knows.
        for id in self.surface.expr_ids() {
            let Some(ty) = self.types.of(id).cloned() else {
                continue;
            };
            if !self.solver.free_vars(&ty).types.is_empty() {
                self.report_unknown_operand(self.span(id));
                self.poison(&ty);
            }
        }
        self.settle_keys();
    }

    /// Turns what the solver knows into types without variables.
    fn finish(mut self, value: Scheme, effects: EffectRow, host_uses: Vec<HostUse>) -> Checked {
        let mut types = self.types.clone();
        for ty in types.types.iter_mut().flatten() {
            *ty = self.finished(ty);
        }
        let mut globals = std::mem::take(&mut self.session.globals);
        for Global { binding, .. } in &mut globals[self.known_globals..] {
            binding.scheme.ty = self.finished(&binding.scheme.ty);
            binding.forget_program();
        }
        let value = Scheme {
            ty: self.finished(&value.ty),
            generics: value.generics,
        };
        Checked {
            session: Session {
                globals,
                ..self.session
            },
            types,
            value,
            effects,
            host_uses,
            warnings: self.diagnostics,
        }
    }

    fn finished(&mut self, ty: &Type) -> Type {
        self.close_rows(ty);
        let ty = self.solver.zonk(ty);
        debug_assert!(
            self.solver.free_vars(&ty).is_empty() && !contains_error(&ty),
            "an accepted program has a type that nobody knows: {ty:?}"
        );
        ty
    }

    fn close_rows(&mut self, ty: &Type) {
        for var in self.solver.free_vars(ty).rows {
            self.solver.close_row(&EffectRow::of_var(var));
        }
    }

    /// Solves a variable to a type that cannot contain it.
    fn solve(&mut self, var: &Type, ty: &Type) {
        let solved = self.solver.unify(var, ty);
        debug_assert!(solved.is_ok(), "an unsolved variable takes any type");
    }

    /// Marks what is unknown in `ty` as reported.
    fn poison(&mut self, ty: &Type) {
        for var in self.solver.free_vars(ty).types {
            self.solve(&Type::Var(var), &Type::Error);
        }
    }

    // Lookups in the program

    fn expr(&self, id: ExprId) -> Expr {
        self.arena
            .get_expr(id)
            .expect("the parser allocates every id that it hands out")
    }

    fn stmt(&self, id: StmtId) -> Stmt {
        self.arena
            .get_stmt(id)
            .expect("the parser allocates every id that it hands out")
    }

    fn span(&self, id: ExprId) -> Span {
        self.surface.expr(id).span
    }

    fn text(&self, name: StrId) -> &'p str {
        self.strings
            .get(name)
            .expect("names of a parsed program are interned")
    }
}

fn contains_error(ty: &Type) -> bool {
    matches!(ty, Type::Error) || ty.children().into_iter().any(contains_error)
}
