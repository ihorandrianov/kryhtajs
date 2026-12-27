//! Solves type and effect row variables.
//!
//! [`Solver::unify`] makes two types equal. [`Solver::coerce`] is the weaker rule
//! for checking positions: arguments, annotated bindings, returns, and fields.
//! [`Solver::include_row`] is the rule for calls and performs.
//!
//! A call that fails solves nothing. Each call logs the variables it solves
//! and undoes them on error. It may leave behind fresh variables that nothing
//! refers to.
//!
//! `unify` does not treat `!` specially: `!` equals only itself, so `Vec<!>` is
//! not a `Vec<i64>`. Only `coerce` lets `!` stand for any type.

use std::cell::Cell;
use std::collections::{BTreeSet, HashSet};
use std::mem::discriminant;

use crate::types::{
    EffectDefId, EffectRow, FnType, Generics, HandlerType, RowParamId, RowTail, RowVarId, Scheme,
    Substitution, TyVarId, Type,
};

/// How many parts a type has at most, each effect of a row included. A type can
/// refer to one variable many times, so a short program can make a type that no
/// memory holds.
pub const MAX_TYPE_SIZE: usize = 1000;

/// How many types can be inside of each other. The solver calls itself for each.
pub const MAX_TYPE_DEPTH: usize = 100;

/// Two types that do not fit, as they were before the failed call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UnifyError {
    pub expected: Type,
    pub found: Type,
    pub cause: Cause,
}

/// The innermost disagreement, with the variables solved up to that point.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Cause {
    /// The type that both would become does not fit the limits.
    TooLarge,
    Mismatch {
        expected: Type,
        found: Type,
    },
    /// `var` would have to contain itself.
    Infinite {
        var: TyVarId,
        ty: Type,
    },
    Row(RowError),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RowError {
    /// The rows had to be equal. `missing` is what only `expected` has, and
    /// `extra` is what only `found` has.
    NotEqual {
        expected: EffectRow,
        found: EffectRow,
        missing: RowPart,
        extra: RowPart,
    },
    /// `callee` performs `missing`, which `ambient` does not allow.
    NotIncluded {
        callee: EffectRow,
        ambient: EffectRow,
        missing: RowPart,
    },
}

/// Effects taken from a row, and its rigid parameter if that is part of them.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RowPart {
    pub effects: Vec<EffectDefId>,
    pub param: Option<RowParamId>,
}

/// Owns the inference variables and what is known about each.
#[derive(Debug, Clone, Default)]
pub struct Solver {
    types: Vec<Option<Type>>,
    rows: Vec<RowVar>,
    /// Variables solved by the current call. Empty between calls.
    trail: Vec<Undo>,
    /// How many pairs of types the current call has compared. Each pair is one
    /// part of the type that both sides become.
    compared: usize,
    /// How many types are around the pair that is compared now.
    depth: usize,
    was_cut: Cell<bool>,
}

/// How much more of a type can be built.
struct Room {
    parts: Cell<usize>,
    depth: Cell<usize>,
}

#[derive(Debug, Clone)]
enum RowVar {
    Unsolved(Open),
    Solved(EffectRow),
}

/// What is known about an unsolved row.
#[derive(Debug, Clone, Copy, Default)]
struct Open {
    /// A rigid parameter that the solution must end in. Solving the variable to
    /// `{..E}` at once would leave no room for more effects:
    /// `f(); perform Print!()` would fail where `perform Print!(); f()` passes.
    includes: Option<RowParamId>,
    /// Whether the row is what some checked code performs. It must not get an
    /// effect only because a call of that code allows it. Any other row is for
    /// callers to choose, and there more effects are better: in
    /// `|f| handle { f() } with { Get!(..) -> .. }` the function can perform `Get`.
    is_least: bool,
}

#[derive(Debug, Clone)]
enum Undo {
    Type(TyVarId),
    Row(RowVarId, Open),
}

impl From<Box<RowError>> for Box<Cause> {
    fn from(error: Box<RowError>) -> Self {
        Box::new(Cause::Row(*error))
    }
}

impl RowPart {
    pub fn is_empty(&self) -> bool {
        self.effects.is_empty() && self.param.is_none()
    }

    /// `row` with this part added. `None` if it would have two parameters.
    pub fn added_to(&self, row: &EffectRow) -> Option<EffectRow> {
        let tail = match (self.param, row.tail()) {
            (None, tail) => tail,
            (Some(param), RowTail::Closed) => RowTail::Param(param),
            (Some(_), _) => return None,
        };
        let effects = row.effects().iter().chain(&self.effects);
        Some(EffectRow::new(effects.copied(), tail))
    }
}

/// The unsolved variables of some types, row tails included.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct FreeVars {
    pub types: BTreeSet<TyVarId>,
    pub rows: BTreeSet<RowVarId>,
}

impl FreeVars {
    pub fn is_empty(&self) -> bool {
        self.types.is_empty() && self.rows.is_empty()
    }
}

impl Room {
    fn full() -> Self {
        Self {
            parts: Cell::new(MAX_TYPE_SIZE),
            depth: Cell::new(MAX_TYPE_DEPTH),
        }
    }
}

impl Solver {
    pub fn fresh_type(&mut self) -> Type {
        let id = u32::try_from(self.types.len()).expect("fewer than 2^32 type variables");
        self.types.push(None);
        Type::Var(TyVarId(id))
    }

    /// A row with no effects yet and room for any.
    pub fn fresh_row(&mut self) -> EffectRow {
        EffectRow::new([], self.fresh_tail(Open::default()))
    }

    /// A row for what some code performs. [`Solver::include_row`] adds nothing to
    /// it when it is the callee.
    pub fn fresh_least_row(&mut self) -> EffectRow {
        let open = Open {
            includes: None,
            is_least: true,
        };
        EffectRow::new([], self.fresh_tail(open))
    }

    /// Fresh arguments for one use of an item generic over `generics`.
    pub fn fresh_substitution(&mut self, generics: &Generics) -> Substitution {
        let types = generics.types.iter().map(|_| self.fresh_type()).collect();
        let rows = generics.rows.iter().map(|_| self.fresh_row()).collect();
        Substitution::new(generics, types, rows)
    }

    pub fn instantiate(&mut self, scheme: &Scheme) -> Type {
        let substitution = self.fresh_substitution(&scheme.generics);
        scheme.ty.substitute(&substitution)
    }

    /// Makes two types equal.
    pub fn unify(&mut self, expected: &Type, found: &Type) -> Result<(), Box<UnifyError>> {
        self.relate(expected, found, Self::unify_types)
    }

    /// Checks a value of type `found` in a position that wants `expected`.
    ///
    /// `!` fits any type, and a function may have fewer effects than expected.
    /// Everything else must be equal, including effects nested deeper.
    ///
    /// A `!` value does not solve an expected variable, so that
    /// `if c { return } else { 1 }` is an `i64`. A variable that meets only `!`
    /// stays unsolved.
    pub fn coerce(&mut self, expected: &Type, found: &Type) -> Result<(), Box<UnifyError>> {
        self.relate(expected, found, Self::coerce_types)
    }

    /// Solves the variables of `found` that a later `coerce(expected, found)`
    /// would solve, as far as their solution is already certain. A mismatch is left
    /// for that call to report.
    ///
    /// The effects of a function that is the whole of `expected` are not certain,
    /// because `found` may have fewer. Returns the open row that stands for them.
    pub fn foresee(&mut self, expected: &Type, found: &Type) -> Option<EffectRow> {
        let mut certain = vec![];
        let mut open = None;
        let expected = match (self.resolve(expected), self.resolve(found)) {
            (Type::Fn(function), Type::Var(_)) => {
                let effects = self.fresh_row();
                open = Some(effects.clone());
                Type::Fn(FnType {
                    effects,
                    ..function
                })
            }
            (expected, _) => expected,
        };
        let mut waiting = vec![(&expected, found)];
        let mut compared = 0;
        while let Some((expected, found)) = waiting.pop() {
            compared += 1;
            if compared > MAX_TYPE_SIZE {
                break;
            }
            match (self.known(expected), self.known(found)) {
                (Type::Var(_) | Type::Error, _) => {}
                (expected, Type::Var(var)) => certain.push((*var, expected.clone())),
                (Type::Nominal(left, _), Type::Nominal(right, _)) if left != right => {}
                (expected, found) if discriminant(expected) == discriminant(found) => {
                    let (expected, found) = (expected.children(), found.children());
                    if expected.len() == found.len() {
                        waiting.extend(expected.into_iter().zip(found));
                    }
                }
                _ => {}
            }
        }
        for (var, ty) in certain {
            // The same variable can be there twice with two types.
            let _ = self.unify(&Type::Var(var), &ty);
        }
        open
    }

    /// Makes two rows equal.
    pub fn unify_rows(
        &mut self,
        expected: &EffectRow,
        found: &EffectRow,
    ) -> Result<(), Box<RowError>> {
        self.or_undo(|solver| solver.equate_rows(expected, found))
    }

    /// Checks that every effect of `callee` is in `ambient`. An effect that
    /// `callee` lists twice needs to be there once: labels carry no types, so the
    /// nearest handler catches every `perform` of it.
    pub fn include_row(
        &mut self,
        callee: &EffectRow,
        ambient: &EffectRow,
    ) -> Result<(), Box<RowError>> {
        self.or_undo(|solver| solver.include(callee, ambient))
    }

    /// Follows a solved variable to its type, leaving inner types as they are.
    pub fn resolve(&self, ty: &Type) -> Type {
        self.known(ty).clone()
    }

    fn known<'t>(&'t self, ty: &'t Type) -> &'t Type {
        let mut ty = ty;
        while let Type::Var(var) = ty {
            match &self.types[var.0 as usize] {
                Some(solution) => ty = solution,
                None => break,
            }
        }
        ty
    }

    /// `ty`, or a variable that stands for it if it has parts. A type can contain
    /// that many times and stay small.
    pub fn share(&mut self, ty: &Type) -> Type {
        if ty.children().is_empty() {
            return ty.clone();
        }
        let var = self.fresh_type();
        let slot = self.types.last_mut().expect("made above");
        *slot = Some(ty.clone());
        var
    }

    /// Whether `ty` is within [`MAX_TYPE_SIZE`] and [`MAX_TYPE_DEPTH`] once its
    /// variables are replaced.
    pub fn fits(&self, ty: &Type) -> bool {
        let mut size = 0;
        let mut waiting = vec![(ty, 1)];
        while let Some((ty, depth)) = waiting.pop() {
            let ty = self.known(ty);
            size += 1 + self.effects_in(ty);
            if size + waiting.len() > MAX_TYPE_SIZE || depth > MAX_TYPE_DEPTH {
                return false;
            }
            waiting.extend(ty.children().into_iter().map(|child| (child, depth + 1)));
        }
        true
    }

    /// The number of effects in the row of `ty` itself.
    fn effects_in(&self, ty: &Type) -> usize {
        match ty {
            Type::Fn(function) => self.resolve_row(&function.effects).effects().len(),
            Type::Handler(handler) => {
                handler.handled.len() + self.resolve_row(&handler.residual).effects().len()
            }
            _ => 0,
        }
    }

    /// Whether a type was too large for [`Solver::zonk`] or [`Solver::expand`].
    /// Part of it is then missing from the result, so the program must not pass.
    pub fn was_cut(&self) -> bool {
        self.was_cut.get()
    }

    /// Replaces every solved variable in `ty`. Unsolved ones stay, except as
    /// described at [`Solver::zonk_row`].
    pub fn zonk(&self, ty: &Type) -> Type {
        self.replace(ty, &Room::full(), &|row| self.zonk_row(row))
    }

    /// Replaces every solved variable in `ty` and keeps the others, so that
    /// inference can go on with the result.
    pub fn expand(&self, ty: &Type) -> Type {
        self.replace(ty, &Room::full(), &|row| self.resolve_row(row))
    }

    fn replace(&self, ty: &Type, room: &Room, on_row: &dyn Fn(&EffectRow) -> EffectRow) -> Type {
        let ty = self.known(ty);
        let Some(parts) = room.parts.get().checked_sub(1 + self.effects_in(ty)) else {
            self.was_cut.set(true);
            return Type::Error;
        };
        let Some(depth) = room.depth.get().checked_sub(1) else {
            self.was_cut.set(true);
            return Type::Error;
        };
        room.parts.set(parts);
        room.depth.set(depth);
        let replaced = ty.map_children(&|child| self.replace(child, room, on_row), on_row);
        room.depth.set(depth + 1);
        replaced
    }

    pub fn free_vars(&self, ty: &Type) -> FreeVars {
        let mut free = FreeVars::default();
        self.add_free_vars(ty, &mut free);
        free
    }

    pub fn add_free_vars(&self, ty: &Type, free: &mut FreeVars) {
        self.visit(ty, |ty| match ty {
            Type::Var(var) => {
                free.types.insert(*var);
            }
            Type::Fn(function) => self.add_free_row_vars(&function.effects, free),
            Type::Handler(handler) => self.add_free_row_vars(&handler.residual, free),
            _ => {}
        });
    }

    /// Calls `look` for the parts of `ty`, with variables replaced. What a
    /// variable stands for is visited once, so this ends soon for a type that is
    /// too large too.
    fn visit<'t>(&'t self, ty: &'t Type, mut look: impl FnMut(&'t Type)) {
        let mut seen = HashSet::new();
        let mut waiting = vec![ty];
        while let Some(ty) = waiting.pop() {
            if let Type::Var(var) = ty
                && !seen.insert(*var)
            {
                continue;
            }
            match ty {
                Type::Var(var) if let Some(solution) = &self.types[var.0 as usize] => {
                    waiting.push(solution);
                }
                ty => {
                    look(ty);
                    waiting.extend(ty.children());
                }
            }
        }
    }

    pub fn add_free_row_vars(&self, row: &EffectRow, free: &mut FreeVars) {
        if let RowTail::Var(var) = self.resolve_row(row).tail() {
            free.rows.insert(var);
        }
    }

    /// Ends an open row, so that it takes no more effects.
    pub fn close_row(&mut self, row: &EffectRow) {
        let tail = self.resolve_row(row).tail();
        if let RowTail::Var(var) = tail {
            let end = self.param_of(tail).map_or(RowTail::Closed, RowTail::Param);
            self.rows[var.0 as usize] = RowVar::Solved(EffectRow::new([], end));
        }
    }

    /// Replaces the solved tail of `row`.
    ///
    /// An unsolved tail that must include `..E` becomes `..E`, the smallest row
    /// that fits. More effects can still reach that tail during inference, so
    /// use the result to report or record a type and not to infer further.
    pub fn zonk_row(&self, row: &EffectRow) -> EffectRow {
        let row = self.resolve_row(row);
        match self.param_of(row.tail()) {
            Some(param) => EffectRow::new(row.effects().iter().copied(), RowTail::Param(param)),
            None => row,
        }
    }

    fn relate(
        &mut self,
        expected: &Type,
        found: &Type,
        rule: fn(&mut Self, &Type, &Type) -> Result<(), Box<Cause>>,
    ) -> Result<(), Box<UnifyError>> {
        self.compared = 0;
        self.depth = 0;
        let result = self.or_undo(|solver| rule(solver, expected, found));
        result.map_err(|cause| {
            Box::new(UnifyError {
                expected: self.zonk(expected),
                found: self.zonk(found),
                cause: *cause,
            })
        })
    }

    fn or_undo<E>(&mut self, attempt: impl FnOnce(&mut Self) -> Result<(), E>) -> Result<(), E> {
        debug_assert!(self.trail.is_empty(), "solver calls do not nest");
        let result = attempt(self);
        let trail = std::mem::take(&mut self.trail);
        if result.is_err() {
            for undo in trail.into_iter().rev() {
                match undo {
                    Undo::Type(var) => self.types[var.0 as usize] = None,
                    Undo::Row(var, open) => {
                        self.rows[var.0 as usize] = RowVar::Unsolved(open);
                    }
                }
            }
        }
        result
    }

    fn coerce_types(&mut self, expected: &Type, found: &Type) -> Result<(), Box<Cause>> {
        match (self.resolve(expected), self.resolve(found)) {
            (_, Type::Never) => Ok(()),
            (Type::Fn(expected), Type::Fn(found))
                if expected.params.len() == found.params.len() =>
            {
                // Inclusion solves an open row to all of the ambient row. Go
                // last, because a parameter type may need that row smaller.
                self.unify_params_and_ret(&expected, &found)?;
                self.include(&found.effects, &expected.effects)?;
                Ok(())
            }
            (expected, found) => self.unify_types(&expected, &found),
        }
    }

    fn unify_types(&mut self, expected: &Type, found: &Type) -> Result<(), Box<Cause>> {
        if self.compared == MAX_TYPE_SIZE || self.depth == MAX_TYPE_DEPTH {
            return Err(Box::new(Cause::TooLarge));
        }
        self.compared += 1;
        self.depth += 1;
        let result = self.unify_pair(expected, found);
        self.depth -= 1;
        result
    }

    fn unify_pair(&mut self, expected: &Type, found: &Type) -> Result<(), Box<Cause>> {
        let (expected, found) = (self.resolve(expected), self.resolve(found));
        match (&expected, &found) {
            (Type::Var(left), Type::Var(right)) if left == right => Ok(()),
            (Type::Var(var), ty) | (ty, Type::Var(var)) => self.solve_type(*var, ty),
            (Type::Error, other) | (other, Type::Error) => {
                // What the mistake would have decided is part of the mistake.
                for var in self.free_vars(other).types {
                    self.solve_type(var, &Type::Error)?;
                }
                Ok(())
            }
            (Type::Unit, Type::Unit)
            | (Type::Bool, Type::Bool)
            | (Type::I64, Type::I64)
            | (Type::F64, Type::F64)
            | (Type::Str, Type::Str)
            | (Type::Never, Type::Never) => Ok(()),
            (Type::Param(left), Type::Param(right)) if left == right => Ok(()),
            (Type::Tuple(left), Type::Tuple(right)) if left.len() == right.len() => {
                self.unify_all(left, right)
            }
            (Type::Nominal(left_id, left), Type::Nominal(right_id, right))
                if left_id == right_id =>
            {
                self.unify_all(left, right)
            }
            (Type::Vec(left), Type::Vec(right)) | (Type::Fiber(left), Type::Fiber(right)) => {
                self.unify_types(left, right)
            }
            (Type::Map(left_key, left_value), Type::Map(right_key, right_value)) => {
                self.unify_types(left_key, right_key)?;
                self.unify_types(left_value, right_value)
            }
            (Type::Fn(left), Type::Fn(right)) if left.params.len() == right.params.len() => {
                self.unify_params_and_ret(left, right)?;
                self.equate_rows(&left.effects, &right.effects)?;
                Ok(())
            }
            (Type::Handler(left), Type::Handler(right)) => {
                self.unify_types(&left.input, &right.input)?;
                self.unify_types(&left.output, &right.output)?;
                let handled =
                    |handler: &HandlerType| EffectRow::closed(handler.handled.iter().copied());
                self.equate_rows(&handled(left), &handled(right))?;
                self.equate_rows(&left.residual, &right.residual)?;
                Ok(())
            }
            _ => Err(Box::new(Cause::Mismatch {
                expected: self.zonk(&expected),
                found: self.zonk(&found),
            })),
        }
    }

    fn unify_params_and_ret(
        &mut self,
        expected: &FnType,
        found: &FnType,
    ) -> Result<(), Box<Cause>> {
        self.unify_all(&expected.params, &found.params)?;
        self.unify_types(&expected.ret, &found.ret)
    }

    fn unify_all(&mut self, expected: &[Type], found: &[Type]) -> Result<(), Box<Cause>> {
        debug_assert_eq!(expected.len(), found.len(), "callers compare lengths");
        expected
            .iter()
            .zip(found)
            .try_for_each(|(expected, found)| self.unify_types(expected, found))
    }

    fn solve_type(&mut self, var: TyVarId, ty: &Type) -> Result<(), Box<Cause>> {
        if self.occurs(var, ty) {
            return Err(Box::new(Cause::Infinite {
                var,
                ty: self.zonk(ty),
            }));
        }
        let previous = self.types[var.0 as usize].replace(ty.clone());
        debug_assert!(previous.is_none(), "a variable is solved once");
        self.trail.push(Undo::Type(var));
        Ok(())
    }

    /// Rows need no search, because they hold no types.
    fn occurs(&self, var: TyVarId, ty: &Type) -> bool {
        let mut occurs = false;
        self.visit(ty, |ty| occurs |= *ty == Type::Var(var));
        occurs
    }

    fn equate_rows(
        &mut self,
        expected: &EffectRow,
        found: &EffectRow,
    ) -> Result<(), Box<RowError>> {
        let (expected, found) = (self.resolve_row(expected), self.resolve_row(found));
        let (expected_only, found_only) = unmatched(&expected, &found);
        let missing = self.refused(&expected_only, expected.tail(), found.tail());
        let extra = self.refused(&found_only, found.tail(), expected.tail());
        if !missing.is_empty() || !extra.is_empty() {
            return Err(Box::new(RowError::NotEqual {
                expected: self.zonk_row(&expected),
                found: self.zonk_row(&found),
                missing,
                extra,
            }));
        }

        match (expected.tail(), found.tail()) {
            (left, right) if left == right => {}
            (RowTail::Var(left), RowTail::Var(right)) => {
                let (one, other) = (self.open(left), self.open(right));
                let rest = self.fresh_tail(Open {
                    includes: one.includes.or(other.includes),
                    is_least: one.is_least || other.is_least,
                });
                self.solve_row(left, EffectRow::new(found_only, rest));
                self.solve_row(right, EffectRow::new(expected_only, rest));
            }
            (RowTail::Var(var), tail) => self.solve_row(var, EffectRow::new(found_only, tail)),
            (tail, RowTail::Var(var)) => self.solve_row(var, EffectRow::new(expected_only, tail)),
            (left, right) => unreachable!("{left:?} and {right:?} refuse each other"),
        }
        Ok(())
    }

    fn include(&mut self, callee: &EffectRow, ambient: &EffectRow) -> Result<(), Box<RowError>> {
        let (callee, ambient) = (self.resolve_row(callee), self.resolve_row(ambient));
        let (_, ambient_only) = unmatched(&callee, &ambient);
        let mut callee_only = callee.effects().to_vec();
        callee_only.retain(|effect| !ambient.effects().contains(effect));
        // Equal effects of a row stand next to each other.
        callee_only.dedup();
        let refused = self.refused(&callee_only, callee.tail(), ambient.tail());
        let missing = match ambient.tail() {
            // Even if it is the tail of the callee too, which then lists some
            // effects twice.
            RowTail::Var(_) => RowPart {
                effects: vec![],
                ..refused
            },
            _ => refused,
        };
        if !missing.is_empty() {
            return Err(Box::new(RowError::NotIncluded {
                callee: self.zonk_row(&callee),
                ambient: self.zonk_row(&ambient),
                missing,
            }));
        }

        let mut rest = ambient.tail();
        if let RowTail::Var(var) = rest
            && !callee_only.is_empty()
        {
            rest = self.fresh_tail(self.open(var));
            self.solve_row(var, EffectRow::new(callee_only, rest));
        }
        // With one tail on both sides, more effects in the ambient row are fine
        // and solving the tail to them would make it contain itself.
        if callee.tail() == ambient.tail() {
            return Ok(());
        }
        if let RowTail::Var(_) = rest
            && let Some(param) = self.param_of(callee.tail())
        {
            self.require_param(rest, param);
        }
        let RowTail::Var(var) = callee.tail() else {
            return Ok(());
        };
        match rest {
            RowTail::Var(rest) if self.open(var).is_least => {
                if let Some(param) = self.open(rest).includes {
                    self.require_param(callee.tail(), param);
                }
                self.solve_row(rest, EffectRow::of_var(var));
            }
            _ => {
                // Now callers choose the ambient row too.
                if let RowTail::Var(rest) = rest
                    && self.open(rest).is_least
                {
                    let is_least = false;
                    let open = self.open(rest);
                    self.update_row(rest, RowVar::Unsolved(Open { is_least, ..open }));
                }
                self.solve_row(var, EffectRow::new(ambient_only, rest));
            }
        }
        Ok(())
    }

    /// What a row ending in `other` cannot take of a row that has `effects` left
    /// over and ends in `own`. An open tail takes any effects, but a tail cannot
    /// take effects from a row that ends in that same tail. Such a row would
    /// contain itself.
    fn refused(&self, effects: &[EffectDefId], own: RowTail, other: RowTail) -> RowPart {
        let takes_effects = matches!(other, RowTail::Var(_)) && own != other;
        let takes_param = |param| match self.param_of(other) {
            Some(included) => included == param,
            None => matches!(other, RowTail::Var(_)),
        };
        RowPart {
            effects: if takes_effects {
                vec![]
            } else {
                effects.to_vec()
            },
            param: self.param_of(own).filter(|param| !takes_param(*param)),
        }
    }

    /// The rigid parameter that a resolved tail is or must include.
    fn param_of(&self, tail: RowTail) -> Option<RowParamId> {
        match tail {
            RowTail::Closed => None,
            RowTail::Param(param) => Some(param),
            RowTail::Var(var) => self.open(var).includes,
        }
    }

    fn open(&self, var: RowVarId) -> Open {
        match self.rows[var.0 as usize] {
            RowVar::Unsolved(open) => open,
            RowVar::Solved(_) => unreachable!("callers resolve the row first"),
        }
    }

    /// Follows the solved tail of `row`. An unsolved one stays.
    pub fn resolve_row(&self, row: &EffectRow) -> EffectRow {
        let mut row = row.clone();
        while let RowTail::Var(var) = row.tail() {
            match &self.rows[var.0 as usize] {
                RowVar::Solved(rest) => row = rest.with_effects(row.effects().iter().copied()),
                RowVar::Unsolved(_) => break,
            }
        }
        row
    }

    fn fresh_tail(&mut self, open: Open) -> RowTail {
        let id = u32::try_from(self.rows.len()).expect("fewer than 2^32 row variables");
        self.rows.push(RowVar::Unsolved(open));
        RowTail::Var(RowVarId(id))
    }

    fn solve_row(&mut self, var: RowVarId, solution: EffectRow) {
        debug_assert_ne!(solution.tail(), RowTail::Var(var), "a row contains itself");
        debug_assert!(
            self.param_of(RowTail::Var(var))
                .is_none_or(|param| self.param_of(solution.tail()) == Some(param)),
            "a solution keeps the parameter its variable must include"
        );
        self.update_row(var, RowVar::Solved(solution));
    }

    fn require_param(&mut self, tail: RowTail, param: RowParamId) {
        if self.param_of(tail) == Some(param) {
            return;
        }
        let RowTail::Var(var) = tail else {
            unreachable!("a rigid or closed tail refuses {param:?}");
        };
        debug_assert_eq!(self.param_of(tail), None, "a row has one rigid parameter");
        let includes = Some(param);
        let open = self.open(var);
        self.update_row(var, RowVar::Unsolved(Open { includes, ..open }));
    }

    fn update_row(&mut self, var: RowVarId, state: RowVar) {
        match std::mem::replace(&mut self.rows[var.0 as usize], state) {
            RowVar::Unsolved(open) => self.trail.push(Undo::Row(var, open)),
            RowVar::Solved(_) => unreachable!("a variable is solved once"),
        }
    }
}

/// Pairs off equal effects one for one and returns what each row has left.
fn unmatched(left: &EffectRow, right: &EffectRow) -> (Vec<EffectDefId>, Vec<EffectDefId>) {
    let mut left_only = vec![];
    let mut right_only = right.effects().to_vec();
    for effect in left.effects() {
        match right_only.iter().position(|other| other == effect) {
            Some(index) => {
                right_only.remove(index);
            }
            None => left_only.push(*effect),
        }
    }
    (left_only, right_only)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{TypeDefId, TypeParamId};

    const PRINT: EffectDefId = EffectDefId(0);
    const READ: EffectDefId = EffectDefId(1);
    const WRITE: EffectDefId = EffectDefId(2);
    const E: RowTail = RowTail::Param(RowParamId(0));
    const F: RowTail = RowTail::Param(RowParamId(1));

    fn row<const N: usize>(effects: [EffectDefId; N], tail: RowTail) -> EffectRow {
        EffectRow::new(effects, tail)
    }

    fn closed<const N: usize>(effects: [EffectDefId; N]) -> EffectRow {
        EffectRow::closed(effects)
    }

    fn part<const N: usize>(effects: [EffectDefId; N], tail: RowTail) -> RowPart {
        RowPart {
            effects: effects.to_vec(),
            param: match tail {
                RowTail::Param(param) => Some(param),
                RowTail::Closed => None,
                RowTail::Var(_) => panic!("a row part has no variable"),
            },
        }
    }

    fn thunk(effects: EffectRow) -> Type {
        Type::function(vec![], Type::Unit, effects)
    }

    fn pair(left: Type, right: Type) -> Type {
        Type::Tuple(vec![left, right])
    }

    fn mismatch(expected: Type, found: Type) -> Cause {
        Cause::Mismatch { expected, found }
    }

    fn free(solver: &Solver, ty: &Type) -> (usize, usize) {
        let free = solver.free_vars(ty);
        (free.types.len(), free.rows.len())
    }

    #[test]
    fn free_vars_are_the_unsolved_ones_and_include_row_tails() {
        let mut solver = Solver::default();
        let (a, b, tail) = (solver.fresh_type(), solver.fresh_type(), solver.fresh_row());
        let ty = Type::function(
            vec![a.clone(), Type::vec(b.clone())],
            a.clone(),
            tail.clone(),
        );
        assert_eq!(free(&solver, &ty), (2, 1));

        solver.unify(&a, &Type::I64).unwrap();
        assert_eq!(free(&solver, &ty), (1, 1));

        // Solving a tail to a longer row leaves the new tail free.
        solver.include_row(&closed([PRINT]), &tail).unwrap();
        assert_eq!(free(&solver, &ty), (1, 1));
        solver.unify_rows(&closed([PRINT]), &tail).unwrap();
        assert_eq!(free(&solver, &ty), (1, 0));
    }

    #[test]
    fn a_closed_row_takes_no_more_effects() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&closed([PRINT]), &ambient).unwrap();
        solver.close_row(&ambient);
        assert_eq!(solver.zonk_row(&ambient), closed([PRINT]));
        assert!(solver.include_row(&closed([READ]), &ambient).is_err());
        solver.close_row(&ambient);
    }

    #[test]
    fn closing_a_row_keeps_the_parameter_it_must_include() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&row([], E), &ambient).unwrap();
        solver.close_row(&ambient);
        assert_eq!(solver.zonk_row(&ambient), row([], E));
        assert!(solver.include_row(&closed([READ]), &ambient).is_err());
    }

    #[test]
    fn expand_keeps_a_tail_that_can_still_grow() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&row([], E), &ambient).unwrap();
        let ty = thunk(ambient.clone());
        let expanded = solver.expand(&ty);
        assert_eq!(solver.zonk(&ty), thunk(row([], E)));

        solver.include_row(&closed([PRINT]), &ambient).unwrap();
        assert_eq!(solver.zonk(&expanded), thunk(row([PRINT], E)));
    }

    #[test]
    fn an_error_type_solves_the_variables_it_meets() {
        let mut solver = Solver::default();
        let (a, b) = (solver.fresh_type(), solver.fresh_type());
        let ty = Type::function(vec![a.clone()], Type::vec(b.clone()), closed([]));
        solver.unify(&Type::Error, &ty).unwrap();
        assert_eq!(
            (solver.zonk(&a), solver.zonk(&b)),
            (Type::Error, Type::Error)
        );
    }

    fn missing(result: Result<(), Box<RowError>>) -> RowPart {
        match *result.unwrap_err() {
            RowError::NotIncluded { missing, .. } => missing,
            other => panic!("expected an inclusion error, got {other:?}"),
        }
    }

    /// (missing, extra)
    fn difference(result: Result<(), Box<RowError>>) -> (RowPart, RowPart) {
        match *result.unwrap_err() {
            RowError::NotEqual { missing, extra, .. } => (missing, extra),
            other => panic!("expected unequal rows, got {other:?}"),
        }
    }

    fn row_cause(result: Result<(), Box<UnifyError>>) -> Result<(), Box<RowError>> {
        match result.unwrap_err().cause {
            Cause::Row(error) => Err(Box::new(error)),
            other => panic!("expected a row error, got {other:?}"),
        }
    }

    // Types

    #[test]
    fn a_variable_takes_the_type_on_the_other_side() {
        for flipped in [false, true] {
            let mut solver = Solver::default();
            let (a, b) = (solver.fresh_type(), solver.fresh_type());
            let open = Type::map(a.clone(), Type::vec(b.clone()));
            let known = Type::map(Type::Str, Type::vec(Type::I64));
            let result = if flipped {
                solver.unify(&known, &open)
            } else {
                solver.unify(&open, &known)
            };
            assert_eq!(result, Ok(()));
            assert_eq!(solver.zonk(&a), Type::Str);
            assert_eq!(solver.zonk(&b), Type::I64);
        }
    }

    #[test]
    fn linked_variables_share_one_solution() {
        let mut solver = Solver::default();
        let (a, b, c) = (
            solver.fresh_type(),
            solver.fresh_type(),
            solver.fresh_type(),
        );
        solver.unify(&a, &b).unwrap();
        solver.unify(&c, &b).unwrap();
        solver.unify(&a, &a).unwrap();
        solver.unify(&c, &Type::Bool).unwrap();
        assert_eq!(solver.zonk(&a), Type::Bool);
    }

    #[test]
    fn a_mismatch_reports_the_whole_types_and_the_innermost_pair() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        let expected = pair(a.clone(), Type::vec(a.clone()));
        let found = pair(Type::I64, Type::vec(Type::Str));
        assert_eq!(
            solver.unify(&expected, &found),
            Err(Box::new(UnifyError {
                expected: expected.clone(),
                found: found.clone(),
                cause: mismatch(Type::I64, Type::Str),
            }))
        );
        assert_eq!(
            solver.unify(&found, &expected),
            Err(Box::new(UnifyError {
                expected: found,
                found: expected,
                cause: mismatch(Type::Str, Type::I64),
            }))
        );
    }

    #[test]
    fn the_innermost_pair_shows_what_the_failed_call_had_solved() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        let expected = pair(a.clone(), pair(a.clone(), Type::Bool));
        let error = solver
            .unify(&expected, &pair(Type::I64, Type::vec(Type::Str)))
            .unwrap_err();
        assert_eq!(error.expected, expected);
        assert_eq!(
            error.cause,
            mismatch(pair(Type::I64, Type::Bool), Type::vec(Type::Str))
        );
    }

    #[test]
    fn types_with_different_shapes_do_not_unify() {
        let list = |arg: Type| Type::Nominal(TypeDefId(0), vec![arg]);
        let function = |params: Vec<Type>| Type::function(params, Type::Unit, EffectRow::pure());
        let cases = [
            (Type::I64, Type::F64),
            (Type::vec(Type::I64), Type::fiber(Type::I64)),
            (
                pair(Type::I64, Type::I64),
                Type::Tuple(vec![Type::I64, Type::I64, Type::I64]),
            ),
            (function(vec![Type::I64]), function(vec![])),
            (
                Type::Nominal(TypeDefId(0), vec![]),
                Type::Nominal(TypeDefId(1), vec![]),
            ),
            (Type::Param(TypeParamId(0)), Type::Param(TypeParamId(1))),
            (Type::Param(TypeParamId(0)), Type::I64),
        ];
        for (expected, found) in cases {
            let error = Solver::default().unify(&expected, &found).unwrap_err();
            assert_eq!(error.cause, mismatch(expected, found));
        }
        let error = Solver::default()
            .unify(&list(Type::I64), &list(Type::Str))
            .unwrap_err();
        assert_eq!(error.cause, mismatch(Type::I64, Type::Str));
    }

    #[test]
    fn a_type_cannot_contain_itself() {
        let mut solver = Solver::default();
        let (a, b) = (solver.fresh_type(), solver.fresh_type());
        let takes_itself = Type::function(vec![a.clone()], Type::Unit, EffectRow::pure());
        let Type::Var(var) = a else {
            panic!("a fresh type is a variable");
        };
        assert_eq!(
            solver.unify(&a, &takes_itself).unwrap_err().cause,
            Cause::Infinite {
                var,
                ty: takes_itself
            }
        );

        solver.unify(&b, &Type::vec(a.clone())).unwrap();
        assert!(matches!(
            solver.unify(&b, &a).unwrap_err().cause,
            Cause::Infinite { .. }
        ));
    }

    #[test]
    fn never_equals_only_itself() {
        let mut solver = Solver::default();
        solver.unify(&Type::Never, &Type::Never).unwrap();
        assert_eq!(
            solver
                .unify(&Type::vec(Type::I64), &Type::vec(Type::Never))
                .unwrap_err()
                .cause,
            mismatch(Type::I64, Type::Never)
        );
    }

    #[test]
    fn a_reported_type_unifies_silently() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        solver.unify(&Type::Error, &Type::I64).unwrap();
        solver
            .unify(&pair(Type::Str, a.clone()), &pair(Type::Error, Type::Error))
            .unwrap();
        solver.unify(&a, &Type::I64).unwrap();
        solver.unify(&a, &Type::Str).unwrap();
        assert_eq!(solver.zonk(&a), Type::Error);
    }

    #[test]
    fn a_failed_call_solves_nothing() {
        let mut solver = Solver::default();
        let (a, b) = (solver.fresh_type(), solver.fresh_type());
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        let expected = Type::Tuple(vec![
            a.clone(),
            thunk(r.clone()),
            thunk(row([PRINT], s.tail())),
            b.clone(),
            Type::I64,
        ]);
        let found = Type::Tuple(vec![
            Type::Bool,
            thunk(row([READ], E)),
            thunk(row([READ], r.tail())),
            a.clone(),
            Type::Str,
        ]);
        solver.unify(&expected, &found).unwrap_err();

        for ty in [&a, &b] {
            assert_eq!(solver.zonk(ty), *ty);
        }
        for row in [&r, &s] {
            assert_eq!(solver.zonk_row(row), *row);
        }
        solver.unify_rows(&r, &closed([WRITE])).unwrap();
        solver.unify_rows(&s, &EffectRow::pure()).unwrap();
    }

    #[test]
    fn handlers_unify_part_by_part() {
        let handler = |handled: &[EffectDefId], residual: EffectRow| {
            Type::Handler(HandlerType {
                input: Box::new(Type::I64),
                output: Box::new(Type::I64),
                handled: handled.iter().copied().collect::<BTreeSet<_>>(),
                residual,
            })
        };
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver
            .unify(
                &handler(&[READ, WRITE], r.clone()),
                &handler(&[WRITE, READ], closed([PRINT])),
            )
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([PRINT]));

        let result = solver.unify(&handler(&[READ], r.clone()), &handler(&[WRITE], r));
        assert_eq!(
            difference(row_cause(result)),
            (
                part([READ], RowTail::Closed),
                part([WRITE], RowTail::Closed)
            )
        );
    }

    #[test]
    fn each_use_of_a_scheme_is_independent() {
        let (t, e) = (TypeParamId(0), RowParamId(0));
        let apply = Scheme {
            generics: Generics {
                types: vec![t],
                rows: vec![e],
            },
            ty: Type::function(vec![Type::Param(t)], Type::Param(t), row([], E)),
        };
        let at = |ty: Type, effects: EffectRow| Type::function(vec![ty.clone()], ty, effects);
        let mut solver = Solver::default();
        let (first, second) = (solver.instantiate(&apply), solver.instantiate(&apply));
        solver
            .unify(&first, &at(Type::I64, closed([PRINT])))
            .unwrap();
        solver
            .unify(&second, &at(Type::Str, closed([READ])))
            .unwrap();
        assert_eq!(solver.zonk(&first), at(Type::I64, closed([PRINT])));
    }

    // Row equality

    #[test]
    fn rows_unify_in_any_order() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver
            .unify_rows(&row([READ, PRINT], r.tail()), &closed([WRITE, PRINT, READ]))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([WRITE]));
    }

    #[test]
    fn two_open_rows_take_each_others_effects_and_stay_open() {
        let mut solver = Solver::default();
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        let (left, right) = (row([PRINT], r.tail()), row([READ], s.tail()));
        solver.unify_rows(&left, &right).unwrap();
        assert_eq!(solver.zonk_row(&left), solver.zonk_row(&right));
        solver
            .unify_rows(&left, &closed([PRINT, READ, WRITE]))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([READ, WRITE]));
        assert_eq!(solver.zonk_row(&s), closed([PRINT, WRITE]));
    }

    #[test]
    fn duplicate_effects_match_one_for_one() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver
            .unify_rows(&row([READ], r.tail()), &closed([READ, READ]))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([READ]));
        assert_eq!(
            difference(solver.unify_rows(&closed([READ, READ]), &closed([READ]))),
            (part([READ], RowTail::Closed), RowPart::default())
        );
    }

    #[test]
    fn unequal_closed_rows_name_the_missing_and_extra_effects() {
        let mut solver = Solver::default();
        let (expected, found) = (closed([PRINT, READ]), closed([PRINT, WRITE]));
        assert_eq!(
            solver.unify_rows(&expected, &found),
            Err(Box::new(RowError::NotEqual {
                expected,
                found,
                missing: part([READ], RowTail::Closed),
                extra: part([WRITE], RowTail::Closed),
            }))
        );
    }

    #[test]
    fn a_rigid_tail_equals_only_itself() {
        let mut solver = Solver::default();
        solver
            .unify_rows(&row([PRINT], E), &row([PRINT], E))
            .unwrap();
        assert_eq!(
            difference(solver.unify_rows(&row([], E), &row([], F))),
            (part([], E), part([], F))
        );
        assert_eq!(
            difference(solver.unify_rows(&row([PRINT], E), &closed([PRINT]))),
            (part([], E), RowPart::default())
        );
        let r = solver.fresh_row();
        solver.unify_rows(&r, &row([PRINT], E)).unwrap();
        assert_eq!(solver.zonk_row(&r), row([PRINT], E));
    }

    #[test]
    fn one_tail_cannot_have_two_different_heads() {
        let mut solver = Solver::default();
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        assert_eq!(
            difference(solver.unify_rows(&row([PRINT], r.tail()), &row([READ], r.tail()))),
            (
                part([PRINT], RowTail::Closed),
                part([READ], RowTail::Closed)
            )
        );

        // The shared tail is inside function types.
        let result = solver.unify(&thunk(r.clone()), &thunk(row([PRINT], r.tail())));
        assert_eq!(
            difference(row_cause(result)),
            (RowPart::default(), part([PRINT], RowTail::Closed))
        );

        // The shared tail appears only once r is solved in terms of s.
        solver.unify_rows(&r, &row([PRINT], s.tail())).unwrap();
        assert_eq!(
            difference(solver.unify_rows(&s, &row([READ], r.tail()))),
            (RowPart::default(), part([PRINT, READ], RowTail::Closed))
        );
    }

    // Row inclusion

    #[test]
    fn a_pure_callee_fits_every_ambient_row() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        for ambient in [closed([]), closed([PRINT]), row([READ], E), r.clone()] {
            solver.include_row(&EffectRow::pure(), &ambient).unwrap();
        }
        assert_eq!(solver.zonk_row(&r), r);
    }

    #[test]
    fn a_callee_effect_must_be_in_the_ambient_row() {
        let mut solver = Solver::default();
        solver
            .include_row(&closed([PRINT]), &closed([READ, PRINT]))
            .unwrap();
        let (callee, ambient) = (closed([PRINT, READ]), closed([PRINT]));
        assert_eq!(
            solver.include_row(&callee, &ambient),
            Err(Box::new(RowError::NotIncluded {
                callee,
                ambient,
                missing: part([READ], RowTail::Closed),
            }))
        );
    }

    /// Labels carry no types and every `perform` reaches the nearest handler, so
    /// one handler catches them all.
    #[test]
    fn a_callee_effect_that_is_listed_twice_must_be_in_the_ambient_row_once() {
        let mut solver = Solver::default();
        let twice = closed([READ, READ]);
        solver.include_row(&twice, &row([READ], E)).unwrap();
        solver
            .coerce(&thunk(closed([READ])), &thunk(twice.clone()))
            .unwrap();
        solver
            .unify(&thunk(closed([READ])), &thunk(twice.clone()))
            .unwrap_err();
        assert_eq!(
            missing(solver.include_row(&twice, &closed([PRINT]))),
            part([READ], RowTail::Closed)
        );

        let ambient = solver.fresh_row();
        solver.include_row(&twice, &ambient).unwrap();
        assert_eq!(solver.resolve_row(&ambient).effects(), [READ]);

        let r = solver.fresh_row();
        solver
            .include_row(&row([READ, READ], r.tail()), &row([READ], r.tail()))
            .unwrap();
    }

    #[test]
    fn a_rigid_tail_fits_under_the_extra_effects_of_a_handler() {
        let mut solver = Solver::default();
        let outer = row([PRINT], E);
        let body = outer.with_effects([READ]);
        solver.include_row(&row([], E), &body).unwrap();
        solver.include_row(&row([PRINT], E), &body).unwrap();
        assert_eq!(
            missing(solver.include_row(&row([WRITE], F), &body)),
            part([WRITE], F)
        );
        assert_eq!(
            missing(solver.include_row(&row([], E), &closed([PRINT]))),
            part([], E)
        );
    }

    #[test]
    fn an_inferred_ambient_row_collects_what_its_callees_need() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&closed([PRINT]), &ambient).unwrap();
        solver.include_row(&closed([READ, READ]), &ambient).unwrap();
        solver
            .include_row(&closed([PRINT, READ]), &ambient)
            .unwrap();
        solver.unify_rows(&ambient, &closed([PRINT, READ])).unwrap();
    }

    #[test]
    fn an_inferred_ambient_row_takes_a_rigid_tail_in_any_order() {
        for calls in [[row([], E), closed([PRINT])], [closed([PRINT]), row([], E)]] {
            let mut solver = Solver::default();
            let ambient = solver.fresh_row();
            for callee in &calls {
                solver.include_row(callee, &ambient).unwrap();
            }
            assert_eq!(solver.zonk_row(&ambient), row([PRINT], E));
        }
    }

    #[test]
    fn a_row_that_took_a_rigid_tail_keeps_it() {
        let mut solver = Solver::default();
        let ambient = solver.fresh_row();
        solver.include_row(&row([], E), &ambient).unwrap();

        assert_eq!(
            missing(solver.include_row(&row([PRINT], F), &ambient)),
            part([], F)
        );
        assert_eq!(
            difference(solver.unify_rows(&ambient, &closed([PRINT]))),
            (part([], E), RowPart::default())
        );
        assert_eq!(
            missing(solver.include_row(&ambient, &closed([PRINT]))),
            part([], E)
        );

        solver
            .unify(
                &pair(thunk(ambient.clone()), Type::I64),
                &pair(thunk(row([PRINT], E)), Type::Str),
            )
            .unwrap_err();
        assert_eq!(solver.zonk_row(&ambient), row([], E));

        let other = solver.fresh_row();
        solver.unify_rows(&other, &ambient).unwrap();
        solver.include_row(&other, &row([PRINT], E)).unwrap();
        assert_eq!(solver.zonk_row(&ambient), row([PRINT], E));
    }

    #[test]
    fn an_open_callee_row_becomes_the_rest_of_the_ambient_row() {
        let mut solver = Solver::default();
        let (r, s) = (solver.fresh_row(), solver.fresh_row());
        solver
            .include_row(&row([PRINT], r.tail()), &row([PRINT, READ], E))
            .unwrap();
        assert_eq!(solver.zonk_row(&r), row([READ], E));

        let ambient = solver.fresh_row();
        solver
            .include_row(&row([PRINT], s.tail()), &ambient.with_effects([READ]))
            .unwrap();
        solver.unify_rows(&ambient, &closed([PRINT])).unwrap();
        assert_eq!(solver.zonk_row(&s), closed([READ]));
    }

    #[test]
    fn a_least_callee_row_gets_none_of_the_other_effects_around() {
        let mut solver = Solver::default();
        let callee = solver.fresh_least_row();
        let rest = solver.fresh_row();
        let ambient = rest.with_effects([READ]);
        solver.include_row(&callee, &ambient).unwrap();
        assert_eq!(solver.resolve_row(&callee).effects(), []);

        // What the callee gets later is still around it.
        solver.include_row(&closed([PRINT]), &callee).unwrap();
        assert_eq!(solver.resolve_row(&callee).effects(), [PRINT]);
        solver
            .include_row(&closed([PRINT, READ]), &ambient)
            .unwrap();
        solver.close_row(&callee);
        assert_eq!(solver.resolve_row(&ambient), closed([READ, PRINT]));
    }

    #[test]
    fn a_row_fits_inside_itself_with_more_effects() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        solver.include_row(&r, &r.with_effects([READ])).unwrap();
        assert_eq!(solver.zonk_row(&r), r);
        // Then `r` has the effect itself, and the callee lists it twice.
        solver.include_row(&r.with_effects([READ]), &r).unwrap();
        assert_eq!(solver.resolve_row(&r).effects(), [READ]);
        let rigid = row([], E);
        assert_eq!(
            missing(solver.include_row(&rigid.with_effects([READ]), &rigid)),
            part([READ], RowTail::Closed)
        );
    }

    // Checking positions

    #[test]
    fn a_function_may_have_fewer_effects_than_expected() {
        let mut solver = Solver::default();
        let (pure, printing) = (thunk(EffectRow::pure()), thunk(closed([PRINT])));
        solver.coerce(&printing, &pure).unwrap();
        solver.unify(&printing, &pure).unwrap_err();

        let result = solver.coerce(&pure, &printing);
        assert_eq!(missing(row_cause(result)), part([PRINT], RowTail::Closed));
    }

    #[test]
    fn effects_inside_a_type_must_match_exactly() {
        let mut solver = Solver::default();
        let (pure, printing) = (thunk(EffectRow::pure()), thunk(closed([PRINT])));
        let takes = |ty: &Type| Type::function(vec![ty.clone()], Type::Unit, EffectRow::pure());
        let returns = |ty: &Type| Type::function(vec![], ty.clone(), EffectRow::pure());
        for (expected, found) in [
            (takes(&printing), takes(&pure)),
            (takes(&pure), takes(&printing)),
            (returns(&printing), returns(&pure)),
            (Type::vec(printing.clone()), Type::vec(pure.clone())),
        ] {
            difference(row_cause(solver.coerce(&expected, &found)));
        }
    }

    #[test]
    fn coerce_solves_parameters_before_it_compares_effects() {
        let mut solver = Solver::default();
        let r = solver.fresh_row();
        let calls = |callback: EffectRow, effects: EffectRow| {
            Type::function(vec![thunk(callback)], Type::Unit, effects)
        };
        solver
            .coerce(
                &calls(closed([PRINT]), closed([PRINT, READ])),
                &calls(r.clone(), r.clone()),
            )
            .unwrap();
        assert_eq!(solver.zonk_row(&r), closed([PRINT]));
    }

    #[test]
    fn never_coerces_to_any_type_without_deciding_it() {
        let mut solver = Solver::default();
        let a = solver.fresh_type();
        solver.coerce(&Type::Str, &Type::Never).unwrap();
        solver.coerce(&a, &Type::Never).unwrap();
        solver.coerce(&a, &Type::I64).unwrap();
        assert_eq!(solver.zonk(&a), Type::I64);
        assert_eq!(
            solver.coerce(&Type::Never, &Type::I64).unwrap_err().cause,
            mismatch(Type::Never, Type::I64)
        );
    }

    // Comparison with a brute-force search over small rows

    /// Counts of PRINT and READ, and a tail that is not a variable.
    type Ground = ([usize; 2], RowTail);

    fn small_rows(tails: &[RowTail]) -> Vec<EffectRow> {
        let heads: [&[EffectDefId]; 6] = [
            &[],
            &[PRINT],
            &[READ],
            &[PRINT, PRINT],
            &[PRINT, READ],
            &[READ, READ],
        ];
        tails
            .iter()
            .flat_map(|tail| heads.map(|head| EffectRow::new(head.iter().copied(), *tail)))
            .collect()
    }

    fn ground(row: &EffectRow, variables: &dyn Fn(RowVarId) -> Ground) -> Ground {
        let count = |effect| row.effects().iter().filter(|e| **e == effect).count();
        let ([print, read], tail) = match row.tail() {
            RowTail::Var(var) => variables(var),
            tail => ([0, 0], tail),
        };
        ([print + count(PRINT), read + count(READ)], tail)
    }

    fn fits((callee, callee_tail): Ground, (ambient, ambient_tail): Ground) -> bool {
        (0..2).all(|effect| callee[effect] == 0 || ambient[effect] > 0)
            && (callee_tail == RowTail::Closed || callee_tail == ambient_tail)
    }

    #[test]
    fn rows_solve_exactly_when_a_brute_force_search_finds_a_solution() {
        let mut setup = Solver::default();
        let (r, s) = (setup.fresh_row().tail(), setup.fresh_row().tail());
        let rows = small_rows(&[RowTail::Closed, E, F, r, s]);
        let mut grounds: Vec<Ground> = vec![];
        for tail in [RowTail::Closed, E, F] {
            for print in 0..=2 {
                grounds.extend((0..=2).map(|read| ([print, read], tail)));
            }
        }

        type Rule = fn(&mut Solver, &EffectRow, &EffectRow) -> Result<(), Box<RowError>>;
        type Holds = fn(Ground, Ground) -> bool;
        let rules: [(Rule, Holds); 2] = [
            (Solver::unify_rows, |left, right| left == right),
            (Solver::include_row, fits),
        ];
        for (rule, holds) in rules {
            for left in &rows {
                for right in &rows {
                    let solvable = grounds.iter().any(|for_r| {
                        grounds.iter().any(|for_s| {
                            let pick = |var| {
                                if RowTail::Var(var) == r {
                                    *for_r
                                } else {
                                    *for_s
                                }
                            };
                            holds(ground(left, &pick), ground(right, &pick))
                        })
                    });
                    let mut solver = setup.clone();
                    let result = rule(&mut solver, left, right);
                    assert_eq!(
                        result.is_ok(),
                        solvable,
                        "{left:?} and {right:?}: {result:?}"
                    );
                    if result.is_ok() {
                        let (left, right) = (solver.zonk_row(left), solver.zonk_row(right));
                        for unsolved in &grounds {
                            let pick = |_| *unsolved;
                            assert!(
                                holds(ground(&left, &pick), ground(&right, &pick)),
                                "{left:?} and {right:?} with {unsolved:?}"
                            );
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn callee_order_does_not_change_an_inferred_ambient_row() {
        let callees = small_rows(&[RowTail::Closed, E, F]);
        let none = |_| unreachable!("callees are closed or rigid");
        for a in &callees {
            for b in &callees {
                for c in &callees {
                    let mut solver = Solver::default();
                    let ambient = solver.fresh_row();
                    let accepted = [a, b, c]
                        .iter()
                        .all(|callee| solver.include_row(callee, &ambient).is_ok());

                    let grounds = [a, b, c].map(|callee| ground(callee, &none));
                    let most = |index: usize| {
                        grounds
                            .map(|(counts, _)| counts[index])
                            .into_iter()
                            .max()
                            .unwrap()
                            .min(1)
                    };
                    let tails: Vec<RowTail> = [E, F]
                        .into_iter()
                        .filter(|param| grounds.iter().any(|(_, tail)| tail == param))
                        .collect();
                    assert_eq!(accepted, tails.len() < 2, "{a:?}, {b:?}, {c:?}");
                    if accepted {
                        let solved = solver.zonk_row(&ambient);
                        let (counts, tail) = ground(&solved, &|_| ([0, 0], RowTail::Closed));
                        assert_eq!(counts, [most(0), most(1)]);
                        assert_eq!(tail, tails.first().copied().unwrap_or(RowTail::Closed));
                    }
                }
            }
        }
    }
}
