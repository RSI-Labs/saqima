use saqima_common::Span;

use crate::token::{keyword, Token, TokenKind};
use crate::LexError;

/// Result of lexing a source file.
#[derive(Debug, Clone, Default)]
pub struct LexOutput {
    pub tokens: Vec<Token>,
    pub errors: Vec<LexError>,
}

impl LexOutput {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty()
    }
}

/// Lex a complete source string.
pub fn lex(source: &str) -> LexOutput {
    Lexer::new(source).lex()
}

/// Hand-written, allocation-light lexer.
pub struct Lexer<'a> {
    source: &'a str,
    pos: usize,
    tokens: Vec<Token>,
    errors: Vec<LexError>,
}

impl<'a> Lexer<'a> {
    pub fn new(source: &'a str) -> Self {
        Self {
            source,
            pos: 0,
            tokens: Vec::new(),
            errors: Vec::new(),
        }
    }

    pub fn lex(mut self) -> LexOutput {
        loop {
            self.skip_trivia();
            if self.pos >= self.source.len() {
                self.tokens
                    .push(Token::new(TokenKind::Eof, Span::empty(self.source.len())));
                break;
            }

            if let Some(token) = self.lex_token() {
                self.tokens.push(token);
            }
        }

        LexOutput {
            tokens: self.tokens,
            errors: self.errors,
        }
    }

    fn peek(&self) -> Option<char> {
        self.source[self.pos..].chars().next()
    }

    fn nth_char(&self, n: usize) -> Option<char> {
        self.source[self.pos..].chars().nth(n)
    }

    fn bump(&mut self) -> Option<char> {
        let ch = self.peek()?;
        self.pos += ch.len_utf8();
        Some(ch)
    }

    fn starts_with(&self, prefix: &str) -> bool {
        self.source[self.pos..].starts_with(prefix)
    }

    fn skip_trivia(&mut self) {
        loop {
            match self.peek() {
                Some(ch) if ch.is_whitespace() => {
                    self.bump();
                }
                Some('/') if self.starts_with("///") && !self.starts_with("////") => {
                    let start = self.pos;
                    self.pos += 3;
                    let content = self.take_until_newline();
                    self.tokens.push(Token::new(
                        TokenKind::DocComment(content),
                        Span::new(start, self.pos),
                    ));
                }
                Some('/') if self.starts_with("//!") => {
                    let start = self.pos;
                    self.pos += 3;
                    let content = self.take_until_newline();
                    self.tokens.push(Token::new(
                        TokenKind::DocComment(content),
                        Span::new(start, self.pos),
                    ));
                }
                Some('/') if self.starts_with("//") => {
                    while let Some(ch) = self.peek() {
                        if ch == '\n' {
                            break;
                        }
                        self.bump();
                    }
                }
                Some('/') if self.starts_with("/*") => {
                    self.skip_block_comment();
                }
                _ => break,
            }
        }
    }

    fn take_until_newline(&mut self) -> String {
        let mut out = String::new();
        while let Some(ch) = self.peek() {
            if ch == '\n' {
                break;
            }
            out.push(ch);
            self.bump();
        }
        out.trim().to_string()
    }

    fn skip_block_comment(&mut self) {
        let start = self.pos;
        self.pos += 2;
        let mut depth = 1usize;
        while self.pos < self.source.len() {
            if self.starts_with("/*") {
                self.pos += 2;
                depth += 1;
            } else if self.starts_with("*/") {
                self.pos += 2;
                depth -= 1;
                if depth == 0 {
                    return;
                }
            } else {
                self.bump();
            }
        }
        self.errors.push(LexError::new(
            "unterminated block comment",
            Span::new(start, self.source.len()),
        ));
    }

    fn lex_token(&mut self) -> Option<Token> {
        let start = self.pos;
        let ch = self.bump()?;

        if is_ident_start(ch) {
            return Some(self.lex_ident(start));
        }
        if ch.is_ascii_digit() {
            return Some(self.lex_number(start, ch));
        }

        match ch {
            '"' => Some(self.lex_string(start)),
            '\'' => Some(self.lex_char_or_lifetime(start)),
            _ => {
                self.pos = start;
                if let Some(token) = self.lex_punctuation() {
                    Some(token)
                } else {
                    let ch = self.bump()?;
                    self.errors.push(LexError::new(
                        format!("unexpected character `{ch}`"),
                        Span::new(start, self.pos),
                    ));
                    None
                }
            }
        }
    }

    fn lex_ident(&mut self, start: usize) -> Token {
        while let Some(ch) = self.peek() {
            if is_ident_continue(ch) {
                self.bump();
            } else {
                break;
            }
        }
        let word = &self.source[start..self.pos];
        let kind = keyword(word).unwrap_or_else(|| TokenKind::Ident(word.to_string()));
        Token::new(kind, Span::new(start, self.pos))
    }

    fn lex_number(&mut self, start: usize, first: char) -> Token {
        let mut is_float = false;

        if first == '0' {
            if let Some(marker) = self.peek() {
                if matches!(marker, 'x' | 'X' | 'b' | 'B' | 'o' | 'O') {
                    self.bump();
                    let digits_start = self.pos;
                    while let Some(ch) = self.peek() {
                        if ch.is_ascii_alphanumeric() || ch == '_' {
                            self.bump();
                        } else {
                            break;
                        }
                    }
                    if self.pos == digits_start {
                        self.errors.push(LexError::new(
                            "expected digits after integer base prefix",
                            Span::new(start, self.pos),
                        ));
                    }
                    return Token::new(
                        TokenKind::Int(self.source[start..self.pos].to_string()),
                        Span::new(start, self.pos),
                    );
                }
            }
        }

        self.consume_decimal_digits();

        if self.peek() == Some('.') && self.nth_char(1).is_some_and(|c| c.is_ascii_digit()) {
            is_float = true;
            self.bump();
            self.consume_decimal_digits();
        }

        if matches!(self.peek(), Some('e' | 'E')) {
            is_float = true;
            let exponent_start = self.pos;
            self.bump();
            if matches!(self.peek(), Some('+' | '-')) {
                self.bump();
            }
            let digits_start = self.pos;
            self.consume_decimal_digits();
            if !self.source[digits_start..self.pos]
                .chars()
                .any(|ch| ch.is_ascii_digit())
            {
                self.errors.push(LexError::new(
                    "expected digits after exponent",
                    Span::new(exponent_start, self.pos),
                ));
            }
        }

        // Consume type suffixes such as `u32`, `usize`, `f64`.
        while let Some(ch) = self.peek() {
            if ch.is_ascii_alphanumeric() || ch == '_' {
                self.bump();
            } else {
                break;
            }
        }

        let raw = self.source[start..self.pos].to_string();
        let kind = if is_float {
            TokenKind::Float(raw)
        } else {
            TokenKind::Int(raw)
        };
        Token::new(kind, Span::new(start, self.pos))
    }

    fn consume_decimal_digits(&mut self) {
        while let Some(ch) = self.peek() {
            if ch.is_ascii_digit() || ch == '_' {
                self.bump();
            } else {
                break;
            }
        }
    }

    fn lex_string(&mut self, start: usize) -> Token {
        let mut value = String::new();
        loop {
            match self.bump() {
                Some('"') => break,
                Some('\\') => match self.parse_escape(start) {
                    Ok(ch) => value.push(ch),
                    Err(error) => self.errors.push(error),
                },
                Some(ch) => value.push(ch),
                None => {
                    self.errors.push(LexError::new(
                        "unterminated string literal",
                        Span::new(start, self.source.len()),
                    ));
                    break;
                }
            }
        }
        Token::new(TokenKind::Str(value), Span::new(start, self.pos))
    }

    fn lex_char_or_lifetime(&mut self, start: usize) -> Token {
        // `'static` / `'a` are lifetimes; `'a'` / `'\n'` are characters.
        let looks_like_char = matches!(
            (self.peek(), self.nth_char(1)),
            (Some('\\'), _) | (Some(_), Some('\''))
        );

        if !looks_like_char {
            while let Some(ch) = self.peek() {
                if is_ident_continue(ch) {
                    self.bump();
                } else {
                    break;
                }
            }
            let name = self.source[start + 1..self.pos].to_string();
            if name.is_empty() {
                self.errors.push(LexError::new(
                    "expected lifetime name or character literal",
                    Span::new(start, self.pos),
                ));
            }
            return Token::new(TokenKind::Lifetime(name), Span::new(start, self.pos));
        }

        let ch = match self.bump() {
            Some('\\') => match self.parse_escape(start) {
                Ok(ch) => ch,
                Err(error) => {
                    self.errors.push(error);
                    '\u{FFFD}'
                }
            },
            Some(ch) => ch,
            None => {
                self.errors.push(LexError::new(
                    "unterminated character literal",
                    Span::new(start, self.source.len()),
                ));
                return Token::new(TokenKind::Char('\u{FFFD}'), Span::new(start, self.pos));
            }
        };

        if self.peek() == Some('\'') {
            self.bump();
        } else {
            self.errors.push(LexError::new(
                "unterminated character literal",
                Span::new(start, self.pos),
            ));
        }

        Token::new(TokenKind::Char(ch), Span::new(start, self.pos))
    }

    fn parse_escape(&mut self, literal_start: usize) -> Result<char, LexError> {
        let escape_start = self.pos.saturating_sub(1);
        match self.bump() {
            Some('n') => Ok('\n'),
            Some('r') => Ok('\r'),
            Some('t') => Ok('\t'),
            Some('\\') => Ok('\\'),
            Some('\'') => Ok('\''),
            Some('"') => Ok('"'),
            Some('0') => Ok('\0'),
            Some('x') => {
                let mut value = 0u32;
                for _ in 0..2 {
                    let ch = self.bump().ok_or_else(|| {
                        LexError::new("incomplete `\\x` escape", Span::new(escape_start, self.pos))
                    })?;
                    let digit = ch.to_digit(16).ok_or_else(|| {
                        LexError::new(
                            "invalid hex digit in `\\x` escape",
                            Span::new(escape_start, self.pos),
                        )
                    })?;
                    value = value * 16 + digit;
                }
                char::from_u32(value).ok_or_else(|| {
                    LexError::new(
                        "invalid Unicode scalar in `\\x` escape",
                        Span::new(escape_start, self.pos),
                    )
                })
            }
            Some('u') => {
                if self.bump() != Some('{') {
                    return Err(LexError::new(
                        "expected `{` after `\\u`",
                        Span::new(escape_start, self.pos),
                    ));
                }
                let mut value = 0u32;
                let mut digits = 0;
                loop {
                    match self.bump() {
                        Some('}') => break,
                        Some(ch) => {
                            let digit = ch.to_digit(16).ok_or_else(|| {
                                LexError::new(
                                    "invalid hex digit in `\\u{...}` escape",
                                    Span::new(escape_start, self.pos),
                                )
                            })?;
                            value = value.saturating_mul(16).saturating_add(digit);
                            digits += 1;
                            if digits > 6 {
                                return Err(LexError::new(
                                    "too many digits in `\\u{...}` escape",
                                    Span::new(escape_start, self.pos),
                                ));
                            }
                        }
                        None => {
                            return Err(LexError::new(
                                "unterminated `\\u{...}` escape",
                                Span::new(literal_start, self.pos),
                            ));
                        }
                    }
                }
                if digits == 0 {
                    return Err(LexError::new(
                        "`\\u{...}` escape needs at least one hex digit",
                        Span::new(escape_start, self.pos),
                    ));
                }
                char::from_u32(value).ok_or_else(|| {
                    LexError::new(
                        "invalid Unicode scalar in `\\u{...}` escape",
                        Span::new(escape_start, self.pos),
                    )
                })
            }
            Some(other) => Err(LexError::new(
                format!("unknown escape `\\{other}`"),
                Span::new(escape_start, self.pos),
            )),
            None => Err(LexError::new(
                "unterminated escape sequence",
                Span::new(literal_start, self.pos),
            )),
        }
    }

    fn lex_punctuation(&mut self) -> Option<Token> {
        let start = self.pos;
        let rest = &self.source[start..];

        let candidates: &[(&str, TokenKind)] = &[
            ("<<=", TokenKind::ShlEq),
            (">>=", TokenKind::ShrEq),
            ("..=", TokenKind::DotDotEq),
            ("::", TokenKind::ColonColon),
            ("->", TokenKind::Arrow),
            ("=>", TokenKind::FatArrow),
            ("==", TokenKind::EqEq),
            ("!=", TokenKind::Ne),
            ("<=", TokenKind::Le),
            (">=", TokenKind::Ge),
            ("&&", TokenKind::AmpAmp),
            ("||", TokenKind::PipePipe),
            ("<<", TokenKind::Shl),
            (">>", TokenKind::Shr),
            ("+=", TokenKind::PlusEq),
            ("-=", TokenKind::MinusEq),
            ("*=", TokenKind::StarEq),
            ("/=", TokenKind::SlashEq),
            ("%=", TokenKind::PercentEq),
            ("&=", TokenKind::AmpEq),
            ("|=", TokenKind::PipeEq),
            ("^=", TokenKind::CaretEq),
            ("..", TokenKind::DotDot),
        ];

        for (prefix, kind) in candidates {
            if rest.starts_with(prefix) {
                self.pos += prefix.len();
                return Some(Token::new(kind.clone(), Span::new(start, self.pos)));
            }
        }

        let single = match self.bump()? {
            '{' => TokenKind::LBrace,
            '}' => TokenKind::RBrace,
            '(' => TokenKind::LParen,
            ')' => TokenKind::RParen,
            '[' => TokenKind::LBracket,
            ']' => TokenKind::RBracket,
            ';' => TokenKind::Semicolon,
            ',' => TokenKind::Comma,
            ':' => TokenKind::Colon,
            '.' => TokenKind::Dot,
            '=' => TokenKind::Eq,
            '<' => TokenKind::Lt,
            '>' => TokenKind::Gt,
            '+' => TokenKind::Plus,
            '-' => TokenKind::Minus,
            '*' => TokenKind::Star,
            '/' => TokenKind::Slash,
            '%' => TokenKind::Percent,
            '&' => TokenKind::Amp,
            '|' => TokenKind::Pipe,
            '^' => TokenKind::Caret,
            '!' => TokenKind::Bang,
            '~' => TokenKind::Tilde,
            '?' => TokenKind::Question,
            '@' => TokenKind::At,
            '#' => TokenKind::Hash,
            _ => {
                self.pos = start;
                return None;
            }
        };

        Some(Token::new(single, Span::new(start, self.pos)))
    }
}

fn is_ident_start(ch: char) -> bool {
    ch == '_' || ch.is_alphabetic()
}

fn is_ident_continue(ch: char) -> bool {
    ch == '_' || ch.is_alphanumeric()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn kinds(source: &str) -> Vec<TokenKind> {
        let output = lex(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        output.tokens.into_iter().map(|token| token.kind).collect()
    }

    #[test]
    fn lexes_a_small_module() {
        let output = lex(r#"
            module demo.main;
            import std.io;
            pub fn add(a: i32, b: i32) -> i32 { a + b }
            "#);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert!(matches!(output.tokens[0].kind, TokenKind::Module));
        assert!(matches!(output.tokens[1].kind, TokenKind::Ident(ref s) if s == "demo"));
        assert!(output
            .tokens
            .iter()
            .any(|token| matches!(token.kind, TokenKind::Arrow)));
        assert!(matches!(output.tokens.last().unwrap().kind, TokenKind::Eof));
    }

    #[test]
    fn skips_comments_and_preserves_doc_comments() {
        let output = lex(r#"
            /// A documented function.
            // line comment
            /* block /* nested */ comment */
            fn f() {}
            "#);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert!(matches!(
            output.tokens[0].kind,
            TokenKind::DocComment(ref s) if s == "A documented function."
        ));
        assert!(matches!(output.tokens[1].kind, TokenKind::Fn));
    }

    #[test]
    fn lexes_numbers_strings_and_chars() {
        let kinds = kinds(r#"0 42 1_000 0xff 0b1010 3.14 1e9 "hi\n" 'x' '\n' 'a'"#);
        assert!(matches!(kinds[0], TokenKind::Int(ref s) if s == "0"));
        assert!(matches!(kinds[2], TokenKind::Int(ref s) if s == "1_000"));
        assert!(matches!(kinds[3], TokenKind::Int(ref s) if s == "0xff"));
        assert!(matches!(kinds[5], TokenKind::Float(ref s) if s == "3.14"));
        assert!(matches!(kinds[6], TokenKind::Float(ref s) if s == "1e9"));
        assert!(matches!(kinds[7], TokenKind::Str(ref s) if s == "hi\n"));
        assert!(matches!(kinds[8], TokenKind::Char('x')));
        assert!(matches!(kinds[9], TokenKind::Char('\n')));
    }

    #[test]
    fn distinguishes_lifetimes_from_chars() {
        let kinds = kinds("'a 'static 'x'");
        assert!(matches!(kinds[0], TokenKind::Lifetime(ref s) if s == "a"));
        assert!(matches!(kinds[1], TokenKind::Lifetime(ref s) if s == "static"));
        assert!(matches!(kinds[2], TokenKind::Char('x')));
    }

    #[test]
    fn longest_operator_wins() {
        let kinds = kinds("<<= >>= ..= == != && || -> =>");
        assert!(matches!(kinds[0], TokenKind::ShlEq));
        assert!(matches!(kinds[1], TokenKind::ShrEq));
        assert!(matches!(kinds[2], TokenKind::DotDotEq));
        assert!(matches!(kinds[3], TokenKind::EqEq));
        assert!(matches!(kinds[4], TokenKind::Ne));
        assert!(matches!(kinds[5], TokenKind::AmpAmp));
        assert!(matches!(kinds[6], TokenKind::PipePipe));
        assert!(matches!(kinds[7], TokenKind::Arrow));
        assert!(matches!(kinds[8], TokenKind::FatArrow));
    }

    #[test]
    fn rejects_an_exponent_without_digits() {
        for source in ["1e", "1e+", "1e-", "1e_"] {
            let output = lex(source);
            assert!(
                output
                    .errors
                    .iter()
                    .any(|error| error.message.contains("exponent")),
                "{source}: {:?}",
                output.errors
            );
        }
        assert!(lex("1e9").errors.is_empty());
        assert!(lex("1E+9").errors.is_empty());
    }

    #[test]
    fn reports_unterminated_string() {
        let output = lex("\"oops");
        assert_eq!(output.errors.len(), 1);
        assert!(output.errors[0].message.contains("unterminated"));
    }
}
