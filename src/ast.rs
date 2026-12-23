//! Arena-based AST

use crate::string_pool::StrId;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ExprId(pub u32);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct StmtId(pub u32);

impl ExprId {
    pub const NONE: ExprId = ExprId(u32::MAX);

    pub fn is_none(self) -> bool {
        self.0 == u32::MAX
    }

    pub fn is_some(self) -> bool {
        self.0 != u32::MAX
    }

    pub fn index(self) -> usize {
        self.0 as usize
    }
}

impl StmtId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct PatternId(pub u32);

impl PatternId {
    pub fn index(self) -> usize {
        self.0 as usize
    }
}

/// Pattern for pattern matching
#[derive(Debug, Clone, Copy)]
pub enum Pattern {
    /// Wildcard pattern: _
    Wildcard,
    /// Literal pattern: 1, "hello", true, ()
    Literal(ExprId),
    /// Variable binding: x (binds matched value to name)
    Var(StrId),
    /// Array destructuring: [a, b, c]
    Array { elems_start: u32, elems_count: u16 },
    /// Tuple destructuring: (a, b)
    Tuple { elems_start: u32, elems_count: u16 },
    /// `Point { x, y: p }`, `Shape::Rect { w, .. }`
    Struct {
        /// The enum, if the pattern is of a variant.
        scope: Option<StrId>,
        name: StrId,
        fields_start: u32,
        fields_count: u16,
        /// Whether it ends in `..` and so can leave fields out.
        rest: bool,
    },
    /// `Shape::Dot`, `Shape::Circle(r)`. No elements mean no parentheses.
    Variant {
        scope: StrId,
        name: StrId,
        elems_start: u32,
        elems_count: u16,
    },
}

impl Default for Pattern {
    fn default() -> Self {
        Pattern::Wildcard
    }
}

/// `key: pattern`, or `key` alone, in a struct pattern
#[derive(Debug, Clone, Copy, Default)]
pub struct PatternField {
    pub key: StrId,
    pub pattern: PatternId,
}

/// Match arm: pattern if guard => body
#[derive(Debug, Clone, Copy)]
pub struct MatchArm {
    pub pattern: PatternId,
    pub guard: Option<ExprId>,
    pub body: ExprId,
}

/// Effect handler clause: EffectName!(params, resume) -> body
#[derive(Debug, Clone, Copy, Default)]
pub struct EffectClause {
    pub effect: StrId,     // effect name (e.g., "Get")
    pub params_start: u32, // parameters including resume as last
    pub params_count: u16,
    pub body: ExprId,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BinaryOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
    And,
    Or,
}

impl BinaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            BinaryOp::Add => "+",
            BinaryOp::Sub => "-",
            BinaryOp::Mul => "*",
            BinaryOp::Div => "/",
            BinaryOp::Mod => "%",
            BinaryOp::Eq => "==",
            BinaryOp::Ne => "!=",
            BinaryOp::Lt => "<",
            BinaryOp::Le => "<=",
            BinaryOp::Gt => ">",
            BinaryOp::Ge => ">=",
            BinaryOp::And => "&&",
            BinaryOp::Or => "||",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum UnaryOp {
    Neg,
    Not,
    ToI64,
    ToF64,
}

impl UnaryOp {
    pub fn symbol(self) -> &'static str {
        match self {
            UnaryOp::Neg => "-",
            UnaryOp::Not => "!",
            UnaryOp::ToI64 => "as i64",
            UnaryOp::ToF64 => "as f64",
        }
    }
}

/// Statements, then the expression the block ends in. A block that ends in no
/// expression is `()`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct Block {
    pub stmts_start: u32,
    pub stmts_count: u32,
    pub value: Option<ExprId>,
}

#[derive(Debug, Clone, Copy)]
pub enum Expr {
    Unit,
    Bool(bool),
    Int(i64),
    Float(f64),
    String(StrId),
    Identifier(StrId),
    /// `Math::floor`
    Path {
        scope: StrId,
        name: StrId,
    },
    Binary {
        op: BinaryOp,
        left: ExprId,
        right: ExprId,
    },
    Unary {
        op: UnaryOp,
        operand: ExprId,
    },
    Call {
        callee: ExprId,
        args_start: u32,
        args_count: u16,
    },
    Member {
        object: ExprId,
        field: StrId,
    },
    Index {
        object: ExprId,
        index: ExprId,
    },
    /// The target is an `Identifier`, a `Member` or an `Index`.
    Assign {
        target: ExprId,
        value: ExprId,
    },
    Array {
        elems_start: u32,
        elems_count: u16,
    },
    /// Never empty: `()` is `Unit`.
    Tuple {
        elems_start: u32,
        elems_count: u16,
    },
    /// `Point { x: 1 }`. The head is an `Identifier` or a `Path`.
    Struct {
        head: ExprId,
        props_start: u32,
        props_count: u16,
    },
    /// `|a, b| body`
    Closure {
        params_start: u32,
        params_count: u16,
        body: ExprId,
    },
    Handler {
        clauses_start: u32,
        clauses_count: u16,
        return_param: StrId, // parameter name for return clause (StrId::NONE if no return)
        return_body: ExprId, // ExprId::NONE if no return clause
    },
    Block(Block),
    If {
        test: ExprId,
        consequent: ExprId,
        alternate: Option<ExprId>,
    },
    While {
        test: ExprId,
        body: ExprId,
    },
    /// `for name in iter body`
    ForIn {
        name: StrId,
        iter: ExprId,
        body: ExprId,
    },
    /// `for name in start..end body`
    ForRange {
        name: StrId,
        start: ExprId,
        end: ExprId,
        body: ExprId,
    },
    Return(Option<ExprId>),
    Break,
    Continue,
    /// Match expression: match scrutinee { arms }
    Match {
        scrutinee: ExprId,
        arms_start: u32,
        arms_count: u16,
    },
    /// Perform effect: perform EffectName!(args)
    Perform {
        effect: StrId,
        args_start: u32,
        args_count: u16,
    },
    /// Handle expression: handle { body } with { clauses }
    Handle {
        body: ExprId,
        clauses_start: u32,
        clauses_count: u16,
        return_param: StrId, // parameter name for return clause (StrId::NONE if no return)
        return_body: ExprId, // ExprId::NONE if no return clause
    },
    HandleWith {
        body: ExprId,
        handler: ExprId,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct PropEntry {
    pub key: StrId,
    pub value: ExprId,
}

#[derive(Debug, Clone, Copy)]
pub enum Stmt {
    Expr(ExprId),
    Let {
        name: StrId,
        init: ExprId,
    },
    Fn {
        name: StrId,
        params_start: u32,
        params_count: u16,
        body: ExprId,
    },
    /// `struct`, `enum` or `effect`. Nothing runs, so the content is only in
    /// the parse's `Surface`.
    Declaration,
}

#[derive(Clone)]
pub struct AstArena {
    pub exprs: Vec<Expr>,
    pub stmts: Vec<Stmt>,
    pub patterns: Vec<Pattern>,
    pub expr_lists: Vec<ExprId>,
    pub stmt_lists: Vec<StmtId>,
    pub param_lists: Vec<StrId>,
    pub prop_lists: Vec<PropEntry>,
    pub pattern_lists: Vec<PatternId>,
    pub pattern_fields: Vec<PatternField>,
    pub arms: Vec<MatchArm>,
    pub effect_clauses: Vec<EffectClause>,
    /// The program that was parsed last.
    pub root: Block,
}

impl AstArena {
    pub fn new() -> Self {
        Self {
            exprs: Vec::new(),
            stmts: Vec::new(),
            patterns: Vec::new(),
            expr_lists: Vec::new(),
            stmt_lists: Vec::new(),
            param_lists: Vec::new(),
            prop_lists: Vec::new(),
            pattern_lists: Vec::new(),
            pattern_fields: Vec::new(),
            arms: Vec::new(),
            effect_clauses: Vec::new(),
            root: Block::default(),
        }
    }

    pub fn alloc_expr(&mut self, expr: Expr) -> ExprId {
        let id = self.exprs.len() as u32;
        self.exprs.push(expr);
        ExprId(id)
    }

    pub fn alloc_stmt(&mut self, stmt: Stmt) -> StmtId {
        let id = self.stmts.len() as u32;
        self.stmts.push(stmt);
        StmtId(id)
    }

    pub fn get_expr(&self, id: ExprId) -> Option<Expr> {
        if id.is_none() {
            return None;
        }
        self.exprs.get(id.index()).copied()
    }

    pub fn get_stmt(&self, id: StmtId) -> Option<Stmt> {
        self.stmts.get(id.index()).copied()
    }

    /// Calls `visit` for the expressions directly inside of `expr`, also those in
    /// its statements and arms.
    pub(crate) fn each_operand(&self, expr: Expr, visit: &mut impl FnMut(ExprId)) {
        match expr {
            Expr::Unit
            | Expr::Bool(_)
            | Expr::Int(_)
            | Expr::Float(_)
            | Expr::String(_)
            | Expr::Identifier(_)
            | Expr::Path { .. }
            | Expr::Break
            | Expr::Continue => {}
            Expr::Binary { left, right, .. } => [left, right].into_iter().for_each(visit),
            Expr::Unary { operand, .. } => visit(operand),
            Expr::Call {
                callee,
                args_start,
                args_count,
            } => {
                visit(callee);
                self.each_in_list(args_start, args_count, visit);
            }
            Expr::Member { object, .. } => visit(object),
            Expr::Index { object, index } => [object, index].into_iter().for_each(visit),
            Expr::Assign { target, value } => [target, value].into_iter().for_each(visit),
            Expr::Array {
                elems_start,
                elems_count,
            }
            | Expr::Tuple {
                elems_start,
                elems_count,
            } => self.each_in_list(elems_start, elems_count, visit),
            Expr::Struct {
                head,
                props_start,
                props_count,
            } => {
                visit(head);
                for entry in self.get_prop_list(props_start, props_count) {
                    visit(entry.value);
                }
            }
            Expr::Closure { body, .. } => visit(body),
            Expr::Handler {
                clauses_start,
                clauses_count,
                return_body,
                ..
            } => self.each_clause(clauses_start, clauses_count, return_body, visit),
            Expr::Block(block) => {
                for stmt in self.get_stmt_list(block.stmts_start, block.stmts_count) {
                    match self.get_stmt(*stmt) {
                        Some(Stmt::Expr(expr)) => visit(expr),
                        Some(Stmt::Let { init, .. }) => visit(init),
                        Some(Stmt::Fn { body, .. }) => visit(body),
                        Some(Stmt::Declaration) | None => {}
                    }
                }
                block.value.into_iter().for_each(visit);
            }
            Expr::If {
                test,
                consequent,
                alternate,
            } => [Some(test), Some(consequent), alternate]
                .into_iter()
                .flatten()
                .for_each(visit),
            Expr::While { test, body } => [test, body].into_iter().for_each(visit),
            Expr::ForIn { iter, body, .. } => [iter, body].into_iter().for_each(visit),
            Expr::ForRange {
                start, end, body, ..
            } => [start, end, body].into_iter().for_each(visit),
            Expr::Return(value) => value.into_iter().for_each(visit),
            Expr::Match {
                scrutinee,
                arms_start,
                arms_count,
            } => {
                visit(scrutinee);
                for arm in self.get_arm_list(arms_start, arms_count) {
                    arm.guard.into_iter().for_each(&mut *visit);
                    visit(arm.body);
                }
            }
            Expr::Perform {
                args_start,
                args_count,
                ..
            } => self.each_in_list(args_start, args_count, visit),
            Expr::Handle {
                body,
                clauses_start,
                clauses_count,
                return_body,
                ..
            } => {
                visit(body);
                self.each_clause(clauses_start, clauses_count, return_body, visit);
            }
            Expr::HandleWith { body, handler } => [body, handler].into_iter().for_each(visit),
        }
    }

    fn each_in_list(&self, start: u32, count: u16, visit: &mut impl FnMut(ExprId)) {
        self.get_expr_list(start, count)
            .iter()
            .copied()
            .for_each(visit);
    }

    fn each_clause(
        &self,
        start: u32,
        count: u16,
        return_body: ExprId,
        visit: &mut impl FnMut(ExprId),
    ) {
        for clause in self.get_effect_clause_list(start, count) {
            visit(clause.body);
        }
        if return_body.is_some() {
            visit(return_body);
        }
    }

    pub fn start_expr_list(&self) -> u32 {
        self.expr_lists.len() as u32
    }

    pub fn push_expr_list(&mut self, expr: ExprId) {
        self.expr_lists.push(expr);
    }

    pub fn get_expr_list(&self, start: u32, count: u16) -> &[ExprId] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.expr_lists.len() {
            &self.expr_lists[s..e]
        } else {
            &[]
        }
    }

    pub fn start_stmt_list(&self) -> u32 {
        self.stmt_lists.len() as u32
    }

    pub fn push_stmt_list(&mut self, stmt: StmtId) {
        self.stmt_lists.push(stmt);
    }

    pub fn get_stmt_list(&self, start: u32, count: u32) -> &[StmtId] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.stmt_lists.len() {
            &self.stmt_lists[s..e]
        } else {
            &[]
        }
    }

    /// The `fn` statements that `statements` starts with, which see each other.
    /// The run goes on up to a statement that runs. A declaration does not.
    pub fn function_run<'a>(&self, statements: &'a [StmtId]) -> &'a [StmtId] {
        let runs = |id: &StmtId| {
            !matches!(
                self.get_stmt(*id),
                Some(Stmt::Fn { .. } | Stmt::Declaration)
            )
        };
        let end = statements.iter().position(runs).unwrap_or(statements.len());
        &statements[..end]
    }

    pub fn start_param_list(&self) -> u32 {
        self.param_lists.len() as u32
    }

    pub fn push_param_list(&mut self, name: StrId) {
        self.param_lists.push(name);
    }

    pub fn get_param_list(&self, start: u32, count: u16) -> &[StrId] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.param_lists.len() {
            &self.param_lists[s..e]
        } else {
            &[]
        }
    }

    pub fn start_prop_list(&self) -> u32 {
        self.prop_lists.len() as u32
    }

    pub fn push_prop_list(&mut self, key: StrId, value: ExprId) {
        self.prop_lists.push(PropEntry { key, value });
    }

    pub fn get_prop_list(&self, start: u32, count: u16) -> &[PropEntry] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.prop_lists.len() {
            &self.prop_lists[s..e]
        } else {
            &[]
        }
    }

    pub fn alloc_pattern(&mut self, pattern: Pattern) -> PatternId {
        let id = self.patterns.len() as u32;
        self.patterns.push(pattern);
        PatternId(id)
    }

    pub fn get_pattern(&self, id: PatternId) -> Option<Pattern> {
        self.patterns.get(id.index()).copied()
    }

    pub fn start_pattern_list(&self) -> u32 {
        self.pattern_lists.len() as u32
    }

    pub fn push_pattern_list(&mut self, pattern: PatternId) {
        self.pattern_lists.push(pattern);
    }

    pub fn get_pattern_list(&self, start: u32, count: u16) -> &[PatternId] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.pattern_lists.len() {
            &self.pattern_lists[s..e]
        } else {
            &[]
        }
    }

    pub fn start_pattern_field_list(&self) -> u32 {
        self.pattern_fields.len() as u32
    }

    pub fn push_pattern_field(&mut self, key: StrId, pattern: PatternId) {
        self.pattern_fields.push(PatternField { key, pattern });
    }

    pub fn get_pattern_field_list(&self, start: u32, count: u16) -> &[PatternField] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.pattern_fields.len() {
            &self.pattern_fields[s..e]
        } else {
            &[]
        }
    }

    pub fn start_arm_list(&self) -> u32 {
        self.arms.len() as u32
    }

    pub fn push_arm(&mut self, arm: MatchArm) {
        self.arms.push(arm);
    }

    pub fn get_arm_list(&self, start: u32, count: u16) -> &[MatchArm] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.arms.len() {
            &self.arms[s..e]
        } else {
            &[]
        }
    }

    pub fn start_effect_clause_list(&self) -> u32 {
        self.effect_clauses.len() as u32
    }

    pub fn push_effect_clause(
        &mut self,
        effect: StrId,
        params_start: u32,
        params_count: u16,
        body: ExprId,
    ) {
        self.effect_clauses.push(EffectClause {
            effect,
            params_start,
            params_count,
            body,
        });
    }

    pub fn get_effect_clause_list(&self, start: u32, count: u16) -> &[EffectClause] {
        let s = start as usize;
        let e = s + count as usize;
        if e <= self.effect_clauses.len() {
            &self.effect_clauses[s..e]
        } else {
            &[]
        }
    }

    pub fn clear(&mut self) {
        self.exprs.clear();
        self.stmts.clear();
        self.patterns.clear();
        self.expr_lists.clear();
        self.stmt_lists.clear();
        self.param_lists.clear();
        self.prop_lists.clear();
        self.pattern_lists.clear();
        self.pattern_fields.clear();
        self.arms.clear();
        self.effect_clauses.clear();
        self.root = Block::default();
    }
}

impl Default for AstArena {
    fn default() -> Self {
        Self::new()
    }
}
