//! Patterns of `match` arms.

use super::Parser;
use crate::ast::{Expr, Pattern, PatternId};
use crate::error::Result;
use crate::lexer::{INT_OUT_OF_RANGE, Token};

impl Parser<'_> {
    pub(super) fn pattern(&mut self) -> Result<PatternId> {
        let start = self.here();
        let literal = match self.current {
            Token::True => Expr::Bool(true),
            Token::False => Expr::Bool(false),
            Token::Int(n) => Expr::Int(n),
            Token::Float(f) => Expr::Float(f),
            Token::String(text) => Expr::String(self.strings.intern(text)),
            Token::I64MinMagnitude => return Err(self.error(INT_OUT_OF_RANGE)),
            Token::Minus => {
                self.advance()?;
                match self.current {
                    Token::Int(n) => Expr::Int(-n),
                    Token::I64MinMagnitude => Expr::Int(i64::MIN),
                    Token::Float(f) => Expr::Float(-f),
                    _ => return Err(self.expected("a number after `-`")),
                }
            }
            Token::Identifier(_) => return self.name_pattern(),
            Token::LParen => return self.parenthesized_pattern(),
            Token::LBracket => return self.array_pattern(),
            Token::LBrace => return self.object_pattern(),
            _ => return Err(self.expected("a pattern")),
        };
        self.advance()?;
        let literal = self.add_expr(start, literal);
        Ok(self.add_pattern(start, Pattern::Literal(literal)))
    }

    fn name_pattern(&mut self) -> Result<PatternId> {
        let start = self.here();
        let is_wildcard = self.current == Token::Identifier("_");
        let name = self.name("a pattern")?;
        if matches!(
            self.current,
            Token::ColonColon | Token::LParen | Token::LBrace
        ) {
            return Err(self.error_at(name.span, "enum and struct patterns are not supported yet"));
        }
        let pattern = if is_wildcard {
            Pattern::Wildcard
        } else {
            Pattern::Var(name.id)
        };
        Ok(self.add_pattern(start, pattern))
    }

    /// `()`, `(p)`, which is `p`, or a tuple.
    fn parenthesized_pattern(&mut self) -> Result<PatternId> {
        let start = self.here();
        self.advance()?;
        if self.eat(&Token::RParen)? {
            let unit = self.add_expr(start, Expr::Unit);
            return Ok(self.add_pattern(start, Pattern::Literal(unit)));
        }
        let first = self.pattern()?;
        if self.eat(&Token::RParen)? {
            self.surface.widen_pattern(first, self.since(start));
            return Ok(first);
        }
        if !self.eat(&Token::Comma)? {
            return Err(self.expected("`,` or `)`"));
        }
        let mut elems = vec![first];
        elems.extend(self.comma_list(&Token::RParen, ")", Self::pattern)?);
        let (elems_start, elems_count) =
            self.push_patterns(elems, "a tuple pattern holds at most 65535 elements")?;
        let tuple = Pattern::Tuple {
            elems_start,
            elems_count,
        };
        Ok(self.add_pattern(start, tuple))
    }

    fn array_pattern(&mut self) -> Result<PatternId> {
        let start = self.here();
        self.advance()?;
        let elems = self.comma_list(&Token::RBracket, "]", Self::pattern)?;
        let (elems_start, elems_count) =
            self.push_patterns(elems, "an array pattern holds at most 65535 elements")?;
        let array = Pattern::Array {
            elems_start,
            elems_count,
        };
        Ok(self.add_pattern(start, array))
    }

    fn push_patterns(
        &mut self,
        patterns: Vec<PatternId>,
        too_long: &'static str,
    ) -> Result<(u32, u16)> {
        let count = self.list_len(patterns.len(), too_long)?;
        let start = self.arena.start_pattern_list();
        for pattern in patterns {
            self.arena.push_pattern_list(pattern);
        }
        Ok((start, count))
    }

    /// `{ key, other: pattern }`. A key alone binds its own name.
    fn object_pattern(&mut self) -> Result<PatternId> {
        let start = self.here();
        self.advance()?;
        let fields = self.comma_list(&Token::RBrace, "}", |parser| {
            let field_start = parser.here();
            let key = parser.key()?;
            let pattern = if parser.eat(&Token::Colon)? {
                parser.pattern()?
            } else {
                parser.add_pattern(field_start, Pattern::Var(key.id))
            };
            Ok((key, pattern))
        })?;
        let fields_count =
            self.list_len(fields.len(), "an object pattern holds at most 65535 fields")?;
        let fields_start = self.arena.start_pattern_field_list();
        for ((key, pattern), index) in fields.into_iter().zip(fields_start..) {
            self.arena.push_pattern_field(key.id, pattern);
            self.surface.add_pattern_key(index, key.span);
        }
        let object = Pattern::Object {
            fields_start,
            fields_count,
        };
        Ok(self.add_pattern(start, object))
    }
}
