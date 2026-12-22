//! What the parser learns about a program beside the tree that runs: where
//! each node is in the source, and the types and effects the program wrote.
//!
//! A checker reads this. The machine does not, so it is not part of
//! `AstArena` and never reaches a snapshot. Every parse makes its own
//! `Surface`, which covers only the nodes that parse added to the arena.

use std::collections::HashMap;

use crate::ast::{AstArena, ExprId, PatternId, StmtId};
use crate::span::Span;
use crate::string_pool::StrId;

/// A name and where it is written.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Name {
    pub id: StrId,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub struct TypeExpr {
    pub kind: TypeKind,
    pub span: Span,
}

#[derive(Debug, Clone, PartialEq)]
pub enum TypeKind {
    /// `()`
    Unit,
    /// `!`
    Never,
    /// `i64`, `Vec<T>`
    Named { name: Name, args: Vec<TypeExpr> },
    /// Never empty: `()` is `Unit`.
    Tuple(Vec<TypeExpr>),
    /// `fn(T) -> U / {Print, ..E}`. No `ret` means `()`, no `effects` means
    /// `{}`.
    Fn {
        params: Vec<TypeExpr>,
        ret: Option<Box<TypeExpr>>,
        effects: Option<RowExpr>,
    },
    /// `Handler<In, Out, {Read}, E>`. The `handled` row has no tail.
    Handler {
        input: Box<TypeExpr>,
        output: Box<TypeExpr>,
        handled: RowExpr,
        residual: RowExpr,
    },
}

/// `{Print, ..E}`, or `E` alone, which is short for `{..E}`.
#[derive(Debug, Clone, PartialEq)]
pub struct RowExpr {
    pub effects: Vec<Name>,
    pub tail: Option<Name>,
    pub span: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GenericKind {
    Type,
    Effect,
}

/// `T` or `effect E` in `<T, effect E>`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct GenericParam {
    pub kind: GenericKind,
    pub name: Name,
}

/// A parameter of a function, a closure or an effect clause. Its name is the
/// entry of `AstArena::param_lists` at the same index.
#[derive(Debug, Clone, PartialEq)]
pub struct Param {
    pub name: Span,
    pub ty: Option<TypeExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FnSignature {
    pub name: Span,
    pub generics: Vec<GenericParam>,
    /// `None` means `()`.
    pub ret: Option<TypeExpr>,
    /// `None` means `{}`.
    pub effects: Option<RowExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Binding {
    pub name: Span,
    pub mutable: bool,
    pub ty: Option<TypeExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Declaration {
    Struct(StructDecl),
    Enum(EnumDecl),
    Effect(EffectDecl),
}

#[derive(Debug, Clone, PartialEq)]
pub struct StructDecl {
    pub name: Name,
    pub generics: Vec<GenericParam>,
    pub fields: Vec<FieldDecl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FieldDecl {
    pub name: Name,
    pub mutable: bool,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EnumDecl {
    pub name: Name,
    pub generics: Vec<GenericParam>,
    pub variants: Vec<VariantDecl>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct VariantDecl {
    pub name: Name,
    pub payload: Payload,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Payload {
    Unit,
    Tuple(Vec<TypeExpr>),
    Struct(Vec<FieldDecl>),
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectDecl {
    pub is_host: bool,
    pub name: Name,
    pub params: Vec<EffectParam>,
    /// `None` means `()`.
    pub ret: Option<TypeExpr>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct EffectParam {
    pub name: Name,
    pub ty: TypeExpr,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ExprInfo {
    pub span: Span,
    pub detail: ExprDetail,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ExprDetail {
    None,
    /// A name that is part of the expression and no operand of it: the
    /// property of `a.b`, the last name of a path, the effect of a `perform`,
    /// the variable of a `for`, the parameter of a handler's `return` clause.
    Name(Span),
    /// `None` leaves the return type to inference.
    Closure { ret: Option<TypeExpr> },
}

#[derive(Debug, Clone, PartialEq)]
pub struct StmtInfo {
    pub span: Span,
    pub detail: StmtDetail,
}

#[derive(Debug, Clone, PartialEq)]
pub enum StmtDetail {
    /// An expression statement.
    None,
    Let(Binding),
    Fn(FnSignature),
    Declaration(Declaration),
}

/// The names that a struct or variant pattern starts with.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PatternHead {
    /// `Shape::Dot`, or `Point` alone.
    pub path: Span,
    /// The last name of the path.
    pub name: Span,
}

/// One entry for each arena entry from `base` on.
#[derive(Debug, Clone)]
struct Table<T> {
    base: usize,
    entries: Vec<T>,
}

impl<T> Table<T> {
    fn starting_at(base: usize) -> Self {
        Self {
            base,
            entries: Vec::new(),
        }
    }

    /// Adds the entry for `index`, which must be the next one.
    fn push(&mut self, index: usize, entry: T) {
        debug_assert_eq!(
            index,
            self.base + self.entries.len(),
            "an arena entry was made without its surface entry"
        );
        self.entries.push(entry);
    }

    /// Panics for an entry that an earlier parse made.
    fn at(&self, index: usize) -> &T {
        &self.entries[index - self.base]
    }

    fn covers(&self, arena_len: usize) -> bool {
        self.base + self.entries.len() == arena_len
    }
}

/// See the module text. Every lookup panics for a node of another parse.
#[derive(Debug, Clone)]
pub struct Surface {
    exprs: Table<ExprInfo>,
    stmts: Table<StmtInfo>,
    patterns: Table<Span>,
    pattern_heads: HashMap<PatternId, PatternHead>,
    params: Table<Param>,
    prop_keys: Table<Span>,
    pattern_keys: Table<Span>,
    clause_effects: Table<Span>,
}

impl Surface {
    /// An empty surface for a parse that will add its nodes to `arena`.
    pub(crate) fn beside(arena: &AstArena) -> Self {
        Self {
            exprs: Table::starting_at(arena.exprs.len()),
            stmts: Table::starting_at(arena.stmts.len()),
            patterns: Table::starting_at(arena.patterns.len()),
            pattern_heads: HashMap::new(),
            params: Table::starting_at(arena.param_lists.len()),
            prop_keys: Table::starting_at(arena.prop_lists.len()),
            pattern_keys: Table::starting_at(arena.pattern_fields.len()),
            clause_effects: Table::starting_at(arena.effect_clauses.len()),
        }
    }

    /// Whether every node of `arena` past the base has its entry.
    pub(crate) fn covers(&self, arena: &AstArena) -> bool {
        self.exprs.covers(arena.exprs.len())
            && self.stmts.covers(arena.stmts.len())
            && self.patterns.covers(arena.patterns.len())
            && self.params.covers(arena.param_lists.len())
            && self.prop_keys.covers(arena.prop_lists.len())
            && self.pattern_keys.covers(arena.pattern_fields.len())
            && self.clause_effects.covers(arena.effect_clauses.len())
    }

    pub(crate) fn add_expr(&mut self, id: ExprId, span: Span, detail: ExprDetail) {
        self.exprs.push(id.index(), ExprInfo { span, detail });
    }

    pub(crate) fn add_stmt(&mut self, id: StmtId, span: Span, detail: StmtDetail) {
        self.stmts.push(id.index(), StmtInfo { span, detail });
    }

    pub(crate) fn add_pattern(&mut self, id: PatternId, span: Span) {
        self.patterns.push(id.index(), span);
    }

    pub(crate) fn add_pattern_head(&mut self, id: PatternId, head: PatternHead) {
        self.pattern_heads.insert(id, head);
    }

    pub(crate) fn add_param(&mut self, index: u32, param: Param) {
        self.params.push(index as usize, param);
    }

    pub(crate) fn add_prop_key(&mut self, index: u32, span: Span) {
        self.prop_keys.push(index as usize, span);
    }

    pub(crate) fn add_pattern_key(&mut self, index: u32, span: Span) {
        self.pattern_keys.push(index as usize, span);
    }

    pub(crate) fn add_clause_effect(&mut self, index: u32, span: Span) {
        self.clause_effects.push(index as usize, span);
    }

    /// Parentheses make no node. They belong to the span of what they hold.
    pub(crate) fn widen_expr(&mut self, id: ExprId, span: Span) {
        self.exprs.entries[id.index() - self.exprs.base].span = span;
    }

    pub(crate) fn widen_pattern(&mut self, id: PatternId, span: Span) {
        self.patterns.entries[id.index() - self.patterns.base] = span;
    }

    /// The expressions that this parse added to the arena.
    pub(crate) fn expr_ids(&self) -> impl Iterator<Item = ExprId> + use<> {
        let end = self.exprs.base + self.exprs.entries.len();
        (self.exprs.base as u32..end as u32).map(ExprId)
    }

    pub fn expr(&self, id: ExprId) -> &ExprInfo {
        self.exprs.at(id.index())
    }

    pub fn stmt(&self, id: StmtId) -> &StmtInfo {
        self.stmts.at(id.index())
    }

    pub fn pattern(&self, id: PatternId) -> Span {
        *self.patterns.at(id.index())
    }

    /// The head of a struct or variant pattern.
    pub fn pattern_head(&self, id: PatternId) -> PatternHead {
        self.pattern_heads[&id]
    }

    /// The parameters of a list in `AstArena::param_lists`.
    pub fn params(&self, start: u32, count: u16) -> &[Param] {
        if count == 0 {
            return &[];
        }
        let start = start as usize - self.params.base;
        &self.params.entries[start..start + count as usize]
    }

    /// The key of the entry of `AstArena::prop_lists` at `index`.
    pub fn prop_key(&self, index: u32) -> Span {
        *self.prop_keys.at(index as usize)
    }

    /// The key of the entry of `AstArena::pattern_fields` at `index`.
    pub fn pattern_key(&self, index: u32) -> Span {
        *self.pattern_keys.at(index as usize)
    }

    /// The effect name of the entry of `AstArena::effect_clauses` at `index`.
    pub fn clause_effect(&self, index: u32) -> Span {
        *self.clause_effects.at(index as usize)
    }

    /// The `struct`, `enum` and `effect` declarations, in source order.
    pub fn declarations(&self) -> impl Iterator<Item = (StmtId, &Declaration)> {
        let ids = (self.stmts.base as u32..).map(StmtId);
        ids.zip(&self.stmts.entries)
            .filter_map(|(id, info)| match &info.detail {
                StmtDetail::Declaration(declaration) => Some((id, declaration)),
                _ => None,
            })
    }
}
