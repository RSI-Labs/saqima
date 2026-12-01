//! Rule-based linter for Saqima (`saqlint`).
//!
//! The v0 rules are deliberately conservative: they only report findings that
//! can be justified from the AST, and every diagnostic carries a stable rule
//! ID plus a machine-readable source range. Rules can be suppressed with
//! [`LintOptions::allow`].

use std::collections::BTreeSet;

use saqima_ast::{
    Block, EffectDef, Expr, FnDef, ImplBlock, Import, Item, Module, Stmt, TraitDef, Type,
    VariantFields, Visibility,
};
use saqima_common::{Severity, Span};
use saqima_parser::parse_module;
use serde::{Deserialize, Serialize};

/// Stable rule IDs.
pub const UNUSED_VARIABLE: &str = "unused-variable";
pub const UNUSED_IMPORT: &str = "unused-import";
pub const MISSING_DOCS: &str = "missing-docs";
pub const UNREACHABLE_CODE: &str = "unreachable-code";
pub const PARSE_ERROR: &str = "parse-error";

#[derive(Debug, Clone, Default)]
pub struct LintOptions {
    /// Rule IDs that are disabled.
    pub allow: BTreeSet<String>,
}

impl LintOptions {
    pub fn allowed(&self, rule: &str) -> bool {
        self.allow.contains(rule)
    }
}

/// A machine-applicable edit. The span is replaced by `replacement`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintFix {
    pub span: Span,
    pub replacement: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintDiagnostic {
    pub rule: String,
    pub severity: Severity,
    pub message: String,
    pub span: Span,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix: Option<LintFix>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct LintOutput {
    pub diagnostics: Vec<LintDiagnostic>,
}

impl LintOutput {
    pub fn is_ok(&self) -> bool {
        self.diagnostics
            .iter()
            .all(|diagnostic| diagnostic.severity != Severity::Error)
    }

    pub fn has_warnings(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Warning)
    }

    pub fn count(&self, rule: &str) -> usize {
        self.diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule == rule)
            .count()
    }
}

pub fn lint_source(source: &str) -> LintOutput {
    lint_source_with(source, &LintOptions::default())
}

pub fn lint_source_with(source: &str, options: &LintOptions) -> LintOutput {
    let parsed = parse_module(source);
    if let Some(error) = parsed.errors.first() {
        return LintOutput {
            diagnostics: vec![LintDiagnostic {
                rule: PARSE_ERROR.to_string(),
                severity: Severity::Error,
                message: error.message.clone(),
                span: error.span,
                fix: None,
            }],
        };
    }
    let Some(module) = parsed.module else {
        return LintOutput::default();
    };
    let mut linter = Linter {
        source,
        options,
        diagnostics: Vec::new(),
    };
    linter.lint_module(&module);
    LintOutput {
        diagnostics: linter.diagnostics,
    }
}

/// Convert a byte offset to a 1-based line and column.
pub fn line_column(source: &str, offset: usize) -> (usize, usize) {
    let offset = offset.min(source.len());
    let before = &source[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count() + 1;
    let column = before
        .rsplit_once('\n')
        .map(|(_, tail)| tail.chars().count() + 1)
        .unwrap_or_else(|| before.chars().count() + 1);
    (line, column)
}

struct Linter<'a> {
    source: &'a str,
    options: &'a LintOptions,
    diagnostics: Vec<LintDiagnostic>,
}

impl Linter<'_> {
    fn report(&mut self, rule: &str, message: impl Into<String>, span: Span, fix: Option<LintFix>) {
        if self.options.allowed(rule) {
            return;
        }
        self.diagnostics.push(LintDiagnostic {
            rule: rule.to_string(),
            severity: Severity::Warning,
            message: message.into(),
            span,
            fix,
        });
    }

    fn lint_module(&mut self, module: &Module) {
        self.lint_imports(module);
        self.lint_missing_docs(module);
        for item in &module.items {
            self.lint_item(item);
        }
    }

    fn lint_imports(&mut self, module: &Module) {
        let mut used = BTreeSet::new();
        for item in &module.items {
            collect_item_uses(item, &mut used);
        }
        for import in &module.imports {
            self.lint_import(import, &used);
        }
    }

    fn lint_import(&mut self, import: &Import, used: &BTreeSet<String>) {
        if let Some(alias) = &import.alias {
            if !used.contains(&alias.name) {
                self.report(
                    UNUSED_IMPORT,
                    format!("import alias `{}` is never used", alias.name),
                    alias.span,
                    None,
                );
            }
            return;
        }
        // A bare `import module;` is resolved by module path, not by a local
        // item name, so only explicit item imports can be checked here.
        for item in &import.items {
            if !used.contains(&item.name) {
                self.report(
                    UNUSED_IMPORT,
                    format!("imported item `{}` is never used", item.name),
                    item.span,
                    None,
                );
            }
        }
    }

    fn lint_missing_docs(&mut self, module: &Module) {
        for item in &module.items {
            if item.visibility() != Visibility::Public {
                continue;
            }
            let span = item.span();
            if self.has_doc_comment(span.start) {
                continue;
            }
            let (line_start, indent) = line_start_and_indent(self.source, span.start);
            let name = item.name().map(|name| name.name.as_str()).unwrap_or("item");
            let fix = LintFix {
                span: Span::empty(line_start),
                replacement: format!("{indent}/// Documents `{name}`.\n"),
            };
            self.report(
                MISSING_DOCS,
                format!("public item `{name}` is missing a documentation comment"),
                span,
                Some(fix),
            );
        }
    }

    fn has_doc_comment(&self, offset: usize) -> bool {
        let (line_start, _) = line_start_and_indent(self.source, offset);
        let before = &self.source[..line_start];
        for line in before.lines().rev() {
            let trimmed = line.trim();
            if trimmed.is_empty() || trimmed.starts_with("#[") {
                continue;
            }
            return trimmed.starts_with("///")
                || trimmed.starts_with("//!")
                || trimmed.starts_with("/**");
        }
        false
    }

    fn lint_item(&mut self, item: &Item) {
        match item {
            Item::Fn(function) => self.lint_function(function),
            Item::Impl(block) => self.lint_impl(block),
            Item::Trait(definition) => self.lint_trait(definition),
            Item::Effect(definition) => self.lint_effect(definition),
            Item::Struct(_) | Item::Enum(_) | Item::Const(_) | Item::TypeAlias(_) => {}
        }
    }

    fn lint_trait(&mut self, definition: &TraitDef) {
        for method in &definition.methods {
            self.lint_function(method);
        }
    }

    fn lint_effect(&mut self, definition: &EffectDef) {
        for method in &definition.methods {
            self.lint_function(method);
        }
    }

    fn lint_impl(&mut self, block: &ImplBlock) {
        for item in &block.items {
            self.lint_item(item);
        }
    }

    fn lint_function(&mut self, function: &FnDef) {
        let Some(body) = &function.body else {
            return;
        };
        let mut lets: Vec<(String, Span)> = Vec::new();
        collect_lets(body, &mut lets);
        let mut used = BTreeSet::new();
        collect_block_uses(body, &mut used);
        for (name, span) in lets {
            if name.starts_with('_') || name == "self" || used.contains(&name) {
                continue;
            }
            self.report(
                UNUSED_VARIABLE,
                format!("variable `{name}` is never used"),
                span,
                None,
            );
        }
        self.lint_block_unreachable(body);
    }

    fn lint_block_unreachable(&mut self, block: &Block) {
        let mut terminated = false;
        for stmt in &block.stmts {
            if terminated {
                self.report(UNREACHABLE_CODE, "unreachable statement", stmt.span(), None);
                break;
            }
            terminated = matches!(stmt, Stmt::Return(..) | Stmt::Break(_) | Stmt::Continue(_))
                || matches!(
                    stmt,
                    Stmt::Expr {
                        expr: Expr::Return(..) | Expr::Break(..) | Expr::Continue(_),
                        ..
                    }
                );
            match stmt {
                Stmt::Let(stmt) => {
                    if let Some(init) = &stmt.init {
                        self.lint_expr_unreachable(init);
                    }
                }
                Stmt::Expr { expr, .. } => self.lint_expr_unreachable(expr),
                Stmt::Return(Some(expr), _) => self.lint_expr_unreachable(expr),
                Stmt::Item(item) => self.lint_item(item),
                Stmt::Return(None, _) | Stmt::Break(_) | Stmt::Continue(_) => {}
            }
        }
    }

    fn lint_expr_unreachable(&mut self, expr: &Expr) {
        match expr {
            Expr::Block(block)
            | Expr::UnsafeBlock { block, .. }
            | Expr::Scope { block, .. }
            | Expr::Process { block, .. } => self.lint_block_unreachable(block),
            Expr::If {
                then_branch,
                else_branch,
                ..
            } => {
                self.lint_block_unreachable(then_branch);
                if let Some(else_branch) = else_branch {
                    self.lint_expr_unreachable(else_branch);
                }
            }
            Expr::Match { arms, .. } => {
                for arm in arms {
                    self.lint_expr_unreachable(&arm.body);
                }
            }
            Expr::While { body, .. }
            | Expr::Loop { body, .. }
            | Expr::For { body, .. }
            | Expr::Handle { body, .. }
            | Expr::AsyncBlock { block: body, .. } => self.lint_block_unreachable(body),
            Expr::Closure { body, .. } => self.lint_expr_unreachable(body),
            Expr::Catch { body, handler, .. } => {
                self.lint_block_unreachable(body);
                self.lint_block_unreachable(handler);
            }
            Expr::Call { callee, args, .. } => {
                self.lint_expr_unreachable(callee);
                for arg in args {
                    self.lint_expr_unreachable(arg);
                }
            }
            Expr::Binary { lhs, rhs, .. } => {
                self.lint_expr_unreachable(lhs);
                self.lint_expr_unreachable(rhs);
            }
            Expr::Unary { expr, .. }
            | Expr::Await { expr, .. }
            | Expr::Try { expr, .. }
            | Expr::Cast { expr, .. }
            | Expr::Paren(expr, _) => self.lint_expr_unreachable(expr),
            Expr::Assign { target, value, .. } => {
                self.lint_expr_unreachable(target);
                self.lint_expr_unreachable(value);
            }
            Expr::Field { base, .. } => self.lint_expr_unreachable(base),
            Expr::Index { base, index, .. } => {
                self.lint_expr_unreachable(base);
                self.lint_expr_unreachable(index);
            }
            Expr::StructInit { fields, .. } => {
                for field in fields {
                    self.lint_expr_unreachable(&field.value);
                }
            }
            Expr::Tuple(items, _) | Expr::Array { items, .. } => {
                for item in items {
                    self.lint_expr_unreachable(item);
                }
            }
            Expr::Range { start, end, .. } => {
                if let Some(start) = start {
                    self.lint_expr_unreachable(start);
                }
                if let Some(end) = end {
                    self.lint_expr_unreachable(end);
                }
            }
            Expr::Return(value, _) | Expr::Break(value, _) => {
                if let Some(value) = value {
                    self.lint_expr_unreachable(value);
                }
            }
            Expr::Literal(_) | Expr::Path(_) | Expr::Continue(_) => {}
        }
    }
}

fn line_start_and_indent(source: &str, offset: usize) -> (usize, String) {
    let offset = offset.min(source.len());
    let start = source[..offset]
        .rfind('\n')
        .map(|index| index + 1)
        .unwrap_or(0);
    let line = &source[start..offset];
    let indent = line
        .chars()
        .take_while(|ch| *ch == ' ' || *ch == '\t')
        .collect();
    (start, indent)
}

fn collect_lets(block: &Block, out: &mut Vec<(String, Span)>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(stmt) => {
                out.push((stmt.name.name.clone(), stmt.name.span));
                if let Some(init) = &stmt.init {
                    collect_expr_lets(init, out);
                }
            }
            Stmt::Expr { expr, .. } => collect_expr_lets(expr, out),
            Stmt::Return(Some(expr), _) => collect_expr_lets(expr, out),
            Stmt::Item(Item::Fn(function)) => {
                if let Some(body) = &function.body {
                    collect_lets(body, out);
                }
            }
            Stmt::Return(None, _) | Stmt::Break(_) | Stmt::Continue(_) | Stmt::Item(_) => {}
        }
    }
}

fn collect_expr_lets(expr: &Expr, out: &mut Vec<(String, Span)>) {
    match expr {
        Expr::Block(block) | Expr::UnsafeBlock { block, .. } => collect_lets(block, out),
        Expr::If {
            then_branch,
            else_branch,
            ..
        } => {
            collect_lets(then_branch, out);
            if let Some(else_branch) = else_branch {
                collect_expr_lets(else_branch, out);
            }
        }
        Expr::Match { arms, .. } => {
            for arm in arms {
                collect_expr_lets(&arm.body, out);
            }
        }
        Expr::While { body, .. }
        | Expr::Loop { body, .. }
        | Expr::For { body, .. }
        | Expr::Handle { body, .. } => collect_lets(body, out),
        Expr::Catch { body, handler, .. } => {
            collect_lets(body, out);
            collect_lets(handler, out);
        }
        Expr::AsyncBlock { block, .. }
        | Expr::Scope { block, .. }
        | Expr::Process { block, .. } => collect_lets(block, out),
        Expr::Closure { body, .. } => collect_expr_lets(body, out),
        Expr::Call { callee, args, .. } => {
            collect_expr_lets(callee, out);
            for arg in args {
                collect_expr_lets(arg, out);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_lets(lhs, out);
            collect_expr_lets(rhs, out);
        }
        Expr::Unary { expr, .. }
        | Expr::Await { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Paren(expr, _) => collect_expr_lets(expr, out),
        Expr::Assign { target, value, .. } => {
            collect_expr_lets(target, out);
            collect_expr_lets(value, out);
        }
        Expr::Field { base, .. } => collect_expr_lets(base, out),
        Expr::Index { base, index, .. } => {
            collect_expr_lets(base, out);
            collect_expr_lets(index, out);
        }
        Expr::StructInit { fields, .. } => {
            for field in fields {
                collect_expr_lets(&field.value, out);
            }
        }
        Expr::Tuple(items, _) | Expr::Array { items, .. } => {
            for item in items {
                collect_expr_lets(item, out);
            }
        }
        Expr::Range { start, end, .. } => {
            if let Some(start) = start {
                collect_expr_lets(start, out);
            }
            if let Some(end) = end {
                collect_expr_lets(end, out);
            }
        }
        Expr::Return(value, _) | Expr::Break(value, _) => {
            if let Some(value) = value {
                collect_expr_lets(value, out);
            }
        }
        Expr::Literal(_) | Expr::Path(_) | Expr::Continue(_) => {}
    }
}

fn collect_block_uses(block: &Block, used: &mut BTreeSet<String>) {
    for stmt in &block.stmts {
        match stmt {
            Stmt::Let(stmt) => {
                if let Some(init) = &stmt.init {
                    collect_expr_uses(init, used);
                }
            }
            Stmt::Expr { expr, .. } => collect_expr_uses(expr, used),
            Stmt::Return(Some(expr), _) => collect_expr_uses(expr, used),
            Stmt::Item(item) => collect_item_uses(item, used),
            Stmt::Return(None, _) | Stmt::Break(_) | Stmt::Continue(_) => {}
        }
    }
}

fn collect_expr_uses(expr: &Expr, used: &mut BTreeSet<String>) {
    match expr {
        Expr::Closure { params, body, .. } => {
            for param in params {
                used.insert(param.name.name.clone());
            }
            collect_expr_uses(body, used);
        }
        Expr::Path(path) => {
            if path.segments.len() == 1 {
                used.insert(path.segments[0].name.clone());
            } else {
                for segment in &path.segments {
                    used.insert(segment.name.clone());
                }
            }
        }
        Expr::Literal(_) => {}
        Expr::Call { callee, args, .. } => {
            collect_expr_uses(callee, used);
            for arg in args {
                collect_expr_uses(arg, used);
            }
        }
        Expr::Binary { lhs, rhs, .. } => {
            collect_expr_uses(lhs, used);
            collect_expr_uses(rhs, used);
        }
        Expr::Unary { expr, .. }
        | Expr::Await { expr, .. }
        | Expr::Try { expr, .. }
        | Expr::Cast { expr, .. }
        | Expr::Paren(expr, _) => collect_expr_uses(expr, used),
        Expr::Assign { target, value, .. } => {
            collect_expr_uses(target, used);
            collect_expr_uses(value, used);
        }
        Expr::Field { base, .. } => collect_expr_uses(base, used),
        Expr::Index { base, index, .. } => {
            collect_expr_uses(base, used);
            collect_expr_uses(index, used);
        }
        Expr::StructInit { path, fields, .. } => {
            for segment in &path.segments {
                used.insert(segment.name.clone());
            }
            for field in fields {
                collect_expr_uses(&field.value, used);
            }
        }
        Expr::If {
            cond,
            then_branch,
            else_branch,
            ..
        } => {
            collect_expr_uses(cond, used);
            collect_block_uses(then_branch, used);
            if let Some(else_branch) = else_branch {
                collect_expr_uses(else_branch, used);
            }
        }
        Expr::Match {
            scrutinee, arms, ..
        } => {
            collect_expr_uses(scrutinee, used);
            for arm in arms {
                if let Some(guard) = &arm.guard {
                    collect_expr_uses(guard, used);
                }
                collect_expr_uses(&arm.body, used);
            }
        }
        Expr::While { cond, body, .. } => {
            collect_expr_uses(cond, used);
            collect_block_uses(body, used);
        }
        Expr::Loop { body, .. } => collect_block_uses(body, used),
        Expr::For { iter, body, .. } => {
            collect_expr_uses(iter, used);
            collect_block_uses(body, used);
        }
        Expr::Catch { body, handler, .. } => {
            collect_block_uses(body, used);
            collect_block_uses(handler, used);
        }
        Expr::Handle { handler, body, .. } => {
            collect_expr_uses(handler, used);
            collect_block_uses(body, used);
        }
        Expr::Block(block) | Expr::UnsafeBlock { block, .. } => collect_block_uses(block, used),
        Expr::AsyncBlock { block, .. }
        | Expr::Scope { block, .. }
        | Expr::Process { block, .. } => collect_block_uses(block, used),
        Expr::Return(value, _) | Expr::Break(value, _) => {
            if let Some(value) = value {
                collect_expr_uses(value, used);
            }
        }
        Expr::Continue(_) => {}
        Expr::Tuple(items, _) | Expr::Array { items, .. } => {
            for item in items {
                collect_expr_uses(item, used);
            }
        }
        Expr::Range { start, end, .. } => {
            if let Some(start) = start {
                collect_expr_uses(start, used);
            }
            if let Some(end) = end {
                collect_expr_uses(end, used);
            }
        }
    }
}

fn collect_item_uses(item: &Item, used: &mut BTreeSet<String>) {
    match item {
        Item::Fn(function) => {
            collect_fn_uses(function, used);
        }
        Item::Struct(definition) => {
            collect_generic_uses(&definition.generics, used);
            for field in &definition.fields {
                collect_type_uses(&field.ty, used);
            }
            for ty in &definition.tuple_fields {
                collect_type_uses(ty, used);
            }
        }
        Item::Enum(definition) => {
            collect_generic_uses(&definition.generics, used);
            for variant in &definition.variants {
                match &variant.fields {
                    VariantFields::Unit => {}
                    VariantFields::Tuple(types) => {
                        for ty in types {
                            collect_type_uses(ty, used);
                        }
                    }
                    VariantFields::Struct(fields) => {
                        for field in fields {
                            collect_type_uses(&field.ty, used);
                        }
                    }
                }
            }
        }
        Item::Trait(definition) => {
            collect_generic_uses(&definition.generics, used);
            for supertrait in &definition.supertraits {
                for segment in &supertrait.segments {
                    used.insert(segment.name.clone());
                }
            }
            for method in &definition.methods {
                collect_fn_uses(method, used);
            }
            for assoc in &definition.assoc_types {
                collect_generic_uses(&assoc.generics, used);
            }
        }
        Item::Effect(definition) => {
            for method in &definition.methods {
                collect_fn_uses(method, used);
            }
        }
        Item::Impl(block) => {
            collect_generic_uses(&block.generics, used);
            if let Some(trait_path) = &block.trait_path {
                for segment in &trait_path.segments {
                    used.insert(segment.name.clone());
                }
            }
            collect_type_uses(&block.self_ty, used);
            for item in &block.items {
                collect_item_uses(item, used);
            }
        }
        Item::Const(definition) => {
            collect_type_uses(&definition.ty, used);
            collect_expr_uses(&definition.value, used);
        }
        Item::TypeAlias(alias) => collect_type_uses(&alias.ty, used),
    }
}

fn collect_fn_uses(function: &FnDef, used: &mut BTreeSet<String>) {
    collect_generic_uses(&function.generics, used);
    for predicate in &function.where_clause {
        collect_type_uses(&predicate.ty, used);
        for bound in &predicate.bounds {
            for segment in &bound.segments {
                used.insert(segment.name.clone());
            }
        }
    }
    for param in &function.params {
        collect_type_uses(&param.ty, used);
    }
    if let Some(ret) = &function.ret {
        collect_type_uses(ret, used);
    }
    for effect in &function.effects {
        for segment in &effect.segments {
            used.insert(segment.name.clone());
        }
    }
    if let Some(body) = &function.body {
        collect_block_uses(body, used);
    }
}

fn collect_generic_uses(generics: &[saqima_ast::GenericParam], used: &mut BTreeSet<String>) {
    for generic in generics {
        for bound in &generic.bounds {
            for segment in &bound.segments {
                used.insert(segment.name.clone());
            }
        }
    }
}

fn collect_type_uses(ty: &Type, used: &mut BTreeSet<String>) {
    match ty {
        Type::Path(path) => {
            for segment in &path.segments {
                used.insert(segment.name.clone());
            }
            for arg in &path.args {
                collect_type_uses(arg, used);
            }
        }
        Type::Ref { inner, .. } | Type::Pointer { inner, .. } => collect_type_uses(inner, used),
        Type::Tuple(types, _) => {
            for ty in types {
                collect_type_uses(ty, used);
            }
        }
        Type::Array { element, .. } => collect_type_uses(element, used),
        Type::Slice(element, _) => collect_type_uses(element, used),
        Type::Fn { params, ret, .. } => {
            for param in params {
                collect_type_uses(param, used);
            }
            if let Some(ret) = ret {
                collect_type_uses(ret, used);
            }
        }
        Type::Dyn { bounds, .. } => {
            for bound in bounds {
                for segment in &bound.path.segments {
                    used.insert(segment.name.clone());
                }
                for binding in &bound.bindings {
                    collect_type_uses(&binding.ty, used);
                }
            }
        }
        Type::Unit(_) | Type::Never(_) | Type::Infer(_) => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saqima_common::Severity;

    fn lint(source: &str) -> LintOutput {
        lint_source(source)
    }

    #[test]
    fn reports_unused_variables_and_reachable_use() {
        let output = lint(
            r#"
            module demo;
            fn main() -> i32 {
                let used = 1;
                let unused = 2;
                let _ignored = 3;
                used
            }
            "#,
        );
        assert_eq!(output.count(UNUSED_VARIABLE), 1);
        assert!(output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.message.contains("unused")));
    }

    #[test]
    fn reports_unused_explicit_imports() {
        let output = lint(
            r#"
            module demo;
            import lib::{Unused, Used};
            struct Holder { value: Used }
            fn main() -> i32 { 0 }
            "#,
        );
        let imports: Vec<_> = output
            .diagnostics
            .iter()
            .filter(|diagnostic| diagnostic.rule == UNUSED_IMPORT)
            .collect();
        assert_eq!(imports.len(), 1);
        assert!(imports[0].message.contains("Unused"));
    }

    #[test]
    fn reports_missing_public_docs_with_a_fix() {
        let output = lint(
            r#"
            module demo;
            pub struct Point { pub x: i32 }
            "#,
        );
        let doc = output
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.rule == MISSING_DOCS)
            .expect("missing docs");
        assert!(doc.fix.is_some());
        assert!(doc.fix.as_ref().unwrap().replacement.contains("///"));
        assert_eq!(doc.severity, Severity::Warning);
    }

    #[test]
    fn accepts_documented_public_items() {
        let output = lint(
            r#"
            module demo;
            /// A point.
            pub struct Point { pub x: i32 }
            "#,
        );
        assert_eq!(output.count(MISSING_DOCS), 0);
    }

    #[test]
    fn reports_unreachable_statements() {
        let output = lint(
            r#"
            module demo;
            fn main() -> i32 {
                return 1;
                let after = 2;
            }
            "#,
        );
        assert_eq!(output.count(UNREACHABLE_CODE), 1);
    }

    #[test]
    fn allow_disables_a_rule() {
        let options = LintOptions {
            allow: BTreeSet::from([UNUSED_VARIABLE.to_string()]),
        };
        let output = lint_source_with(
            "module demo; fn main() -> i32 { let unused = 1; 0 }",
            &options,
        );
        assert_eq!(output.count(UNUSED_VARIABLE), 0);
    }

    #[test]
    fn parse_errors_are_errors() {
        let output = lint("module demo; fn main( {");
        assert!(!output.is_ok());
        assert_eq!(output.diagnostics[0].rule, PARSE_ERROR);
        assert_eq!(output.diagnostics[0].severity, Severity::Error);
    }

    #[test]
    fn line_columns_are_one_based() {
        let source = "a\n  b";
        assert_eq!(line_column(source, 0), (1, 1));
        assert_eq!(line_column(source, 4), (2, 3));
    }
}
