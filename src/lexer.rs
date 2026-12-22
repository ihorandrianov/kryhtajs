//! JavaScript lexer

use crate::error::{JSError, Result};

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
    Const,
    Function,
    Return,
    If,
    Else,
    While,
    For,
    Break,
    Continue,
    Throw,
    Try,
    Catch,
    Finally,
    Match,
    Perform,
    Handle,
    Handler,
    With,
    As,
    Do,
    New,
    InstanceOf,
    In,
    Of,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    StarStar,
    PlusPlus,
    MinusMinus,
    EqEq,
    BangEq,
    Lt,
    LtEq,
    Gt,
    GtEq,
    AmpAmp,
    PipePipe,
    Bang,
    Question,
    Amp,
    Pipe,
    Caret,
    Tilde,
    LtLt,
    GtGt,
    GtGtGt,
    Eq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    LtLtEq,
    GtGtEq,
    GtGtGtEq,
    AmpAmpEq,
    PipePipeEq,
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    Comma,
    Dot,
    Colon,
    Semicolon,
    Arrow,     // =>
    ThinArrow, // ->
    Spread,
    Eof,
}

pub(crate) const INT_OUT_OF_RANGE: &str = "integer literal is out of range for i64";

#[derive(Clone)]
pub struct Lexer<'a> {
    source: &'a str,
    chars: std::str::Chars<'a>,
    current: Option<char>,
    line: u32,
    column: u32,
    start_line: u32,
    start_column: u32,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str) -> Self {
        let mut chars = source.chars();
        let current = chars.next();
        Self {
            source,
            chars,
            current,
            line: 1,
            column: 1,
            start_line: 1,
            start_column: 1,
        }
    }

    pub fn line(&self) -> u32 {
        self.start_line
    }

    pub fn column(&self) -> u32 {
        self.start_column
    }

    fn advance(&mut self) -> Option<char> {
        let c = self.current;
        self.current = self.chars.next();
        if let Some(ch) = c {
            if ch == '\n' {
                self.line += 1;
                self.column = 1;
            } else {
                self.column += 1;
            }
        }
        c
    }

    fn peek(&self) -> Option<char> {
        self.current
    }

    fn peek_next(&self) -> Option<char> {
        self.chars.clone().next()
    }

    fn skip_whitespace(&mut self) {
        while let Some(c) = self.peek() {
            match c {
                ' ' | '\t' | '\r' | '\n' => {
                    self.advance();
                }
                '/' if self.peek_next() == Some('/') => {
                    while let Some(c) = self.peek() {
                        if c == '\n' {
                            break;
                        }
                        self.advance();
                    }
                }
                '/' if self.peek_next() == Some('*') => {
                    self.advance();
                    self.advance();
                    while let Some(c) = self.peek() {
                        if c == '*' && self.peek_next() == Some('/') {
                            self.advance();
                            self.advance();
                            break;
                        }
                        self.advance();
                    }
                }
                _ => break,
            }
        }
    }

    /// Byte offset of the current character.
    fn offset(&self) -> usize {
        self.source.len()
            - self.chars.as_str().len()
            - self.current.map(|c| c.len_utf8()).unwrap_or(0)
    }

    fn skip_digits(&mut self) {
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.advance();
        }
    }

    fn number(&mut self, start_pos: usize) -> Result<Token<'a>> {
        self.skip_digits();
        // The point needs a digit after it, so `a..b` keeps both its dots.
        let is_float =
            self.peek() == Some('.') && self.peek_next().is_some_and(|c| c.is_ascii_digit());
        if is_float {
            self.advance();
            self.skip_digits();
        }
        let text = &self.source[start_pos..self.offset()];

        let out_of_range =
            |message| Err(JSError::syntax(message, self.start_line, self.start_column));

        if is_float {
            return match text.parse::<f64>() {
                Ok(value) if value.is_finite() => Ok(Token::Float(value)),
                _ => out_of_range("float literal is out of range for f64"),
            };
        }
        match text.parse::<i64>() {
            Ok(value) => Ok(Token::Int(value)),
            Err(_) if text.parse() == Ok(i64::MIN.unsigned_abs()) => Ok(Token::I64MinMagnitude),
            Err(_) => out_of_range(INT_OUT_OF_RANGE),
        }
    }

    fn identifier_or_keyword(&mut self, start_pos: usize) -> Result<Token<'a>> {
        while let Some(c) = self.peek() {
            if c.is_ascii_alphanumeric() || c == '_' || c == '$' {
                self.advance();
            } else {
                break;
            }
        }

        let end_pos = self.offset();
        let text = &self.source[start_pos..end_pos];

        let unsupported =
            |message| Err(JSError::syntax(message, self.start_line, self.start_column));
        Ok(match text {
            "var" => return unsupported("'var' is not supported — use 'let'"),
            "this" => return unsupported("'this' is not supported"),
            "typeof" => return unsupported("'typeof' is not supported"),
            "undefined" => return unsupported("'undefined' is not supported — use '()' for the unit value"),
            "null" => return unsupported("'null' is not supported — use '()' for the unit value"),
            "true" => Token::True,
            "false" => Token::False,
            "let" => Token::Let,
            "const" => Token::Const,
            "function" => Token::Function,
            "return" => Token::Return,
            "if" => Token::If,
            "else" => Token::Else,
            "while" => Token::While,
            "for" => Token::For,
            "break" => Token::Break,
            "continue" => Token::Continue,
            "throw" => Token::Throw,
            "try" => Token::Try,
            "catch" => Token::Catch,
            "finally" => Token::Finally,
            "match" => Token::Match,
            "perform" => Token::Perform,
            "handle" => Token::Handle,
            "handler" => Token::Handler,
            "with" => Token::With,
            "as" => Token::As,
            "do" => Token::Do,
            "new" => Token::New,
            "instanceof" => Token::InstanceOf,
            "in" => Token::In,
            "of" => Token::Of,
            _ => Token::Identifier(text),
        })
    }

    fn string(&mut self, quote: char) -> Result<Token<'a>> {
        // Position of current char (first string content char)
        let start_pos = self.offset();

        while let Some(c) = self.peek() {
            if c == quote {
                let end_pos = self.offset();
                self.advance(); // consume closing quote
                return Ok(Token::String(&self.source[start_pos..end_pos]));
            }
            if c == '\\' {
                self.advance(); // skip backslash
                self.advance(); // skip escaped char
            } else if c == '\n' {
                return Err(JSError::syntax(
                    "Unterminated string",
                    self.line,
                    self.column,
                ));
            } else {
                self.advance();
            }
        }

        Err(JSError::syntax(
            "Unterminated string",
            self.line,
            self.column,
        ))
    }

    pub fn next_token(&mut self) -> Result<Token<'a>> {
        self.skip_whitespace();
        self.start_line = self.line;
        self.start_column = self.column;

        let c = match self.advance() {
            Some(c) => c,
            None => return Ok(Token::Eof),
        };

        match c {
            '(' => Ok(Token::LParen),
            ')' => Ok(Token::RParen),
            '{' => Ok(Token::LBrace),
            '}' => Ok(Token::RBrace),
            '[' => Ok(Token::LBracket),
            ']' => Ok(Token::RBracket),
            ',' => Ok(Token::Comma),
            ':' => Ok(Token::Colon),
            ';' => Ok(Token::Semicolon),
            '~' => Ok(Token::Tilde),

            '.' => {
                if self.peek() == Some('.') && self.peek_next() == Some('.') {
                    self.advance();
                    self.advance();
                    Ok(Token::Spread)
                } else {
                    Ok(Token::Dot)
                }
            }

            '+' => {
                if self.peek() == Some('+') {
                    self.advance();
                    Ok(Token::PlusPlus)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::PlusEq)
                } else {
                    Ok(Token::Plus)
                }
            }

            '-' => {
                if self.peek() == Some('-') {
                    self.advance();
                    Ok(Token::MinusMinus)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::MinusEq)
                } else if self.peek() == Some('>') {
                    self.advance();
                    Ok(Token::ThinArrow)
                } else {
                    Ok(Token::Minus)
                }
            }

            '*' => {
                if self.peek() == Some('*') {
                    self.advance();
                    Ok(Token::StarStar)
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::StarEq)
                } else {
                    Ok(Token::Star)
                }
            }

            '/' => {
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::SlashEq)
                } else {
                    Ok(Token::Slash)
                }
            }

            '%' => {
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::PercentEq)
                } else {
                    Ok(Token::Percent)
                }
            }

            '=' => {
                if self.peek() == Some('=') {
                    self.advance();
                    if self.peek() == Some('=') {
                        return Err(JSError::syntax(
                            "'===' is not supported, use '=='",
                            self.start_line,
                            self.start_column,
                        ));
                    }
                    Ok(Token::EqEq)
                } else if self.peek() == Some('>') {
                    self.advance();
                    Ok(Token::Arrow)
                } else {
                    Ok(Token::Eq)
                }
            }

            '!' => {
                if self.peek() == Some('=') {
                    self.advance();
                    if self.peek() == Some('=') {
                        return Err(JSError::syntax(
                            "'!==' is not supported, use '!='",
                            self.start_line,
                            self.start_column,
                        ));
                    }
                    Ok(Token::BangEq)
                } else {
                    Ok(Token::Bang)
                }
            }

            '<' => {
                if self.peek() == Some('<') {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(Token::LtLtEq)
                    } else {
                        Ok(Token::LtLt)
                    }
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::LtEq)
                } else {
                    Ok(Token::Lt)
                }
            }

            '>' => {
                if self.peek() == Some('>') {
                    self.advance();
                    if self.peek() == Some('>') {
                        self.advance();
                        if self.peek() == Some('=') {
                            self.advance();
                            Ok(Token::GtGtGtEq)
                        } else {
                            Ok(Token::GtGtGt)
                        }
                    } else if self.peek() == Some('=') {
                        self.advance();
                        Ok(Token::GtGtEq)
                    } else {
                        Ok(Token::GtGt)
                    }
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::GtEq)
                } else {
                    Ok(Token::Gt)
                }
            }

            '&' => {
                if self.peek() == Some('&') {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(Token::AmpAmpEq)
                    } else {
                        Ok(Token::AmpAmp)
                    }
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::AmpEq)
                } else {
                    Ok(Token::Amp)
                }
            }

            '|' => {
                if self.peek() == Some('|') {
                    self.advance();
                    if self.peek() == Some('=') {
                        self.advance();
                        Ok(Token::PipePipeEq)
                    } else {
                        Ok(Token::PipePipe)
                    }
                } else if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::PipeEq)
                } else {
                    Ok(Token::Pipe)
                }
            }

            '^' => {
                if self.peek() == Some('=') {
                    self.advance();
                    Ok(Token::CaretEq)
                } else {
                    Ok(Token::Caret)
                }
            }

            '?' if self.peek() == Some('?') => Err(JSError::syntax(
                "'??' is not supported — there is no null to fall back from",
                self.start_line,
                self.start_column,
            )),
            '?' => Ok(Token::Question),

            '"' | '\'' => self.string(c),

            '0'..='9' => self.number(self.offset() - c.len_utf8()),

            'a'..='z' | 'A'..='Z' | '_' | '$' => {
                self.identifier_or_keyword(self.offset() - c.len_utf8())
            }

            _ => Err(JSError::syntax(
                "Unexpected character",
                self.line,
                self.column,
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tokens(source: &str) -> Vec<Token<'_>> {
        let mut lexer = Lexer::new(source);
        let mut tokens = Vec::new();
        loop {
            match lexer.next_token().unwrap() {
                Token::Eof => return tokens,
                token => tokens.push(token),
            }
        }
    }

    #[test]
    fn a_range_between_integers_keeps_both_dots() {
        use Token::*;
        assert_eq!(tokens("1..5"), [Int(1), Dot, Dot, Int(5)]);
        assert_eq!(tokens("1.5..2.5"), [Float(1.5), Dot, Dot, Float(2.5)]);
        assert_eq!(tokens("n.."), [Identifier("n"), Dot, Dot]);
    }
}
