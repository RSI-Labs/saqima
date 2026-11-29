//! Lexer for Saqima source files (`.sqi`).
//!
//! The lexer is intentionally lossless enough for tooling: every token carries
//! a byte span, comments are skipped, and documentation comments are preserved
//! as tokens.

mod lexer;
mod token;

pub use lexer::{lex, LexOutput, Lexer};
pub use token::{Token, TokenKind};

pub use saqima_common::Span;

/// A lexical error with a source range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message} at {span}")]
pub struct LexError {
    pub message: String,
    pub span: Span,
}

impl LexError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}
