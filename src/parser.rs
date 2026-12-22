//! JavaScript parser

use std::borrow::Cow;
use std::collections::HashSet;

use crate::ast::{
    AstArena, BinaryOp, Expr, ExprId, MatchArm, Pattern, PatternId, Stmt, StmtId, UnaryOp,
};
use crate::error::{JSError, Result};
use crate::lexer::{INT_OUT_OF_RANGE, Lexer, Token};
use crate::span::{LineCol, Span};
use crate::string_pool::{StrId, StringPool};

pub struct Parser<'a> {
    lexer: Lexer<'a>,
    current: Token<'a>,
    current_span: Span,
    /// The span of the last consumed token.
    previous_span: Span,
    arena: AstArena,
    strings: StringPool,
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
            arena,
            strings,
        })
    }

    fn advance(&mut self) -> Result<Token<'a>> {
        let (next, span) = self.lexer.next_token()?;
        self.previous_span = std::mem::replace(&mut self.current_span, span);
        Ok(std::mem::replace(&mut self.current, next))
    }

    fn error_at(&self, span: Span, message: impl Into<Cow<'static, str>>) -> JSError {
        JSError::syntax(message, LineCol::of(self.lexer.source(), span.start))
    }

    /// An error that points at the next token.
    fn error(&self, message: impl Into<Cow<'static, str>>) -> JSError {
        self.error_at(self.current_span, message)
    }

    /// An error that points at the token `advance` just returned.
    fn error_at_previous(&self, message: impl Into<Cow<'static, str>>) -> JSError {
        self.error_at(self.previous_span, message)
    }

    fn check(&self, token: &Token) -> bool {
        std::mem::discriminant(&self.current) == std::mem::discriminant(token)
    }

    fn consume(&mut self, expected: Token) -> Result<()> {
        if !self.check(&expected) {
            return Err(self.error("Unexpected token"));
        }
        self.advance()?;
        Ok(())
    }

    /// AST nodes store list lengths as u16, so a longer list is rejected here
    /// instead of wrapping.
    fn list_len(&self, len: usize, too_long: &'static str) -> Result<u16> {
        u16::try_from(len)
            .map_err(|_| self.error(too_long))
    }

    fn push_params(&mut self, params: &[StrId], too_long: &'static str) -> Result<(u32, u16)> {
        let count = self.list_len(params.len(), too_long)?;
        let mut seen = HashSet::with_capacity(params.len());
        // `_` marks a parameter the body ignores, so it may repeat.
        let repeats = params
            .iter()
            .filter(|name| self.strings.get(**name) != Some("_"))
            .any(|name| !seen.insert(*name));
        if repeats {
            return Err(self.error("duplicate parameter name"));
        }
        let start = self.arena.start_param_list();
        for name in params {
            self.arena.push_param_list(*name);
        }
        Ok((start, count))
    }

    pub fn parse_program(mut self) -> Result<(AstArena, StringPool)> {
        // Collect all root statements first, then push them to stmt_lists
        // This is needed because nested blocks also use stmt_lists during parsing
        let mut root_stmts = Vec::new();
        while !self.check(&Token::Eof) {
            let stmt = self.parse_statement()?;
            root_stmts.push(stmt);
        }
        let start = self.arena.start_stmt_list();
        for stmt in &root_stmts {
            self.arena.push_stmt_list(*stmt);
        }
        self.arena.root_start = start;
        self.arena.root_count = root_stmts.len() as u32;
        Ok((self.arena, self.strings))
    }

    fn parse_statement(&mut self) -> Result<StmtId> {
        match &self.current {
            Token::Let => self.parse_let(),
            Token::Const => self.parse_const(),
            Token::If => self.parse_if(),
            Token::While => self.parse_while(),
            Token::For => self.parse_for(),
            Token::Function => self.parse_function_decl(),
            Token::Return => self.parse_return(),
            Token::Break => {
                self.advance()?;
                if self.check(&Token::Semicolon) {
                    self.advance()?;
                }
                Ok(self.arena.alloc_stmt(Stmt::Break))
            }
            Token::Continue => {
                self.advance()?;
                if self.check(&Token::Semicolon) {
                    self.advance()?;
                }
                Ok(self.arena.alloc_stmt(Stmt::Continue))
            }
            // Exceptions are not part of the language: expected failures are
            // values ({ok}/{err} + match), recoverable ones are effects
            // (perform/handle), and faults kill the fiber (observed at Join).
            Token::Throw => Err(self.error("'throw' is not supported — return an {err: ...} value or perform an effect")),
            Token::Try => Err(self.error("'try' is not supported — use 'handle { ... } with { ... }' for recoverable errors")),
            Token::LBrace => self.parse_block(),
            Token::Semicolon => {
                self.advance()?;
                Ok(self.arena.alloc_stmt(Stmt::Empty))
            }
            _ => {
                let expr = self.parse_expression()?;
                if self.check(&Token::Semicolon) {
                    self.advance()?;
                }
                Ok(self.arena.alloc_stmt(Stmt::Expr(expr)))
            }
        }
    }

    fn parse_let(&mut self) -> Result<StmtId> {
        self.consume(Token::Let)?;
        let name = match self.advance()? {
            Token::Identifier(s) => self.strings.intern(s),
            _ => {
                return Err(self.error_at_previous("Expected identifier"));
            }
        };
        if !self.check(&Token::Eq) {
            return Err(self.error("'let' needs an initializer"));
        }
        self.advance()?;
        let init = self.parse_expression()?;
        if self.check(&Token::Semicolon) {
            self.advance()?;
        }
        Ok(self.arena.alloc_stmt(Stmt::Let { name, init }))
    }

    fn parse_const(&mut self) -> Result<StmtId> {
        self.consume(Token::Const)?;
        let name = match self.advance()? {
            Token::Identifier(s) => self.strings.intern(s),
            _ => {
                return Err(self.error_at_previous("Expected identifier"));
            }
        };
        self.consume(Token::Eq)?;
        let init = self.parse_expression()?;
        if self.check(&Token::Semicolon) {
            self.advance()?;
        }
        Ok(self.arena.alloc_stmt(Stmt::Const { name, init }))
    }

    fn parse_if(&mut self) -> Result<StmtId> {
        self.consume(Token::If)?;
        self.consume(Token::LParen)?;
        let test = self.parse_expression()?;
        self.consume(Token::RParen)?;
        let consequent = self.parse_statement()?;
        let alternate = if self.check(&Token::Else) {
            self.advance()?;
            self.parse_statement()?
        } else {
            StmtId::NONE
        };
        Ok(self.arena.alloc_stmt(Stmt::If {
            test,
            consequent,
            alternate,
        }))
    }

    fn parse_while(&mut self) -> Result<StmtId> {
        self.consume(Token::While)?;
        self.consume(Token::LParen)?;
        let test = self.parse_expression()?;
        self.consume(Token::RParen)?;
        let body = self.parse_statement()?;
        Ok(self.arena.alloc_stmt(Stmt::While { test, body }))
    }

    fn parse_for(&mut self) -> Result<StmtId> {
        self.consume(Token::For)?;
        self.consume(Token::LParen)?;

        let init = if self.check(&Token::Semicolon) {
            self.advance()?;
            StmtId::NONE
        } else if self.check(&Token::Let) {
            let stmt = self.parse_let()?;
            stmt
        } else {
            let expr = self.parse_expression()?;
            if self.check(&Token::Semicolon) {
                self.advance()?;
            }
            self.arena.alloc_stmt(Stmt::Expr(expr))
        };

        let test = if self.check(&Token::Semicolon) {
            self.advance()?;
            ExprId::NONE
        } else {
            let e = self.parse_expression()?;
            self.consume(Token::Semicolon)?;
            e
        };

        let update = if self.check(&Token::RParen) {
            ExprId::NONE
        } else {
            self.parse_expression()?
        };
        self.consume(Token::RParen)?;

        let body = self.parse_statement()?;
        Ok(self.arena.alloc_stmt(Stmt::For {
            init,
            test,
            update,
            body,
        }))
    }

    fn parse_function_decl(&mut self) -> Result<StmtId> {
        self.consume(Token::Function)?;
        let name = match self.advance()? {
            Token::Identifier(s) => self.strings.intern(s),
            _ => {
                return Err(self.error_at_previous("Expected function name"));
            }
        };
        let (params_start, params_count, body) = self.parse_function_params_body()?;
        Ok(self.arena.alloc_stmt(Stmt::Function {
            name,
            params_start,
            params_count,
            body,
        }))
    }

    fn parse_function_params_body(&mut self) -> Result<(u32, u16, StmtId)> {
        self.consume(Token::LParen)?;
        let mut params = Vec::new();
        if !self.check(&Token::RParen) {
            loop {
                match self.advance()? {
                    Token::Identifier(s) => params.push(self.strings.intern(s)),
                    _ => {
                        return Err(self.error_at_previous("Expected parameter name"));
                    }
                }
                if !self.check(&Token::Comma) {
                    break;
                }
                self.advance()?;
            }
        }
        self.consume(Token::RParen)?;
        let (params_start, params_count) =
            self.push_params(&params, "a function takes at most 65535 parameters")?;
        let body = self.parse_block()?;
        Ok((params_start, params_count, body))
    }

    fn parse_return(&mut self) -> Result<StmtId> {
        self.consume(Token::Return)?;
        if self.check(&Token::Semicolon) || self.check(&Token::RBrace) || self.check(&Token::Eof) {
            if self.check(&Token::Semicolon) {
                self.advance()?;
            }
            return Ok(self.arena.alloc_stmt(Stmt::Return(ExprId::NONE)));
        }
        let expr = self.parse_expression()?;
        if self.check(&Token::Semicolon) {
            self.advance()?;
        }
        Ok(self.arena.alloc_stmt(Stmt::Return(expr)))
    }

    fn parse_block(&mut self) -> Result<StmtId> {
        self.consume(Token::LBrace)?;
        // Collect statements first (nested blocks may also push to stmt_lists)
        let mut block_stmts = Vec::new();
        while !self.check(&Token::RBrace) {
            let stmt = self.parse_statement()?;
            block_stmts.push(stmt);
        }
        self.consume(Token::RBrace)?;
        let start = self.arena.start_stmt_list();
        for stmt in &block_stmts {
            self.arena.push_stmt_list(*stmt);
        }
        Ok(self.arena.alloc_stmt(Stmt::Block {
            stmts_start: start,
            stmts_count: block_stmts.len() as u32,
        }))
    }

    /// Parse a block expression: { stmts; final_expr }
    /// Like Rust: last expression without semicolon is the value
    fn parse_block_expr(&mut self) -> Result<ExprId> {
        self.consume(Token::LBrace)?;

        let mut stmts = Vec::new();
        let mut final_expr = ExprId::NONE;

        while !self.check(&Token::RBrace) {
            let is_stmt_keyword = matches!(
                &self.current,
                Token::Let
                    | Token::Const
                    | Token::If
                    | Token::While
                    | Token::For
                    | Token::Function
                    | Token::Return
                    | Token::Break
                    | Token::Continue
                    | Token::Throw
                    | Token::Try
            );

            if is_stmt_keyword {
                let stmt = self.parse_statement()?;
                stmts.push(stmt);
            } else {
                let expr = self.parse_expression()?;

                if self.check(&Token::Semicolon) {
                    self.advance()?;
                    let stmt = self.arena.alloc_stmt(Stmt::Expr(expr));
                    stmts.push(stmt);
                } else if self.check(&Token::RBrace) {
                    final_expr = expr;
                } else {
                    let stmt = self.arena.alloc_stmt(Stmt::Expr(expr));
                    stmts.push(stmt);
                }
            }
        }

        self.consume(Token::RBrace)?;

        let stmts_start = self.arena.start_stmt_list();
        for stmt in &stmts {
            self.arena.push_stmt_list(*stmt);
        }

        Ok(self.arena.alloc_expr(Expr::Block {
            stmts_start,
            stmts_count: stmts.len() as u32,
            final_expr,
        }))
    }

    fn parse_expression(&mut self) -> Result<ExprId> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<ExprId> {
        let left = self.parse_ternary()?;

        if self.check(&Token::Eq) {
            self.advance()?;
            let right = self.parse_assignment()?;
            return Ok(self.arena.alloc_expr(Expr::Assign {
                target: left,
                value: right,
            }));
        }

        Ok(left)
    }

    fn parse_ternary(&mut self) -> Result<ExprId> {
        let test = self.parse_or()?;

        if self.check(&Token::Question) {
            self.advance()?;
            let consequent = self.parse_assignment()?;
            self.consume(Token::Colon)?;
            let alternate = self.parse_assignment()?;
            return Ok(self.arena.alloc_expr(Expr::Conditional {
                test,
                consequent,
                alternate,
            }));
        }

        Ok(test)
    }

    fn parse_or(&mut self) -> Result<ExprId> {
        let mut left = self.parse_and()?;
        while self.check(&Token::PipePipe) {
            self.advance()?;
            let right = self.parse_and()?;
            left = self.arena.alloc_expr(Expr::Binary {
                op: BinaryOp::Or,
                left,
                right,
            });
        }
        Ok(left)
    }

    fn parse_and(&mut self) -> Result<ExprId> {
        let mut left = self.parse_equality()?;
        while self.check(&Token::AmpAmp) {
            self.advance()?;
            let right = self.parse_equality()?;
            left = self.arena.alloc_expr(Expr::Binary {
                op: BinaryOp::And,
                left,
                right,
            });
        }
        Ok(left)
    }

    fn parse_equality(&mut self) -> Result<ExprId> {
        let mut left = self.parse_comparison()?;
        loop {
            let op = match &self.current {
                Token::EqEq => BinaryOp::Eq,
                Token::BangEq => BinaryOp::Ne,
                _ => break,
            };
            self.advance()?;
            let right = self.parse_comparison()?;
            left = self.arena.alloc_expr(Expr::Binary { op, left, right });
        }
        Ok(left)
    }

    fn parse_comparison(&mut self) -> Result<ExprId> {
        let mut left = self.parse_additive()?;
        loop {
            let op = match &self.current {
                Token::Lt => BinaryOp::Lt,
                Token::LtEq => BinaryOp::Le,
                Token::Gt => BinaryOp::Gt,
                Token::GtEq => BinaryOp::Ge,
                _ => break,
            };
            self.advance()?;
            let right = self.parse_additive()?;
            left = self.arena.alloc_expr(Expr::Binary { op, left, right });
        }
        Ok(left)
    }

    fn parse_additive(&mut self) -> Result<ExprId> {
        let mut left = self.parse_multiplicative()?;
        loop {
            let op = match &self.current {
                Token::Plus => BinaryOp::Add,
                Token::Minus => BinaryOp::Sub,
                _ => break,
            };
            self.advance()?;
            let right = self.parse_multiplicative()?;
            left = self.arena.alloc_expr(Expr::Binary { op, left, right });
        }
        Ok(left)
    }

    fn parse_multiplicative(&mut self) -> Result<ExprId> {
        let mut left = self.parse_cast()?;
        loop {
            let op = match &self.current {
                Token::Star => BinaryOp::Mul,
                Token::Slash => BinaryOp::Div,
                Token::Percent => BinaryOp::Mod,
                Token::StarStar => BinaryOp::Pow,
                _ => break,
            };
            self.advance()?;
            let right = self.parse_cast()?;
            left = self.arena.alloc_expr(Expr::Binary { op, left, right });
        }
        Ok(left)
    }

    fn parse_cast(&mut self) -> Result<ExprId> {
        let mut operand = self.parse_unary()?;
        while self.check(&Token::As) {
            self.advance()?;
            let op = match self.advance()? {
                Token::Identifier("i64") => UnaryOp::ToI64,
                Token::Identifier("f64") => UnaryOp::ToF64,
                _ => {
                    return Err(self.error_at_previous("'as' casts to i64 or f64"));
                }
            };
            operand = self.arena.alloc_expr(Expr::Unary { op, operand });
        }
        Ok(operand)
    }

    fn parse_unary(&mut self) -> Result<ExprId> {
        let op = match &self.current {
            Token::Minus => UnaryOp::Neg,
            Token::Bang => UnaryOp::Not,
            Token::Plus => {
                return Err(self.error("unary '+' is not supported"));
            }
            Token::PlusPlus | Token::MinusMinus => {
                let is_inc = self.check(&Token::PlusPlus);
                self.advance()?;
                let operand = self.parse_unary()?;
                return self.update(operand, true, is_inc);
            }
            _ => return self.parse_postfix(),
        };
        self.advance()?;
        if op == UnaryOp::Neg && self.check(&Token::I64MinMagnitude) {
            self.advance()?;
            let min = self.arena.alloc_expr(Expr::Int(i64::MIN));
            return self.parse_call_suffix(min);
        }
        let operand = self.parse_unary()?;
        Ok(self.arena.alloc_expr(Expr::Unary { op, operand }))
    }

    fn parse_postfix(&mut self) -> Result<ExprId> {
        let mut expr = self.parse_call()?;
        while matches!(self.current, Token::PlusPlus | Token::MinusMinus) {
            let is_inc = self.check(&Token::PlusPlus);
            self.advance()?;
            expr = self.update(expr, false, is_inc)?;
        }
        Ok(expr)
    }

    fn update(&mut self, operand: ExprId, is_pre: bool, is_inc: bool) -> Result<ExprId> {
        let Some(Expr::Identifier(name)) = self.arena.get_expr(operand) else {
            return Err(self.error("'++' and '--' only update a variable"));
        };
        Ok(self.arena.alloc_expr(Expr::Update {
            name,
            is_pre,
            is_inc,
        }))
    }

    fn parse_call(&mut self) -> Result<ExprId> {
        let callee = self.parse_primary()?;
        self.parse_call_suffix(callee)
    }

    fn parse_call_suffix(&mut self, mut expr: ExprId) -> Result<ExprId> {
        loop {
            match &self.current {
                Token::LParen => {
                    self.advance()?;
                    // Collect args in temp vec to avoid nested calls corrupting expr_lists
                    let mut args = Vec::new();
                    if !self.check(&Token::RParen) {
                        loop {
                            let arg = self.parse_expression()?;
                            args.push(arg);
                            if !self.check(&Token::Comma) {
                                break;
                            }
                            self.advance()?;
                        }
                    }
                    self.consume(Token::RParen)?;
                    let args_start = self.arena.start_expr_list();
                    let args_count =
                        self.list_len(args.len(), "a call passes at most 65535 arguments")?;
                    for arg in args {
                        self.arena.push_expr_list(arg);
                    }
                    expr = self.arena.alloc_expr(Expr::Call {
                        callee: expr,
                        args_start,
                        args_count,
                    });
                }
                Token::Dot => {
                    self.advance()?;
                    let property = match self.advance()? {
                        Token::Identifier(s) => self.strings.intern(s),
                        _ => {
                            return Err(self.error_at_previous("Expected property name"));
                        }
                    };
                    expr = self.arena.alloc_expr(Expr::Member {
                        object: expr,
                        property,
                    });
                }
                Token::LBracket => {
                    self.advance()?;
                    let index = self.parse_expression()?;
                    self.consume(Token::RBracket)?;
                    expr = self.arena.alloc_expr(Expr::Index {
                        object: expr,
                        index,
                    });
                }
                _ => break,
            }
        }

        Ok(expr)
    }

    fn parse_primary(&mut self) -> Result<ExprId> {
        match self.advance()? {
            Token::True => Ok(self.arena.alloc_expr(Expr::Bool(true))),
            Token::False => Ok(self.arena.alloc_expr(Expr::Bool(false))),
            Token::Int(n) => Ok(self.arena.alloc_expr(Expr::Int(n))),
            Token::Float(f) => Ok(self.arena.alloc_expr(Expr::Float(f))),
            Token::I64MinMagnitude => Err(self.error_at_previous(INT_OUT_OF_RANGE)),
            Token::String(s) => {
                let str_id = self.strings.intern(s);
                Ok(self.arena.alloc_expr(Expr::String(str_id)))
            }
            Token::Identifier(s) => {
                if s == "_" {
                    return Err(self.error_at_previous("`_` cannot be read; it marks a binding nothing uses"));
                }
                let str_id = self.strings.intern(s);
                if self.check(&Token::ColonColon) {
                    return self.parse_path(str_id);
                }
                if s == "Math" && self.check(&Token::Dot) {
                    return Err(self.error("a builtin is a path, as in `Math::floor`"));
                }
                Ok(self.arena.alloc_expr(Expr::Identifier(str_id)))
            }
            Token::LParen => {
                // Could be: (expr) or (params) => body
                // Try to parse as arrow function params first
                self.try_parse_arrow_or_paren()
            }
            Token::LBracket => {
                // Collect elements in temp vec to avoid nested exprs corrupting expr_lists
                let mut elems = Vec::new();
                if !self.check(&Token::RBracket) {
                    loop {
                        let elem = self.parse_expression()?;
                        elems.push(elem);
                        if !self.check(&Token::Comma) {
                            break;
                        }
                        self.advance()?;
                    }
                }
                self.consume(Token::RBracket)?;
                let elems_start = self.arena.start_expr_list();
                let elems_count =
                    self.list_len(elems.len(), "an array literal holds at most 65535 elements")?;
                for elem in elems {
                    self.arena.push_expr_list(elem);
                }
                Ok(self.arena.alloc_expr(Expr::Array {
                    elems_start,
                    elems_count,
                }))
            }
            Token::LBrace => {
                // Collect props in temp vec to avoid nested exprs corrupting prop_lists
                let mut props = Vec::new();
                if !self.check(&Token::RBrace) {
                    loop {
                        let key = match self.advance()? {
                            Token::Identifier(s) => self.strings.intern(s),
                            Token::String(s) => self.strings.intern(s),
                            _ => {
                                return Err(self.error_at_previous("Expected property name"));
                            }
                        };
                        self.consume(Token::Colon)?;
                        let value = self.parse_expression()?;
                        props.push((key, value));
                        if !self.check(&Token::Comma) {
                            break;
                        }
                        self.advance()?;
                    }
                }
                self.consume(Token::RBrace)?;
                let props_start = self.arena.start_prop_list();
                let props_count =
                    self.list_len(props.len(), "an object literal holds at most 65535 fields")?;
                for (key, value) in props {
                    self.arena.push_prop_list(key, value);
                }
                Ok(self.arena.alloc_expr(Expr::Object {
                    props_start,
                    props_count,
                }))
            }
            Token::Function => {
                let name = if let Token::Identifier(s) = &self.current {
                    let n = self.strings.intern(s);
                    self.advance()?;
                    n
                } else {
                    StrId::EMPTY
                };
                let (params_start, params_count, body) = self.parse_function_params_body()?;
                Ok(self.arena.alloc_expr(Expr::Function {
                    name,
                    params_start,
                    params_count,
                    body,
                }))
            }
            Token::Match => self.parse_match_expr(),
            Token::Perform => self.parse_perform_expr(),
            Token::Handler => self.parse_handler_expr(),
            Token::Handle => self.parse_handle_expr(),
            Token::Do => self.parse_block_expr(),
            _ => Err(self.error_at_previous("Unexpected token")),
        }
    }

    /// The rest of a path, from the `::` after its first name.
    fn parse_path(&mut self, scope: StrId) -> Result<ExprId> {
        self.consume(Token::ColonColon)?;
        let Token::Identifier(name) = &self.current else {
            return Err(self.error("expected a name after `::`"));
        };
        let name = self.strings.intern(name);
        self.advance()?;
        if self.check(&Token::ColonColon) {
            return Err(self.error("a path has two names, as in `Math::floor`"));
        }
        Ok(self.arena.alloc_expr(Expr::Path { scope, name }))
    }

    // Arrow function or parenthesized expression

    /// Parse either (expr) or (params) => body
    /// Called after consuming '('
    fn try_parse_arrow_or_paren(&mut self) -> Result<ExprId> {
        // Case 1: `() => body` is an arrow with no params, and a bare `()` is unit.
        if self.check(&Token::RParen) {
            self.advance()?;
            if self.check(&Token::Arrow) {
                self.advance()?;
                return self.parse_arrow_body(0, 0);
            }
            return Ok(self.arena.alloc_expr(Expr::Unit));
        }

        // An arrow's parameter list is only known once `=>` follows the `)`,
        // so scan ahead and rewind to parse a parenthesized expression.
        let rewind = (self.lexer.clone(), self.current.clone(), self.current_span);
        if let Some(params) = self.scan_arrow_params()? {
            let (params_start, params_count) =
                self.push_params(&params, "a function takes at most 65535 parameters")?;
            return self.parse_arrow_body(params_start, params_count);
        }
        (self.lexer, self.current, self.current_span) = rewind;
        let first = self.parse_expression()?;
        if !self.check(&Token::Comma) {
            self.consume(Token::RParen)?;
            return Ok(first);
        }
        let mut elems = vec![first];
        while self.check(&Token::Comma) {
            self.advance()?;
            if self.check(&Token::RParen) {
                break;
            }
            elems.push(self.parse_expression()?);
        }
        self.consume(Token::RParen)?;
        let elems_count = self.list_len(elems.len(), "a tuple holds at most 65535 elements")?;
        let elems_start = self.arena.start_expr_list();
        for elem in elems {
            self.arena.push_expr_list(elem);
        }
        Ok(self.arena.alloc_expr(Expr::Tuple {
            elems_start,
            elems_count,
        }))
    }

    /// Consumes `a, b) =>` and returns the names, or None at the first
    /// token that rules out an arrow parameter list.
    fn scan_arrow_params(&mut self) -> Result<Option<Vec<StrId>>> {
        let mut params = Vec::new();
        loop {
            let Token::Identifier(name) = &self.current else {
                return Ok(None);
            };
            params.push(self.strings.intern(name));
            self.advance()?;
            if self.check(&Token::Comma) {
                self.advance()?;
            } else if self.check(&Token::RParen) {
                break;
            } else {
                return Ok(None);
            }
        }
        self.advance()?;
        if !self.check(&Token::Arrow) {
            return Ok(None);
        }
        self.advance()?;
        Ok(Some(params))
    }

    /// Parse arrow function body (expression or block)
    fn parse_arrow_body(&mut self, params_start: u32, params_count: u16) -> Result<ExprId> {
        if self.check(&Token::LBrace) {
            let body = self.parse_block()?;
            Ok(self.arena.alloc_expr(Expr::Arrow {
                params_start,
                params_count,
                body: ExprId(body.0),
                is_block: true,
            }))
        } else {
            let body = self.parse_expression()?;
            Ok(self.arena.alloc_expr(Expr::Arrow {
                params_start,
                params_count,
                body,
                is_block: false,
            }))
        }
    }

    /// Parse: match (scrutinee) { pattern => expr, ... }
    fn parse_match_expr(&mut self) -> Result<ExprId> {
        self.consume(Token::LParen)?;
        let scrutinee = self.parse_expression()?;
        self.consume(Token::RParen)?;
        self.consume(Token::LBrace)?;

        // Arm bodies can hold nested matches that push their own arms, so the
        // outer arms are collected first to keep their list contiguous.
        let mut arms = Vec::new();
        while !self.check(&Token::RBrace) {
            arms.push(self.parse_match_arm()?);

            if self.check(&Token::Comma) {
                self.advance()?;
            }
        }

        self.consume(Token::RBrace)?;

        let arms_count = self.list_len(arms.len(), "a match holds at most 65535 arms")?;
        let arms_start = self.arena.start_arm_list();
        for arm in arms {
            self.arena.push_arm(arm);
        }

        Ok(self.arena.alloc_expr(Expr::Match {
            scrutinee,
            arms_start,
            arms_count,
        }))
    }

    /// Parse: pattern => expr, or pattern if guard => expr
    fn parse_match_arm(&mut self) -> Result<MatchArm> {
        let pattern = self.parse_pattern()?;
        let guard = if self.check(&Token::If) {
            self.advance()?;
            // `parse_expression` would read `x => body` as a lambda.
            Some(self.parse_ternary()?)
        } else {
            None
        };
        self.consume(Token::Arrow)?;
        let body = self.parse_expression()?;

        Ok(MatchArm {
            pattern,
            guard,
            body,
        })
    }

    /// Parse a pattern: _, literal, identifier, [patterns], {fields}
    fn parse_pattern(&mut self) -> Result<PatternId> {
        match &self.current {
            Token::Identifier(s) if *s == "_" => {
                self.advance()?;
                Ok(self.arena.alloc_pattern(Pattern::Wildcard))
            }

            Token::Identifier(s) => {
                let name = self.strings.intern(s);
                self.advance()?;
                Ok(self.arena.alloc_pattern(Pattern::Var(name)))
            }

            Token::LParen => {
                self.advance()?;
                if self.check(&Token::RParen) {
                    self.advance()?;
                    let expr_id = self.arena.alloc_expr(Expr::Unit);
                    return Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)));
                }
                let first = self.parse_pattern()?;
                if !self.check(&Token::Comma) {
                    self.consume(Token::RParen)?;
                    return Ok(first);
                }
                let mut elems = vec![first];
                while self.check(&Token::Comma) {
                    self.advance()?;
                    if self.check(&Token::RParen) {
                        break;
                    }
                    elems.push(self.parse_pattern()?);
                }
                self.consume(Token::RParen)?;
                let elems_count =
                    self.list_len(elems.len(), "a tuple pattern holds at most 65535 elements")?;
                let elems_start = self.arena.start_pattern_list();
                for elem in elems {
                    self.arena.push_pattern_list(elem);
                }
                Ok(self.arena.alloc_pattern(Pattern::Tuple {
                    elems_start,
                    elems_count,
                }))
            }
            Token::True => {
                self.advance()?;
                let expr_id = self.arena.alloc_expr(Expr::Bool(true));
                Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)))
            }
            Token::False => {
                self.advance()?;
                let expr_id = self.arena.alloc_expr(Expr::Bool(false));
                Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)))
            }
            Token::Int(n) => {
                let expr_id = self.arena.alloc_expr(Expr::Int(*n));
                self.advance()?;
                Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)))
            }
            Token::Float(f) => {
                let expr_id = self.arena.alloc_expr(Expr::Float(*f));
                self.advance()?;
                Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)))
            }
            Token::I64MinMagnitude => Err(self.error(INT_OUT_OF_RANGE)),
            Token::Minus => {
                self.advance()?;
                let literal = match self.current {
                    Token::Int(n) => Expr::Int(-n),
                    Token::Float(f) => Expr::Float(-f),
                    Token::I64MinMagnitude => Expr::Int(i64::MIN),
                    _ => return Err(self.error("expected a number after `-` in a pattern")),
                };
                self.advance()?;
                let expr_id = self.arena.alloc_expr(literal);
                Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)))
            }
            Token::String(s) => {
                let str_id = self.strings.intern(s);
                self.advance()?;
                let expr_id = self.arena.alloc_expr(Expr::String(str_id));
                Ok(self.arena.alloc_pattern(Pattern::Literal(expr_id)))
            }

            Token::LBracket => {
                self.advance()?;
                // Collect elements in temp vec to avoid nested patterns corrupting indices
                let mut elems = Vec::new();

                if !self.check(&Token::RBracket) {
                    loop {
                        let elem_pat = self.parse_pattern()?;
                        elems.push(elem_pat);
                        if !self.check(&Token::Comma) {
                            break;
                        }
                        self.advance()?;
                    }
                }
                self.consume(Token::RBracket)?;

                let elems_start = self.arena.start_pattern_list();
                let elems_count =
                    self.list_len(elems.len(), "an array pattern holds at most 65535 elements")?;
                for elem in elems {
                    self.arena.push_pattern_list(elem);
                }

                Ok(self.arena.alloc_pattern(Pattern::Array {
                    elems_start,
                    elems_count,
                }))
            }

            Token::LBrace => {
                self.advance()?;
                // Collect fields in temp vec to avoid nested patterns corrupting indices
                let mut fields = Vec::new();

                if !self.check(&Token::RBrace) {
                    loop {
                        let key = match &self.current {
                            Token::Identifier(s) => {
                                let k = self.strings.intern(s);
                                self.advance()?;
                                k
                            }
                            Token::String(s) => {
                                let k = self.strings.intern(s);
                                self.advance()?;
                                k
                            }
                            _ => {
                                return Err(self.error("Expected property name in object pattern"));
                            }
                        };

                        let pattern = if self.check(&Token::Colon) {
                            self.advance()?;
                            self.parse_pattern()?
                        } else {
                            self.arena.alloc_pattern(Pattern::Var(key))
                        };

                        fields.push((key, pattern));

                        if !self.check(&Token::Comma) {
                            break;
                        }
                        self.advance()?;
                    }
                }
                self.consume(Token::RBrace)?;

                let fields_start = self.arena.start_pattern_field_list();
                let fields_count =
                    self.list_len(fields.len(), "an object pattern holds at most 65535 fields")?;
                for (key, pattern) in fields {
                    self.arena.push_pattern_field(key, pattern);
                }

                Ok(self.arena.alloc_pattern(Pattern::Object {
                    fields_start,
                    fields_count,
                }))
            }

            _ => Err(self.error("Expected pattern")),
        }
    }

    /// Parse: perform EffectName!(args)
    fn parse_perform_expr(&mut self) -> Result<ExprId> {
        let effect = match &self.current {
            Token::Identifier(s) => {
                let id = self.strings.intern(s);
                self.advance()?;
                id
            }
            _ => {
                return Err(self.error("Expected effect name after 'perform'"));
            }
        };

        self.consume(Token::Bang)?;

        self.consume(Token::LParen)?;

        // Collect args in temp vec to avoid nested exprs corrupting expr_lists
        let mut args = Vec::new();
        if !self.check(&Token::RParen) {
            loop {
                let arg = self.parse_expression()?;
                args.push(arg);
                if !self.check(&Token::Comma) {
                    break;
                }
                self.advance()?;
            }
        }

        self.consume(Token::RParen)?;

        let args_start = self.arena.start_expr_list();
        let args_count = self.list_len(args.len(), "a perform passes at most 65535 arguments")?;
        for arg in args {
            self.arena.push_expr_list(arg);
        }

        Ok(self.arena.alloc_expr(Expr::Perform {
            effect,
            args_start,
            args_count,
        }))
    }

    fn parse_handler_expr(&mut self) -> Result<ExprId> {
        let (clauses_start, clauses_count, return_param, return_body) =
            self.parse_handler_clauses()?;
        Ok(self.arena.alloc_expr(Expr::Handler {
            clauses_start,
            clauses_count,
            return_param,
            return_body,
        }))
    }

    fn parse_handler_clauses(&mut self) -> Result<(u32, u16, StrId, ExprId)> {
        self.consume(Token::LBrace)?;

        // Clause bodies can hold nested handlers that push their own clauses,
        // so the outer clauses are collected first to keep their list contiguous.
        let mut clauses = Vec::new();
        let mut return_param = StrId::EMPTY;
        let mut return_body = ExprId::NONE;

        while !self.check(&Token::RBrace) {
            if self.check(&Token::Return) {
                self.advance()?;
                self.consume(Token::LParen)?;

                return_param = match &self.current {
                    Token::Identifier(s) => {
                        let id = self.strings.intern(s);
                        self.advance()?;
                        id
                    }
                    _ => {
                        return Err(self.error("Expected parameter name in return clause"));
                    }
                };

                self.consume(Token::RParen)?;
                self.consume(Token::ThinArrow)?;
                return_body = self.parse_expression()?;
            } else {
                let effect = match &self.current {
                    Token::Identifier(s) => {
                        let id = self.strings.intern(s);
                        self.advance()?;
                        id
                    }
                    _ => {
                        return Err(self.error("Expected effect name"));
                    }
                };

                self.consume(Token::Bang)?;

                self.consume(Token::LParen)?;

                let mut params = Vec::new();

                if !self.check(&Token::RParen) {
                    loop {
                        let param = match &self.current {
                            Token::Identifier(s) => {
                                let id = self.strings.intern(s);
                                self.advance()?;
                                id
                            }
                            _ => {
                                return Err(self.error("Expected parameter name"));
                            }
                        };
                        params.push(param);
                        if !self.check(&Token::Comma) {
                            break;
                        }
                        self.advance()?;
                    }
                }

                self.consume(Token::RParen)?;
                let (params_start, params_count) =
                    self.push_params(&params, "an effect clause takes at most 65535 parameters")?;
                self.consume(Token::ThinArrow)?;

                let clause_body = if self.check(&Token::LBrace) {
                    self.parse_block_expr()?
                } else {
                    self.parse_expression()?
                };

                clauses.push((effect, params_start, params_count, clause_body));
            }

            if self.check(&Token::Comma) {
                self.advance()?;
            }
        }

        self.consume(Token::RBrace)?;

        let clauses_count =
            self.list_len(clauses.len(), "a handler holds at most 65535 clauses")?;
        let clauses_start = self.arena.start_effect_clause_list();
        for (effect, params_start, params_count, clause_body) in clauses {
            self.arena
                .push_effect_clause(effect, params_start, params_count, clause_body);
        }

        Ok((clauses_start, clauses_count, return_param, return_body))
    }

    /// Parse: handle { body } with { effect_clauses }
    fn parse_handle_expr(&mut self) -> Result<ExprId> {
        let body = self.parse_block_expr()?;

        self.consume(Token::With)?;

        if self.check(&Token::LBrace) {
            let (clauses_start, clauses_count, return_param, return_body) =
                self.parse_handler_clauses()?;
            Ok(self.arena.alloc_expr(Expr::Handle {
                body,
                clauses_start,
                clauses_count,
                return_param,
                return_body,
            }))
        } else {
            // Use parse_call to avoid consuming binary operators like ==
            let handler = self.parse_call()?;
            Ok(self.arena.alloc_expr(Expr::HandleWith { body, handler }))
        }
    }
}
