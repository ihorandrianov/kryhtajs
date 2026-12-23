//! Types, effect rows, and the items that are declared with them.

use super::expr::CLOSURE_HINT;
use super::{Context, Parser};
use crate::ast::{Stmt, StmtId};
use crate::error::Result;
use crate::lexer::Token;
use crate::string_pool::StrId;
use crate::surface::{
    Declaration, EffectDecl, EffectParam, EnumDecl, FieldDecl, FnSignature, GenericKind,
    GenericParam, Param, Payload, RowExpr, StmtDetail, StructDecl, TypeExpr, TypeKind, VariantDecl,
};

pub(super) const NO_EMPTY_PAYLOAD: &str = "a variant without values has no parentheses";

impl Parser<'_> {
    /// `: T`, if a colon is next.
    pub(super) fn optional_type(&mut self) -> Result<Option<TypeExpr>> {
        Ok(if self.eat(&Token::Colon)? {
            Some(self.ty()?)
        } else {
            None
        })
    }

    pub(super) fn ty(&mut self) -> Result<TypeExpr> {
        self.nested(Self::type_expr)
    }

    fn type_expr(&mut self) -> Result<TypeExpr> {
        let start = self.here();
        let kind = match &self.current {
            Token::Bang => {
                self.advance()?;
                TypeKind::Never
            }
            Token::LParen => return self.parenthesized_type(),
            Token::Fn => {
                self.advance()?;
                self.expect(&Token::LParen, "(")?;
                let params = self.comma_list(&Token::RParen, ")", Self::ty)?;
                let (ret, effects) = self.result_type()?;
                TypeKind::Fn {
                    params,
                    ret: ret.map(Box::new),
                    effects,
                }
            }
            Token::Identifier("Handler") => self.handler_type()?,
            _ => {
                let name = self.name("a type")?;
                let args = if self.eat(&Token::Lt)? {
                    self.comma_list(&Token::Gt, ">", Self::ty)?
                } else {
                    Vec::new()
                };
                TypeKind::Named { name, args }
            }
        };
        Ok(TypeExpr {
            kind,
            span: self.since(start),
        })
    }

    /// `()`, `(T)`, which is `T`, or a tuple type.
    fn parenthesized_type(&mut self) -> Result<TypeExpr> {
        let start = self.here();
        self.advance()?;
        let kind = if self.eat(&Token::RParen)? {
            TypeKind::Unit
        } else {
            let first = self.ty()?;
            if self.eat(&Token::RParen)? {
                first.kind
            } else if self.eat(&Token::Comma)? {
                let mut types = vec![first];
                types.extend(self.comma_list(&Token::RParen, ")", Self::ty)?);
                TypeKind::Tuple(types)
            } else {
                return Err(self.expected("`,` or `)`"));
            }
        };
        Ok(TypeExpr {
            kind,
            span: self.since(start),
        })
    }

    /// `Handler<In, Out, {Handled}, Residual>`
    fn handler_type(&mut self) -> Result<TypeKind> {
        self.advance()?;
        self.expect(&Token::Lt, "<")?;
        let input = Box::new(self.ty()?);
        self.expect(&Token::Comma, ",")?;
        let output = Box::new(self.ty()?);
        self.expect(&Token::Comma, ",")?;
        let handled = self.row()?;
        if let Some(tail) = handled.tail {
            return Err(self.error_at(tail.span, "a handler names every effect it handles"));
        }
        self.expect(&Token::Comma, ",")?;
        let residual = self.row()?;
        self.eat(&Token::Comma)?;
        if !self.eat_close(&Token::Gt)? {
            return Err(self.expected("`>`"));
        }
        Ok(TypeKind::Handler {
            input,
            output,
            handled,
            residual,
        })
    }

    /// `-> T / Row`, where both parts can be left out.
    fn result_type(&mut self) -> Result<(Option<TypeExpr>, Option<RowExpr>)> {
        let ret = if self.eat(&Token::Arrow)? {
            Some(self.ty()?)
        } else {
            None
        };
        let effects = if self.eat(&Token::Slash)? {
            Some(self.row()?)
        } else {
            None
        };
        Ok((ret, effects))
    }

    /// `{A, B, ..E}` or `E`.
    fn row(&mut self) -> Result<RowExpr> {
        let start = self.here();
        let mut effects = Vec::new();
        let mut tail = None;
        if !self.eat(&Token::LBrace)? {
            tail = Some(self.name("an effect row")?);
        } else {
            while !self.eat(&Token::RBrace)? {
                if self.eat(&Token::DotDot)? {
                    tail = Some(self.name("an effect parameter")?);
                } else {
                    effects.push(self.name("an effect name")?);
                }
                // The tail comes last, so only `}` can follow it.
                let more = self.eat(&Token::Comma)? && tail.is_none();
                if !more {
                    self.expect(&Token::RBrace, "}")?;
                    break;
                }
            }
        }
        Ok(RowExpr {
            effects,
            tail,
            span: self.since(start),
        })
    }

    /// `<T, effect E>`, if it is next.
    fn generics(&mut self) -> Result<Vec<GenericParam>> {
        if !self.eat(&Token::Lt)? {
            return Ok(Vec::new());
        }
        self.comma_list(&Token::Gt, ">", |parser| {
            let kind = if parser.eat(&Token::Effect)? {
                GenericKind::Effect
            } else {
                GenericKind::Type
            };
            let name = parser.name("a type parameter")?;
            Ok(GenericParam { kind, name })
        })
    }

    /// A parameter of a function or a closure. The type can be left out.
    pub(super) fn param(&mut self) -> Result<(StrId, Param)> {
        let name = self.name("a parameter name")?;
        let ty = self.optional_type()?;
        Ok((
            name.id,
            Param {
                name: name.span,
                ty,
            },
        ))
    }

    pub(super) fn fn_item(&mut self) -> Result<StmtId> {
        let start = self.here();
        if self.peek()? == Token::LParen {
            return Err(self.error(CLOSURE_HINT));
        }
        self.expect(&Token::Fn, "fn")?;
        let name = self.name("a function name")?;
        let generics = self.generics()?;
        self.expect(&Token::LParen, "(")?;
        let params = self.comma_list(&Token::RParen, ")", Self::param)?;
        let (params_start, params_count) =
            self.push_params(params, "a function takes at most 65535 parameters")?;
        let (ret, effects) = self.result_type()?;
        let body = self.within(Context::leave_loops, Self::block)?;
        Ok(self.add_stmt(
            start,
            Stmt::Fn {
                name: name.id,
                params_start,
                params_count,
                body,
            },
            StmtDetail::Fn(FnSignature {
                name: name.span,
                generics,
                ret,
                effects,
            }),
        ))
    }

    pub(super) fn struct_decl(&mut self) -> Result<Declaration> {
        self.expect(&Token::Struct, "struct")?;
        Ok(Declaration::Struct(StructDecl {
            name: self.name("a struct name")?,
            generics: self.generics()?,
            fields: {
                self.expect(&Token::LBrace, "{")?;
                self.fields()?
            },
        }))
    }

    /// Fields up to and including the `}`.
    fn fields(&mut self) -> Result<Vec<FieldDecl>> {
        self.comma_list(&Token::RBrace, "}", |parser| {
            let mutable = parser.eat(&Token::Mut)?;
            let name = parser.name("a field name")?;
            parser.expect(&Token::Colon, ":")?;
            let ty = parser.ty()?;
            Ok(FieldDecl { name, mutable, ty })
        })
    }

    pub(super) fn enum_decl(&mut self) -> Result<Declaration> {
        self.expect(&Token::Enum, "enum")?;
        let name = self.name("an enum name")?;
        let generics = self.generics()?;
        self.expect(&Token::LBrace, "{")?;
        let variants = self.comma_list(&Token::RBrace, "}", |parser| {
            let name = parser.name("a variant name")?;
            let payload = if parser.eat(&Token::LParen)? {
                if parser.check(&Token::RParen) {
                    let parens = parser.previous_span;
                    return Err(parser.error_at(parens, NO_EMPTY_PAYLOAD));
                }
                Payload::Tuple(parser.comma_list(&Token::RParen, ")", Self::ty)?)
            } else if parser.eat(&Token::LBrace)? {
                Payload::Struct(parser.fields()?)
            } else {
                Payload::Unit
            };
            Ok(VariantDecl { name, payload })
        })?;
        Ok(Declaration::Enum(EnumDecl {
            name,
            generics,
            variants,
        }))
    }

    /// From the word `effect` on.
    pub(super) fn effect_decl(&mut self, is_host: bool) -> Result<Declaration> {
        self.expect(&Token::Effect, "effect")?;
        let name = self.name("an effect name")?;
        if self.check(&Token::Lt) {
            return Err(self.error("an effect has no type parameters"));
        }
        self.expect(&Token::LParen, "(")?;
        let params = self.comma_list(&Token::RParen, ")", |parser| {
            let name = parser.name("a parameter name")?;
            parser.expect(&Token::Colon, ":")?;
            let ty = parser.ty()?;
            Ok(EffectParam { name, ty })
        })?;
        let ret = if self.eat(&Token::Arrow)? {
            Some(self.ty()?)
        } else {
            None
        };
        self.expect(&Token::Semicolon, ";")?;
        Ok(Declaration::Effect(EffectDecl {
            is_host,
            name,
            params,
            ret,
        }))
    }
}
