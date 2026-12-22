//! What the parser reports beside the tree: where each node is in the source
//! and which types and effects the program wrote down.

use vuzol::ast::{Expr, Stmt};
use vuzol::parser::{ParsedProgram, Parser};
use vuzol::span::Span;
use vuzol::surface::{
    Declaration, EffectDecl, ExprDetail, FieldDecl, GenericKind, GenericParam, Payload, RowExpr,
    StmtDetail, TypeExpr, TypeKind,
};
use vuzol::{ExprId, StmtId};

fn parse(source: &str) -> ParsedProgram {
    Parser::new(source)
        .and_then(Parser::parse_program)
        .unwrap_or_else(|error| panic!("{source}: {error}"))
}

/// Writes a type back out from its tree, one canonical way.
struct Printer<'a> {
    source: &'a str,
}

impl Printer<'_> {
    fn text(&self, span: Span) -> &str {
        span.text(self.source)
    }

    fn list(&self, types: &[TypeExpr]) -> String {
        let types: Vec<String> = types.iter().map(|ty| self.ty(ty)).collect();
        types.join(", ")
    }

    fn row(&self, row: &RowExpr) -> String {
        let mut parts: Vec<String> = row
            .effects
            .iter()
            .map(|effect| self.text(effect.span).to_string())
            .collect();
        parts.extend(row.tail.map(|tail| format!("..{}", self.text(tail.span))));
        format!("{{{}}}", parts.join(", "))
    }

    fn arrow(&self, ret: Option<&TypeExpr>, effects: Option<&RowExpr>) -> String {
        let ret = ret.map(|ty| format!(" -> {}", self.ty(ty)));
        let effects = effects.map(|row| format!(" / {}", self.row(row)));
        ret.unwrap_or_default() + &effects.unwrap_or_default()
    }

    fn ty(&self, ty: &TypeExpr) -> String {
        match &ty.kind {
            TypeKind::Unit => "()".to_string(),
            TypeKind::Never => "!".to_string(),
            TypeKind::Named { name, args } if args.is_empty() => self.text(name.span).to_string(),
            TypeKind::Named { name, args } => {
                format!("{}<{}>", self.text(name.span), self.list(args))
            }
            TypeKind::Tuple(items) if items.len() == 1 => format!("({},)", self.list(items)),
            TypeKind::Tuple(items) => format!("({})", self.list(items)),
            TypeKind::Fn {
                params,
                ret,
                effects,
            } => format!(
                "fn({}){}",
                self.list(params),
                self.arrow(ret.as_deref(), effects.as_ref())
            ),
            TypeKind::Handler {
                input,
                output,
                handled,
                residual,
            } => format!(
                "Handler<{}, {}, {}, {}>",
                self.ty(input),
                self.ty(output),
                self.row(handled),
                self.row(residual)
            ),
        }
    }

    fn generics(&self, generics: &[GenericParam]) -> String {
        let generics: Vec<String> = generics
            .iter()
            .map(|param| match param.kind {
                GenericKind::Type => self.text(param.name.span).to_string(),
                GenericKind::Effect => format!("effect {}", self.text(param.name.span)),
            })
            .collect();
        format!("<{}>", generics.join(", "))
    }

    fn fields(&self, fields: &[FieldDecl]) -> String {
        let fields: Vec<String> = fields
            .iter()
            .map(|field| {
                let mutable = if field.mutable { "mut " } else { "" };
                format!("{mutable}{}: {}", self.text(field.name.span), self.ty(&field.ty))
            })
            .collect();
        format!("{{ {} }}", fields.join(", "))
    }
}

/// The type of `let x: <ty> = 0;` after a round trip through the tree.
fn round_trip(ty: &str) -> String {
    let source = format!("let x: {ty} = 0;");
    let program = parse(&source);
    let StmtDetail::Let(binding) = &program.surface.stmt(StmtId(0)).detail else {
        panic!("{source}: no binding");
    };
    let ty = binding.ty.as_ref().expect("the type is written");
    Printer { source: &source }.ty(ty)
}

#[test]
fn every_type_form_parses_into_its_tree() {
    for ty in [
        "i64",
        "()",
        "!",
        "Vec<i64>",
        "Map<str, Vec<Option<i64>>>",
        "(i64, str)",
        "(i64,)",
        "((i64, str), Vec<(i64, i64)>)",
        "fn()",
        "fn(i64, str) -> bool",
        "fn(fn(T) -> U / {..E}) -> Vec<U>",
        "fn() / {Print}",
        "fn(T) -> ! / {Print, Read, ..E}",
        "fn() -> i64 / {}",
        "Handler<T, T, {Read}, {..E}>",
        "Handler<i64, (str, i64), {Read, Write}, {}>",
    ] {
        assert_eq!(round_trip(ty), ty);
    }
    for (written, canonical) in [
        ("(i64)", "i64"),
        ("fn(T) -> U / E", "fn(T) -> U / {..E}"),
        ("Handler<T, U, {Read,}, E>", "Handler<T, U, {Read}, {..E}>"),
        // The row belongs to the innermost `fn`.
        ("fn() -> fn() -> i64 / E", "fn() -> fn() -> i64 / {..E}"),
        ("fn() -> (fn() -> i64) / E", "fn() -> fn() -> i64 / {..E}"),
    ] {
        assert_eq!(round_trip(written), canonical, "{written}");
    }
}

#[test]
fn a_type_span_covers_what_was_written() {
    let source = "let f: fn( Vec<i64> ) -> (str) / {Print, ..E} = 0;";
    let program = parse(source);
    let StmtDetail::Let(binding) = &program.surface.stmt(StmtId(0)).detail else {
        panic!("no binding");
    };
    let ty = binding.ty.as_ref().unwrap();
    assert_eq!(ty.span.text(source), "fn( Vec<i64> ) -> (str) / {Print, ..E}");
    let TypeKind::Fn {
        params,
        ret,
        effects,
    } = &ty.kind
    else {
        panic!("not a fn type: {ty:?}");
    };
    assert_eq!(params[0].span.text(source), "Vec<i64>");
    assert_eq!(ret.as_ref().unwrap().span.text(source), "(str)");
    assert_eq!(effects.as_ref().unwrap().span.text(source), "{Print, ..E}");
}

#[test]
fn a_binding_records_its_name_mutability_and_type() {
    let source = "let a = 1; let mut bee: Vec<i64> = [];";
    let program = parse(source);
    let binding = |id| match &program.surface.stmt(StmtId(id)).detail {
        StmtDetail::Let(binding) => binding,
        other => panic!("not a binding: {other:?}"),
    };
    assert_eq!(binding(0).name.text(source), "a");
    assert!(!binding(0).mutable && binding(0).ty.is_none());
    assert_eq!(binding(1).name.text(source), "bee");
    assert!(binding(1).mutable && binding(1).ty.is_some());
}

#[test]
fn a_function_records_its_signature() {
    let source = "fn map<T, U, effect E>(xs: Vec<T>, f: fn(T) -> U / E, rest) -> Vec<U> / {Print, ..E} { xs }
                  fn plain() {}";
    let program = parse(source);
    let printer = Printer { source };
    let mut functions = program.arena.stmts.iter().zip(0..).filter_map(|(stmt, id)| match stmt {
        Stmt::Fn {
            params_start,
            params_count,
            ..
        } => Some((StmtId(id), *params_start, *params_count)),
        _ => None,
    });

    let (id, params_start, params_count) = functions.next().unwrap();
    let StmtDetail::Fn(signature) = &program.surface.stmt(id).detail else {
        panic!("a fn item without its signature");
    };
    assert_eq!(signature.name.text(source), "map");
    assert_eq!(printer.generics(&signature.generics), "<T, U, effect E>");
    assert_eq!(
        printer.arrow(signature.ret.as_ref(), signature.effects.as_ref()),
        " -> Vec<U> / {Print, ..E}"
    );
    let params: Vec<(&str, Option<String>)> = program
        .surface
        .params(params_start, params_count)
        .iter()
        .map(|param| (param.name.text(source), param.ty.as_ref().map(|ty| printer.ty(ty))))
        .collect();
    assert_eq!(
        params,
        [
            ("xs", Some("Vec<T>".to_string())),
            ("f", Some("fn(T) -> U / {..E}".to_string())),
            ("rest", None),
        ]
    );

    let (id, ..) = functions.next().unwrap();
    let StmtDetail::Fn(signature) = &program.surface.stmt(id).detail else {
        panic!("a fn item without its signature");
    };
    assert!(signature.ret.is_none() && signature.effects.is_none());
}

#[test]
fn a_closure_records_its_return_type() {
    let source = "|x: i64, y| -> (i64, i64) { (x, y) }; |x| x;";
    let program = parse(source);
    let returns: Vec<Option<&str>> = program
        .arena
        .exprs
        .iter()
        .zip(0..)
        .filter(|(expr, _)| matches!(expr, Expr::Closure { .. }))
        .map(|(_, id)| match &program.surface.expr(ExprId(id)).detail {
            ExprDetail::Closure { ret } => ret.as_ref().map(|ty| ty.span.text(source)),
            other => panic!("a closure without its detail: {other:?}"),
        })
        .collect();
    assert_eq!(returns, [Some("(i64, i64)"), None]);
}

#[test]
fn declarations_are_listed_in_source_order() {
    let source = "struct Counter<T> { id: str, mut value: T, }
         enum MissionEvent { Launch { mission_id: str, fuel: i64 }, Abort(str, i64), Complete }
         effect Fail(msg: str) -> !;
         host effect Ask(prompt: str) -> str;
         effect Tick();
         struct Empty {}";
    let program = parse(source);
    let printer = Printer { source };
    let effect = |decl: &EffectDecl| {
        let params: Vec<String> = decl
            .params
            .iter()
            .map(|param| format!("{}: {}", param.name.span.text(source), printer.ty(&param.ty)))
            .collect();
        format!(
            "{}effect {}({}){}",
            if decl.is_host { "host " } else { "" },
            decl.name.span.text(source),
            params.join(", "),
            printer.arrow(decl.ret.as_ref(), None)
        )
    };
    let written: Vec<String> = program
        .surface
        .declarations()
        .map(|(_, declaration)| match declaration {
            Declaration::Struct(decl) => format!(
                "struct {}{} {}",
                decl.name.span.text(source),
                printer.generics(&decl.generics),
                printer.fields(&decl.fields)
            ),
            Declaration::Enum(decl) => {
                let variants: Vec<String> = decl
                    .variants
                    .iter()
                    .map(|variant| {
                        let name = variant.name.span.text(source);
                        match &variant.payload {
                            Payload::Unit => name.to_string(),
                            Payload::Tuple(types) => format!("{name}({})", printer.list(types)),
                            Payload::Struct(fields) => format!("{name} {}", printer.fields(fields)),
                        }
                    })
                    .collect();
                format!("enum {} {{ {} }}", decl.name.span.text(source), variants.join(", "))
            }
            Declaration::Effect(decl) => effect(decl),
        })
        .collect();
    assert_eq!(
        written,
        [
            "struct Counter<T> { id: str, mut value: T }",
            "enum MissionEvent { Launch { mission_id: str, fuel: i64 }, Abort(str, i64), Complete }",
            "effect Fail(msg: str) -> !",
            "host effect Ask(prompt: str) -> str",
            "effect Tick()",
            "struct Empty<> {  }",
        ]
    );
    let spans: Vec<&str> = program
        .surface
        .declarations()
        .map(|(id, _)| program.surface.stmt(id).span.text(source))
        .collect();
    assert_eq!(spans[2], "effect Fail(msg: str) -> !;");
    assert_eq!(spans[5], "struct Empty {}");
}

/// The source text of every expression, in the order the nodes were made.
fn expr_texts(source: &str) -> Vec<String> {
    let program = parse(source);
    (0..program.arena.exprs.len() as u32)
        .map(|id| program.surface.expr(ExprId(id)).span.text(source).to_string())
        .collect()
}

#[test]
fn an_expression_span_covers_the_whole_expression() {
    for source in [
        "1",
        "-1.5",
        "\"text\"",
        "()",
        "name",
        "Math::floor",
        "a + b * c",
        "!a && b",
        "a as f64",
        "f(a, b)",
        "a.b.c",
        "a[0]",
        "a.b = c",
        "[a, b,]",
        "(a, b)",
        "(a + b)",
        "((a) + (b)) * c",
        "{ a: 1 }",
        "P { a: 1 }",
        "|a, b| a",
        "|| { a }",
        "|a: i64| -> i64 { a }",
        "{ a; b }",
        "if a { b } else if c { d } else { e }",
        "if a { b }",
        "match a { 1 => b, n if n => c, }",
        "while a { b; }",
        "for x in xs { x; }",
        "for i in 0..n { i; }",
        "while a { [break, continue] }",
        "return a + b",
        "return",
        "perform Ask!(a, b)",
        "handle { a } with { Ask!(x, resume) -> resume(x), return(v) -> v }",
        "handle { a } with h",
        "handler { Ask!(resume) -> resume(1) }",
    ] {
        // The outermost node is made last and spans all of the text.
        let padded = format!("  {source}  ");
        let texts = expr_texts(&padded);
        assert_eq!(texts.last().map(String::as_str), Some(source), "{texts:?}");
    }
}

#[test]
fn operands_have_spans_of_their_own() {
    let texts = expr_texts("total + (rate as f64) * f(x.len, [1][0])");
    for expected in [
        "total",
        "(rate as f64)",
        "x",
        "x.len",
        "[1]",
        "[1][0]",
        "f",
        "f(x.len, [1][0])",
        "(rate as f64) * f(x.len, [1][0])",
    ] {
        assert!(texts.iter().any(|text| text == expected), "{expected}: {texts:?}");
    }
}

#[test]
fn a_statement_span_includes_its_semicolon() {
    let source = "let a = 1;  a + 1;  if a { b }  fn f() { a }  effect E();";
    let program = parse(source);
    let roots = program
        .arena
        .get_stmt_list(program.arena.root.stmts_start, program.arena.root.stmts_count);
    let texts: Vec<&str> = roots
        .iter()
        .map(|id| program.surface.stmt(*id).span.text(source))
        .collect();
    assert_eq!(
        texts,
        ["let a = 1;", "a + 1;", "if a { b }", "fn f() { a }", "effect E();"]
    );
}

#[test]
fn a_pattern_has_a_span() {
    let source = "match v { -1 => 0, (a, [_, b]) => 0, { key: c, short } => 0, ((d)) => 0, () => 0 }";
    let program = parse(source);
    let texts: Vec<&str> = (0..program.arena.patterns.len() as u32)
        .map(|id| program.surface.pattern(vuzol::ast::PatternId(id)).text(source))
        .collect();
    assert_eq!(
        texts,
        [
            "-1",
            "a",
            "_",
            "b",
            "[_, b]",
            "(a, [_, b])",
            "c",
            "short",
            "{ key: c, short }",
            "((d))",
            "()"
        ]
    );
    let keys: Vec<&str> = (0..program.arena.pattern_fields.len() as u32)
        .map(|index| program.surface.pattern_key(index).text(source))
        .collect();
    assert_eq!(keys, ["key", "short"]);
}

#[test]
fn a_name_inside_an_expression_has_a_span() {
    for (source, name) in [
        ("counter.value", "value"),
        ("Math::floor", "floor"),
        ("perform Ask!(1)", "Ask"),
        ("for item in xs { 1; }", "item"),
        ("for i in 0..9 { 1; }", "i"),
        ("handle { 1 } with { return(done) -> done }", "done"),
        ("handler { return(done) -> done }", "done"),
    ] {
        let program = parse(source);
        let last = ExprId(program.arena.exprs.len() as u32 - 1);
        match program.surface.expr(last).detail {
            ExprDetail::Name(span) => assert_eq!(span.text(source), name, "{source}"),
            ref other => panic!("{source}: {other:?}"),
        }
    }
    let source = "handle { { size: 1 } } with { Ask!(question, resume) -> 1 }";
    let program = parse(source);
    assert_eq!(program.surface.prop_key(0).text(source), "size");
    assert_eq!(program.surface.clause_effect(0).text(source), "Ask");
    let params: Vec<&str> = program
        .surface
        .params(0, 2)
        .iter()
        .map(|param| param.name.text(source))
        .collect();
    assert_eq!(params, ["question", "resume"]);
}

#[test]
fn the_tables_of_a_later_parse_start_where_its_nodes_do() {
    let first = parse("fn f(a: i64) -> i64 { match a { 1 => { x: 1 }, {y} => y, _ => a } }");
    let nodes = first.arena.exprs.len() as u32;
    let source = "let later = |b| b + 1;";
    let second = Parser::with_state(source, first.strings, first.arena)
        .unwrap()
        .parse_program()
        .unwrap();
    assert_eq!(second.surface.expr(ExprId(nodes)).span.text(source), "b");
    let last = StmtId(second.arena.stmts.len() as u32 - 1);
    assert_eq!(second.surface.stmt(last).span.text(source), source);
    let params = second.arena.param_lists.len() as u32;
    assert_eq!(second.surface.params(params - 1, 1)[0].name.text(source), "b");
}
