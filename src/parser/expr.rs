//! Expressions, from assignment down to literals.

use super::{Context, Parser};
use crate::ast::{BinaryOp, Expr, ExprId, MatchArm, UnaryOp};
use crate::error::Result;
use crate::lexer::{INT_OUT_OF_RANGE, Token};
use crate::string_pool::StrId;
use crate::surface::{ExprDetail, Name, Param};

pub(super) const CLOSURE_HINT: &str = "a function without a name is a closure, written `|x| x + 1`";
pub(super) const PATH_HINT: &str = "a path has two names, as in `Math::floor`";

/// How tightly a binary operator binds. A higher level binds tighter.
type Level = u8;
const LOOSEST: Level = 0;

fn binary_op(token: &Token) -> Option<(BinaryOp, Level)> {
    Some(match token {
        Token::PipePipe => (BinaryOp::Or, 0),
        Token::AmpAmp => (BinaryOp::And, 1),
        Token::EqEq => (BinaryOp::Eq, 2),
        Token::BangEq => (BinaryOp::Ne, 2),
        Token::Lt => (BinaryOp::Lt, 3),
        Token::LtEq => (BinaryOp::Le, 3),
        Token::Gt => (BinaryOp::Gt, 3),
        Token::GtEq => (BinaryOp::Ge, 3),
        Token::Plus => (BinaryOp::Add, 4),
        Token::Minus => (BinaryOp::Sub, 4),
        Token::Star => (BinaryOp::Mul, 5),
        Token::Slash => (BinaryOp::Div, 5),
        Token::Percent => (BinaryOp::Mod, 5),
        _ => return None,
    })
}

/// Whether `return` takes what starts with `token` as its operand.
fn starts_expression(token: &Token) -> bool {
    matches!(
        token,
        Token::True
            | Token::False
            | Token::Int(_)
            | Token::I64MinMagnitude
            | Token::Float(_)
            | Token::String(_)
            | Token::Identifier(_)
            | Token::LParen
            | Token::LBracket
            | Token::LBrace
            | Token::Pipe
            | Token::PipePipe
            | Token::Minus
            | Token::Bang
            | Token::If
            | Token::Match
            | Token::While
            | Token::For
            | Token::Handle
            | Token::Handler
            | Token::Perform
            | Token::Return
            | Token::Break
            | Token::Continue
    )
}

struct Clauses {
    start: u32,
    count: u16,
    return_param: Option<Name>,
    return_body: ExprId,
}

impl Clauses {
    /// The parameter as the tree stores it.
    fn param_id(&self) -> StrId {
        self.return_param.map_or(StrId::EMPTY, |name| name.id)
    }

    fn detail(&self) -> ExprDetail {
        self.return_param
            .map_or(ExprDetail::None, |name| ExprDetail::Name(name.span))
    }
}

impl Parser<'_> {
    pub(super) fn expression(&mut self) -> Result<ExprId> {
        let target = self.binary(LOOSEST)?;
        self.assignment(target)
    }

    /// An expression at the start of a statement, a match arm or a handler
    /// clause, and whether its closing brace ends that. As in Rust,
    /// `if a { b } -1` is two statements there, but a dot goes on.
    pub(super) fn statement_expr(&mut self) -> Result<(ExprId, bool)> {
        let Some(block) = self.block_like()? else {
            return Ok((self.expression()?, false));
        };
        if !self.check(&Token::Dot) {
            return Ok((block, true));
        }
        let operand = self.postfix(block)?;
        let operand = self.casts(operand)?;
        let target = self.binary_after(operand, LOOSEST)?;
        Ok((self.assignment(target)?, false))
    }

    /// `target = value`, or `target` alone.
    fn assignment(&mut self, target: ExprId) -> Result<ExprId> {
        if !self.check(&Token::Eq) {
            return Ok(target);
        }
        let is_place = matches!(
            self.arena.get_expr(target),
            Some(Expr::Identifier(_) | Expr::Member { .. } | Expr::Index { .. })
        );
        if !is_place {
            let span = self.surface.expr(target).span;
            return Err(self.error_at(span, "cannot assign to this expression"));
        }
        self.advance()?;
        let value = self.expression()?;
        Ok(self.add_expr(self.start_of(target), Expr::Assign { target, value }))
    }

    fn binary(&mut self, loosest: Level) -> Result<ExprId> {
        let operand = self.unary()?;
        let operand = self.casts(operand)?;
        self.binary_after(operand, loosest)
    }

    /// The operators that follow `left` and bind at least as tight as
    /// `loosest`.
    fn binary_after(&mut self, mut left: ExprId, loosest: Level) -> Result<ExprId> {
        while let Some((op, level)) = binary_op(&self.current)
            && level >= loosest
        {
            self.advance()?;
            let right = self.binary(level + 1)?;
            left = self.add_expr(self.start_of(left), Expr::Binary { op, left, right });
        }
        Ok(left)
    }

    fn casts(&mut self, mut operand: ExprId) -> Result<ExprId> {
        while self.eat(&Token::As)? {
            let op = match &self.current {
                Token::Identifier("i64") => UnaryOp::ToI64,
                Token::Identifier("f64") => UnaryOp::ToF64,
                _ => return Err(self.expected("`i64` or `f64` after `as`")),
            };
            self.advance()?;
            operand = self.add_expr(self.start_of(operand), Expr::Unary { op, operand });
        }
        Ok(operand)
    }

    fn unary(&mut self) -> Result<ExprId> {
        let start = self.here();
        let op = match &self.current {
            Token::Minus => UnaryOp::Neg,
            Token::Bang => UnaryOp::Not,
            Token::Plus => return Err(self.error("unary `+` is not supported")),
            _ => {
                let operand = self.primary()?;
                return self.postfix(operand);
            }
        };
        self.advance()?;
        if op == UnaryOp::Neg && self.eat(&Token::I64MinMagnitude)? {
            let min = self.add_expr(start, Expr::Int(i64::MIN));
            return self.postfix(min);
        }
        let operand = self.unary()?;
        Ok(self.add_expr(start, Expr::Unary { op, operand }))
    }

    /// The calls, fields and indexes that follow `expr`.
    fn postfix(&mut self, mut expr: ExprId) -> Result<ExprId> {
        let start = self.start_of(expr);
        loop {
            if self.eat(&Token::LParen)? {
                let (args_start, args_count) = self.args("a call passes at most 65535 arguments")?;
                let call = Expr::Call {
                    callee: expr,
                    args_start,
                    args_count,
                };
                expr = self.add_expr(start, call);
            } else if self.eat(&Token::LBracket)? {
                let index = self.within(Context::enter_brackets, Self::expression)?;
                self.expect(&Token::RBracket, "]")?;
                expr = self.add_expr(start, Expr::Index { object: expr, index });
            } else if self.eat(&Token::Dot)? {
                if matches!(self.current, Token::Int(_) | Token::Float(_)) {
                    return Err(self.error("a tuple has no fields, take it apart with `match`"));
                }
                let property = self.name("a property name")?;
                let member = Expr::Member {
                    object: expr,
                    property: property.id,
                };
                expr = self.add_expr_with(start, member, ExprDetail::Name(property.span));
            } else {
                return Ok(expr);
            }
        }
    }

    /// Arguments up to and including the `)`, as a list in the arena.
    fn args(&mut self, too_long: &'static str) -> Result<(u32, u16)> {
        let args = self.within(Context::enter_brackets, |parser| {
            parser.comma_list(&Token::RParen, ")", Self::expression)
        })?;
        self.push_exprs(args, too_long)
    }

    fn primary(&mut self) -> Result<ExprId> {
        if let Some(expr) = self.block_like()? {
            return Ok(expr);
        }
        let start = self.here();
        let literal = match self.current {
            Token::True => Expr::Bool(true),
            Token::False => Expr::Bool(false),
            Token::Int(n) => Expr::Int(n),
            Token::Float(f) => Expr::Float(f),
            Token::String(text) => Expr::String(self.strings.intern(text)),
            Token::I64MinMagnitude => return Err(self.error(INT_OUT_OF_RANGE)),
            Token::Identifier(_) => return self.name_or_path(),
            Token::LParen => return self.parenthesized(),
            Token::LBracket => return self.array(),
            Token::LBrace => return self.object(),
            Token::Pipe | Token::PipePipe => return self.closure(),
            Token::Handler => return self.handler_value(),
            Token::Perform => return self.perform(),
            Token::Return => return self.return_expr(),
            Token::Break | Token::Continue => return self.loop_exit(),
            Token::Fn => return Err(self.error(CLOSURE_HINT)),
            _ => return Err(self.expected("an expression")),
        };
        self.advance()?;
        Ok(self.add_expr(start, literal))
    }

    /// The expressions that end in a block, if one is next.
    fn block_like(&mut self) -> Result<Option<ExprId>> {
        Ok(Some(match &self.current {
            Token::LBrace if !self.at_object()? => self.block()?,
            Token::If => self.if_expr()?,
            Token::Match => self.match_expr()?,
            Token::While => self.while_expr()?,
            Token::For => self.for_expr()?,
            Token::Handle => self.handle_expr()?,
            _ => return Ok(None),
        }))
    }

    /// Whether the brace that is next opens an object: a key and a colon
    /// follow it. An empty pair of braces is a block.
    fn at_object(&self) -> Result<bool> {
        let mut ahead = self.lexer.clone();
        let (key, _) = ahead.next_token()?;
        Ok(matches!(key, Token::Identifier(_) | Token::String(_))
            && ahead.next_token()?.0 == Token::Colon)
    }

    pub(super) fn block(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::LBrace, "{")?;
        let contents = self.within(
            |context| {
                context.enter_brackets();
                context.top_level = false;
            },
            |parser| parser.contents(&Token::RBrace),
        )?;
        Ok(self.add_expr(start, Expr::Block(contents)))
    }

    fn name_or_path(&mut self) -> Result<ExprId> {
        if self.current == Token::Identifier("_") {
            return Err(self.error("`_` cannot be read; it marks a binding nothing uses"));
        }
        let start = self.here();
        let first = self.name("an expression")?;
        let head = if self.eat(&Token::ColonColon)? {
            let last = self.name("a name after `::`")?;
            if self.check(&Token::ColonColon) {
                return Err(self.error(PATH_HINT));
            }
            let path = Expr::Path {
                scope: first.id,
                name: last.id,
            };
            self.add_expr_with(start, path, ExprDetail::Name(last.span))
        } else {
            if self.check(&Token::Dot) && self.strings.get(first.id) == Some("Math") {
                return Err(self.error("a builtin is a path, as in `Math::floor`"));
            }
            self.add_expr(start, Expr::Identifier(first.id))
        };
        if !(self.context.struct_literals && self.check(&Token::LBrace)) {
            return Ok(head);
        }
        let (props_start, props_count) = self.struct_fields()?;
        let literal = Expr::Struct {
            head,
            props_start,
            props_count,
        };
        Ok(self.add_expr(start, literal))
    }

    /// `{ x: value, y }`, where a name alone is also the variable to read, as a
    /// list in the arena.
    fn struct_fields(&mut self) -> Result<(u32, u16)> {
        self.expect(&Token::LBrace, "{")?;
        let fields = self.within(Context::enter_brackets, |parser| {
            parser.comma_list(&Token::RBrace, "}", |parser| {
                if parser.check(&Token::DotDot) {
                    return Err(parser
                        .error("a struct literal gives every field, `..` does not fill the rest"));
                }
                let start = parser.here();
                let key = parser.name("a field name")?;
                let value = if parser.eat(&Token::Colon)? {
                    parser.expression()?
                } else {
                    parser.add_expr(start, Expr::Identifier(key.id))
                };
                Ok((key, value))
            })
        })?;
        self.push_props(fields, "a struct literal holds at most 65535 fields")
    }

    /// `()`, `(e)`, which is `e`, or a tuple.
    fn parenthesized(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.advance()?;
        if self.eat(&Token::RParen)? {
            return Ok(self.add_expr(start, Expr::Unit));
        }
        let first = self.within(Context::enter_brackets, Self::expression)?;
        if self.eat(&Token::RParen)? {
            self.surface.widen_expr(first, self.since(start));
            return Ok(first);
        }
        if !self.eat(&Token::Comma)? {
            return Err(self.expected("`,` or `)`"));
        }
        let mut elems = vec![first];
        elems.extend(self.within(Context::enter_brackets, |parser| {
            parser.comma_list(&Token::RParen, ")", Self::expression)
        })?);
        let (elems_start, elems_count) =
            self.push_exprs(elems, "a tuple holds at most 65535 elements")?;
        let tuple = Expr::Tuple {
            elems_start,
            elems_count,
        };
        Ok(self.add_expr(start, tuple))
    }

    fn array(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.advance()?;
        let elems = self.within(Context::enter_brackets, |parser| {
            parser.comma_list(&Token::RBracket, "]", Self::expression)
        })?;
        let (elems_start, elems_count) =
            self.push_exprs(elems, "an array literal holds at most 65535 elements")?;
        let array = Expr::Array {
            elems_start,
            elems_count,
        };
        Ok(self.add_expr(start, array))
    }

    fn object(&mut self) -> Result<ExprId> {
        let start = self.here();
        let (props_start, props_count) =
            self.props("an object literal holds at most 65535 fields")?;
        let object = Expr::Object {
            props_start,
            props_count,
        };
        Ok(self.add_expr(start, object))
    }

    /// `{ key: value, .. }`, as a list in the arena.
    fn props(&mut self, too_long: &'static str) -> Result<(u32, u16)> {
        self.expect(&Token::LBrace, "{")?;
        let props = self.within(Context::enter_brackets, |parser| {
            parser.comma_list(&Token::RBrace, "}", |parser| {
                let key = parser.key()?;
                parser.expect(&Token::Colon, ":")?;
                Ok((key, parser.expression()?))
            })
        })?;
        self.push_props(props, too_long)
    }

    fn push_props(
        &mut self,
        props: Vec<(Name, ExprId)>,
        too_long: &'static str,
    ) -> Result<(u32, u16)> {
        let count = self.list_len(props.len(), too_long)?;
        let start = self.arena.start_prop_list();
        for ((key, value), index) in props.into_iter().zip(start..) {
            self.arena.push_prop_list(key.id, value);
            self.surface.add_prop_key(index, key.span);
        }
        Ok((start, count))
    }

    /// The key of an object literal or pattern: a name or a string.
    pub(super) fn key(&mut self) -> Result<Name> {
        let Token::String(text) = self.current else {
            return self.name("a property name");
        };
        self.advance()?;
        Ok(Name {
            id: self.strings.intern(text),
            span: self.previous_span,
        })
    }

    fn closure(&mut self) -> Result<ExprId> {
        let start = self.here();
        let params = if self.eat(&Token::PipePipe)? {
            Vec::new()
        } else {
            self.expect(&Token::Pipe, "|")?;
            self.comma_list(&Token::Pipe, "|", Self::param)?
        };
        let (params_start, params_count) =
            self.push_params(params, "a function takes at most 65535 parameters")?;
        let (ret, body) = self.within(Context::leave_loops, |parser| {
            Ok(if parser.eat(&Token::Arrow)? {
                (Some(parser.ty()?), parser.block()?)
            } else {
                (None, parser.expression()?)
            })
        })?;
        let closure = Expr::Closure {
            params_start,
            params_count,
            body,
        };
        Ok(self.add_expr_with(start, closure, ExprDetail::Closure { ret }))
    }

    /// The expression between a keyword and the block it controls.
    fn head(&mut self) -> Result<ExprId> {
        self.within(|context| context.struct_literals = false, Self::expression)
    }

    fn loop_body(&mut self) -> Result<ExprId> {
        self.within(|context| context.in_loop = true, Self::block)
    }

    fn if_expr(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::If, "if")?;
        let test = self.head()?;
        let consequent = self.block()?;
        let alternate = if !self.eat(&Token::Else)? {
            None
        } else if self.check(&Token::If) {
            Some(self.if_expr()?)
        } else {
            Some(self.block()?)
        };
        let expr = Expr::If {
            test,
            consequent,
            alternate,
        };
        Ok(self.add_expr(start, expr))
    }

    fn while_expr(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::While, "while")?;
        // The test runs once a turn, so a `break` in it would have no clear
        // loop to leave. Rust rejects it too.
        let test = self.within(Context::leave_loops, Self::head)?;
        let body = self.loop_body()?;
        Ok(self.add_expr(start, Expr::While { test, body }))
    }

    fn for_expr(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::For, "for")?;
        if self.check(&Token::LParen) {
            return Err(self.error(
                "a `for` binds one name, as in `for x in xs` or `for i in a..b`",
            ));
        }
        let name = self.name("a loop variable")?;
        self.expect(&Token::In, "in")?;
        let first = self.head()?;
        let end = if self.eat(&Token::DotDot)? {
            Some(self.head()?)
        } else {
            None
        };
        let body = self.loop_body()?;
        let expr = match end {
            Some(end) => Expr::ForRange {
                name: name.id,
                start: first,
                end,
                body,
            },
            None => Expr::ForIn {
                name: name.id,
                iter: first,
                body,
            },
        };
        Ok(self.add_expr_with(start, expr, ExprDetail::Name(name.span)))
    }

    fn return_expr(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::Return, "return")?;
        let value = if starts_expression(&self.current) {
            Some(self.expression()?)
        } else {
            None
        };
        Ok(self.add_expr(start, Expr::Return(value)))
    }

    /// `break` or `continue`.
    fn loop_exit(&mut self) -> Result<ExprId> {
        let start = self.here();
        let (expr, outside) = if self.check(&Token::Break) {
            (Expr::Break, "`break` outside of a loop")
        } else {
            (Expr::Continue, "`continue` outside of a loop")
        };
        if !self.context.in_loop {
            return Err(self.error(outside));
        }
        self.advance()?;
        Ok(self.add_expr(start, expr))
    }

    /// The arms of a `match` or the clauses of a handler, with their braces.
    /// `item` also returns whether a block ends it. If one does, the comma
    /// after it can be left out.
    fn braced_items<T>(
        &mut self,
        mut item: impl FnMut(&mut Self) -> Result<(T, bool)>,
    ) -> Result<Vec<T>> {
        self.expect(&Token::LBrace, "{")?;
        self.within(Context::enter_brackets, |parser| {
            let mut items = Vec::new();
            while !parser.eat(&Token::RBrace)? {
                let (parsed, ends_in_block) = item(parser)?;
                items.push(parsed);
                let separated = parser.eat(&Token::Comma)? || ends_in_block;
                if !separated && !parser.check(&Token::RBrace) {
                    return Err(parser.expected("`,` or `}`"));
                }
            }
            Ok(items)
        })
    }

    fn match_expr(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::Match, "match")?;
        let scrutinee = self.head()?;
        let arms = self.braced_items(|parser| {
            let pattern = parser.pattern()?;
            let guard = if parser.eat(&Token::If)? {
                Some(parser.expression()?)
            } else {
                None
            };
            parser.expect(&Token::FatArrow, "=>")?;
            let (body, ends_in_block) = parser.statement_expr()?;
            let arm = MatchArm {
                pattern,
                guard,
                body,
            };
            Ok((arm, ends_in_block))
        })?;
        let arms_count = self.list_len(arms.len(), "a match holds at most 65535 arms")?;
        let arms_start = self.arena.start_arm_list();
        for arm in arms {
            self.arena.push_arm(arm);
        }
        let expr = Expr::Match {
            scrutinee,
            arms_start,
            arms_count,
        };
        Ok(self.add_expr(start, expr))
    }

    fn perform(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::Perform, "perform")?;
        let effect = self.name("an effect name after `perform`")?;
        self.expect(&Token::Bang, "!")?;
        self.expect(&Token::LParen, "(")?;
        let (args_start, args_count) = self.args("a perform passes at most 65535 arguments")?;
        let expr = Expr::Perform {
            effect: effect.id,
            args_start,
            args_count,
        };
        Ok(self.add_expr_with(start, expr, ExprDetail::Name(effect.span)))
    }

    fn handle_expr(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::Handle, "handle")?;
        let body = self.block()?;
        self.expect(&Token::With, "with")?;
        if !self.check(&Token::LBrace) {
            // No operators, so `handle { .. } with h == 1` compares the result.
            let handler = self.primary()?;
            let handler = self.postfix(handler)?;
            return Ok(self.add_expr(start, Expr::HandleWith { body, handler }));
        }
        let clauses = self.clauses()?;
        let expr = Expr::Handle {
            body,
            clauses_start: clauses.start,
            clauses_count: clauses.count,
            return_param: clauses.param_id(),
            return_body: clauses.return_body,
        };
        Ok(self.add_expr_with(start, expr, clauses.detail()))
    }

    fn handler_value(&mut self) -> Result<ExprId> {
        let start = self.here();
        self.expect(&Token::Handler, "handler")?;
        // The clauses run wherever the handler is used.
        let clauses = self.within(Context::leave_loops, Self::clauses)?;
        let expr = Expr::Handler {
            clauses_start: clauses.start,
            clauses_count: clauses.count,
            return_param: clauses.param_id(),
            return_body: clauses.return_body,
        };
        Ok(self.add_expr_with(start, expr, clauses.detail()))
    }

    fn clauses(&mut self) -> Result<Clauses> {
        let mut return_clause: Option<(Name, ExprId)> = None;
        let clauses = self.braced_items(|parser| {
            if parser.check(&Token::Return) {
                if return_clause.is_some() {
                    return Err(parser.error("a second `return` clause in one handler"));
                }
                parser.advance()?;
                parser.expect(&Token::LParen, "(")?;
                let param = parser.name("a parameter name")?;
                parser.expect(&Token::RParen, ")")?;
                parser.expect(&Token::Arrow, "->")?;
                let (body, ends_in_block) = parser.statement_expr()?;
                return_clause = Some((param, body));
                return Ok((None, ends_in_block));
            }
            let effect = parser.name("an effect name")?;
            parser.expect(&Token::Bang, "!")?;
            parser.expect(&Token::LParen, "(")?;
            // The effect declares the types of its parameters.
            let params = parser.comma_list(&Token::RParen, ")", |parser| {
                let name = parser.name("a parameter name")?;
                Ok((
                    name.id,
                    Param {
                        name: name.span,
                        ty: None,
                    },
                ))
            })?;
            let params =
                parser.push_params(params, "an effect clause takes at most 65535 parameters")?;
            parser.expect(&Token::Arrow, "->")?;
            let (body, ends_in_block) = parser.statement_expr()?;
            Ok((Some((effect, params, body)), ends_in_block))
        })?;
        let clauses: Vec<_> = clauses.into_iter().flatten().collect();
        let count = self.list_len(clauses.len(), "a handler holds at most 65535 clauses")?;
        let start = self.arena.start_effect_clause_list();
        for ((effect, (params_start, params_count), body), index) in clauses.into_iter().zip(start..)
        {
            self.arena
                .push_effect_clause(effect.id, params_start, params_count, body);
            self.surface.add_clause_effect(index, effect.span);
        }
        let (return_param, return_body) = match return_clause {
            Some((param, body)) => (Some(param), body),
            None => (None, ExprId::NONE),
        };
        Ok(Clauses {
            start,
            count,
            return_param,
            return_body,
        })
    }
}
