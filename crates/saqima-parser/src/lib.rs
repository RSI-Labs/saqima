//! Recursive-descent parser for the Saqima 0.1 grammar subset.
//!
//! The parser is deliberately boring: one token of lookahead, explicit
//! precedence climbing, and spans on every node. It is the shared frontend for
//! `saqc`, the formatter and the language server.

mod parser;

pub use parser::{parse_expression, parse_module, ParseError, ParseOutput, Parser};
pub use saqima_ast as ast;
