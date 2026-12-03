//! A Lisp reader equivalent to `examples/lisp_parser/main.sqi`, written in
//! idiomatic Rust with only the standard library.
//!
//! Usage:
//!   lisp_parser_rust [FILE] [--quiet]
//!
//! Without FILE it tries `examples/lisp_parser/sample.lisp`, then
//! `sample.lisp`, then standard input.

use std::env;
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::process::ExitCode;

#[derive(Clone, Copy, Debug)]
enum Token {
    LParen,
    RParen,
    Quote,
    Number(i32),
    Symbol(usize, usize),
    Text(usize, usize),
    Eof,
    Error(i32),
}

enum SExpr {
    Nil,
    Number(i32),
    Symbol(usize, usize),
    Text(usize, usize),
    Quote(Box<SExpr>),
    Cons(Box<SExpr>, Box<SExpr>),
    Error(i32),
}

fn expr_is_error(expr: &SExpr) -> bool {
    matches!(expr, SExpr::Error(_))
}

fn expr_error_code(expr: &SExpr) -> i32 {
    match expr {
        SExpr::Error(code) => *code,
        _ => 0,
    }
}

struct Stats {
    atoms: i32,
    lists: i32,
    quotes: i32,
    depth: i32,
    max_depth: i32,
}

impl Stats {
    fn new() -> Self {
        Self {
            atoms: 0,
            lists: 0,
            quotes: 0,
            depth: 0,
            max_depth: 0,
        }
    }

    fn atom(&mut self) {
        self.atoms += 1;
    }

    fn enter_list(&mut self) {
        self.lists += 1;
        self.depth += 1;
        if self.depth > self.max_depth {
            self.max_depth = self.depth;
        }
    }

    fn leave_list(&mut self) {
        self.depth -= 1;
    }

    fn quote(&mut self) {
        self.quotes += 1;
    }
}

struct Lexer<'a> {
    source: &'a [u8],
    pos: usize,
    tokens: i32,
}

impl<'a> Lexer<'a> {
    fn new(source: &'a [u8]) -> Self {
        Self {
            source,
            pos: 0,
            tokens: 0,
        }
    }

    fn is_delimiter(ch: u8) -> bool {
        matches!(
            ch,
            b' ' | b'\t' | b'\n' | b'\r' | b'(' | b')' | b'\'' | b';' | b'"'
        )
    }

    fn skip_space(&mut self) {
        while self.pos < self.source.len() {
            match self.source[self.pos] {
                b' ' | b'\t' | b'\n' | b'\r' => self.pos += 1,
                b';' => {
                    while self.pos < self.source.len() && self.source[self.pos] != b'\n' {
                        self.pos += 1;
                    }
                }
                _ => break,
            }
        }
    }

    fn lex_number(&mut self) -> Token {
        let mut negative = false;
        if self.source[self.pos] == b'-' {
            negative = true;
            self.pos += 1;
        }
        let mut value: i32 = 0;
        while self.pos < self.source.len() {
            let ch = self.source[self.pos];
            if ch.is_ascii_digit() {
                value = value.wrapping_mul(10).wrapping_add((ch - b'0') as i32);
                self.pos += 1;
            } else {
                break;
            }
        }
        Token::Number(if negative {
            value.wrapping_neg()
        } else {
            value
        })
    }

    fn lex_symbol(&mut self) -> Token {
        let start = self.pos;
        while self.pos < self.source.len() && !Self::is_delimiter(self.source[self.pos]) {
            self.pos += 1;
        }
        Token::Symbol(start, self.pos)
    }

    fn lex_text(&mut self) -> Token {
        self.pos += 1;
        let start = self.pos;
        let mut closed = false;
        while self.pos < self.source.len() {
            let ch = self.source[self.pos];
            if ch == b'\\' && self.pos + 1 < self.source.len() {
                self.pos += 2;
            } else if ch == b'"' {
                closed = true;
                break;
            } else {
                self.pos += 1;
            }
        }
        if !closed {
            return Token::Error(4);
        }
        let end = self.pos;
        self.pos += 1;
        Token::Text(start, end)
    }

    fn next_token(&mut self) -> Token {
        self.skip_space();
        if self.pos >= self.source.len() {
            return Token::Eof;
        }
        self.tokens += 1;
        let ch = self.source[self.pos];
        match ch {
            b'(' => {
                self.pos += 1;
                Token::LParen
            }
            b')' => {
                self.pos += 1;
                Token::RParen
            }
            b'\'' => {
                self.pos += 1;
                Token::Quote
            }
            b'"' => self.lex_text(),
            b'-' if self.pos + 1 < self.source.len()
                && self.source[self.pos + 1].is_ascii_digit() =>
            {
                self.lex_number()
            }
            ch if ch.is_ascii_digit() => self.lex_number(),
            _ => self.lex_symbol(),
        }
    }
}

fn parse_program(lexer: &mut Lexer<'_>, stats: &mut Stats) -> SExpr {
    let token = lexer.next_token();
    match token {
        Token::Eof => SExpr::Nil,
        Token::RParen => SExpr::Error(2),
        Token::Error(code) => SExpr::Error(code),
        _ => {
            let head = parse_token(token, lexer, stats);
            if expr_is_error(&head) {
                return head;
            }
            let tail = parse_program(lexer, stats);
            if expr_is_error(&tail) {
                return tail;
            }
            SExpr::Cons(Box::new(head), Box::new(tail))
        }
    }
}

fn parse_expr(lexer: &mut Lexer<'_>, stats: &mut Stats) -> SExpr {
    let token = lexer.next_token();
    parse_token(token, lexer, stats)
}

fn parse_token(token: Token, lexer: &mut Lexer<'_>, stats: &mut Stats) -> SExpr {
    match token {
        Token::LParen => parse_list(lexer, stats, true),
        Token::RParen => SExpr::Error(2),
        Token::Quote => {
            let inner = parse_expr(lexer, stats);
            if expr_is_error(&inner) {
                return inner;
            }
            stats.quote();
            SExpr::Quote(Box::new(inner))
        }
        Token::Number(value) => {
            stats.atom();
            SExpr::Number(value)
        }
        Token::Symbol(start, end) => {
            stats.atom();
            SExpr::Symbol(start, end)
        }
        Token::Text(start, end) => {
            stats.atom();
            SExpr::Text(start, end)
        }
        Token::Eof => SExpr::Error(1),
        Token::Error(code) => SExpr::Error(code),
    }
}

fn parse_list(lexer: &mut Lexer<'_>, stats: &mut Stats, top: bool) -> SExpr {
    if top {
        stats.enter_list();
    }
    let token = lexer.next_token();
    match token {
        Token::RParen => {
            if top {
                stats.leave_list();
            }
            SExpr::Nil
        }
        Token::Eof => SExpr::Error(1),
        Token::Error(code) => SExpr::Error(code),
        _ => {
            let head = parse_token(token, lexer, stats);
            if expr_is_error(&head) {
                return head;
            }
            let tail = parse_list(lexer, stats, false);
            if expr_is_error(&tail) {
                return tail;
            }
            let result = SExpr::Cons(Box::new(head), Box::new(tail));
            if top {
                stats.leave_list();
            }
            result
        }
    }
}

fn print_expr<W: Write>(expr: SExpr, source: &[u8], out: &mut W) -> io::Result<()> {
    match expr {
        SExpr::Nil => out.write_all(b"()")?,
        SExpr::Number(value) => write!(out, "{value}")?,
        SExpr::Symbol(start, end) => out.write_all(&source[start..end])?,
        SExpr::Text(start, end) => {
            out.write_all(b"\"")?;
            out.write_all(&source[start..end])?;
            out.write_all(b"\"")?;
        }
        SExpr::Quote(inner) => {
            out.write_all(b"'")?;
            print_expr(*inner, source, out)?;
        }
        SExpr::Cons(head, tail) => {
            out.write_all(b"(")?;
            print_expr(*head, source, out)?;
            print_tail(*tail, source, out)?;
            out.write_all(b")")?;
        }
        SExpr::Error(code) => write!(out, "error {code}")?,
    }
    Ok(())
}

fn print_tail<W: Write>(rest: SExpr, source: &[u8], out: &mut W) -> io::Result<()> {
    match rest {
        SExpr::Nil => {}
        SExpr::Cons(head, tail) => {
            out.write_all(b" ")?;
            print_expr(*head, source, out)?;
            print_tail(*tail, source, out)?;
        }
        other => {
            out.write_all(b" . ")?;
            print_expr(other, source, out)?;
        }
    }
    Ok(())
}

fn print_forms<W: Write>(forms: SExpr, source: &[u8], out: &mut W) -> io::Result<()> {
    match forms {
        SExpr::Nil => {}
        SExpr::Cons(head, tail) => {
            print_expr(*head, source, out)?;
            out.write_all(b"\n")?;
            print_forms(*tail, source, out)?;
        }
        other => {
            print_expr(other, source, out)?;
            out.write_all(b"\n")?;
        }
    }
    Ok(())
}

fn read_file(path: &str) -> io::Result<Vec<u8>> {
    let mut file = File::open(path)?;
    let size = file.seek(SeekFrom::End(0))?;
    file.seek(SeekFrom::Start(0))?;
    let mut bytes = vec![0u8; size as usize];
    file.read_exact(&mut bytes)?;
    Ok(bytes)
}

fn read_default() -> io::Result<Vec<u8>> {
    for path in ["examples/lisp_parser/sample.lisp", "sample.lisp"] {
        if let Ok(bytes) = read_file(path) {
            return Ok(bytes);
        }
    }
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn main() -> ExitCode {
    let mut path: Option<String> = None;
    let mut quiet = false;
    for argument in env::args().skip(1) {
        if argument == "--quiet" {
            quiet = true;
        } else if path.is_none() {
            path = Some(argument);
        }
    }

    let source = match path {
        Some(path) => match read_file(&path) {
            Ok(bytes) => bytes,
            Err(_) => {
                println!("lisp_parser: cannot open input");
                return ExitCode::from(2);
            }
        },
        None => match read_default() {
            Ok(bytes) => bytes,
            Err(_) => {
                println!("lisp_parser: cannot open input");
                return ExitCode::from(2);
            }
        },
    };

    if source.is_empty() {
        println!("lisp_parser: empty input");
        return ExitCode::from(3);
    }

    let mut lexer = Lexer::new(&source);
    let mut stats = Stats::new();
    let program = parse_program(&mut lexer, &mut stats);
    let code = expr_error_code(&program);
    if code != 0 {
        println!("lisp_parser: parse error {code}");
        return ExitCode::from(1);
    }

    if !quiet {
        let mut output = Vec::new();
        let _ = print_forms(program, &source, &mut output);
        println!("=== parsed s-expressions ===");
        let _ = io::stdout().flush();
        let stdout = io::stdout();
        let mut out = stdout.lock();
        let _ = out.write_all(&output);
        let _ = writeln!(out, "tokens: {}", lexer.tokens);
        let _ = writeln!(out, "atoms: {}", stats.atoms);
        let _ = writeln!(out, "lists: {}", stats.lists);
        let _ = writeln!(out, "quotes: {}", stats.quotes);
        let _ = writeln!(out, "max depth: {}", stats.max_depth);
        let _ = out.flush();
    }

    ExitCode::SUCCESS
}
