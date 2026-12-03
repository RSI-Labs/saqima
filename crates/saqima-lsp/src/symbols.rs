//! Lightweight symbol index for LSP completion, definition and rename.
//!
//! This is intentionally AST based: it covers top-level declarations, fields,
//! variants, trait/effect members, impl methods, parameters and locals. It does
//! not implement full type-directed member resolution yet, so a field/method
//! name with multiple candidates resolves to the first matching declaration.

use std::collections::BTreeMap;

use saqima_ast::{Block, Expr, FnDef, Item, MatchArm, Module, Pattern, Stmt};
use saqima_common::Span;
use saqima_lexer::{lex, TokenKind};
use saqima_parser::parse_module;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SymbolKind {
    Function,
    Struct,
    Enum,
    Trait,
    Effect,
    Const,
    TypeAlias,
    Field,
    Variant,
    Method,
    AssocType,
    Parameter,
    Variable,
}

impl SymbolKind {
    pub(crate) fn completion_kind(self) -> u32 {
        match self {
            SymbolKind::Function => 3,
            SymbolKind::Method => 2,
            SymbolKind::Struct => 22,
            SymbolKind::Enum => 13,
            SymbolKind::Trait | SymbolKind::Effect => 8,
            SymbolKind::Field => 5,
            SymbolKind::Variant => 20,
            SymbolKind::Const => 21,
            SymbolKind::TypeAlias | SymbolKind::AssocType => 25,
            SymbolKind::Parameter | SymbolKind::Variable => 6,
        }
    }
}

#[derive(Debug, Clone)]
pub(crate) struct SymbolDef {
    pub name: String,
    pub kind: SymbolKind,
    pub span: Span,
    pub detail: String,
    /// Function/block scope for locals; `None` for module-level declarations.
    pub scope: Option<Span>,
    pub local: bool,
}

#[derive(Debug, Clone)]
pub(crate) struct Completion {
    pub label: String,
    pub kind: u32,
    pub detail: String,
}

#[derive(Debug, Default, Clone)]
pub(crate) struct SymbolIndex {
    pub defs: Vec<SymbolDef>,
}

impl SymbolIndex {
    pub(crate) fn build(source: &str) -> Option<Self> {
        let parsed = parse_module(source);
        if !parsed.errors.is_empty() {
            return None;
        }
        let module = parsed.module?;
        let mut index = Self::default();
        index.collect_module(&module);
        Some(index)
    }

    fn collect_module(&mut self, module: &Module) {
        for item in &module.items {
            self.collect_item(item);
        }
    }

    fn collect_item(&mut self, item: &Item) {
        match item {
            Item::Struct(definition) => {
                self.add(
                    definition.name.name.clone(),
                    SymbolKind::Struct,
                    definition.name.span,
                    format!("struct {}", definition.name.name),
                    None,
                    false,
                );
                for field in &definition.fields {
                    self.add(
                        field.name.name.clone(),
                        SymbolKind::Field,
                        field.name.span,
                        format!("field {}", field.name.name),
                        None,
                        false,
                    );
                }
            }
            Item::Enum(definition) => {
                self.add(
                    definition.name.name.clone(),
                    SymbolKind::Enum,
                    definition.name.span,
                    format!("enum {}", definition.name.name),
                    None,
                    false,
                );
                for variant in &definition.variants {
                    self.add(
                        variant.name.name.clone(),
                        SymbolKind::Variant,
                        variant.name.span,
                        format!("variant {}", variant.name.name),
                        None,
                        false,
                    );
                }
            }
            Item::Fn(function) => {
                self.add(
                    function.name.name.clone(),
                    SymbolKind::Function,
                    function.name.span,
                    format!("fn {}", function.name.name),
                    None,
                    false,
                );
                self.collect_function(function);
            }
            Item::Trait(definition) => {
                self.add(
                    definition.name.name.clone(),
                    SymbolKind::Trait,
                    definition.name.span,
                    format!("trait {}", definition.name.name),
                    None,
                    false,
                );
                for assoc in &definition.assoc_types {
                    self.add(
                        assoc.name.name.clone(),
                        SymbolKind::AssocType,
                        assoc.name.span,
                        format!("type {}", assoc.name.name),
                        None,
                        false,
                    );
                }
                for method in &definition.methods {
                    self.add(
                        method.name.name.clone(),
                        SymbolKind::Method,
                        method.name.span,
                        format!("fn {}", method.name.name),
                        None,
                        false,
                    );
                    self.collect_function(method);
                }
            }
            Item::Effect(definition) => {
                self.add(
                    definition.name.name.clone(),
                    SymbolKind::Effect,
                    definition.name.span,
                    format!("effect {}", definition.name.name),
                    None,
                    false,
                );
                for method in &definition.methods {
                    self.add(
                        method.name.name.clone(),
                        SymbolKind::Method,
                        method.name.span,
                        format!("fn {}", method.name.name),
                        None,
                        false,
                    );
                    self.collect_function(method);
                }
            }
            Item::Impl(block) => {
                for item in &block.items {
                    self.collect_item(item);
                }
            }
            Item::Const(definition) => {
                self.add(
                    definition.name.name.clone(),
                    SymbolKind::Const,
                    definition.name.span,
                    format!("const {}", definition.name.name),
                    None,
                    false,
                );
            }
            Item::TypeAlias(definition) => {
                self.add(
                    definition.name.name.clone(),
                    SymbolKind::TypeAlias,
                    definition.name.span,
                    format!("type {}", definition.name.name),
                    None,
                    false,
                );
            }
        }
    }

    fn collect_function(&mut self, function: &FnDef) {
        let scope = function.span;
        for param in &function.params {
            if param.is_self {
                continue;
            }
            self.add(
                param.name.name.clone(),
                SymbolKind::Parameter,
                param.name.span,
                format!("parameter {}", param.name.name),
                Some(scope),
                true,
            );
        }
        if let Some(body) = &function.body {
            self.collect_block(body, body.span);
        }
    }

    fn collect_block(&mut self, block: &Block, scope: Span) {
        for stmt in &block.stmts {
            match stmt {
                Stmt::Let(stmt) => {
                    self.add(
                        stmt.name.name.clone(),
                        SymbolKind::Variable,
                        stmt.name.span,
                        format!("variable {}", stmt.name.name),
                        Some(scope),
                        true,
                    );
                    if let Some(init) = &stmt.init {
                        self.collect_expr(init, scope);
                    }
                }
                Stmt::Expr { expr, .. } => self.collect_expr(expr, scope),
                Stmt::Return(Some(expr), _) => self.collect_expr(expr, scope),
                Stmt::Item(item) => self.collect_item(item),
                Stmt::Return(None, _) | Stmt::Break(_) | Stmt::Continue(_) => {}
            }
        }
    }

    fn collect_expr(&mut self, expr: &Expr, scope: Span) {
        match expr {
            Expr::Block(block) | Expr::UnsafeBlock { block, .. } => {
                self.collect_block(block, block.span)
            }
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.collect_block(then_branch, then_branch.span);
                if let Some(else_branch) = else_branch {
                    self.collect_expr(else_branch, scope);
                }
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    self.collect_arm(arm, scope);
                }
            }
            Expr::Catch { body, handler, .. } => {
                self.collect_block(body, body.span);
                self.collect_block(handler, handler.span);
            }
            Expr::Closure {
                params, body, span, ..
            } => {
                for param in params {
                    self.add(
                        param.name.name.clone(),
                        SymbolKind::Variable,
                        param.name.span,
                        format!("parameter {}", param.name.name),
                        Some(*span),
                        true,
                    );
                }
                self.collect_expr(body, *span);
            }
            Expr::While { body, .. }
            | Expr::Loop { body, .. }
            | Expr::For { body, .. }
            | Expr::Handle { body, .. }
            | Expr::AsyncBlock { block: body, .. }
            | Expr::Scope { block: body, .. }
            | Expr::Process { block: body, .. } => self.collect_block(body, body.span),
            Expr::Call { callee, args, .. } => {
                self.collect_expr(callee, scope);
                for arg in args {
                    self.collect_expr(arg, scope);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.collect_expr(lhs, scope);
                self.collect_expr(rhs, scope);
            }
            Expr::Unary { expr, .. }
            | Expr::Await { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Cast { expr, .. }
            | Expr::Paren(expr, _) => self.collect_expr(expr, scope),
            Expr::Assign { target, value, .. } => {
                self.collect_expr(target, scope);
                self.collect_expr(value, scope);
            }
            Expr::Field { base, .. } => self.collect_expr(base, scope),
            Expr::Index { base, index, .. } => {
                self.collect_expr(base, scope);
                self.collect_expr(index, scope);
            }
            Expr::StructInit { fields, .. } => {
                for field in fields {
                    self.collect_expr(&field.value, scope);
                }
            }
            Expr::Tuple(items, _) | Expr::Array { items, .. } => {
                for item in items {
                    self.collect_expr(item, scope);
                }
            }
            Expr::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.collect_expr(start, scope);
                }
                if let Some(end) = end {
                    self.collect_expr(end, scope);
                }
            }
            Expr::Return(value, _) | Expr::Break(value, _) => {
                if let Some(value) = value {
                    self.collect_expr(value, scope);
                }
            }
            Expr::Literal(_) | Expr::Path(_) | Expr::Continue(_) => {}
        }
    }

    fn collect_arm(&mut self, arm: &MatchArm, scope: Span) {
        self.collect_pattern(&arm.pattern, scope);
        if let Some(guard) = &arm.guard {
            self.collect_expr(guard, scope);
        }
        self.collect_expr(&arm.body, scope);
    }

    fn collect_pattern(&mut self, pattern: &Pattern, scope: Span) {
        match pattern {
            Pattern::Binding {
                name, subpattern, ..
            } => {
                self.add(
                    name.name.clone(),
                    SymbolKind::Variable,
                    name.span,
                    format!("variable {}", name.name),
                    Some(scope),
                    true,
                );
                if let Some(subpattern) = subpattern {
                    self.collect_pattern(subpattern, scope);
                }
            }
            Pattern::Tuple(patterns, _)
            | Pattern::TupleStruct {
                elems: patterns, ..
            } => {
                for pattern in patterns {
                    self.collect_pattern(pattern, scope);
                }
            }
            Pattern::Struct { fields, .. } => {
                for (_, pattern) in fields {
                    self.collect_pattern(pattern, scope);
                }
            }
            Pattern::Or(alternatives, _) => {
                if let Some(first) = alternatives.first() {
                    self.collect_pattern(first, scope);
                }
            }
            Pattern::Wildcard(_) | Pattern::Literal(_) | Pattern::Path(_) => {}
        }
    }

    fn add(
        &mut self,
        name: String,
        kind: SymbolKind,
        span: Span,
        detail: String,
        scope: Option<Span>,
        local: bool,
    ) {
        self.defs.push(SymbolDef {
            name,
            kind,
            span,
            detail,
            scope,
            local,
        });
    }

    pub(crate) fn completions(&self, offset: usize, prefix: &str) -> Vec<Completion> {
        let mut items: BTreeMap<String, (u8, Completion)> = BTreeMap::new();
        for definition in &self.defs {
            if definition.local
                && !definition
                    .scope
                    .is_some_and(|scope| scope.start <= offset && offset <= scope.end)
            {
                continue;
            }
            if !definition.name.starts_with(prefix) {
                continue;
            }
            items.entry(definition.name.clone()).or_insert((
                0,
                Completion {
                    label: definition.name.clone(),
                    kind: definition.kind.completion_kind(),
                    detail: definition.detail.clone(),
                },
            ));
        }
        for builtin in BUILTINS {
            if builtin.starts_with(prefix) {
                items.entry((*builtin).to_string()).or_insert((
                    1,
                    Completion {
                        label: (*builtin).to_string(),
                        kind: 3,
                        detail: "builtin".to_string(),
                    },
                ));
            }
        }
        for keyword in KEYWORDS {
            if keyword.starts_with(prefix) {
                items.entry((*keyword).to_string()).or_insert((
                    2,
                    Completion {
                        label: (*keyword).to_string(),
                        kind: 14,
                        detail: "keyword".to_string(),
                    },
                ));
            }
        }
        items.into_values().map(|(_, item)| item).collect()
    }

    pub(crate) fn resolve(&self, name: &str, offset: usize) -> Option<&SymbolDef> {
        let candidates: Vec<&SymbolDef> = self
            .defs
            .iter()
            .filter(|definition| definition.name == name)
            .collect();
        if let Some(local) = candidates
            .iter()
            .filter(|definition| {
                definition.local
                    && definition.span.start <= offset
                    && definition
                        .scope
                        .is_some_and(|scope| scope.start <= offset && offset <= scope.end)
            })
            .max_by_key(|definition| definition.span.start)
        {
            return Some(local);
        }
        if let Some(global) = candidates
            .iter()
            .filter(|definition| !definition.local)
            .max_by_key(|definition| {
                let before = definition.span.start <= offset;
                (before, definition.span.start)
            })
        {
            return Some(global);
        }
        candidates.first().copied()
    }
}

pub(crate) fn identifier_at(source: &str, offset: usize) -> Option<(String, Span)> {
    let lexed = lex(source);
    if let Some(error) = lexed.errors.first() {
        let _ = error;
        return None;
    }
    lexed.tokens.into_iter().find_map(|token| match token.kind {
        TokenKind::Ident(name)
            if (token.span.start <= offset && offset < token.span.end)
                || token.span.end == offset =>
        {
            Some((name, token.span))
        }
        _ => None,
    })
}

pub(crate) fn occurrences(source: &str, name: &str, scope: Option<Span>) -> Vec<Span> {
    lex(source)
        .tokens
        .into_iter()
        .filter_map(|token| match token.kind {
            TokenKind::Ident(candidate) if candidate == name => {
                if scope.is_some_and(|scope| {
                    token.span.start < scope.start || token.span.end > scope.end
                }) {
                    None
                } else {
                    Some(token.span)
                }
            }
            _ => None,
        })
        .collect()
}

/// Occurrences that resolve to exactly the same definition. This avoids
/// renaming a shadowed local with the same spelling in an inner block.
pub(crate) fn definition_occurrences(
    source: &str,
    name: &str,
    definition: &SymbolDef,
    index: &SymbolIndex,
) -> Vec<Span> {
    lex(source)
        .tokens
        .into_iter()
        .filter_map(|token| match token.kind {
            TokenKind::Ident(candidate) if candidate == name => {
                if token.span == definition.span
                    || index
                        .resolve(name, token.span.start)
                        .is_some_and(|resolved| resolved.span == definition.span)
                {
                    Some(token.span)
                } else {
                    None
                }
            }
            _ => None,
        })
        .collect()
}

pub(crate) fn prefix_at(source: &str, offset: usize) -> String {
    let offset = offset.min(source.len());
    let mut start = offset;
    for (index, ch) in source[..offset].char_indices().rev() {
        if ch.is_alphanumeric() || ch == '_' {
            start = index;
        } else {
            break;
        }
    }
    source[start..offset].to_string()
}

pub(crate) fn offset_at(source: &str, line: usize, character: usize) -> usize {
    let mut line_start = 0usize;
    for _ in 0..line {
        match source[line_start..].find('\n') {
            Some(index) => line_start += index + 1,
            None => return source.len(),
        }
    }
    let mut utf16 = 0usize;
    for (index, ch) in source[line_start..].char_indices() {
        if ch == '\n' || utf16 >= character {
            return line_start + index;
        }
        utf16 += ch.len_utf16();
    }
    source.len()
}

pub(crate) fn is_valid_identifier(name: &str) -> bool {
    if name.is_empty() || is_keyword(name) {
        return false;
    }
    let mut chars = name.chars();
    let Some(first) = chars.next() else {
        return false;
    };
    if !(first == '_' || first.is_alphabetic()) {
        return false;
    }
    chars.all(|ch| ch == '_' || ch.is_alphanumeric())
}

pub(crate) fn is_keyword(name: &str) -> bool {
    KEYWORDS.contains(&name)
}

pub(crate) const KEYWORDS: &[&str] = &[
    "module", "import", "pub", "struct", "enum", "trait", "effect", "impl", "fn", "let", "var",
    "const", "static", "if", "else", "match", "while", "loop", "for", "in", "return", "break",
    "continue", "async", "await", "handle", "with", "where", "dyn", "type", "self", "mut",
    "unsafe", "true", "false", "as", "crate", "super",
];

pub(crate) const BUILTINS: &[&str] = &[
    "print_i32",
    "println_i32",
    "print_i64",
    "println_i64",
    "print_str",
    "println_str",
    "print_bool",
    "println_bool",
    "print_f64",
    "println_f64",
    "assert",
    "assert_eq_i32",
    "panic",
    "exit",
    "yield_now",
    "spawn",
    "cancel",
    "resume",
    "executor_workers",
    "executor_pending",
    "executor_dropped",
    "executor_shutdown",
];
