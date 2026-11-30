//! Stable LSP semantic-token classification.
//!
//! The legend is fixed so a client can cache it across sessions. Tokens are
//! encoded in LSP's relative delta format. Multi-line comments are split into
//! one token per line because LSP semantic tokens cannot cross a line.

use saqima_common::Span;
use saqima_lexer::{lex, Token, TokenKind};

use crate::symbols::{SymbolIndex, SymbolKind};

/// Fixed legend. Append-only; never reorder existing entries.
pub(crate) const TOKEN_TYPES: &[&str] = &[
    "namespace",
    "type",
    "struct",
    "enum",
    "interface",
    "typeParameter",
    "parameter",
    "variable",
    "property",
    "enumMember",
    "event",
    "function",
    "method",
    "macro",
    "keyword",
    "modifier",
    "comment",
    "string",
    "number",
    "regexp",
    "operator",
    "decorator",
];

pub(crate) const TOKEN_MODIFIERS: &[&str] = &[
    "declaration",
    "definition",
    "readonly",
    "static",
    "deprecated",
    "async",
    "mutable",
];

const TYPE_TYPE: u32 = 1;
const TYPE_STRUCT: u32 = 2;
const TYPE_ENUM: u32 = 3;
const TYPE_INTERFACE: u32 = 4;
const TYPE_TYPE_PARAMETER: u32 = 5;
const TYPE_PARAMETER: u32 = 6;
const TYPE_VARIABLE: u32 = 7;
const TYPE_PROPERTY: u32 = 8;
const TYPE_ENUM_MEMBER: u32 = 9;
const TYPE_FUNCTION: u32 = 11;
const TYPE_METHOD: u32 = 12;
const TYPE_KEYWORD: u32 = 14;
const TYPE_COMMENT: u32 = 16;
const TYPE_STRING: u32 = 17;
const TYPE_NUMBER: u32 = 18;
const TYPE_OPERATOR: u32 = 20;

const MOD_DECLARATION: u32 = 1 << 0;
const MOD_DEFINITION: u32 = 1 << 1;
const MOD_READONLY: u32 = 1 << 2;
const MOD_ASYNC: u32 = 1 << 5;
const MOD_MUTABLE: u32 = 1 << 6;

#[derive(Debug, Clone, Copy)]
struct RawToken {
    span: Span,
    token_type: u32,
    modifiers: u32,
}

pub(crate) fn semantic_tokens(source: &str) -> Vec<u32> {
    let index = SymbolIndex::build(source).unwrap_or_default();
    let mut tokens = Vec::new();
    let lexed = lex(source);
    for token in lexed.tokens {
        if matches!(token.kind, TokenKind::Eof | TokenKind::DocComment(_)) {
            continue;
        }
        if let Some((token_type, modifiers)) = classify(&token, &index) {
            push_single_line(source, token.span, token_type, modifiers, &mut tokens);
        }
    }
    for span in scan_comments(source) {
        push_single_line(source, span, TYPE_COMMENT, 0, &mut tokens);
    }
    tokens.sort_by_key(|token| (token.span.start, token.span.end));
    tokens.dedup_by_key(|token| (token.span.start, token.span.end));
    encode(source, &tokens)
}

fn classify(token: &Token, index: &SymbolIndex) -> Option<(u32, u32)> {
    match &token.kind {
        TokenKind::Ident(name) => Some(classify_identifier(token.span, name, index)),
        TokenKind::Lifetime(_) => Some((TYPE_TYPE_PARAMETER, 0)),
        TokenKind::Int(_) | TokenKind::Float(_) => Some((TYPE_NUMBER, 0)),
        TokenKind::Str(_) | TokenKind::Char(_) => Some((TYPE_STRING, 0)),
        TokenKind::DocComment(_) => Some((TYPE_COMMENT, 0)),
        TokenKind::SelfType => Some((TYPE_TYPE, 0)),
        TokenKind::SelfValue => Some((TYPE_VARIABLE, 0)),
        TokenKind::Pub
        | TokenKind::Mut
        | TokenKind::Async
        | TokenKind::Unsafe
        | TokenKind::Scope
        | TokenKind::Process => Some((
            TYPE_KEYWORD,
            if matches!(token.kind, TokenKind::Mut) {
                MOD_MUTABLE
            } else {
                0
            },
        )),
        TokenKind::Module
        | TokenKind::Import
        | TokenKind::Struct
        | TokenKind::Enum
        | TokenKind::Trait
        | TokenKind::Impl
        | TokenKind::Fn
        | TokenKind::Let
        | TokenKind::Var
        | TokenKind::Const
        | TokenKind::Static
        | TokenKind::If
        | TokenKind::Else
        | TokenKind::Match
        | TokenKind::While
        | TokenKind::For
        | TokenKind::Loop
        | TokenKind::Return
        | TokenKind::Break
        | TokenKind::Continue
        | TokenKind::Await
        | TokenKind::Effect
        | TokenKind::Handle
        | TokenKind::Catch
        | TokenKind::Defer
        | TokenKind::True
        | TokenKind::False
        | TokenKind::As
        | TokenKind::Where
        | TokenKind::With
        | TokenKind::Type
        | TokenKind::In
        | TokenKind::Move
        | TokenKind::Ref
        | TokenKind::Crate
        | TokenKind::Super
        | TokenKind::Dyn => Some((TYPE_KEYWORD, 0)),
        TokenKind::Plus
        | TokenKind::Minus
        | TokenKind::Star
        | TokenKind::Slash
        | TokenKind::Percent
        | TokenKind::Eq
        | TokenKind::EqEq
        | TokenKind::Ne
        | TokenKind::Lt
        | TokenKind::Le
        | TokenKind::Gt
        | TokenKind::Ge
        | TokenKind::Amp
        | TokenKind::AmpAmp
        | TokenKind::Pipe
        | TokenKind::PipePipe
        | TokenKind::Caret
        | TokenKind::Bang
        | TokenKind::Question
        | TokenKind::Arrow
        | TokenKind::FatArrow
        | TokenKind::ColonColon
        | TokenKind::Dot
        | TokenKind::DotDot
        | TokenKind::DotDotEq
        | TokenKind::PlusEq
        | TokenKind::MinusEq
        | TokenKind::StarEq
        | TokenKind::SlashEq
        | TokenKind::PercentEq
        | TokenKind::AmpEq
        | TokenKind::PipeEq
        | TokenKind::CaretEq
        | TokenKind::Shl
        | TokenKind::Shr
        | TokenKind::ShlEq
        | TokenKind::ShrEq => Some((TYPE_OPERATOR, 0)),
        TokenKind::LBrace
        | TokenKind::RBrace
        | TokenKind::LParen
        | TokenKind::RParen
        | TokenKind::LBracket
        | TokenKind::RBracket
        | TokenKind::Semicolon
        | TokenKind::Comma
        | TokenKind::Colon
        | TokenKind::Tilde
        | TokenKind::At
        | TokenKind::Hash => None,
        TokenKind::Eof => None,
    }
}

fn classify_identifier(span: Span, name: &str, index: &SymbolIndex) -> (u32, u32) {
    let Some(definition) = index.resolve(name, span.start) else {
        return (TYPE_VARIABLE, 0);
    };
    let token_type = match definition.kind {
        SymbolKind::Function => TYPE_FUNCTION,
        SymbolKind::Method => TYPE_METHOD,
        SymbolKind::Struct => TYPE_STRUCT,
        SymbolKind::Enum => TYPE_ENUM,
        SymbolKind::Trait | SymbolKind::Effect => TYPE_INTERFACE,
        SymbolKind::Const => TYPE_VARIABLE,
        SymbolKind::TypeAlias | SymbolKind::AssocType => TYPE_TYPE,
        SymbolKind::Field => TYPE_PROPERTY,
        SymbolKind::Variant => TYPE_ENUM_MEMBER,
        SymbolKind::Parameter => TYPE_PARAMETER,
        SymbolKind::Variable => TYPE_VARIABLE,
    };
    let mut modifiers = 0;
    if definition.span == span {
        modifiers |= MOD_DECLARATION | MOD_DEFINITION;
    }
    if definition.kind == SymbolKind::Const {
        modifiers |= MOD_READONLY;
    }
    if definition.kind == SymbolKind::Method && definition.detail.contains("async") {
        modifiers |= MOD_ASYNC;
    }
    (token_type, modifiers)
}

fn push_single_line(
    source: &str,
    span: Span,
    token_type: u32,
    modifiers: u32,
    out: &mut Vec<RawToken>,
) {
    let start = span.start.min(source.len());
    let end = span.end.min(source.len());
    let mut line_start = start;
    let mut index = start;
    while index < end {
        if source.as_bytes()[index] == b'\n' {
            if index > line_start {
                out.push(RawToken {
                    span: Span::new(line_start, index),
                    token_type,
                    modifiers,
                });
            }
            index += 1;
            line_start = index;
        } else {
            index += source[index..]
                .chars()
                .next()
                .map(char::len_utf8)
                .unwrap_or(1);
        }
    }
    if line_start < end {
        out.push(RawToken {
            span: Span::new(line_start, end),
            token_type,
            modifiers,
        });
    }
}

fn encode(source: &str, tokens: &[RawToken]) -> Vec<u32> {
    let mut data = Vec::with_capacity(tokens.len() * 5);
    let mut previous_line = 0usize;
    let mut previous_character = 0usize;
    for token in tokens {
        let (line, character) = position(source, token.span.start);
        let length = source[token.span.start..token.span.end]
            .encode_utf16()
            .count() as u32;
        let delta_line = line.saturating_sub(previous_line) as u32;
        let delta_start = if delta_line == 0 {
            character.saturating_sub(previous_character) as u32
        } else {
            character as u32
        };
        data.extend_from_slice(&[
            delta_line,
            delta_start,
            length,
            token.token_type,
            token.modifiers,
        ]);
        previous_line = line;
        previous_character = character;
    }
    data
}

fn position(source: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let before = &source[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count();
    let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
    let character = source[line_start..offset].encode_utf16().count();
    (line, character)
}

fn scan_comments(source: &str) -> Vec<Span> {
    let bytes = source.as_bytes();
    let mut comments = Vec::new();
    let mut index = 0usize;
    while index < bytes.len() {
        match bytes[index] {
            b'"' => {
                index += 1;
                while index < bytes.len() {
                    match bytes[index] {
                        b'\\' => index = (index + 2).min(bytes.len()),
                        b'"' => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            b'\'' => {
                index += 1;
                if index < bytes.len() && bytes[index] == b'\\' {
                    index = (index + 2).min(bytes.len());
                } else if index < bytes.len() {
                    index += char_len(source, index);
                }
                if index < bytes.len() && bytes[index] == b'\'' {
                    index += 1;
                }
            }
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'/' => {
                let start = index;
                while index < bytes.len() && bytes[index] != b'\n' {
                    index += 1;
                }
                comments.push(Span::new(start, index));
            }
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'*' => {
                let start = index;
                index += 2;
                let mut depth = 1usize;
                while index < bytes.len() && depth > 0 {
                    if index + 1 < bytes.len() && bytes[index] == b'/' && bytes[index + 1] == b'*' {
                        depth += 1;
                        index += 2;
                    } else if index + 1 < bytes.len()
                        && bytes[index] == b'*'
                        && bytes[index + 1] == b'/'
                    {
                        depth -= 1;
                        index += 2;
                    } else {
                        index += char_len(source, index);
                    }
                }
                comments.push(Span::new(start, index));
            }
            _ => index += char_len(source, index),
        }
    }
    comments
}

fn char_len(source: &str, index: usize) -> usize {
    source[index..]
        .chars()
        .next()
        .map(char::len_utf8)
        .unwrap_or(1)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn legend_is_stable_and_unique() {
        let mut types = TOKEN_TYPES.to_vec();
        let count = types.len();
        types.sort_unstable();
        types.dedup();
        assert_eq!(types.len(), count);
        assert_eq!(TOKEN_TYPES[0], "namespace");
        assert_eq!(TOKEN_TYPES[20], "operator");
    }

    #[test]
    fn classifies_declarations_references_and_comments() {
        let source = r#"
            module demo;
            // comment
            struct Point { x: i32 }
            fn add(value: i32) -> i32 { value + 1 }
        "#;
        let data = semantic_tokens(source);
        assert!(!data.is_empty());
        assert_eq!(data.len() % 5, 0);
        let types = data.chunks(5).map(|chunk| chunk[3]).collect::<Vec<_>>();
        assert!(types.contains(&TYPE_STRUCT));
        assert!(types.contains(&TYPE_FUNCTION));
        assert!(types.contains(&TYPE_COMMENT));
        assert!(types.contains(&TYPE_KEYWORD));
    }

    #[test]
    fn splits_multiline_comments_without_crossing_lines() {
        let source = "/* one\ntwo */\nfn main() {}\n";
        let data = semantic_tokens(source);
        assert_eq!(data.len() % 5, 0);
        assert!(data.iter().step_by(5).all(|delta| *delta <= 2));
    }
}
