//! Turns Vuzol source into the tree that runs and the `Surface` beside it.
//!
//! A recursive descent parser. This file holds the token helpers and the
//! statements; expressions, patterns, and types with declarations each have a
//! file of their own.

mod expr;
mod item;
mod pattern;

use std::borrow::Cow;
use std::collections::HashSet;

use crate::ast::{AstArena, Block, Expr, ExprId, Pattern, PatternId, Stmt, StmtId};
use crate::error::{JSError, Result};
use crate::lexer::{Lexer, Token};
use crate::span::{BytePos, LineCol, Span};
use crate::string_pool::{StrId, StringPool};
use crate::surface::{Binding, Declaration, ExprDetail, Name, Param, StmtDetail, Surface};

/// How deep a program can nest. The parser and the checker call themselves for
/// each level, and a debug build takes up to 10 KiB of stack for one. A thread
/// has 2 MiB, and the innermost level needs some of it to compare deep types and
/// to look for the values that a `match` misses.
pub const MAX_NESTING: u32 = 100;

/// Everything one parse produces.
pub struct ParsedProgram {
    pub arena: AstArena,
    pub strings: StringPool,
    pub surface: Surface,
}

pub struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token<'a>,
    current_span: Span,
    /// The span of the last consumed token.
    previous_span: Span,
    arena: AstArena,
    strings: StringPool,
    surface: Surface,
    context: Context,
    /// How many calls of [`Parser::nested`] are around the current token.
    nesting: u32,
    /// For each expression of this parse, how many of them its deepest part is
    /// inside of. A tree can be deeper than its text nests, as in `f()()()`.
    heights: Vec<u32>,
    /// The first expression that is higher than [`MAX_NESTING`].
    too_deep: Option<Span>,
}

/// What the text around the current token allows.
#[derive(Clone, Copy)]
struct Context {
    /// False in the head of `if`, `while`, `match` and `for`, where the brace
    /// after a name opens the body.
    struct_literals: bool,
    /// Whether `break` and `continue` have a loop to act on.
    in_loop: bool,
    top_level: bool,
}

impl Context {
    /// Inside brackets of any kind no brace can open the body of a head.
    fn enter_brackets(&mut self) {
        self.struct_literals = true;
    }

    fn leave_loops(&mut self) {
        self.in_loop = false;
    }
}

enum StatementOrValue {
    Statement(StmtId),
    Value(ExprId),
}

impl<'a> Parser<'a> {
    pub fn new(source: &'a str) -> Result<Self> {
        Self::with_strings(source, StringPool::new())
    }

    pub fn with_strings(source: &'a str, strings: StringPool) -> Result<Self> {
        Self::with_state(source, strings, AstArena::new())
    }

    /// Parse into an existing arena so ids from earlier parses stay valid
    /// (functions defined in a previous eval keep working).
    pub fn with_state(source: &'a str, strings: StringPool, arena: AstArena) -> Result<Self> {
        let mut lexer = Lexer::new(source)?;
        let (current, current_span) = lexer.next_token()?;
        Ok(Self {
            lexer,
            current,
            current_span,
            previous_span: Span::default(),
            surface: Surface::beside(&arena),
            arena,
            strings,
            context: Context {
                struct_literals: true,
                in_loop: false,
                top_level: true,
            },
            nesting: 0,
            heights: Vec::new(),
            too_deep: None,
        })
    }

    pub fn parse_program(mut self) -> Result<ParsedProgram> {
        self.arena.root = self.contents(&Token::Eof)?;
        if let Some(span) = self.too_deep {
            return Err(self.error_at(span, too_deep()));
        }
        debug_assert!(self.surface.covers(&self.arena));
        Ok(ParsedProgram {
            arena: self.arena,
            strings: self.strings,
            surface: self.surface,
        })
    }

    // Tokens

    fn advance(&mut self) -> Result<Token<'a>> {
        let (next, span) = self.lexer.next_token()?;
        self.previous_span = std::mem::replace(&mut self.current_span, span);
        Ok(std::mem::replace(&mut self.current, next))
    }

    /// Whether the next token is of the kind of `token`.
    fn check(&self, token: &Token) -> bool {
        std::mem::discriminant(&self.current) == std::mem::discriminant(token)
    }

    fn eat(&mut self, token: &Token) -> Result<bool> {
        let found = self.check(token);
        if found {
            self.advance()?;
        }
        Ok(found)
    }

    /// Consumes `token`, which the program spells `spelled`.
    fn expect(&mut self, token: &Token, spelled: &str) -> Result<()> {
        if !self.eat(token)? {
            return Err(self.expected(format!("`{spelled}`")));
        }
        Ok(())
    }

    /// The token after the current one.
    fn peek(&self) -> Result<Token<'a>> {
        Ok(self.lexer.clone().next_token()?.0)
    }

    /// The span from `start` to the end of the last consumed token.
    fn since(&self, start: BytePos) -> Span {
        Span::new(start, self.previous_span.end)
    }

    /// Where the next token starts.
    fn here(&self) -> BytePos {
        self.current_span.start
    }

    // Errors

    fn error_at(&self, span: Span, message: impl Into<Cow<'static, str>>) -> JSError {
        JSError::syntax(message, LineCol::of(self.lexer.source(), span.start))
    }

    /// An error that points at the next token.
    fn error(&self, message: impl Into<Cow<'static, str>>) -> JSError {
        self.error_at(self.current_span, message)
    }

    /// `expected {wanted}, found ..`, pointing at the next token.
    fn expected(&self, wanted: impl std::fmt::Display) -> JSError {
        let found = match &self.current {
            Token::Eof => Cow::Borrowed("the end of the program"),
            Token::String(_) => Cow::Borrowed("a string"),
            _ => {
                let text = self.current_span.text(self.lexer.source());
                Cow::Owned(format!("`{text}`"))
            }
        };
        let hint = match &self.current {
            Token::FatArrow => ", a closure is written `|x| x + 1`",
            Token::DotDot => ", a range is written only in the head of a `for`",
            _ => "",
        };
        self.error(format!("expected {wanted}, found {found}{hint}"))
    }

    /// Runs `parse` for something that can contain itself.
    fn nested<T>(&mut self, parse: impl FnOnce(&mut Self) -> Result<T>) -> Result<T> {
        if self.nesting == MAX_NESTING {
            return Err(self.error(too_deep()));
        }
        self.nesting += 1;
        let result = parse(self);
        self.nesting -= 1;
        result
    }

    // Nodes. Every arena entry gets its surface entry here.

    fn add_expr(&mut self, start: BytePos, expr: Expr) -> ExprId {
        self.add_expr_with(start, expr, ExprDetail::None)
    }

    fn add_expr_with(&mut self, start: BytePos, expr: Expr, detail: ExprDetail) -> ExprId {
        let height = self.height(expr);
        let id = self.arena.alloc_expr(expr);
        let span = self.since(start);
        self.surface.add_expr(id, span, detail);
        self.heights.push(height);
        if height > MAX_NESTING {
            self.too_deep.get_or_insert(span);
        }
        id
    }

    fn height(&self, expr: Expr) -> u32 {
        let first = self.arena.exprs.len() - self.heights.len();
        let height_of = |id: ExprId| self.heights[id.index() - first];
        // The checker walks down the left side of a chain of operators in a
        // loop, so `a + b + c` is as high as `a + b`.
        if let Expr::Binary { left, right, .. } = expr
            && let Some(Expr::Binary { .. }) = self.arena.get_expr(left)
        {
            return height_of(left).max(height_of(right) + 1);
        }
        let mut height = 0;
        self.arena
            .each_operand(expr, &mut |operand| height = height.max(height_of(operand) + 1));
        height
    }

    fn add_stmt(&mut self, start: BytePos, stmt: Stmt, detail: StmtDetail) -> StmtId {
        let id = self.arena.alloc_stmt(stmt);
        self.surface.add_stmt(id, self.since(start), detail);
        id
    }

    fn add_pattern(&mut self, start: BytePos, pattern: Pattern) -> PatternId {
        let id = self.arena.alloc_pattern(pattern);
        self.surface.add_pattern(id, self.since(start));
        id
    }

    /// Where `id` starts in the source.
    fn start_of(&self, id: ExprId) -> BytePos {
        self.surface.expr(id).span.start
    }

    // Lists. The nodes of a list are collected before any is pushed, because
    // an item can hold a list of its own and a list must be contiguous.

    /// Items separated by commas, up to and including `close`. The opening
    /// token has been consumed. The last item may have a comma after it.
    fn comma_list<T>(
        &mut self,
        close: &Token,
        spelled: &str,
        mut item: impl FnMut(&mut Self) -> Result<T>,
    ) -> Result<Vec<T>> {
        let mut items = Vec::new();
        while !self.eat_close(close)? {
            items.push(item(self)?);
            if !self.eat(&Token::Comma)? {
                if !self.eat_close(close)? {
                    return Err(self.expected(format!("`,` or `{spelled}`")));
                }
                break;
            }
        }
        Ok(items)
    }

    /// Consumes `close` if it is next. `>=` and `||` are one token each, but
    /// their first character can close a list, as in `let x: Vec<i64>= []` and
    /// `|a||b| a + b`.
    fn eat_close(&mut self, close: &Token) -> Result<bool> {
        let rest = match (close, &self.current) {
            (Token::Gt, Token::GtEq) => Token::Eq,
            (Token::Pipe, Token::PipePipe) => Token::Pipe,
            _ => return self.eat(close),
        };
        let Span { start, end } = self.current_span;
        let middle = BytePos(start.0 + 1);
        self.previous_span = Span::new(start, middle);
        self.current_span = Span::new(middle, end);
        self.current = rest;
        Ok(true)
    }

    /// AST nodes store list lengths as u16, so a longer list is rejected here
    /// instead of wrapping.
    fn list_len(&self, len: usize, too_long: &'static str) -> Result<u16> {
        u16::try_from(len).map_err(|_| self.error(too_long))
    }

    fn push_exprs(&mut self, exprs: Vec<ExprId>, too_long: &'static str) -> Result<(u32, u16)> {
        let count = self.list_len(exprs.len(), too_long)?;
        let start = self.arena.start_expr_list();
        for expr in exprs {
            self.arena.push_expr_list(expr);
        }
        Ok((start, count))
    }

    fn push_params(
        &mut self,
        params: Vec<(StrId, Param)>,
        too_long: &'static str,
    ) -> Result<(u32, u16)> {
        let count = self.list_len(params.len(), too_long)?;
        let mut seen = HashSet::with_capacity(params.len());
        for (id, param) in &params {
            // `_` marks a parameter the body ignores, so it may repeat.
            if self.strings.get(*id) != Some("_") && !seen.insert(*id) {
                return Err(self.error_at(param.name, "duplicate parameter name"));
            }
        }
        let start = self.arena.start_param_list();
        for ((id, param), index) in params.into_iter().zip(start..) {
            self.arena.push_param_list(id);
            self.surface.add_param(index, param);
        }
        Ok((start, count))
    }

    /// A name, or the error that `wanted` was expected.
    fn name(&mut self, wanted: &str) -> Result<Name> {
        let Token::Identifier(text) = self.current else {
            return Err(self.expected(wanted));
        };
        self.advance()?;
        Ok(Name {
            id: self.strings.intern(text),
            span: self.previous_span,
        })
    }

    // Statements

    /// Runs `parse` under the context that `change` makes, then restores it.
    fn within<T>(
        &mut self,
        change: impl FnOnce(&mut Context),
        parse: impl FnOnce(&mut Self) -> Result<T>,
    ) -> Result<T> {
        let outer = self.context;
        change(&mut self.context);
        let result = parse(self);
        self.context = outer;
        result
    }

    /// Statements up to and including `close`, which ends a block or the
    /// program.
    fn contents(&mut self, close: &Token) -> Result<Block> {
        let mut stmts = Vec::new();
        let mut value = None;
        loop {
            while self.eat(&Token::Semicolon)? {}
            // Advancing past the end of the program finds the end again.
            if self.eat(close)? {
                break;
            }
            if self.check(&Token::Eof) {
                return Err(self.expected("`}`"));
            }
            match self.statement(close)? {
                StatementOrValue::Statement(stmt) => stmts.push(stmt),
                StatementOrValue::Value(expr) => {
                    value = Some(expr);
                    self.advance()?;
                    break;
                }
            }
        }
        let stmts_start = self.arena.start_stmt_list();
        let stmts_count = u32::try_from(stmts.len())
            .map_err(|_| self.error("a block holds at most 4294967295 statements"))?;
        for stmt in stmts {
            self.arena.push_stmt_list(stmt);
        }
        Ok(Block {
            stmts_start,
            stmts_count,
            value,
        })
    }

    /// One statement, or the last expression when `close` comes after it.
    fn statement(&mut self, close: &Token) -> Result<StatementOrValue> {
        let start = self.here();
        let stmt = match &self.current {
            Token::Let => self.let_statement()?,
            Token::Fn => self.fn_item()?,
            Token::Struct => self.declaration(Self::struct_decl)?,
            Token::Enum => self.declaration(Self::enum_decl)?,
            Token::Effect => self.declaration(|parser| parser.effect_decl(false))?,
            Token::Identifier("host") if self.peek()? == Token::Effect => {
                self.declaration(|parser| {
                    parser.advance()?;
                    parser.effect_decl(true)
                })?
            }
            _ => {
                let (expr, ends_in_block) = self.statement_expr()?;
                if self.check(close) {
                    return Ok(StatementOrValue::Value(expr));
                }
                let ended = self.eat(&Token::Semicolon)?;
                if !ended && !ends_in_block {
                    return Err(match close {
                        Token::RBrace if self.check(&Token::Colon) => self.error(
                            "expected `;` or `}`, found `:`, a struct literal is written `Point { x: 1 }`",
                        ),
                        Token::RBrace => self.expected("`;` or `}`"),
                        _ => self.expected("`;`"),
                    });
                }
                self.add_stmt(start, Stmt::Expr(expr), StmtDetail::None)
            }
        };
        Ok(StatementOrValue::Statement(stmt))
    }

    fn let_statement(&mut self) -> Result<StmtId> {
        let start = self.here();
        self.expect(&Token::Let, "let")?;
        let mutable = self.eat(&Token::Mut)?;
        if matches!(
            self.current,
            Token::LParen | Token::LBracket | Token::LBrace
        ) {
            return Err(self.error("a `let` binds one name, take the value apart with `match`"));
        }
        let name = self.name("a name")?;
        let ty = self.optional_type()?;
        if !self.check(&Token::Eq) {
            return Err(self.expected("`=`, because `let` needs an initial value"));
        }
        self.advance()?;
        let init = self.expression()?;
        self.expect(&Token::Semicolon, ";")?;
        Ok(self.add_stmt(
            start,
            Stmt::Let {
                name: name.id,
                init,
            },
            StmtDetail::Let(Binding {
                name: name.span,
                mutable,
                ty,
            }),
        ))
    }

    fn declaration(
        &mut self,
        parse: impl FnOnce(&mut Self) -> Result<Declaration>,
    ) -> Result<StmtId> {
        let start = self.here();
        if !self.context.top_level {
            return Err(self.error("a declaration is allowed only at the top level"));
        }
        let declaration = parse(self)?;
        Ok(self.add_stmt(
            start,
            Stmt::Declaration,
            StmtDetail::Declaration(declaration),
        ))
    }
}

fn too_deep() -> String {
    format!("a program cannot be nested deeper than {MAX_NESTING} levels")
}
