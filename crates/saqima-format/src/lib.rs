//! Canonical source formatter for Saqima (`saqfmt`).
//!
//! Formatting is AST based: the formatter parses the same grammar as the
//! compiler and prints a canonical four-space-indented program. Comments are
//! preserved from the original source and re-emitted before the next
//! statement/item (or after a statement when they shared its source line), so
//! comments never change semantics and never disappear.
//!
//! The formatter never reorders declarations, fields or match arms.

use std::fmt::Write as _;

use saqima_ast::{
    AssocTypeDecl, Attribute, BinOp, Block, ConstDef, DynBound, EffectDef, EnumDef, Expr, FnDef,
    GenericParam, ImplBlock, Import, Item, LiteralKind, MatchArm, Module, Param, Path, Pattern,
    Stmt, StructDef, TraitDef, Type, TypeAlias, UnOp, VariantFields, Visibility, WherePredicate,
};
use saqima_common::Span;
use saqima_parser::parse_module;

/// A formatting failure. Parse errors carry the offending source range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum FormatError {
    #[error("parse error: {message} at {span}")]
    Parse { message: String, span: Span },
}

/// Options controlling canonical output.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatOptions {
    /// Number of spaces per indentation level (defaults to four).
    pub indent_width: usize,
}

impl Default for FormatOptions {
    fn default() -> Self {
        Self { indent_width: 4 }
    }
}

/// Format a complete `.sqi` source file.
pub fn format_source(source: &str) -> Result<String, FormatError> {
    format_source_with(source, FormatOptions::default())
}

pub fn format_source_with(source: &str, options: FormatOptions) -> Result<String, FormatError> {
    let parsed = parse_module(source);
    if let Some(error) = parsed.errors.first() {
        return Err(FormatError::Parse {
            message: error.message.clone(),
            span: error.span,
        });
    }
    let module = parsed.module.ok_or_else(|| FormatError::Parse {
        message: "parser produced no module".to_string(),
        span: Span::empty(0),
    })?;
    let comments = scan_comments(source);
    let mut formatter = Formatter {
        comments,
        next_comment: 0,
        indent_width: options.indent_width.max(1),
        source: source.to_string(),
    };
    let mut out = formatter.format_module(&module);
    formatter.flush_comments(usize::MAX, 0, &mut out);
    while out.ends_with('\n') {
        out.pop();
    }
    out.push('\n');
    Ok(out)
}

#[derive(Debug, Clone)]
struct Comment {
    span: Span,
    text: String,
    /// Zero-based source line on which the comment starts.
    line: usize,
}

/// Scan comments while ignoring string/char literals. Nested block comments
/// are supported, matching the lexer.
fn scan_comments(source: &str) -> Vec<Comment> {
    let bytes = source.as_bytes();
    let len = bytes.len();
    let mut index = 0usize;
    let mut comments = Vec::new();
    while index < len {
        match bytes[index] {
            b'"' => {
                index += 1;
                while index < len {
                    match bytes[index] {
                        b'\\' => index = (index + 2).min(len),
                        b'"' => {
                            index += 1;
                            break;
                        }
                        _ => index += 1,
                    }
                }
            }
            b'\'' => {
                // A char literal closes with `'`; a lifetime label has no
                // closing quote, so do not consume the rest of the file.
                let start = index;
                index += 1;
                if index < len && bytes[index] == b'\\' {
                    index = (index + 2).min(len);
                } else if index < len {
                    index += char_len(source, index);
                }
                if index < len && bytes[index] == b'\'' {
                    index += 1;
                } else {
                    // Lifetime or malformed char: continue after the quote.
                    index = start + 1;
                }
            }
            b'/' if index + 1 < len && bytes[index + 1] == b'/' => {
                let start = index;
                while index < len && bytes[index] != b'\n' {
                    index += 1;
                }
                let text = source[start..index].trim_end().to_string();
                comments.push(Comment {
                    span: Span::new(start, index),
                    text,
                    line: 0,
                });
            }
            b'/' if index + 1 < len && bytes[index + 1] == b'*' => {
                let start = index;
                index += 2;
                let mut depth = 1usize;
                while index < len && depth > 0 {
                    if index + 1 < len && bytes[index] == b'/' && bytes[index + 1] == b'*' {
                        depth += 1;
                        index += 2;
                    } else if index + 1 < len && bytes[index] == b'*' && bytes[index + 1] == b'/' {
                        depth -= 1;
                        index += 2;
                    } else {
                        index += char_len(source, index);
                    }
                }
                let text = source[start..index].trim_end().to_string();
                comments.push(Comment {
                    span: Span::new(start, index),
                    text,
                    line: 0,
                });
            }
            _ => index += char_len(source, index),
        }
    }
    let mut line = 0usize;
    let mut cursor = 0usize;
    for comment in &mut comments {
        line += source[cursor..comment.span.start]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count();
        comment.line = line;
        cursor = comment.span.start;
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

struct Formatter {
    comments: Vec<Comment>,
    next_comment: usize,
    indent_width: usize,
    source: String,
}

impl Formatter {
    fn indent(&self, level: usize) -> String {
        " ".repeat(level * self.indent_width)
    }

    fn line_at(&self, offset: usize) -> usize {
        self.source[..offset.min(self.source.len())]
            .bytes()
            .filter(|byte| *byte == b'\n')
            .count()
    }

    /// Keep a comment on the same line as the statement/item it followed.
    /// Multi-line block comments stay in the normal leading-comment stream.
    fn flush_trailing_comment(&mut self, end: usize, out: &mut String) {
        let line = self.line_at(end);
        while self.next_comment < self.comments.len() {
            let comment = self.comments[self.next_comment].clone();
            if comment.line != line || comment.span.start < end || comment.text.contains('\n') {
                break;
            }
            self.next_comment += 1;
            while out.ends_with('\n') {
                out.pop();
            }
            out.push(' ');
            out.push_str(comment.text.trim_end());
            out.push('\n');
        }
    }

    fn flush_comments(&mut self, limit: usize, level: usize, out: &mut String) {
        let indent = self.indent(level);
        while self.next_comment < self.comments.len()
            && self.comments[self.next_comment].span.start < limit
        {
            let comment = self.comments[self.next_comment].clone();
            self.next_comment += 1;
            let mut first = true;
            for line in comment.text.lines() {
                if !first {
                    out.push('\n');
                }
                first = false;
                let trimmed = line.trim_end();
                if trimmed.is_empty() {
                    out.push_str(&indent);
                } else {
                    out.push_str(&indent);
                    out.push_str(trimmed.trim_start());
                }
            }
            out.push('\n');
        }
    }

    /// True when a comment occurs inside `[start, end)`. Such statements are
    /// emitted verbatim so the comment keeps its original position instead of
    /// being pushed to the next statement boundary.
    fn has_interior_comment(&self, start: usize, end: usize) -> bool {
        self.comments[self.next_comment..]
            .iter()
            .any(|comment| comment.span.start > start && comment.span.start < end)
    }

    fn push_verbatim(&mut self, span: Span, level: usize, out: &mut String) {
        let end = span.end.min(self.source.len());
        let start = span.start.min(end);
        let text = self.source[start..end].trim_end();
        let indent = self.indent(level);
        let lines: Vec<&str> = text.lines().collect();
        let min_indent = lines
            .iter()
            .skip(1)
            .filter(|line| !line.trim().is_empty())
            .map(|line| line.len() - line.trim_start_matches([' ', '\t']).len())
            .min()
            .unwrap_or(0);
        for (index, line) in lines.iter().enumerate() {
            if index > 0 {
                out.push('\n');
            }
            out.push_str(&indent);
            if index == 0 {
                out.push_str(line.trim_start());
            } else if line.len() >= min_indent {
                out.push_str(&line[min_indent..]);
            } else {
                out.push_str(line.trim_start());
            }
        }
        while self.next_comment < self.comments.len()
            && self.comments[self.next_comment].span.start < end
        {
            self.next_comment += 1;
        }
    }

    fn format_module(&mut self, module: &Module) -> String {
        let mut out = String::new();
        self.flush_comments(module.span.start, 0, &mut out);
        let _ = writeln!(out, "module {};", module.name.as_dotted_string());
        if !module.imports.is_empty() {
            out.push('\n');
            for import in &module.imports {
                self.flush_comments(import.span.start, 0, &mut out);
                out.push_str(&self.format_import(import));
                out.push('\n');
            }
        }
        let visible_items: Vec<&Item> = module
            .items
            .iter()
            .filter(|item| {
                !matches!(item, Item::Fn(function)
                    if function.attrs.iter().any(|attr| attr.name == "__async_block"))
            })
            .collect();
        if !visible_items.is_empty() {
            out.push('\n');
            for (index, item) in visible_items.iter().enumerate() {
                if index > 0 {
                    out.push('\n');
                }
                self.flush_comments(item.span().start, 0, &mut out);
                let span = item.span();
                if !matches!(
                    item,
                    Item::Fn(_) | Item::Impl(_) | Item::Trait(_) | Item::Effect(_)
                ) && self.has_interior_comment(span.start, span.end)
                {
                    self.push_verbatim(span, 0, &mut out);
                } else {
                    out.push_str(&self.format_item(item, 0));
                }
                out.push('\n');
                self.flush_trailing_comment(span.end, &mut out);
            }
        }
        out
    }

    fn format_import(&self, import: &Import) -> String {
        let mut out = format!("import {}", import.path.as_dotted_string());
        if !import.items.is_empty() {
            out.push_str("::{");
            out.push_str(
                &import
                    .items
                    .iter()
                    .map(|item| item.name.clone())
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            out.push('}');
        }
        if let Some(alias) = &import.alias {
            let _ = write!(out, " as {}", alias.name);
        }
        out.push(';');
        out
    }

    fn format_item(&mut self, item: &Item, level: usize) -> String {
        match item {
            Item::Struct(definition) => self.format_struct(definition, level),
            Item::Enum(definition) => self.format_enum(definition, level),
            Item::Fn(function) => self.format_fn(function, level),
            Item::Trait(definition) => self.format_trait(definition, level),
            Item::Effect(definition) => self.format_effect(definition, level),
            Item::Impl(block) => self.format_impl(block, level),
            Item::Const(definition) => self.format_const(definition, level),
            Item::TypeAlias(alias) => self.format_type_alias(alias, level),
        }
    }

    fn format_attrs(&self, attrs: &[Attribute], level: usize) -> String {
        let mut out = String::new();
        for attr in attrs {
            let indent = self.indent(level);
            if attr.args.is_empty() {
                let _ = writeln!(out, "{indent}#[{}]", attr.name);
            } else {
                let _ = writeln!(out, "{indent}#[{}({})]", attr.name, attr.args.join(", "));
            }
        }
        out
    }

    fn format_struct(&mut self, definition: &StructDef, level: usize) -> String {
        let mut out = self.format_attrs(&definition.attrs, level);
        let indent = self.indent(level);
        let _ = write!(
            out,
            "{indent}{}struct {}{}",
            visibility(definition.vis),
            definition.name.name,
            self.format_generics(&definition.generics)
        );
        if !definition.tuple_fields.is_empty() {
            out.push('(');
            out.push_str(
                &definition
                    .tuple_fields
                    .iter()
                    .map(|ty| self.format_type(ty))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            out.push(')');
            if definition.invariants.is_empty() {
                out.push(';');
                return out;
            }
            out.push('\n');
            for invariant in &definition.invariants {
                self.flush_comments(invariant.span.start, level + 1, &mut out);
                let indent = self.indent(level + 1);
                let _ = writeln!(
                    out,
                    "{indent}invariant {}",
                    self.format_block(invariant, level + 1)
                );
            }
            while out.ends_with('\n') {
                out.pop();
            }
            out.push(';');
            return out;
        }
        if definition.fields.is_empty() {
            out.push_str(" {}");
            return out;
        }
        out.push_str(" {\n");
        for field in &definition.fields {
            self.flush_comments(field.span.start, level + 1, &mut out);
            let indent = self.indent(level + 1);
            let _ = writeln!(
                out,
                "{indent}{}{}: {},",
                visibility(field.vis),
                field.name.name,
                self.format_type(&field.ty)
            );
        }
        for invariant in &definition.invariants {
            self.flush_comments(invariant.span.start, level + 1, &mut out);
            let indent = self.indent(level + 1);
            let _ = writeln!(
                out,
                "{indent}invariant {}",
                self.format_block(invariant, level + 1)
            );
        }
        self.flush_comments(definition.span.end, level + 1, &mut out);
        out.push_str(&self.indent(level));
        out.push('}');
        out
    }

    fn format_enum(&mut self, definition: &EnumDef, level: usize) -> String {
        let mut out = self.format_attrs(&definition.attrs, level);
        let indent = self.indent(level);
        let _ = write!(
            out,
            "{indent}{}enum {}{}",
            visibility(definition.vis),
            definition.name.name,
            self.format_generics(&definition.generics)
        );
        if definition.variants.is_empty() {
            out.push_str(" {}");
            return out;
        }
        out.push_str(" {\n");
        for variant in &definition.variants {
            self.flush_comments(variant.span.start, level + 1, &mut out);
            let indent = self.indent(level + 1);
            let _ = write!(out, "{indent}{}", variant.name.name);
            match &variant.fields {
                VariantFields::Unit => {}
                VariantFields::Tuple(types) => {
                    out.push('(');
                    out.push_str(
                        &types
                            .iter()
                            .map(|ty| self.format_type(ty))
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                    out.push(')');
                }
                VariantFields::Struct(fields) => {
                    out.push_str(" { ");
                    out.push_str(
                        &fields
                            .iter()
                            .map(|field| {
                                format!(
                                    "{}{}: {}",
                                    visibility(field.vis),
                                    field.name.name,
                                    self.format_type(&field.ty)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                    out.push_str(" }");
                }
            }
            out.push_str(",\n");
        }
        self.flush_comments(definition.span.end, level + 1, &mut out);
        out.push_str(&self.indent(level));
        out.push('}');
        out
    }

    fn format_fn(&mut self, function: &FnDef, level: usize) -> String {
        self.format_fn_visibility(function, level, true)
    }

    fn format_fn_visibility(
        &mut self,
        function: &FnDef,
        level: usize,
        show_visibility: bool,
    ) -> String {
        let mut out = self.format_attrs(&function.attrs, level);
        let indent = self.indent(level);
        out.push_str(&indent);
        out.push_str(&self.format_fn_signature(function, show_visibility));
        let mut clauses = Vec::new();
        for expr in &function.contract.requires {
            clauses.push(format!(
                "requires {}",
                self.format_expr_prec(expr, level, 0)
            ));
        }
        for expr in &function.contract.ensures {
            clauses.push(format!("ensures {}", self.format_expr_prec(expr, level, 0)));
        }
        for clause in &clauses {
            out.push('\n');
            out.push_str(&indent);
            out.push_str(clause);
        }
        if let Some(body) = &function.body {
            if clauses.is_empty() {
                out.push(' ');
            } else {
                out.push('\n');
                out.push_str(&indent);
            }
            out.push_str(&self.format_block(body, level));
        } else {
            out.push(';');
        }
        out
    }

    fn format_fn_signature(&mut self, function: &FnDef, show_visibility: bool) -> String {
        let mut out = String::new();
        if show_visibility {
            out.push_str(visibility(function.vis));
        }
        if function.is_async {
            out.push_str("async ");
        }
        if function.is_unsafe {
            out.push_str("unsafe ");
        }
        if let Some(abi) = &function.abi {
            let _ = write!(out, "extern \"{abi}\" ");
        }
        let _ = write!(
            out,
            "fn {}{}(",
            function.name.name,
            self.format_generics(&function.generics)
        );
        let params = function
            .params
            .iter()
            .map(|param| self.format_param(param))
            .collect::<Vec<_>>();
        out.push_str(&params.join(", "));
        if function.variadic {
            if !params.is_empty() {
                out.push_str(", ");
            }
            out.push_str("...");
        }
        out.push(')');
        if let Some(ret) = &function.ret {
            let _ = write!(out, " -> {}", self.format_type(ret));
        }
        if !function.effects.is_empty() {
            out.push_str(" !{");
            out.push_str(
                &function
                    .effects
                    .iter()
                    .map(Path::as_string)
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            out.push('}');
        }
        if !function.where_clause.is_empty() {
            out.push_str(" where ");
            out.push_str(
                &function
                    .where_clause
                    .iter()
                    .map(|predicate| self.format_where(predicate))
                    .collect::<Vec<_>>()
                    .join(", "),
            );
        }
        out
    }

    fn format_param(&mut self, param: &Param) -> String {
        if param.is_self {
            match &param.ty {
                Type::Ref { mutable, .. } => {
                    if *mutable {
                        "&mut self".to_string()
                    } else {
                        "&self".to_string()
                    }
                }
                _ => "self".to_string(),
            }
        } else {
            let mut out = String::new();
            if param.is_mut {
                out.push_str("mut ");
            }
            let _ = write!(out, "{}: {}", param.name.name, self.format_type(&param.ty));
            out
        }
    }

    fn format_where(&mut self, predicate: &WherePredicate) -> String {
        let binder = if predicate.for_lifetimes.is_empty() {
            String::new()
        } else {
            format!("for<{}> ", predicate.for_lifetimes.join(", "))
        };
        format!(
            "{binder}{}: {}",
            self.format_type(&predicate.ty),
            predicate
                .bounds
                .iter()
                .map(|bound| self.format_path_with_args(bound))
                .collect::<Vec<_>>()
                .join(" + ")
        )
    }

    fn format_trait(&mut self, definition: &TraitDef, level: usize) -> String {
        let mut out = self.format_attrs(&definition.attrs, level);
        let indent = self.indent(level);
        let _ = write!(
            out,
            "{indent}{}trait {}{}",
            visibility(definition.vis),
            definition.name.name,
            self.format_generics(&definition.generics)
        );
        if !definition.supertraits.is_empty() {
            out.push_str(": ");
            out.push_str(
                &definition
                    .supertraits
                    .iter()
                    .map(Path::as_string)
                    .collect::<Vec<_>>()
                    .join(" + "),
            );
        }
        if definition.assoc_types.is_empty() && definition.methods.is_empty() {
            out.push_str(" {}");
            return out;
        }
        out.push_str(" {\n");
        let mut entries = Vec::new();
        for assoc in &definition.assoc_types {
            self.flush_comments(assoc.span.start, level + 1, &mut out);
            entries.push(self.format_assoc_type(assoc, level + 1));
        }
        for method in &definition.methods {
            self.flush_comments(method.span.start, level + 1, &mut out);
            entries.push(self.format_fn_visibility(method, level + 1, false));
        }
        self.flush_comments(definition.span.end, level + 1, &mut out);
        out.push_str(&entries.join("\n\n"));
        out.push('\n');
        out.push_str(&self.indent(level));
        out.push('}');
        out
    }

    fn format_assoc_type(&mut self, assoc: &AssocTypeDecl, level: usize) -> String {
        format!(
            "{}type {}{};",
            self.indent(level),
            assoc.name.name,
            self.format_generics(&assoc.generics)
        )
    }

    fn format_effect(&mut self, definition: &EffectDef, level: usize) -> String {
        let mut out = self.format_attrs(&definition.attrs, level);
        let indent = self.indent(level);
        let _ = write!(
            out,
            "{indent}{}effect {}",
            visibility(definition.vis),
            definition.name.name
        );
        if definition.methods.is_empty() {
            out.push_str(" {}");
            return out;
        }
        out.push_str(" {\n");
        let mut entries = Vec::new();
        for method in &definition.methods {
            self.flush_comments(method.span.start, level + 1, &mut out);
            entries.push(self.format_fn_visibility(method, level + 1, false));
        }
        self.flush_comments(definition.span.end, level + 1, &mut out);
        out.push_str(&entries.join("\n\n"));
        out.push('\n');
        out.push_str(&self.indent(level));
        out.push('}');
        out
    }

    fn format_impl(&mut self, block: &ImplBlock, level: usize) -> String {
        let mut out = self.format_attrs(&block.attrs, level);
        let indent = self.indent(level);
        let _ = write!(
            out,
            "{indent}impl{} ",
            self.format_generics(&block.generics)
        );
        if let Some(trait_path) = &block.trait_path {
            let _ = write!(out, "{} for ", self.format_path_with_args(trait_path));
        }
        out.push_str(&self.format_type(&block.self_ty));
        if block.items.is_empty() {
            out.push_str(" {}");
            return out;
        }
        out.push_str(" {\n");
        let mut entries = Vec::new();
        for item in &block.items {
            self.flush_comments(item.span().start, level + 1, &mut out);
            entries.push(self.format_item(item, level + 1));
        }
        self.flush_comments(block.span.end, level + 1, &mut out);
        out.push_str(&entries.join("\n\n"));
        out.push('\n');
        out.push_str(&self.indent(level));
        out.push('}');
        out
    }

    fn format_const(&mut self, definition: &ConstDef, level: usize) -> String {
        format!(
            "{}{}const {}: {} = {};",
            self.indent(level),
            visibility(definition.vis),
            definition.name.name,
            self.format_type(&definition.ty),
            self.format_expr_prec(&definition.value, level, 0)
        )
    }

    fn format_type_alias(&mut self, alias: &TypeAlias, level: usize) -> String {
        format!(
            "{}{}type {}{} = {};",
            self.indent(level),
            visibility(alias.vis),
            alias.name.name,
            self.format_generics(&alias.generics),
            self.format_type(&alias.ty)
        )
    }

    fn format_block(&mut self, block: &Block, level: usize) -> String {
        let mut out = String::new();
        if block.stmts.is_empty() {
            self.flush_comments(block.span.end, level + 1, &mut out);
            if out.is_empty() {
                return "{}".to_string();
            }
            out.insert_str(0, "{\n");
            out.push_str(&self.indent(level));
            out.push('}');
            return out;
        }
        out.push_str("{\n");
        for stmt in &block.stmts {
            self.flush_comments(stmt.span().start, level + 1, &mut out);
            let span = stmt.span();
            if self.has_interior_comment(span.start, span.end) {
                self.push_verbatim(span, level + 1, &mut out);
            } else {
                out.push_str(&self.indent(level + 1));
                out.push_str(&self.format_stmt(stmt, level + 1));
            }
            out.push('\n');
            self.flush_trailing_comment(span.end, &mut out);
        }
        self.flush_comments(block.span.end, level + 1, &mut out);
        out.push_str(&self.indent(level));
        out.push('}');
        out
    }

    fn format_stmt(&mut self, stmt: &Stmt, level: usize) -> String {
        match stmt {
            Stmt::Let(stmt) => {
                let mut out = String::new();
                out.push_str(if stmt.mutable { "var " } else { "let " });
                out.push_str(&stmt.name.name);
                if let Some(ty) = &stmt.ty {
                    let _ = write!(out, ": {}", self.format_type(ty));
                }
                if let Some(init) = &stmt.init {
                    let _ = write!(out, " = {}", self.format_expr_prec(init, level, 0));
                }
                out.push(';');
                out
            }
            Stmt::Expr { expr, semicolon } => {
                let mut out = self.format_expr_prec(expr, level, 0);
                if *semicolon {
                    out.push(';');
                }
                out
            }
            Stmt::Return(value, _) => match value {
                Some(value) => format!("return {};", self.format_expr_prec(value, level, 0)),
                None => "return;".to_string(),
            },
            Stmt::Break(_) => "break;".to_string(),
            Stmt::Continue(_) => "continue;".to_string(),
            Stmt::Item(item) => self.format_item(item, level),
        }
    }

    fn format_expr_prec(&mut self, expr: &Expr, level: usize, parent: u8) -> String {
        match expr {
            Expr::UnsafeBlock { block, .. } => {
                format!("unsafe {}", self.format_block(block, level))
            }
            Expr::Literal(literal) => match &literal.kind {
                LiteralKind::Int(raw) | LiteralKind::Float(raw) => raw.clone(),
                LiteralKind::String(value) => format!("\"{}\"", escape_string(value)),
                LiteralKind::Char(value) => format!("'{}'", escape_char(*value)),
                LiteralKind::Bool(value) => value.to_string(),
            },
            Expr::Path(path) => self.format_path_with_args(path),
            Expr::Closure {
                params, ret, body, ..
            } => {
                let params = params
                    .iter()
                    .map(|param| match &param.ty {
                        Some(ty) => format!("{}: {}", param.name.name, self.format_type(ty)),
                        None => param.name.name.clone(),
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                let ret = ret
                    .as_ref()
                    .map(|ty| format!(" -> {}", self.format_type(ty)))
                    .unwrap_or_default();
                format!("|{params}|{ret} {}", self.format_expr_prec(body, level, 0))
            }
            Expr::Call { callee, args, .. } => {
                let callee = self.format_expr_prec(callee, level, PREC_POSTFIX);
                format!(
                    "{callee}({})",
                    args.iter()
                        .map(|arg| self.format_expr_prec(arg, level, 0))
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            }
            Expr::Binary { op, lhs, rhs, .. } => {
                let precedence = binary_precedence(*op);
                let lhs = self.format_expr_prec(lhs, level, precedence);
                let rhs = self.format_expr_prec(rhs, level, precedence + 1);
                wrap(format!("{lhs} {} {rhs}", op.as_str()), precedence, parent)
            }
            Expr::Unary { op, expr, .. } => {
                let operand = self.format_expr_prec(expr, level, PREC_UNARY);
                let text = match op {
                    UnOp::Neg => format!("-{operand}"),
                    UnOp::Not => format!("!{operand}"),
                    UnOp::Deref => format!("*{operand}"),
                    UnOp::Ref if operand.starts_with('&') => format!("& {operand}"),
                    UnOp::Ref => format!("&{operand}"),
                    UnOp::RefMut => format!("&mut {operand}"),
                };
                wrap(text, PREC_UNARY, parent)
            }
            Expr::Assign { target, value, .. } => {
                let target = self.format_expr_prec(target, level, PREC_ASSIGN + 1);
                let value = self.format_expr_prec(value, level, PREC_ASSIGN);
                wrap(format!("{target} = {value}"), PREC_ASSIGN, parent)
            }
            Expr::Field { base, field, .. } => {
                let base = self.format_expr_prec(base, level, PREC_POSTFIX);
                wrap(format!("{base}.{}", field.name), PREC_POSTFIX, parent)
            }
            Expr::Index { base, index, .. } => {
                let base = self.format_expr_prec(base, level, PREC_POSTFIX);
                let index = self.format_expr_prec(index, level, 0);
                wrap(format!("{base}[{index}]"), PREC_POSTFIX, parent)
            }
            Expr::StructInit { path, fields, .. } => {
                let mut out = self.format_path_with_args(path);
                if fields.is_empty() {
                    out.push_str(" {}");
                } else {
                    out.push_str(" { ");
                    out.push_str(
                        &fields
                            .iter()
                            .map(|field| {
                                format!(
                                    "{}: {}",
                                    field.name.name,
                                    self.format_expr_prec(&field.value, level, 0)
                                )
                            })
                            .collect::<Vec<_>>()
                            .join(", "),
                    );
                    out.push_str(" }");
                }
                wrap(out, PREC_ATOM, parent)
            }
            Expr::If {
                cond,
                then_branch,
                else_branch,
                ..
            } => {
                let mut out = format!(
                    "if {} {}",
                    self.format_expr_prec(cond, level, 0),
                    self.format_block(then_branch, level)
                );
                if let Some(else_branch) = else_branch {
                    out.push_str(" else ");
                    match else_branch.as_ref() {
                        Expr::If { .. } => {
                            out.push_str(&self.format_expr_prec(else_branch, level, 0))
                        }
                        Expr::Block(block) => out.push_str(&self.format_block(block, level)),
                        other => {
                            out.push_str("{ ");
                            out.push_str(&self.format_expr_prec(other, level, 0));
                            out.push_str(" }");
                        }
                    }
                }
                wrap(out, PREC_ATOM, parent)
            }
            Expr::Match {
                scrutinee, arms, ..
            } => {
                let mut out = format!("match {} {{\n", self.format_expr_prec(scrutinee, level, 0));
                for arm in arms {
                    self.flush_comments(arm.span.start, level + 1, &mut out);
                    out.push_str(&self.indent(level + 1));
                    out.push_str(&self.format_arm(arm, level + 1));
                    out.push('\n');
                }
                out.push_str(&self.indent(level));
                out.push('}');
                wrap(out, PREC_ATOM, parent)
            }
            Expr::While { cond, body, .. } => wrap(
                format!(
                    "while {} {}",
                    self.format_expr_prec(cond, level, 0),
                    self.format_block(body, level)
                ),
                PREC_ATOM,
                parent,
            ),
            Expr::Loop { body, .. } => wrap(
                format!("loop {}", self.format_block(body, level)),
                PREC_ATOM,
                parent,
            ),
            Expr::For {
                pattern,
                iter,
                body,
                ..
            } => wrap(
                format!(
                    "for {} in {} {}",
                    self.format_pattern(pattern),
                    self.format_expr_prec(iter, level, 0),
                    self.format_block(body, level)
                ),
                PREC_ATOM,
                parent,
            ),
            Expr::Catch {
                body,
                param,
                handler,
                ..
            } => wrap(
                format!(
                    "catch {} with {} {}",
                    self.format_block(body, level),
                    param.name,
                    self.format_block(handler, level)
                ),
                PREC_ATOM,
                parent,
            ),
            Expr::Handle {
                effect,
                handler,
                body,
                ..
            } => wrap(
                format!(
                    "handle {} with {} {}",
                    effect.as_string(),
                    self.format_expr_prec(handler, level, 0),
                    self.format_block(body, level)
                ),
                PREC_ATOM,
                parent,
            ),
            Expr::Block(block) => wrap(self.format_block(block, level), PREC_ATOM, parent),
            Expr::AsyncBlock { block, .. } => wrap(
                format!("async {}", self.format_block(block, level)),
                PREC_ATOM,
                parent,
            ),
            Expr::Scope { block, .. } => wrap(
                format!("scope {}", self.format_block(block, level)),
                PREC_ATOM,
                parent,
            ),
            Expr::Process { block, .. } => wrap(
                format!("process {}", self.format_block(block, level)),
                PREC_ATOM,
                parent,
            ),
            Expr::Await { expr, .. } => {
                let base = self.format_expr_prec(expr, level, PREC_POSTFIX);
                wrap(format!("{base}.await"), PREC_POSTFIX, parent)
            }
            Expr::Try { expr, .. } => {
                let base = self.format_expr_prec(expr, level, PREC_POSTFIX);
                wrap(format!("{base}?"), PREC_POSTFIX, parent)
            }
            Expr::Cast { expr, ty, .. } => {
                let base = self.format_expr_prec(expr, level, PREC_UNARY);
                wrap(
                    format!("{base} as {}", self.format_type(ty)),
                    PREC_UNARY,
                    parent,
                )
            }
            Expr::Return(value, _) => match value {
                Some(value) => format!("return {}", self.format_expr_prec(value, level, 0)),
                None => "return".to_string(),
            },
            Expr::Break(value, _) => match value {
                Some(value) => format!("break {}", self.format_expr_prec(value, level, 0)),
                None => "break".to_string(),
            },
            Expr::Continue(_) => "continue".to_string(),
            Expr::Tuple(items, _) => {
                let mut out = String::from("(");
                out.push_str(
                    &items
                        .iter()
                        .map(|item| self.format_expr_prec(item, level, 0))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                if items.len() == 1 {
                    out.push(',');
                }
                out.push(')');
                out
            }
            Expr::Array { items, .. } => format!(
                "[{}]",
                items
                    .iter()
                    .map(|item| self.format_expr_prec(item, level, 0))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Expr::Paren(inner, _) => {
                format!("({})", self.format_expr_prec(inner, level, 0))
            }
            Expr::Range {
                start,
                end,
                inclusive,
                ..
            } => {
                let start = start
                    .as_ref()
                    .map(|start| self.format_expr_prec(start, level, PREC_RANGE + 1))
                    .unwrap_or_default();
                let end = end
                    .as_ref()
                    .map(|end| self.format_expr_prec(end, level, PREC_RANGE + 1))
                    .unwrap_or_default();
                let operator = if *inclusive { "..=" } else { ".." };
                wrap(format!("{start}{operator}{end}"), PREC_RANGE, parent)
            }
        }
    }

    fn format_arm(&mut self, arm: &MatchArm, level: usize) -> String {
        let mut out = self.format_pattern(&arm.pattern);
        if let Some(guard) = &arm.guard {
            let _ = write!(out, " if {}", self.format_expr_prec(guard, level, 0));
        }
        out.push_str(" => ");
        match &arm.body {
            Expr::Block(block) => out.push_str(&self.format_block(block, level)),
            other => out.push_str(&self.format_expr_prec(other, level, 0)),
        }
        out.push(',');
        out
    }

    fn format_pattern(&mut self, pattern: &Pattern) -> String {
        match pattern {
            Pattern::Wildcard(_) => "_".to_string(),
            Pattern::Literal(literal) => match &literal.kind {
                LiteralKind::Int(raw) | LiteralKind::Float(raw) => raw.clone(),
                LiteralKind::String(value) => format!("\"{}\"", escape_string(value)),
                LiteralKind::Char(value) => format!("'{}'", escape_char(*value)),
                LiteralKind::Bool(value) => value.to_string(),
            },
            Pattern::Path(path) => self.format_path_with_args(path),
            Pattern::Binding {
                mutable,
                name,
                subpattern,
                ..
            } => {
                let mut out = String::new();
                if *mutable {
                    out.push_str("mut ");
                }
                out.push_str(&name.name);
                if let Some(subpattern) = subpattern {
                    let _ = write!(out, " @ {}", self.format_pattern(subpattern));
                }
                out
            }
            Pattern::Tuple(patterns, _) => {
                let mut out = String::from("(");
                out.push_str(
                    &patterns
                        .iter()
                        .map(|pattern| self.format_pattern(pattern))
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                if patterns.len() == 1 {
                    out.push(',');
                }
                out.push(')');
                out
            }
            Pattern::TupleStruct { path, elems, .. } => format!(
                "{}({})",
                self.format_path_with_args(path),
                elems
                    .iter()
                    .map(|pattern| self.format_pattern(pattern))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
            Pattern::Struct {
                path, fields, rest, ..
            } => {
                let mut out = format!("{} {{ ", self.format_path_with_args(path));
                out.push_str(
                    &fields
                        .iter()
                        .map(|(name, pattern)| {
                            if matches!(
                                pattern,
                                Pattern::Path(path)
                                    if path.segments.len() == 1
                                        && path.segments[0].name == name.name
                            ) {
                                name.name.clone()
                            } else {
                                format!("{}: {}", name.name, self.format_pattern(pattern))
                            }
                        })
                        .collect::<Vec<_>>()
                        .join(", "),
                );
                if *rest {
                    if !fields.is_empty() {
                        out.push_str(", ");
                    }
                    out.push_str("..");
                }
                out.push_str(" }");
                out
            }
            Pattern::Or(alternatives, _) => alternatives
                .iter()
                .map(|pattern| self.format_pattern(pattern))
                .collect::<Vec<_>>()
                .join(" | "),
        }
    }

    fn format_path_with_args(&mut self, path: &Path) -> String {
        let mut out = path.as_string();
        let mut args = path.lifetime_args.clone();
        args.extend(path.args.iter().map(|ty| self.format_type(ty)));
        if !args.is_empty() {
            out.push('<');
            out.push_str(&args.join(", "));
            out.push('>');
        }
        out
    }

    fn format_generics(&mut self, generics: &[GenericParam]) -> String {
        if generics.is_empty() {
            return String::new();
        }
        let params = generics
            .iter()
            .map(|param| {
                let mut bounds = param
                    .bounds
                    .iter()
                    .map(|bound| self.format_path_with_args(bound))
                    .collect::<Vec<_>>();
                bounds.extend(param.lifetime_bounds.iter().cloned());
                if bounds.is_empty() {
                    param.name.name.clone()
                } else {
                    format!("{}: {}", param.name.name, bounds.join(" + "))
                }
            })
            .collect::<Vec<_>>();
        format!("<{}>", params.join(", "))
    }

    fn format_type(&mut self, ty: &Type) -> String {
        match ty {
            Type::Path(path) => self.format_path_with_args(path),
            Type::Ref {
                lifetime,
                mutable,
                inner,
                ..
            } => {
                let lifetime = lifetime
                    .as_ref()
                    .map(|lifetime| format!("{lifetime} "))
                    .unwrap_or_default();
                let inner = self.format_type(inner);
                if *mutable {
                    format!("&{lifetime}mut {inner}")
                } else if inner.starts_with('&') {
                    format!("&{lifetime} {inner}")
                } else {
                    format!("&{lifetime}{inner}")
                }
            }
            Type::Pointer { mutable, inner, .. } => {
                if *mutable {
                    format!("*mut {}", self.format_type(inner))
                } else {
                    format!("*const {}", self.format_type(inner))
                }
            }
            Type::Tuple(types, _) => {
                if types.is_empty() {
                    "()".to_string()
                } else {
                    let mut out = format!(
                        "({})",
                        types
                            .iter()
                            .map(|ty| self.format_type(ty))
                            .collect::<Vec<_>>()
                            .join(", ")
                    );
                    if types.len() == 1 {
                        out.insert(out.len() - 1, ',');
                    }
                    out
                }
            }
            Type::Unit(_) => "()".to_string(),
            Type::Array { element, len, .. } => match len {
                Some(len) => format!(
                    "[{}; {}]",
                    self.format_type(element),
                    self.format_expr_prec(len, 0, 0)
                ),
                None => format!("[{}; _]", self.format_type(element)),
            },
            Type::Slice(element, _) => format!("[{}]", self.format_type(element)),
            Type::Fn {
                for_lifetimes,
                params,
                ret,
                ..
            } => {
                let binder = if for_lifetimes.is_empty() {
                    String::new()
                } else {
                    format!("for<{}> ", for_lifetimes.join(", "))
                };
                let params = params
                    .iter()
                    .map(|ty| self.format_type(ty))
                    .collect::<Vec<_>>()
                    .join(", ");
                match ret {
                    Some(ret) => format!("{binder}fn({params}) -> {}", self.format_type(ret)),
                    None => format!("{binder}fn({params})"),
                }
            }
            Type::Dyn { bounds, .. } => format!(
                "dyn {}",
                bounds
                    .iter()
                    .map(|bound| self.format_dyn_bound(bound))
                    .collect::<Vec<_>>()
                    .join(" + ")
            ),
            Type::Never(_) => "!".to_string(),
            Type::Infer(_) => "_".to_string(),
        }
    }

    fn format_dyn_bound(&mut self, bound: &DynBound) -> String {
        let mut out = self.format_path_with_args(&bound.path);
        if !bound.bindings.is_empty() {
            out.push('<');
            out.push_str(
                &bound
                    .bindings
                    .iter()
                    .map(|binding| {
                        let mut name = binding.name.name.clone();
                        if !binding.args.is_empty() {
                            name.push('<');
                            name.push_str(
                                &binding
                                    .args
                                    .iter()
                                    .map(|arg| self.format_type(arg))
                                    .collect::<Vec<_>>()
                                    .join(", "),
                            );
                            name.push('>');
                        }
                        format!("{name} = {}", self.format_type(&binding.ty))
                    })
                    .collect::<Vec<_>>()
                    .join(", "),
            );
            out.push('>');
        }
        out
    }
}

const PREC_ASSIGN: u8 = 1;
const PREC_RANGE: u8 = 2;
const PREC_UNARY: u8 = 13;
const PREC_POSTFIX: u8 = 14;
const PREC_ATOM: u8 = 15;

fn binary_precedence(op: BinOp) -> u8 {
    match op {
        BinOp::Or => 3,
        BinOp::And => 4,
        BinOp::BitOr => 5,
        BinOp::BitXor => 6,
        BinOp::BitAnd => 7,
        BinOp::Eq | BinOp::Ne => 8,
        BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge => 9,
        BinOp::Shl | BinOp::Shr => 10,
        BinOp::Add | BinOp::Sub => 11,
        BinOp::Mul | BinOp::Div | BinOp::Rem => 12,
    }
}

fn wrap(text: String, precedence: u8, parent: u8) -> String {
    if precedence < parent {
        format!("({text})")
    } else {
        text
    }
}

fn visibility(vis: Visibility) -> &'static str {
    match vis {
        Visibility::Public => "pub ",
        Visibility::Private => "",
    }
}

fn escape_string(value: &str) -> String {
    let mut out = String::new();
    for ch in value.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\0' => out.push_str("\\0"),
            other if other.is_control() => {
                let _ = write!(out, "\\u{{{:x}}}", other as u32);
            }
            other => out.push(other),
        }
    }
    out
}

fn escape_char(value: char) -> String {
    match value {
        '\\' => "\\\\".to_string(),
        '\'' => "\\'".to_string(),
        '\n' => "\\n".to_string(),
        '\r' => "\\r".to_string(),
        '\t' => "\\t".to_string(),
        '\0' => "\\0".to_string(),
        other if other.is_control() => format!("\\u{{{:x}}}", other as u32),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canonical(source: &str) -> String {
        format_source(source).expect("format")
    }

    #[test]
    fn formats_a_compact_module() {
        let source = "module demo;\nstruct Point{pub x:i32,pub y:i32}\nfn main()->i32{let p=Point{x:40,y:2};p.x+p.y}\n";
        assert_eq!(
            canonical(source),
            "module demo;\n\nstruct Point {\n    pub x: i32,\n    pub y: i32,\n}\n\nfn main() -> i32 {\n    let p = Point { x: 40, y: 2 };\n    p.x + p.y\n}\n"
        );
    }

    #[test]
    fn formats_variadic_functions() {
        let source = "module demo;\n#[ffi(C)]\nunsafe extern \"C\" fn printf(format: String, ...) -> i32;\nfn main() -> i32 { 0 }\n";
        let expected = "module demo;\n\n#[ffi(C)]\nunsafe extern \"C\" fn printf(format: String, ...) -> i32;\n\nfn main() -> i32 {\n    0\n}\n";
        assert_eq!(canonical(source), expected);
        assert_eq!(canonical(expected), expected);
    }

    #[test]
    fn formats_tuple_struct_invariants() {
        let source = "module demo;\nstruct Range(i32, i32) invariant { self.0 <= self.1 };\nfn main() -> i32 { 0 }\n";
        let expected = "module demo;\n\nstruct Range(i32, i32)\n    invariant {\n        self.0 <= self.1\n    };\n\nfn main() -> i32 {\n    0\n}\n";
        assert_eq!(canonical(source), expected);
        assert_eq!(canonical(expected), expected);
    }

    #[test]
    fn formats_struct_invariants() {
        let source = "module demo;\nstruct Range { start: i32, end: i32, invariant { self.start <= self.end } }\nfn main() -> i32 { 0 }\n";
        let expected = "module demo;\n\nstruct Range {\n    start: i32,\n    end: i32,\n    invariant {\n        self.start <= self.end\n    }\n}\n\nfn main() -> i32 {\n    0\n}\n";
        assert_eq!(canonical(source), expected);
        assert_eq!(canonical(expected), expected);
    }

    #[test]
    fn formats_higher_ranked_lifetimes() {
        let source = "module demo;\nfn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32 { *f(value) }\ntrait Marker {}\nfn need<T>(value: T) -> T where for<'a> T: Marker { value }\n";
        let expected = "module demo;\n\nfn apply(f: for<'a> fn(&'a i32) -> &'a i32, value: &i32) -> i32 {\n    *f(value)\n}\n\ntrait Marker {}\n\nfn need<T>(value: T) -> T where for<'a> T: Marker {\n    value\n}\n";
        assert_eq!(canonical(source), expected);
        assert_eq!(canonical(expected), expected);
    }

    #[test]
    fn formats_contracts() {
        let source = "module demo;\nfn divide(a: i32, b: i32) -> i32 requires b != 0 ensures result * b == a { a / b }\n";
        let expected = "module demo;\n\nfn divide(a: i32, b: i32) -> i32\nrequires b != 0\nensures result * b == a\n{\n    a / b\n}\n";
        assert_eq!(canonical(source), expected);
        assert_eq!(canonical(expected), expected);
    }

    #[test]
    fn formatting_is_idempotent() {
        let source = r#"
            module demo;
            trait Shape {
                type Unit;
                fn area(&self) -> i32;
            }
            struct Rect { width: i32, height: i32 }
            impl Shape for Rect {
                type Unit = i32;
                fn area(&self) -> i32 { self.width * self.height }
            }
            fn main() -> i32 {
                let rect = Rect { width: 6, height: 7 };
                if rect.width > 0 { rect.area() } else { 0 }
            }
        "#;
        let once = canonical(source);
        let twice = canonical(&once);
        assert_eq!(once, twice);
        assert!(parse_module(&once).is_ok());
    }

    #[test]
    fn preserves_expression_interior_comments_verbatim() {
        let source = "module demo;\nfn main() -> i32 {\n    let total = add(1, /* keep me */ 2);\n    total\n}\n";
        let formatted = canonical(source);
        assert!(
            formatted.contains("let total = add(1, /* keep me */ 2);"),
            "{formatted}"
        );
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn anchors_trailing_line_comments_to_their_statement() {
        let source = "module demo;\nfn main() -> i32 {\n let x = 1; // keep close\n x\n}\n";
        let formatted = canonical(source);
        assert!(
            formatted.contains("let x = 1; // keep close\n"),
            "{formatted}"
        );
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn preserves_line_and_doc_comments() {
        let source = r#"
            // header
            module demo;
            /// A point.
            struct Point {
                // x
                pub x: i32,
            }
            fn main() -> i32 {
                /* value */ 42
            }
        "#;
        let formatted = canonical(source);
        assert!(formatted.contains("// header"));
        assert!(formatted.contains("/// A point."));
        assert!(formatted.contains("// x"));
        assert!(formatted.contains("/* value */"));
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn rejects_invalid_source() {
        let error = format_source("module demo; fn main( {").expect_err("must fail");
        assert!(matches!(error, FormatError::Parse { .. }));
    }

    #[test]
    fn all_examples_keep_their_canonical_ir_hash() {
        fn collect(path: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
            if path.is_dir() {
                for entry in std::fs::read_dir(path).expect("examples") {
                    collect(&entry.expect("entry").path(), out);
                }
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("sqi") {
                out.push(path.to_path_buf());
            }
        }

        let examples = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../examples");
        let mut files = Vec::new();
        collect(&examples, &mut files);
        files.sort();
        let compiler = saqima_driver::Compiler::new();
        let mut checked = 0;
        for path in &files {
            let source = std::fs::read_to_string(path).expect("source");
            let formatted = canonical(&source);
            let twice = canonical(&formatted);
            assert_eq!(formatted, twice, "not idempotent: {}", path.display());
            let original = compiler.check_source(&source, &path.display().to_string());
            if original.is_ok() {
                let after = compiler.check_source(&formatted, &path.display().to_string());
                assert!(after.is_ok(), "{}: {:?}", path.display(), after.diagnostics);
                assert_eq!(
                    original.ir_hash(),
                    after.ir_hash(),
                    "formatting changed IR for {}",
                    path.display()
                );
                checked += 1;
            }
        }
        assert!(
            checked >= 10,
            "expected standalone examples, found {checked}"
        );
        assert!(
            files.len() >= 16,
            "expected example files, found {}",
            files.len()
        );
    }

    #[test]
    fn preserves_async_blocks_without_synthetic_functions() {
        let source =
            "module demo; async fn main()->i32{let t=spawn(async { sleep_ms(1).await; });0}";
        let formatted = canonical(source);
        assert!(formatted.contains("spawn(async {"), "{formatted}");
        assert!(!formatted.contains("__saq_async_block_"), "{formatted}");
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn preserves_dyn_bindings_and_gats() {
        let source = r#"
            module demo;
            trait Container { type Item; type Output<T>; fn get(&self) -> Self::Item; }
            struct IntBox { value: i32 }
            impl Container for IntBox {
                type Item = i32;
                type Output<T> = T;
                fn get(&self) -> Self::Item { self.value }
            }
            fn read(value: &dyn Container<Item = i32, Output<bool> = i32>) -> i32 { value.get() }
        "#;
        let formatted = canonical(source);
        assert!(formatted.contains("dyn Container<Item = i32, Output<bool> = i32>"));
        assert!(formatted.contains("type Output<T>;"));
        assert!(formatted.contains("type Output<T> = T;"));
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn nested_references_round_trip_without_creating_andand_tokens() {
        let source = "module demo; fn f(x: &&i32) -> i32 { **x } fn g(x: & &i32) -> i32 { **x }";
        let formatted = canonical(source);
        assert!(formatted.contains("fn f(x: & &i32) -> i32"), "{formatted}");
        assert!(formatted.contains("fn g(x: & &i32) -> i32"), "{formatted}");
        assert!(parse_module(&formatted).is_ok(), "{formatted}");
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn nested_tuple_field_selectors_round_trip() {
        let source = "module demo; fn f(value: ((i32, i32), i32)) -> i32 { value.0.1 }";
        let formatted = canonical(source);
        assert!(formatted.contains("value.0.1"), "{formatted}");
        assert!(parse_module(&formatted).is_ok(), "{formatted}");
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn one_element_tuple_patterns_round_trip() {
        let source =
            "module demo; fn f(value: (i32,)) -> i32 { match value { (answer,) => answer } }";
        let formatted = canonical(source);
        assert!(formatted.contains("(answer,)"), "{formatted}");
        assert!(parse_module(&formatted).is_ok(), "{formatted}");
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn quoted_attribute_arguments_keep_interface_hash() {
        let source = r#"
            module demo;
            #[ffi(C)]
            #[ownership(ptr = borrow_shared, ret = copy)]
            #[safety("caller must keep, the \"pointer\" valid")]
            pub unsafe extern "C" fn inspect(ptr: *const u8) -> i32 { 1 }
        "#;
        let formatted = canonical(source);
        assert!(
            formatted.contains(r#"#[safety("caller must keep, the \"pointer\" valid")]"#),
            "{formatted}"
        );
        let compiler = saqima_driver::Compiler::new();
        let before = compiler.check_source(source, "attribute");
        let after = compiler.check_source(&formatted, "attribute");
        assert!(before.is_ok(), "{:?}", before.diagnostics);
        assert!(after.is_ok(), "{:?}", after.diagnostics);
        assert_eq!(before.interface_hash(), after.interface_hash());
        assert_eq!(formatted, canonical(&formatted));
    }

    #[test]
    fn generic_bound_type_arguments_are_not_dropped() {
        let source = r#"
            module demo;
            trait Container<T> {}
            fn read<T: Container<i32>>(value: T) -> i32 { 0 }
            fn write<T>(value: T) -> i32 where T: Container<bool> { 1 }
        "#;
        let formatted = canonical(source);
        assert!(formatted.contains("T: Container<i32>"), "{formatted}");
        assert!(formatted.contains("T: Container<bool>"), "{formatted}");
        assert!(parse_module(&formatted).is_ok(), "{formatted}");
        assert_eq!(formatted, canonical(&formatted));
    }
}
