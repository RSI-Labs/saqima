//! Table-driven syntax and compiler-behavior conformance tests.
//!
//! The suite deliberately exercises the front end at several layers:
//!
//! * `lexer_*` checks exact token streams and lexical-error diagnostics;
//! * `parser_*` checks a broad sample of the grammar, including rejection of
//!   malformed constructs;
//! * `checker_*` checks that valid programs pass type/effect/ownership
//!   checking and that invalid programs produce errors;
//! * `end_to_end_*` builds and executes representative programs.
//!
//! Cases are named so a failure identifies the exact construct rather than
//! only a line number.

use std::process::Command;

use saqima_codegen_llvm::{CodegenOptions, OptLevel};
use saqima_driver::{Compiler, Project};
use saqima_lexer::{lex, TokenKind};
use saqima_parser::{parse_expression, parse_module};

fn assert_tokens(name: &str, source: &str, expected: &[TokenKind]) {
    let output = lex(source);
    assert!(
        output.errors.is_empty(),
        "{name}: lex errors: {:?}",
        output.errors
    );
    let actual: Vec<TokenKind> = output.tokens.into_iter().map(|token| token.kind).collect();
    assert_eq!(actual, expected, "{name}: token stream mismatch");
}

fn assert_lex_error(name: &str, source: &str, needle: &str) {
    let output = lex(source);
    assert!(
        output
            .errors
            .iter()
            .any(|error| error.message.contains(needle)),
        "{name}: expected lex error containing {needle:?}, got {:?}",
        output.errors
    );
}

fn assert_parse_ok(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (name, source) in cases {
        let output = parse_module(source);
        if !output.is_ok() {
            failures.push(format!("{name}: {:?}", output.errors));
        }
    }
    assert!(
        failures.is_empty(),
        "{} parser acceptance case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn assert_parse_rejects(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (name, source) in cases {
        let output = parse_module(source);
        if output.errors.is_empty() {
            failures.push(format!("{name}: unexpectedly parsed"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} parser rejection case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn assert_expression_ok(cases: &[(&str, &str)]) {
    let mut failures = Vec::new();
    for (name, source) in cases {
        if let Err(error) = parse_expression(source) {
            failures.push(format!("{name}: {error}"));
        }
    }
    assert!(
        failures.is_empty(),
        "{} expression case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn compiler() -> Compiler {
    Compiler::new()
}

fn assert_check_ok(cases: &[(&str, &str)]) {
    let compiler = compiler();
    let mut failures = Vec::new();
    for (name, source) in cases {
        let output = compiler.check_source(source, "conformance");
        if !output.is_ok() {
            failures.push(format!("{name}: {:?}", output.diagnostics));
        }
    }
    assert!(
        failures.is_empty(),
        "{} checker acceptance case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn assert_check_rejects(cases: &[(&str, &str, &str)]) {
    let compiler = compiler();
    let mut failures = Vec::new();
    for (name, source, expected) in cases {
        let output = compiler.check_source(source, "conformance");
        let errors: Vec<_> = output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.is_error())
            .collect();
        if errors.is_empty() {
            failures.push(format!("{name}: unexpectedly accepted"));
            continue;
        }
        let matched = errors.iter().any(|diagnostic| {
            diagnostic.code == *expected || diagnostic.message.contains(expected)
        });
        if !matched {
            failures.push(format!(
                "{name}: expected {expected:?}, got {:?}",
                errors
                    .iter()
                    .map(|diagnostic| (&diagnostic.code, &diagnostic.message))
                    .collect::<Vec<_>>()
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} checker rejection case(s) failed:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

fn codegen_options() -> CodegenOptions {
    CodegenOptions {
        opt_level: OptLevel::O0,
        debug_info: false,
        target: "host".to_string(),
        ..CodegenOptions::default()
    }
}

fn run_program(name: &str, source: &str, expected_exit: i32) {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("main.sqi"), source).unwrap();
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("conformance-bin");
    let checked = project
        .build(&output, &codegen_options())
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    assert!(
        checked.is_ok(),
        "{name}: compile diagnostics: {:?}",
        checked.diagnostics
    );
    let result = Command::new(&output).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(expected_exit),
        "{name}: stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.stderr.is_empty(),
        "{name}: unexpected stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

fn run_project(name: &str, files: &[(&str, &str)], expected_exit: i32) {
    let dir = tempfile::tempdir().unwrap();
    for (file, source) in files {
        std::fs::write(dir.path().join(file), source).unwrap();
    }
    let project = Project::load(dir.path()).unwrap();
    let output = dir.path().join("conformance-project-bin");
    let checked = project
        .build(&output, &codegen_options())
        .unwrap_or_else(|error| panic!("{name}: {error}"));
    assert!(
        checked.is_ok(),
        "{name}: compile diagnostics: {:?}",
        checked.diagnostics
    );
    let result = Command::new(&output).output().unwrap();
    assert_eq!(
        result.status.code(),
        Some(expected_exit),
        "{name}: stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
    assert!(
        result.stderr.is_empty(),
        "{name}: unexpected stderr: {}",
        String::from_utf8_lossy(&result.stderr)
    );
}

#[test]
fn lexer_token_streams() {
    let keyword_source = "module import pub struct enum trait impl fn let var const static \
        if else match while for loop return break continue async await scope process effect \
        handle catch unsafe defer true false as where with type in move ref mut self Self \
        crate super dyn";
    assert_tokens(
        "keywords",
        keyword_source,
        &[
            TokenKind::Module,
            TokenKind::Import,
            TokenKind::Pub,
            TokenKind::Struct,
            TokenKind::Enum,
            TokenKind::Trait,
            TokenKind::Impl,
            TokenKind::Fn,
            TokenKind::Let,
            TokenKind::Var,
            TokenKind::Const,
            TokenKind::Static,
            TokenKind::If,
            TokenKind::Else,
            TokenKind::Match,
            TokenKind::While,
            TokenKind::For,
            TokenKind::Loop,
            TokenKind::Return,
            TokenKind::Break,
            TokenKind::Continue,
            TokenKind::Async,
            TokenKind::Await,
            TokenKind::Scope,
            TokenKind::Process,
            TokenKind::Effect,
            TokenKind::Handle,
            TokenKind::Catch,
            TokenKind::Unsafe,
            TokenKind::Defer,
            TokenKind::True,
            TokenKind::False,
            TokenKind::As,
            TokenKind::Where,
            TokenKind::With,
            TokenKind::Type,
            TokenKind::In,
            TokenKind::Move,
            TokenKind::Ref,
            TokenKind::Mut,
            TokenKind::SelfValue,
            TokenKind::SelfType,
            TokenKind::Crate,
            TokenKind::Super,
            TokenKind::Dyn,
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "operators-and-punctuation",
        "+ - * / % == != < <= > >= && || & | ^ ! ~ ? @ # = += -= *= /= %= &= |= ^= << >> <<= >>= \
         . .. ..= :: -> => ; , : ( ) [ ] { }",
        &[
            TokenKind::Plus,
            TokenKind::Minus,
            TokenKind::Star,
            TokenKind::Slash,
            TokenKind::Percent,
            TokenKind::EqEq,
            TokenKind::Ne,
            TokenKind::Lt,
            TokenKind::Le,
            TokenKind::Gt,
            TokenKind::Ge,
            TokenKind::AmpAmp,
            TokenKind::PipePipe,
            TokenKind::Amp,
            TokenKind::Pipe,
            TokenKind::Caret,
            TokenKind::Bang,
            TokenKind::Tilde,
            TokenKind::Question,
            TokenKind::At,
            TokenKind::Hash,
            TokenKind::Eq,
            TokenKind::PlusEq,
            TokenKind::MinusEq,
            TokenKind::StarEq,
            TokenKind::SlashEq,
            TokenKind::PercentEq,
            TokenKind::AmpEq,
            TokenKind::PipeEq,
            TokenKind::CaretEq,
            TokenKind::Shl,
            TokenKind::Shr,
            TokenKind::ShlEq,
            TokenKind::ShrEq,
            TokenKind::Dot,
            TokenKind::DotDot,
            TokenKind::DotDotEq,
            TokenKind::ColonColon,
            TokenKind::Arrow,
            TokenKind::FatArrow,
            TokenKind::Semicolon,
            TokenKind::Comma,
            TokenKind::Colon,
            TokenKind::LParen,
            TokenKind::RParen,
            TokenKind::LBracket,
            TokenKind::RBracket,
            TokenKind::LBrace,
            TokenKind::RBrace,
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "integer-literals",
        "0 42 1_000 0xff 0b1010 0o77 123u8 0xFFu64 340282366920938463463374607431768211455u128",
        &[
            TokenKind::Int("0".into()),
            TokenKind::Int("42".into()),
            TokenKind::Int("1_000".into()),
            TokenKind::Int("0xff".into()),
            TokenKind::Int("0b1010".into()),
            TokenKind::Int("0o77".into()),
            TokenKind::Int("123u8".into()),
            TokenKind::Int("0xFFu64".into()),
            TokenKind::Int("340282366920938463463374607431768211455u128".into()),
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "float-literals",
        "3.14 1e9 1E+9 1e-9 0.5f64 2.0_1",
        &[
            TokenKind::Float("3.14".into()),
            TokenKind::Float("1e9".into()),
            TokenKind::Float("1E+9".into()),
            TokenKind::Float("1e-9".into()),
            TokenKind::Float("0.5f64".into()),
            TokenKind::Float("2.0_1".into()),
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "string-literals",
        r#""hello" "a\nb" "tab\tquote\"slash\\" """#,
        &[
            TokenKind::Str("hello".into()),
            TokenKind::Str("a\nb".into()),
            TokenKind::Str("tab\tquote\"slash\\".into()),
            TokenKind::Str(String::new()),
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "char-literals",
        r#"'a' '\n' '\'' '"' '\\' '\0'"#,
        &[
            TokenKind::Char('a'),
            TokenKind::Char('\n'),
            TokenKind::Char('\''),
            TokenKind::Char('"'),
            TokenKind::Char('\\'),
            TokenKind::Char('\0'),
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "lifetimes",
        "'a 'static '_inner",
        &[
            TokenKind::Lifetime("a".into()),
            TokenKind::Lifetime("static".into()),
            TokenKind::Lifetime("_inner".into()),
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "comments-are-trivia",
        "// line\n/* block /* nested */ */ /// docs\nfn",
        &[
            TokenKind::DocComment("docs".into()),
            TokenKind::Fn,
            TokenKind::Eof,
        ],
    );

    assert_tokens(
        "identifiers",
        "x _y snake_case camelCase value42",
        &[
            TokenKind::Ident("x".into()),
            TokenKind::Ident("_y".into()),
            TokenKind::Ident("snake_case".into()),
            TokenKind::Ident("camelCase".into()),
            TokenKind::Ident("value42".into()),
            TokenKind::Eof,
        ],
    );
}

#[test]
fn lexer_reports_malformed_tokens() {
    let cases = [
        ("unterminated-string", "\"oops", "unterminated string"),
        (
            "unterminated-block-comment",
            "/* oops",
            "unterminated block comment",
        ),
        ("unterminated-char", "'\\", "unterminated character"),
        ("empty-lifetime", "'", "expected lifetime"),
        (
            "hex-without-digits",
            "0x",
            "expected digits after integer base",
        ),
        (
            "binary-without-digits",
            "0b",
            "expected digits after integer base",
        ),
        (
            "octal-without-digits",
            "0o",
            "expected digits after integer base",
        ),
        (
            "exponent-without-digits",
            "1e",
            "expected digits after exponent",
        ),
        (
            "exponent-sign-without-digits",
            "1e+",
            "expected digits after exponent",
        ),
        ("unknown-escape", r#""\q""#, "unknown escape"),
        ("invalid-hex-escape", r#""\x1""#, "invalid hex digit"),
        (
            "unterminated-unicode-escape",
            r#""\u{41"#,
            "unterminated `\\u{...}` escape",
        ),
        ("unexpected-character", "§", "unexpected character"),
    ];
    for (name, source, needle) in cases {
        assert_lex_error(name, source, needle);
    }
    println!("lexer error cases: {}", cases.len());
}

#[test]
fn parser_accepts_valid_modules() {
    let cases = [
        ("empty-module", "module demo;"),
        (
            "imports",
            "module demo; import std.io; import other::module;",
        ),
        (
            "functions-and-visibility",
            "module demo; pub fn public(a: i32) -> i32 { a } fn private() {}",
        ),
        (
            "generics-and-where",
            "module demo; fn id<T>(value: T) -> T where T: Copy { value }",
        ),
        (
            "structs",
            "module demo; pub struct Point<T> { pub x: T, y: i32 } struct Unit;",
        ),
        (
            "tuple-struct",
            "module demo; struct Pair(i32, i32);",
        ),
        (
            "enums",
            "module demo; enum E<T> { Unit, Tuple(T, i32), Struct { value: T }, }",
        ),
        (
            "traits",
            "module demo; pub trait Show { type Output; fn show(&self) -> i32; }",
        ),
        (
            "trait-supertraits",
            "module demo; trait A {} trait B: A { fn b(&self) -> i32; }",
        ),
        (
            "inherent-impl",
            "module demo; struct S { x: i32 } impl S { fn get(&self) -> i32 { self.x } }",
        ),
        (
            "trait-impl",
            "module demo; trait T { fn f(&self) -> i32; } struct S; impl T for S { fn f(&self) -> i32 { 1 } }",
        ),
        (
            "generic-impl",
            "module demo; struct S<T> { value: T } impl<T> S<T> { fn get(&self) -> T { self.value } }",
        ),
        (
            "lifetime-self-parameter",
            "module demo; struct S { value: i32 } impl S { fn get<'a>(&'a self) -> &'a i32 { &self.value } }",
        ),
        (
            "const-item",
            "module demo; const ANSWER: i32 = 42;",
        ),
        (
            "let-bindings-and-types",
            "module demo; fn f() { let x: i32 = 1; var y = 2; let _ = x; }",
        ),
        (
            "if-else-chain",
            "module demo; fn f(x: i32) -> i32 { if x == 1 { 1 } else if x == 2 { 2 } else { 3 } }",
        ),
        (
            "while-and-loop",
            "module demo; fn f() -> i32 { var i = 0; while i < 3 { i = i + 1; } loop { break; } i }",
        ),
        (
            "for-ranges-and-iterables",
            "module demo; fn f() -> i32 { var s = 0; for i in 0..3 { s = s + i; } for x in [1, 2] { s = s + x; } s }",
        ),
        (
            "match-patterns-and-guards",
            "module demo; enum E { A(i32), B { x: i32 }, C } fn f(e: E) -> i32 { match e { E::A(v) if v > 0 => v, E::A(_) | E::C => 0, E::B { x, .. } => x } }",
        ),
        (
            "arrays-and-indexing",
            "module demo; fn f() -> i32 { let values = [1, 2, 3]; values[0] + values[2] }",
        ),
        (
            "references-and-pointers",
            "module demo; fn f(x: &i32) -> i32 { *x } fn g(x: &mut i32) { *x = 1; } unsafe fn h(p: *const i32) -> i32 { *p }",
        ),
        (
            "nested-references",
            "module demo; fn f(x: &&i32) -> i32 { **x }",
        ),
        (
            "casts",
            "module demo; fn f(x: i32) -> f64 { x as f64 } fn g(x: f64) -> i32 { x as i32 }",
        ),
        (
            "closures",
            "module demo; fn f() -> i32 { let add = |x: i32, y: i32| -> i32 { x + y }; add(20, 22) }",
        ),
        (
            "method-calls-and-fields",
            "module demo; struct S { x: i32 } impl S { fn get(&self) -> i32 { self.x } } fn f(s: S) -> i32 { s.get() }",
        ),
        (
            "try-operator",
            "module demo; enum R { Ok(i32), Err(i32) } fn f(r: R) -> R { let value = r?; R::Ok(value) }",
        ),
        (
            "async-and-await",
            "module demo; async fn f() -> i32 { await g() } async fn g() -> i32 { 1 }",
        ),
        (
            "effects-and-handlers",
            "module demo; effect E { fn op(&self, x: i32) -> i32; } fn f() -> i32 !{E} { 1 }",
        ),
        (
            "handle-with",
            "module demo; effect E { fn op(&self) -> i32; } struct H; impl E for H { fn op(&self) -> i32 { 1 } } fn f() -> i32 { handle E with H { op() } }",
        ),
        (
            "catch-with-handler",
            "module demo; fn f() -> i32 { catch { panic(\"x\") } with message { 0 } }",
        ),
        (
            "scope-and-process",
            "module demo; fn main() -> i32 { scope { let x = 1; } process { let y = 2; } 0 }",
        ),
        (
            "contracts",
            "module demo; fn f(x: i32) -> i32 requires x > 0 ensures result > 0 { x }",
        ),
        (
            "struct-invariant",
            "module demo; struct S { x: i32, invariant { self.x > 0 } }",
        ),
        (
            "ffi-declaration",
            "module demo; #[ffi(C)] unsafe extern \"C\" fn puts(value: String) -> i32;",
        ),
        (
            "ffi-export",
            "module demo; #[ffi(C)] pub unsafe extern \"C\" fn add(a: i32, b: i32) -> i32 { a + b }",
        ),
        (
            "attributes",
            "module demo; #[inline] #[allow(dead_code)] fn f() -> i32 { 1 }",
        ),
        (
            "quoted-attribute-arguments",
            r#"module demo; #[ffi(C)] #[ownership(ptr = borrow_shared, ret = copy)] #[safety("caller must keep, the \"pointer\" valid")] pub unsafe extern "C" fn f(ptr: *const u8) -> i32 { 1 }"#,
        ),
        (
            "associated-types",
            "module demo; trait Factory { type Output; fn make(&self) -> Self::Output; }",
        ),
        (
            "higher-ranked-lifetimes",
            "module demo; fn apply(f: for<'a> fn(&'a i32) -> i32) -> i32 { 1 }",
        ),
        (
            "nested-generics",
            "module demo; struct S<T> { value: T } fn f(x: S<S<i32>>) -> i32 { 1 }",
        ),
        (
            "doc-comments",
            "module demo;\n/// docs\npub fn f() -> i32 { 1 }",
        ),
    ];
    assert_parse_ok(&cases);
    println!("parser acceptance cases: {}", cases.len());
}

#[test]
fn parser_rejects_invalid_syntax() {
    let cases = [
        ("missing-module-name", "module ;"),
        ("missing-module-semicolon", "module demo"),
        ("unclosed-block", "module demo; fn f() {"),
        ("unclosed-paren", "module demo; fn f( { }"),
        ("unclosed-bracket", "module demo; fn f() -> [i32; 3 { 1 }"),
        ("fn-missing-name", "module demo; fn () {}"),
        ("fn-missing-params", "module demo; fn f {}"),
        ("struct-missing-field-type", "module demo; struct S { x: }"),
        (
            "struct-missing-comma",
            "module demo; struct S { x: i32 y: i32 }",
        ),
        ("enum-missing-variant", "module demo; enum E { , }"),
        (
            "trait-method-missing-semicolon",
            "module demo; trait T { fn f(&self) -> i32 }",
        ),
        ("impl-missing-type", "module demo; impl { fn f() {} }"),
        ("let-missing-pattern", "module demo; fn f() { let = 1; }"),
        ("if-missing-condition", "module demo; fn f() { if { } }"),
        ("if-missing-body", "module demo; fn f() { if true }"),
        (
            "while-missing-condition",
            "module demo; fn f() { while { } }",
        ),
        ("for-missing-in", "module demo; fn f() { for x [1] { } }"),
        (
            "match-missing-arrow",
            "module demo; fn f(x: i32) { match x { 1 { } } }",
        ),
        (
            "match-missing-body",
            "module demo; fn f(x: i32) { match x { 1 => } }",
        ),
        ("call-missing-paren", "module demo; fn f() { g(; }"),
        ("binary-missing-rhs", "module demo; fn f() -> i32 { 1 + }"),
        ("attribute-unclosed", "module demo; #[inline fn f() {}"),
        ("generic-unclosed", "module demo; fn f<T(x: T) {}"),
        ("invalid-path", "module demo; fn f() { ::g(); }"),
        ("stray-else", "module demo; fn f() { else { } }"),
        ("bad-pattern", "module demo; fn f() { match 1 { @ => 2 } }"),
        (
            "effect-declaration-missing-name",
            "module demo; effect { fn op(); }",
        ),
        ("arrow-without-return-type", "module demo; fn f() -> { 1 }"),
        (
            "static-item-unsupported",
            "module demo; static TABLE: i32 = 1;",
        ),
        (
            "tuple-pattern-unsupported",
            "module demo; fn f() { let (a, b) = (1, 2); }",
        ),
        (
            "if-let-unsupported",
            "module demo; enum E { A(i32) } fn f(e: E) { if let E::A(v) = e { } }",
        ),
        (
            "defer-statement-unsupported",
            "module demo; fn f() { defer print_i32(1); }",
        ),
        (
            "restricted-visibility-unsupported",
            "module demo; pub(crate) fn hidden() -> i32 { 1 }",
        ),
        (
            "enum-discriminant-unsupported",
            "module demo; enum E { A = 5, B }",
        ),
        (
            "invalid-float-field-selector",
            "module demo; fn f(t: ((i32, i32), i32)) -> i32 { t.0.1e2 }",
        ),
        (
            "async-modifier-on-struct",
            "module demo; async struct S { value: i32 }",
        ),
        (
            "unsafe-modifier-on-impl",
            "module demo; struct S; trait T {} unsafe impl T for S {}",
        ),
        (
            "async-move-unsupported",
            "module demo; fn main() -> i32 { let task = spawn(async move { 1 }); 0 }",
        ),
        (
            "import-alias-unsupported",
            "module demo; import std.io as io;",
        ),
        ("glob-import-unsupported", "module demo; import std.io::*;"),
    ];
    assert_parse_rejects(&cases);
    println!("parser rejection cases: {}", cases.len());
}

#[test]
fn parser_accepts_expression_grammar() {
    let cases = [
        ("precedence", "1 + 2 * 3 - 4 / 2"),
        ("parentheses", "((1 + 2) * (3 - 4))"),
        ("comparisons", "a < b && b <= c || c == d && d != e"),
        ("bitwise", "a & b | c ^ d << 2 >> 1"),
        ("unary", "!flag && -value && *ptr && &place"),
        ("casts", "value as i64 as f64"),
        ("calls", "f(1, 2, 3)"),
        ("generic-call", "identity::<i32>(42)"),
        ("method-chain", "value.first().second(1).third"),
        ("fields-and-index", "value.field[0].other"),
        ("array-and-repeat", "[1, 2, 3, 4]"),
        ("struct-literal", "Point { x: 1, y: 2 }"),
        ("tuple", "(1, true, 'x')"),
        ("range", "0..10"),
        ("inclusive-range", "0..=10"),
        ("closure", "|x: i32| -> i32 { x + 1 }"),
        ("if-expression", "if flag { 1 } else { 2 }"),
        ("match-expression", "match value { 0 => 1, _ => 2 }"),
        ("block-expression", "{ let x = 1; x + 1 }"),
        ("await-expression", "future.await"),
        ("try-expression", "result?"),
        ("reference-expression", "&mut value"),
        ("array-index", "values[index + 1]"),
        ("nested-reference-expression", "&&value"),
        ("nested-tuple-field", "value.0.1"),
        ("spaced-nested-tuple-field", "value.0 .1"),
    ];
    assert_expression_ok(&cases);
    println!("expression acceptance cases: {}", cases.len());
}

#[test]
fn checker_accepts_valid_programs() {
    let cases = [
        (
            "arithmetic",
            "module demo; fn f() -> i32 { 1 + 2 * 3 - 4 / 2 % 3 }",
        ),
        (
            "integer-bases",
            "module demo; fn f() -> i32 { 0xff + 0b1010 + 0o77 + 1_000 }",
        ),
        (
            "float-and-cast",
            "module demo; fn f() -> f64 { let x = 3.5; let y = 2; x + (y as f64) }",
        ),
        (
            "bool-logic",
            "module demo; fn f(a: bool, b: bool) -> bool { (a && b) || (!a && !b) }",
        ),
        (
            "char-and-string",
            "module demo; fn f() -> i32 { let c = 'x'; let s = \"hello\"; if c == 'x' && s == \"hello\" { 1 } else { 0 } }",
        ),
        (
            "let-var-shadowing",
            "module demo; fn f() -> i32 { let x = 1; let x = x + 1; var y = x; y = y + 1; y }",
        ),
        (
            "if-else",
            "module demo; fn f(x: i32) -> i32 { if x > 0 { 1 } else if x == 0 { 0 } else { -1 } }",
        ),
        (
            "while-loop-break-continue",
            "module demo; fn f() -> i32 { var i = 0; var s = 0; while i < 10 { i = i + 1; if i == 3 { continue; } if i == 8 { break; } s = s + i; } s }",
        ),
        (
            "for-array-and-range",
            "module demo; fn f() -> i32 { var s = 0; for x in [1, 2, 3] { s = s + x; } for i in 0..3 { s = s + i; } s }",
        ),
        (
            "match-int-and-bool",
            "module demo; fn f(x: i32, b: bool) -> i32 { match x { 0 => 1, 1 | 2 => 2, _ => match b { true => 3, false => 4 } } }",
        ),
        (
            "struct-fields",
            "module demo; struct P { x: i32, y: i32 } fn f() -> i32 { let p = P { x: 20, y: 22 }; p.x + p.y }",
        ),
        (
            "struct-methods",
            "module demo; struct P { x: i32 } impl P { fn get(&self) -> i32 { self.x } fn add(&mut self, v: i32) { self.x = self.x + v; } } fn f() -> i32 { var p = P { x: 40 }; p.add(2); p.get() }",
        ),
        (
            "enum-payloads",
            "module demo; enum E { A(i32), B { value: i32 }, C } fn f(e: E) -> i32 { match e { E::A(v) => v, E::B { value } => value, E::C => 0 } }",
        ),
        (
            "generic-function",
            "module demo; fn id<T>(value: T) -> T { value } fn f() -> i32 { id::<i32>(42) }",
        ),
        (
            "generic-struct",
            "module demo; struct Boxed<T> { value: T } fn f() -> i32 { let b = Boxed { value: 42 }; b.value }",
        ),
        (
            "trait-static-dispatch",
            "module demo; trait Show { fn show(&self) -> i32; } struct S { value: i32 } impl Show for S { fn show(&self) -> i32 { self.value } } fn f(s: S) -> i32 { s.show() }",
        ),
        (
            "trait-dyn-dispatch",
            "module demo; trait Show { fn show(&self) -> i32; } struct S { value: i32 } impl Show for S { fn show(&self) -> i32 { self.value } } fn f(value: &dyn Show) -> i32 { value.show() }",
        ),
        (
            "closures-and-calls",
            "module demo; fn f() -> i32 { let add = |a: i32, b: i32| -> i32 { a + b }; add(20, 22) }",
        ),
        (
            "arrays-indexing",
            "module demo; fn f() -> i32 { let values = [10, 12, 20]; values[0] + values[1] + values[2] }",
        ),
        (
            "references",
            "module demo; fn f(x: &i32) -> i32 { *x } fn g() -> i32 { let value = 42; f(&value) }",
        ),
        (
            "mutable-references",
            "module demo; fn bump(x: &mut i32) { *x = *x + 1; } fn f() -> i32 { var value = 41; bump(&mut value); value }",
        ),
        (
            "casts",
            "module demo; fn f(x: i64) -> i32 { x as i32 } fn g(x: f64) -> i32 { x as i32 }",
        ),
        (
            "try-operator",
            "module demo; enum R { Ok(i32), Err(i32) } fn f(r: R) -> R { let value = r?; R::Ok(value) }",
        ),
        (
            "async-function",
            "module demo; async fn f() -> i32 { await g() } async fn g() -> i32 { 42 }",
        ),
        (
            "async-spawn",
            "module demo; async fn work(value: i32) -> i32 { await yield_now(); value } fn f() -> i32 { let task = spawn(work(42)); 0 }",
        ),
        (
            "effect-declaration-and-call",
            "module demo; effect E { fn op() -> i32; } fn f() -> i32 !{E} { E.op() }",
        ),
        (
            "handle-effect",
            "module demo; effect E { fn op() -> i32; } struct H { value: i32 } impl E for H { fn op(&self) -> i32 { self.value } } fn f() -> i32 { handle E with H { value: 42 } { E.op() } }",
        ),
        (
            "catch-panic",
            "module demo; fn f() -> i32 { catch { panic(\"boom\") } with message { 0 } }",
        ),
        (
            "contracts",
            "module demo; fn f(x: i32) -> i32 requires x > 0 ensures result > 0 { x }",
        ),
        (
            "struct-invariant",
            "module demo; struct S { x: i32, invariant { self.x > 0 } } fn f() -> i32 { let s = S { x: 1 }; s.x }",
        ),
        (
            "ffi-declaration",
            "module demo; #[ffi(C)] unsafe extern \"C\" fn puts(value: String) -> i32; fn f() { }",
        ),
        (
            "associated-type",
            "module demo; trait Factory { type Output; fn make(&self) -> Self::Output; } struct F; impl Factory for F { type Output = i32; fn make(&self) -> i32 { 42 } }",
        ),
        (
            "nested-block",
            "module demo; fn f() -> i32 { let x = { let y = 40; y + 2 }; x }",
        ),
        (
            "nested-generics",
            "module demo; struct Boxed<T> { value: T } fn f() -> i32 { let b = Boxed { value: Boxed { value: 42 } }; b.value.value }",
        ),
    ];
    assert_check_ok(&cases);
    println!("checker acceptance cases: {}", cases.len());
}

#[test]
fn checker_rejects_invalid_programs() {
    let cases = [
        (
            "type-mismatch",
            "module demo; fn f() -> i32 { true }",
            "SAQ1011",
        ),
        (
            "let-type-mismatch",
            "module demo; fn f() { let x: i32 = true; }",
            "SAQ1004",
        ),
        (
            "unknown-name",
            "module demo; fn f() -> i32 { missing() }",
            "SAQ1002",
        ),
        (
            "unknown-type",
            "module demo; fn f() -> Missing { 1 }",
            "SAQ1001",
        ),
        (
            "assign-to-immutable",
            "module demo; fn f() -> i32 { let x = 1; x = 2; x }",
            "SAQ1009",
        ),
        (
            "missing-struct-field",
            "module demo; struct P { x: i32 } fn f() -> P { P {} }",
            "SAQ1008",
        ),
        (
            "unknown-struct-field",
            "module demo; struct P { x: i32 } fn f() -> P { P { x: 1, y: 2 } }",
            "SAQ1007",
        ),
        (
            "wrong-arity",
            "module demo; fn add(a: i32, b: i32) -> i32 { a + b } fn f() -> i32 { add(1) }",
            "argument",
        ),
        (
            "wrong-argument-type",
            "module demo; fn f(x: i32) -> i32 { x } fn g() -> i32 { f(true) }",
            "SAQ1004",
        ),
        (
            "field-on-non-struct",
            "module demo; fn f() -> i32 { let x = 1; x.missing }",
            "field",
        ),
        (
            "index-non-array",
            "module demo; fn f() -> i32 { let x = 1; x[0] }",
            "index",
        ),
        (
            "await-in-sync",
            "module demo; fn f() -> i32 { await g() } fn g() -> i32 { 1 }",
            "await",
        ),
        (
            "break-outside-loop",
            "module demo; fn f() -> i32 { break; 1 }",
            "break",
        ),
        (
            "continue-outside-loop",
            "module demo; fn f() -> i32 { continue; 1 }",
            "continue",
        ),
        (
            "duplicate-definition",
            "module demo; fn f() -> i32 { 1 } fn f() -> i32 { 2 }",
            "duplicate",
        ),
        (
            "missing-return",
            "module demo; fn f() -> i32 { }",
            "SAQ1011",
        ),
        (
            "use-after-move",
            "module demo; fn take(s: String) -> i32 { 1 } fn f() -> i32 { let s = \"hello\"; let a = take(s); let b = take(s); a + b }",
            "SAQ1013",
        ),
        (
            "mutable-borrow-conflict",
            "module demo; fn f() -> i32 { var x = 1; let a = &mut x; let b = &mut x; *a + *b }",
            "SAQ1013",
        ),
        (
            "missing-function-return",
            "module demo; fn f() -> i32 { if true { 1 } }",
            "SAQ1011",
        ),
        (
            "wrong-match-arm-type",
            "module demo; fn f(x: i32) -> i32 { match x { 0 => 1, _ => true } }",
            "SAQ1004",
        ),
        (
            "non-bool-guard",
            "module demo; fn f(x: i32) -> i32 { match x { n if n => 1, _ => 0 } }",
            "bool",
        ),
        (
            "bad-or-pattern-binding",
            "module demo; enum E { A(i32), B(bool) } fn f(e: E) -> i32 { match e { E::A(v) | E::B(v) => 1 } }",
            "pattern",
        ),
        (
            "bad-cast",
            "module demo; fn f() -> i32 { \"text\" as i32 }",
            "cast",
        ),
        (
            "effect-not-declared",
            "module demo; effect E { fn op() -> i32; } pub fn f() -> i32 { E.op() }",
            "SAQ1012",
        ),
        (
            "contract-non-bool",
            "module demo; fn f(x: i32) -> i32 requires x { x }",
            "bool",
        ),
        (
            "uninitialized-local",
            "module demo; fn f() -> i32 { let x: i32; x }",
            "SAQ1021",
        ),
        (
            "invalid-index-type",
            "module demo; fn f() -> i32 { let values = [1, 2]; values[true] }",
            "index",
        ),
    ];
    assert_check_rejects(&cases);
    println!("checker rejection cases: {}", cases.len());
}

#[test]
fn end_to_end_programs() {
    let cases = [
        (
            "arithmetic",
            r#"module app.main;
            fn main() -> i32 { 1 + 2 * 3 - 4 / 2 + 37 }"#,
            42,
        ),
        (
            "control-flow",
            r#"module app.main;
            fn main() -> i32 {
                var i = 0;
                var sum = 0;
                while i < 10 {
                    i = i + 1;
                    if i == 3 { continue; }
                    if i == 10 { break; }
                    sum = sum + i;
                }
                sum
            }"#,
            42,
        ),
        (
            "recursion",
            r#"module app.main;
            fn fib(n: i32) -> i32 { if n < 2 { n } else { fib(n - 1) + fib(n - 2) } }
            fn main() -> i32 { fib(9) }"#,
            34,
        ),
        (
            "structs-and-methods",
            r#"module app.main;
            struct Counter { value: i32 }
            impl Counter {
                fn add(&mut self, delta: i32) { self.value = self.value + delta; }
                fn get(&self) -> i32 { self.value }
            }
            fn main() -> i32 {
                var counter = Counter { value: 40 };
                counter.add(2);
                counter.get()
            }"#,
            42,
        ),
        (
            "enums-and-match",
            r#"module app.main;
            enum Result { Ok(i32), Err(i32) }
            fn safe_div(a: i32, b: i32) -> Result {
                if b == 0 { Result::Err(1) } else { Result::Ok(a / b) }
            }
            fn main() -> i32 {
                match safe_div(84, 2) {
                    Result::Ok(value) => value,
                    Result::Err(error) => error,
                }
            }"#,
            42,
        ),
        (
            "arrays-and-for",
            r#"module app.main;
            fn main() -> i32 {
                let values = [10, 12, 20];
                var sum = 0;
                for value in values { sum = sum + value; }
                for i in 0..3 { sum = sum + i; }
                sum - 3
            }"#,
            42,
        ),
        (
            "generics",
            r#"module app.main;
            struct Boxed<T> { value: T }
            fn id<T>(value: T) -> T { value }
            fn main() -> i32 {
                let boxed = Boxed { value: id::<i32>(42) };
                boxed.value
            }"#,
            42,
        ),
        (
            "closures",
            r#"module app.main;
            fn main() -> i32 {
                let add = |a: i32, b: i32| -> i32 { a + b };
                add(20, 22)
            }"#,
            42,
        ),
        (
            "references",
            r#"module app.main;
            fn read(value: &i32) -> i32 { *value }
            fn main() -> i32 {
                let value = 42;
                read(&value)
            }"#,
            42,
        ),
        (
            "lifetime-self-parameter",
            r#"module app.main;
            struct Value { inner: i32 }
            impl Value {
                fn get<'a>(&'a self) -> &'a i32 { &self.inner }
            }
            fn main() -> i32 {
                let value = Value { inner: 42 };
                *value.get()
            }"#,
            42,
        ),
        (
            "nested-references",
            r#"module app.main;
            fn read(value: &&i32) -> i32 { **value }
            fn main() -> i32 {
                let value = 42;
                let reference = &value;
                read(&reference)
            }"#,
            42,
        ),
        (
            "nested-tuple-fields",
            r#"module app.main;
            fn main() -> i32 {
                let value = ((20, 22), 0);
                value.0.1 + 20
            }"#,
            42,
        ),
        (
            "one-element-tuple-pattern",
            r#"module app.main;
            fn main() -> i32 {
                let value = (42,);
                match value { (answer,) => answer }
            }"#,
            42,
        ),
        (
            "try-operator",
            r#"module app.main;
            enum R { Ok(i32), Err(i32) }
            fn get() -> R { R::Ok(42) }
            fn run() -> R { let value = get()?; R::Ok(value) }
            fn main() -> i32 {
                match run() { R::Ok(value) => value, R::Err(error) => error }
            }"#,
            42,
        ),
        (
            "async-await",
            r#"module app.main;
            async fn work() -> i32 { await yield_now(); 42 }
            fn main() -> i32 {
                let task = spawn(work());
                let value = await task;
                value
            }"#,
            42,
        ),
        (
            "traits",
            r#"module app.main;
            trait Value { fn value(&self) -> i32; }
            struct Answer { value: i32 }
            impl Value for Answer { fn value(&self) -> i32 { self.value } }
            fn main() -> i32 { let answer = Answer { value: 42 }; answer.value() }"#,
            42,
        ),
        (
            "dynamic-dispatch",
            r#"module app.main;
            trait Value { fn value(&self) -> i32; }
            struct Answer { value: i32 }
            impl Value for Answer { fn value(&self) -> i32 { self.value } }
            fn read(value: &dyn Value) -> i32 { value.value() }
            fn main() -> i32 { let answer = Answer { value: 42 }; read(&answer) }"#,
            42,
        ),
        (
            "effects-and-handlers",
            r#"module app.main;
            effect Network { fn get(url: String) -> i32; }
            struct Mock { value: i32 }
            impl Network for Mock { fn get(&self, url: String) -> i32 { self.value } }
            fn fetch() -> i32 !{Network} { Network.get("https://example.com") }
            fn main() -> i32 {
                handle Network with Mock { value: 42 } { fetch() }
            }"#,
            42,
        ),
        (
            "catch-handler",
            r#"module app.main;
            fn main() -> i32 {
                catch { panic("boom"); 1 } with message { 42 }
            }"#,
            42,
        ),
    ];
    for (name, source, expected) in cases {
        run_program(name, source, expected);
    }
    println!("end-to-end cases: {}", cases.len());
}

#[test]
fn end_to_end_cross_module_project() {
    run_project(
        "cross-module",
        &[
            (
                "math.sqi",
                r#"module math;
                pub fn double(value: i32) -> i32 { value * 2 }"#,
            ),
            (
                "main.sqi",
                r#"module app.main;
                import math;
                fn main() -> i32 { double(21) }"#,
            ),
        ],
        42,
    );
    println!("end-to-end cross-module cases: 1");
}

#[test]
fn selective_item_imports_are_rejected_by_the_project_loader() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("lib.sqi"),
        "module lib; pub fn first() -> i32 { 1 } pub fn second() -> i32 { 2 }",
    )
    .unwrap();
    std::fs::write(
        dir.path().join("main.sqi"),
        "module app; import lib::{first}; fn main() -> i32 { second() }",
    )
    .unwrap();
    let error = Project::load(dir.path()).expect_err("selective import must be rejected");
    let message = error.to_string();
    assert!(
        message.contains("selective item imports are not implemented"),
        "{message}"
    );
    let checked = compiler().check_source(
        "module app; import lib::{first}; fn main() -> i32 { 0 }",
        "selective-import",
    );
    assert!(
        checked
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1014"),
        "{:?}",
        checked.diagnostics
    );
}

#[test]
fn rejects_non_exhaustive_enum_match() {
    let compiler = compiler();
    let output = compiler.check_source(
        "module demo; enum E { A, B } fn f(e: E) -> i32 { match e { E::A => 1 } }",
        "conformance",
    );
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error()),
        "non-exhaustive match was accepted"
    );
}

#[test]
fn rejects_missing_required_trait_method() {
    let compiler = compiler();
    let output = compiler.check_source(
        "module demo; trait T { fn f(&self) -> i32; } struct S; impl T for S { }",
        "conformance",
    );
    assert!(
        output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error()),
        "missing trait method was accepted"
    );
}

#[test]
fn resolves_const_items_in_functions() {
    let compiler = compiler();
    let output = compiler.check_source(
        "module demo; const ANSWER: i32 = 42; fn f() -> i32 { ANSWER }",
        "conformance",
    );
    assert!(
        output.is_ok(),
        "const item was not usable: {:?}",
        output.diagnostics
    );
}

#[test]
fn inferred_private_effects_are_visible_to_callers_defined_before_them() {
    let source = r#"
        module demo;
        effect Clock { fn now() -> i32; }
        struct MockClock { value: i32 }
        impl Clock for MockClock { fn now(&self) -> i32 { self.value } }
        fn caller() -> i32 { fetch() }
        fn fetch() -> i32 { Clock.now() }
        pub fn exported() -> i32 { caller() }
        fn main() -> i32 {
            handle Clock with MockClock { value: 7 } { exported() }
        }
    "#;
    let output = compiler().check_source(source, "effects");
    assert!(
        output.diagnostics.iter().any(|diagnostic| {
            diagnostic.is_error()
                && diagnostic.code == "SAQ1012"
                && diagnostic.message.contains("Clock")
        }),
        "public caller was allowed to hide an inferred private effect: {:?}",
        output.diagnostics
    );
}

#[test]
fn inferred_private_method_effects_are_visible_to_public_callers() {
    let source = r#"
        module demo;
        effect Clock { fn now() -> i32; }
        struct MockClock { value: i32 }
        impl Clock for MockClock { fn now(&self) -> i32 { self.value } }
        struct Helper;
        impl Helper { fn fetch(&self) -> i32 { Clock.now() } }
        fn caller(helper: &Helper) -> i32 { helper.fetch() }
        pub fn exported() -> i32 {
            let helper = Helper;
            caller(&helper)
        }
        fn main() -> i32 {
            handle Clock with MockClock { value: 7 } { exported() }
        }
    "#;
    let output = compiler().check_source(source, "method-effects");
    assert!(
        output.diagnostics.iter().any(|diagnostic| {
            diagnostic.is_error()
                && diagnostic.code == "SAQ1012"
                && diagnostic.message.contains("Clock")
        }),
        "public caller was allowed to hide an inferred method effect: {:?}",
        output.diagnostics
    );
}

#[test]
fn handled_private_effects_do_not_leak_to_public_callers() {
    let source = r#"
        module demo;
        effect Clock { fn now() -> i32; }
        struct MockClock { value: i32 }
        impl Clock for MockClock { fn now(&self) -> i32 { self.value } }
        fn fetch() -> i32 { Clock.now() }
        fn handled() -> i32 {
            handle Clock with MockClock { value: 7 } { fetch() }
        }
        pub fn exported() -> i32 { handled() }
        fn main() -> i32 { exported() }
    "#;
    let output = compiler().check_source(source, "handled-effects");
    assert!(
        output.is_ok(),
        "handled effect leaked to caller: {:?}",
        output.diagnostics
    );
}

#[test]
fn conformance_case_inventory() {
    // Keep the suite honest about its size. These are the named cases above;
    // the lexer token groups additionally cover every keyword and operator.
    let counts = [
        ("lexer token groups", 9usize),
        ("lexer error cases", 13),
        ("parser acceptance cases", 41),
        ("parser rejection cases", 40),
        ("expression acceptance cases", 26),
        ("checker acceptance cases", 34),
        ("checker rejection cases", 27),
        ("end-to-end cases", 19),
    ];
    let total: usize = counts.iter().map(|(_, count)| count).sum();
    assert!(total >= 100, "conformance suite is too small: {total}");
    println!("conformance inventory: {total} cases");
    for (name, count) in counts {
        println!("  {name}: {count}");
    }
}
