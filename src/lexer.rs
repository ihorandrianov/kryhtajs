//! Splits Vuzol source into tokens.

use crate::error::{JSError, Result};
use crate::span::{BytePos, LineCol, Span};

#[derive(Debug, Clone, PartialEq)]
pub enum Token<'a> {
    True,
    False,
    Int(i64),
    /// The digits `9223372036854775808`, one past `i64::MAX`. The minus sign
    /// is its own token, so only the parser can tell `i64::MIN` from overflow.
    I64MinMagnitude,
    Float(f64),
    String(&'a str),
    Identifier(&'a str),
    Let,
    Mut,
    Fn,
    Struct,
    Enum,
    Effect,
    Return,
    If,
    Else,
    While,
    For,
    In,
    Break,
    Continue,
    Match,
    Perform,
    Handle,
    Handler,
    With,
    As,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AmpAmp,
    Pipe,
    PipePipe,
    Bang,
    Eq,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    DotDot,
    Colon,
    ColonColon,
    Semicolon,
    /// `->`
    Arrow,
    /// `=>`
    FatArrow,
    Eof,
}

pub(crate) const INT_OUT_OF_RANGE: &str = "integer literal is out of range for i64";

#[derive(Clone)]
pub struct Lexer<'a> {
    source: &'a str,
    /// Offset of the next character to read.
    pos: usize,
    /// Offset where the token being read starts.
    start: usize,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str) -> Result<Self> {
        if u32::try_from(source.len()).is_err() {
            return Err(JSError::Message(
                "source text is larger than 4 GiB".to_string(),
            ));
        }
        Ok(Self {
            source,
            pos: 0,
            start: 0,
        })
    }

    pub fn source(&self) -> &'a str {
        self.source
    }

    /// Reads one token and the span it covers. At the end of the text that is
    /// `Eof` with an empty span, any number of times.
    pub fn next_token(&mut self) -> Result<(Token<'a>, Span)> {
        self.skip_whitespace()?;
        self.start = self.pos;
        let token = self.token()?;
        Ok((token, Span::new(byte_pos(self.start), byte_pos(self.pos))))
    }

    /// An error that points at the token being read.
    fn error(&self, message: impl Into<std::borrow::Cow<'static, str>>) -> JSError {
        JSError::syntax(message, LineCol::of(self.source, byte_pos(self.start)))
    }

    fn peek(&self) -> Option<char> {
        self.source[self.pos..].chars().next()
    }

    fn peek_next(&self) -> Option<char> {
        self.source[self.pos..].chars().nth(1)
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn eat(&mut self, expected: char) -> bool {
        let found = self.peek() == Some(expected);
        if found {
            self.advance();
        }
        found
    }

    fn skip_while(&mut self, wanted: impl Fn(char) -> bool) {
        while self.peek().is_some_and(&wanted) {
            self.advance();
        }
    }

    fn skip_whitespace(&mut self) -> Result<()> {
        loop {
            match (self.peek(), self.peek_next()) {
                (Some(' ' | '\t' | '\r' | '\n'), _) => {
                    self.advance();
                }
                (Some('/'), Some('/')) => self.skip_while(|c| c != '\n'),
                (Some('/'), Some('*')) => {
                    self.start = self.pos;
                    let body = self.pos + "/*".len();
                    let Some(length) = self.source[body..].find("*/") else {
                        return Err(self.error("unterminated comment"));
                    };
                    self.pos = body + length + "*/".len();
                }
                _ => return Ok(()),
            }
        }
    }

    fn token(&mut self) -> Result<Token<'a>> {
        let Some(c) = self.advance() else {
            return Ok(Token::Eof);
        };
        if matches!(c, '+' | '-' | '*' | '/' | '%') && self.peek() == Some('=') {
            return Err(self.error(format!(
                "`{c}=` is not supported, write the assignment out as in `x = x + 1`"
            )));
        }
        Ok(match c {
            '(' => Token::LParen,
            ')' => Token::RParen,
            '{' => Token::LBrace,
            '}' => Token::RBrace,
            '[' => Token::LBracket,
            ']' => Token::RBracket,
            ',' => Token::Comma,
            ':' if self.eat(':') => Token::ColonColon,
            ':' => Token::Colon,
            ';' => Token::Semicolon,
            '.' if self.eat('.') => {
                if self.peek() == Some('=') {
                    return Err(self.error("`..=` is not supported, a range ends before its end"));
                }
                Token::DotDot
            }
            '.' => Token::Dot,
            '/' => Token::Slash,
            '%' => Token::Percent,
            '+' | '-' if self.eat(c) => {
                return Err(self.error(format!(
                    "`{c}{c}` is not supported, write the assignment out as in `x = x {c} 1`"
                )));
            }
            '+' => Token::Plus,
            '-' if self.eat('>') => Token::Arrow,
            '-' => Token::Minus,
            '*' if self.eat('*') => {
                return Err(self.error("`**` is not supported, use `Math::pow`"));
            }
            '*' => Token::Star,
            '=' if self.eat('=') => {
                if self.peek() == Some('=') {
                    return Err(self.error("`===` is not supported, use `==`"));
                }
                Token::EqEq
            }
            '=' if self.eat('>') => Token::FatArrow,
            '=' => Token::Eq,
            '!' if self.eat('=') => {
                if self.peek() == Some('=') {
                    return Err(self.error("`!==` is not supported, use `!=`"));
                }
                Token::BangEq
            }
            '!' => Token::Bang,
            '<' if self.eat('=') => Token::LtEq,
            '<' => Token::Lt,
            '>' if self.eat('=') => Token::GtEq,
            '>' => Token::Gt,
            '&' if self.eat('&') => Token::AmpAmp,
            '|' if self.eat('|') => Token::PipePipe,
            '|' => Token::Pipe,
            '~' => return Err(self.error("`~` is not supported")),
            '?' if self.peek() == Some('?') => {
                return Err(
                    self.error("`??` is not supported, there is no null to fall back from")
                );
            }
            '?' => {
                return Err(self.error("`?` is not supported, write `if a { b } else { c }`"));
            }
            '"' => self.string()?,
            '\'' => return Err(self.error("a string is written in double quotes")),
            '0'..='9' => self.number()?,
            'a'..='z' | 'A'..='Z' | '_' => self.identifier_or_keyword()?,
            _ => return Err(self.error(format!("unexpected character `{c}`"))),
        })
    }

    fn number(&mut self) -> Result<Token<'a>> {
        let is_digit = |c: char| c.is_ascii_digit();
        self.skip_while(is_digit);
        // The point needs a digit after it, so `a..b` keeps both its dots.
        let has_fraction = self.peek() == Some('.') && self.peek_next().is_some_and(is_digit);
        if has_fraction {
            self.advance();
            self.skip_while(is_digit);
        }
        let has_exponent = self.exponent_follows();
        if has_exponent {
            self.advance();
            self.advance();
            self.skip_while(is_digit);
        }
        let is_float = has_fraction || has_exponent;
        let text = &self.source[self.start..self.pos];

        if is_float {
            return match text.parse::<f64>() {
                Ok(value) if value.is_finite() => Ok(Token::Float(value)),
                _ => Err(self.error("float literal is out of range for f64")),
            };
        }
        match text.parse::<i64>() {
            Ok(value) => Ok(Token::Int(value)),
            Err(_) if text.parse() == Ok(i64::MIN.unsigned_abs()) => Ok(Token::I64MinMagnitude),
            Err(_) => Err(self.error(INT_OUT_OF_RANGE)),
        }
    }

    /// Whether the text goes on with `e`, an optional sign, and a digit.
    fn exponent_follows(&self) -> bool {
        let rest = &self.source[self.pos..];
        let Some(power) = rest.strip_prefix(['e', 'E']) else {
            return false;
        };
        let digits = power.strip_prefix(['+', '-']).unwrap_or(power);
        digits.starts_with(|c: char| c.is_ascii_digit())
    }

    fn identifier_or_keyword(&mut self) -> Result<Token<'a>> {
        self.skip_while(|c| c.is_ascii_alphanumeric() || c == '_');
        Ok(match &self.source[self.start..self.pos] {
            word @ ("var" | "const") => {
                return Err(self.error(format!("`{word}` is not supported, use `let`")));
            }
            "function" => {
                return Err(self.error(
                    "`function` is not supported, write `fn name(x) { .. }` or `|x| x + 1`",
                ));
            }
            "do" => {
                return Err(self.error("`do` is not supported, a block is an expression already"));
            }
            "throw" => {
                return Err(self.error(
                    "`throw` is not supported, return an `{ err: .. }` value or perform an effect",
                ));
            }
            "try" => {
                return Err(self.error(
                    "`try` is not supported, use `handle { .. } with { .. }` to recover from an effect",
                ));
            }
            "this" => return Err(self.error("`this` is not supported")),
            "typeof" => return Err(self.error("`typeof` is not supported")),
            word @ ("undefined" | "null") => {
                return Err(self.error(format!(
                    "`{word}` is not supported, use `()` for the unit value"
                )));
            }
            "true" => Token::True,
            "false" => Token::False,
            "let" => Token::Let,
            "mut" => Token::Mut,
            "fn" => Token::Fn,
            "struct" => Token::Struct,
            "enum" => Token::Enum,
            "effect" => Token::Effect,
            "return" => Token::Return,
            "if" => Token::If,
            "else" => Token::Else,
            "while" => Token::While,
            "for" => Token::For,
            "in" => Token::In,
            "break" => Token::Break,
            "continue" => Token::Continue,
            "match" => Token::Match,
            "perform" => Token::Perform,
            "handle" => Token::Handle,
            "handler" => Token::Handler,
            "with" => Token::With,
            "as" => Token::As,
            name => Token::Identifier(name),
        })
    }

    fn string(&mut self) -> Result<Token<'a>> {
        let content = self.pos;
        loop {
            match self.advance() {
                Some('"') => return Ok(Token::String(&self.source[content..self.pos - 1])),
                // The escaped character may be a quote.
                Some('\\') => {
                    self.advance();
                }
                Some('\n') | None => return Err(self.error("unterminated string")),
                Some(_) => {}
            }
        }
    }
}

/// `Lexer::new` rejects a text whose offsets do not fit.
fn byte_pos(offset: usize) -> BytePos {
    debug_assert!(u32::try_from(offset).is_ok(), "offset {offset} past 4 GiB");
    BytePos(offset as u32)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(source: &str) -> Vec<Token<'_>> {
        spanned(source).into_iter().map(|(token, _)| token).collect()
    }

    fn spanned(source: &str) -> Vec<(Token<'_>, &str)> {
        let mut lexer = Lexer::new(source).unwrap();
        let mut tokens = Vec::new();
        loop {
            match lexer.next_token().unwrap() {
                (Token::Eof, _) => return tokens,
                (token, span) => tokens.push((token, span.text(source))),
            }
        }
    }

    #[test]
    fn a_range_between_integers_keeps_both_dots() {
        use Token::*;
        assert_eq!(tokens("1..5"), [Int(1), DotDot, Int(5)]);
        assert_eq!(tokens("1.5..2.5"), [Float(1.5), DotDot, Float(2.5)]);
        assert_eq!(tokens("n.."), [Identifier("n"), DotDot]);
    }

    #[test]
    fn a_token_span_covers_the_token_and_nothing_around_it() {
        use Token::*;
        assert_eq!(
            spanned(" n /* c */ == \"a\\\"b\" // end\n;"),
            [
                (Identifier("n"), "n"),
                (EqEq, "=="),
                (String("a\\\"b"), "\"a\\\"b\""),
                (Semicolon, ";"),
            ]
        );
    }
}
