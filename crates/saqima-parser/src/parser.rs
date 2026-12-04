use saqima_ast::*;
use saqima_common::Span;
use saqima_lexer::{lex, Token, TokenKind};

/// A syntax error with a source range.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{message} at {span}")]
pub struct ParseError {
    pub message: String,
    pub span: Span,
}

impl ParseError {
    pub fn new(message: impl Into<String>, span: Span) -> Self {
        Self {
            message: message.into(),
            span,
        }
    }
}

/// Result of parsing one source file.
#[derive(Debug, Clone)]
pub struct ParseOutput {
    pub module: Option<Module>,
    pub errors: Vec<ParseError>,
}

impl ParseOutput {
    pub fn is_ok(&self) -> bool {
        self.errors.is_empty() && self.module.is_some()
    }
}

/// Parse a complete `.sqi` source file.
pub fn parse_module(source: &str) -> ParseOutput {
    let lexed = lex(source);
    if !lexed.errors.is_empty() {
        return ParseOutput {
            module: None,
            errors: lexed
                .errors
                .into_iter()
                .map(|error| ParseError::new(error.message, error.span))
                .collect(),
        };
    }

    let mut parser = Parser::new(lexed.tokens);
    match parser.parse_module() {
        Ok(module) if parser.errors.is_empty() => ParseOutput {
            module: Some(module),
            errors: Vec::new(),
        },
        Ok(_) => ParseOutput {
            module: None,
            errors: parser.errors,
        },
        Err(error) => {
            parser.errors.push(error);
            ParseOutput {
                module: None,
                errors: parser.errors,
            }
        }
    }
}

/// Parse a standalone expression (used by tests and the REPL).
pub fn parse_expression(source: &str) -> Result<Expr, ParseError> {
    let lexed = lex(source);
    if let Some(error) = lexed.errors.into_iter().next() {
        return Err(ParseError::new(error.message, error.span));
    }
    let mut parser = Parser::new(lexed.tokens);
    let expression = parser.parse_expr()?;
    parser.expect(&TokenKind::Eof)?;
    Ok(expression)
}

fn quote_attribute_string(value: &str) -> String {
    let mut quoted = String::with_capacity(value.len() + 2);
    quoted.push('"');
    for ch in value.chars() {
        match ch {
            '\\' => quoted.push_str("\\\\"),
            '"' => quoted.push_str("\\\""),
            '\n' => quoted.push_str("\\n"),
            '\r' => quoted.push_str("\\r"),
            '\t' => quoted.push_str("\\t"),
            '\0' => quoted.push_str("\\0"),
            ch if ch.is_control() => {
                quoted.push_str(&format!("\\u{{{:x}}}", ch as u32));
            }
            ch => quoted.push(ch),
        }
    }
    quoted.push('"');
    quoted
}

/// The parser proper.
pub struct Parser {
    tokens: Vec<Token>,
    pos: usize,
    /// Suppresses struct-literal parsing in `if`/`match`/`while` conditions,
    /// where `{` starts the body rather than a struct literal.
    no_struct_init: usize,
    /// Recoverable top-level errors collected while parsing subsequent items.
    pub errors: Vec<ParseError>,
}

impl Parser {
    pub fn new(tokens: Vec<Token>) -> Self {
        // Documentation comments are preserved by the lexer for tooling and
        // formatters, but they are trivia for the parser.
        let tokens = tokens
            .into_iter()
            .filter(|token| !matches!(token.kind, TokenKind::DocComment(_)))
            .collect();
        Self {
            tokens,
            pos: 0,
            no_struct_init: 0,
            errors: Vec::new(),
        }
    }

    pub fn parse_module(&mut self) -> Result<Module, ParseError> {
        let start = self.peek().span.start;
        self.expect(&TokenKind::Module)?;
        let name = self.parse_module_name()?;
        self.expect(&TokenKind::Semicolon)?;

        let mut imports = Vec::new();
        let mut items = Vec::new();

        while !self.at(&TokenKind::Eof) {
            let item_start = self.pos;
            let result = if self.at(&TokenKind::Import) {
                self.parse_import().map(|import| {
                    imports.push(import);
                })
            } else {
                self.parse_top_level_item().map(|item| items.push(item))
            };
            if let Err(error) = result {
                let failure_pos = self.pos;
                self.errors.push(error);
                self.recover_top_level(item_start);
                if self.pos == failure_pos {
                    self.bump();
                }
            }
        }
        let end = self.peek().span.end;
        Ok(Module {
            name,
            imports,
            items,
            span: Span::new(start, end),
        })
    }

    fn parse_top_level_item(&mut self) -> Result<Item, ParseError> {
        let start = self.peek().span.start;
        let attrs = self.parse_attributes()?;
        let vis = self.parse_visibility()?;
        let is_async = self.eat(&TokenKind::Async);
        let is_unsafe = self.eat(&TokenKind::Unsafe);
        let extern_abi = if matches!(self.peek_kind(), TokenKind::Ident(name) if name == "extern") {
            Some(self.parse_extern_abi()?)
        } else {
            None
        };
        let mut item = self.parse_item_after_modifiers(attrs, vis, is_async, is_unsafe)?;
        item.set_span_start(start);
        if let Some(abi) = extern_abi {
            match &mut item {
                Item::Fn(function) => function.abi = Some(abi),
                _ => return self.error("`extern` is only valid on function declarations"),
            }
        }
        Ok(item)
    }

    /// Skip the remainder of a broken top-level item and stop at a plausible
    /// next item boundary. Brace depth is reconstructed from the tokens the
    /// failed parse consumed so an error inside a function body does not treat
    /// statements as new items.
    fn recover_top_level(&mut self, start: usize) {
        let mut depth = 0i32;
        let end = self.pos.min(self.tokens.len());
        for token in &self.tokens[start.min(end)..end] {
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth = (depth - 1).max(0),
                _ => {}
            }
        }
        if self.pos == start {
            self.bump();
        }
        while !self.at(&TokenKind::Eof) {
            if depth == 0 {
                if self.at_item_start() {
                    return;
                }
                if self.at(&TokenKind::Semicolon) {
                    self.bump();
                    return;
                }
            }
            match self.peek_kind() {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth = (depth - 1).max(0),
                _ => {}
            }
            self.bump();
        }
    }

    fn at_item_start(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Import
                | TokenKind::Pub
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Trait
                | TokenKind::Impl
                | TokenKind::Fn
                | TokenKind::Const
                | TokenKind::Static
                | TokenKind::Type
                | TokenKind::Async
                | TokenKind::Unsafe
                | TokenKind::Effect
                | TokenKind::Hash
        ) || matches!(self.peek_kind(), TokenKind::Ident(name) if name == "extern")
    }

    // ---------------------------------------------------------------------
    // Token helpers
    // ---------------------------------------------------------------------

    fn peek(&self) -> &Token {
        &self.tokens[self.pos.min(self.tokens.len().saturating_sub(1))]
    }

    fn peek_kind(&self) -> &TokenKind {
        &self.peek().kind
    }

    fn token_at(&self, offset: usize) -> &Token {
        &self.tokens[(self.pos + offset).min(self.tokens.len().saturating_sub(1))]
    }

    fn at(&self, kind: &TokenKind) -> bool {
        self.peek_kind() == kind
    }

    fn bump(&mut self) -> Token {
        let token = self.peek().clone();
        if !matches!(token.kind, TokenKind::Eof) && self.pos + 1 < self.tokens.len() {
            self.pos += 1;
        }
        token
    }

    fn eat(&mut self, kind: &TokenKind) -> bool {
        if self.at(kind) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn expect(&mut self, kind: &TokenKind) -> Result<Token, ParseError> {
        if self.at(kind) {
            Ok(self.bump())
        } else {
            Err(ParseError::new(
                format!(
                    "expected {}, found {}",
                    kind.describe(),
                    self.peek_kind().describe()
                ),
                self.peek().span,
            ))
        }
    }

    fn error<T>(&self, message: impl Into<String>) -> Result<T, ParseError> {
        Err(ParseError::new(message, self.peek().span))
    }

    fn at_contract_keyword(&self, keyword: &str) -> bool {
        matches!(self.peek_kind(), TokenKind::Ident(value) if value == keyword)
    }

    fn expect_ident(&mut self) -> Result<Ident, ParseError> {
        let token = self.peek().clone();
        match token.kind {
            TokenKind::Ident(name) => {
                self.bump();
                Ok(Ident::new(name, token.span))
            }
            _ => Err(ParseError::new(
                format!("expected identifier, found {}", token.kind.describe()),
                token.span,
            )),
        }
    }

    fn expect_path_segment(&mut self) -> Result<Ident, ParseError> {
        let token = self.peek().clone();
        let name = match token.kind {
            TokenKind::Ident(name) => name,
            TokenKind::SelfType => "Self".to_string(),
            TokenKind::SelfValue => "self".to_string(),
            TokenKind::Crate => "crate".to_string(),
            TokenKind::Super => "super".to_string(),
            // Keywords are legal path segments in the specification (for
            // example `std.async`), so accept any word-like keyword here.
            other => {
                let description = other.describe();
                let inner = description
                    .strip_prefix('`')
                    .and_then(|value| value.strip_suffix('`'));
                match inner {
                    Some(word)
                        if !word.is_empty()
                            && word.chars().all(|ch| ch.is_alphanumeric() || ch == '_') =>
                    {
                        word.to_string()
                    }
                    _ => {
                        return Err(ParseError::new(
                            format!("expected path segment, found {}", other.describe()),
                            token.span,
                        ));
                    }
                }
            }
        };
        self.bump();
        Ok(Ident::new(name, token.span))
    }

    fn eat_gt(&mut self) -> bool {
        match self.peek_kind() {
            TokenKind::Gt => {
                self.pos += 1;
                true
            }
            TokenKind::Shr => {
                // Split `>>` into two `>` tokens for nested generics.
                let span = self.peek().span;
                self.tokens[self.pos] =
                    Token::new(TokenKind::Gt, Span::new(span.start + 1, span.end));
                true
            }
            _ => false,
        }
    }

    fn previous_end(&self) -> usize {
        self.tokens
            .get(self.pos.saturating_sub(1))
            .map(|token| token.span.end)
            .unwrap_or(0)
    }

    /// Heuristic for expression-position generics such as `decode<User>(value)`.
    /// We only treat `<` as a type-argument list when the matching `>` is
    /// immediately followed by `(`.
    fn generic_call_ahead(&self) -> bool {
        if !self.at(&TokenKind::Lt) {
            return false;
        }
        let mut depth = 0usize;
        for offset in 0..(self.tokens.len().saturating_sub(self.pos)) {
            match &self.tokens[self.pos + offset].kind {
                TokenKind::Lt => depth += 1,
                TokenKind::Gt => {
                    depth = depth.saturating_sub(1);
                    if depth == 0 {
                        return matches!(
                            self.tokens
                                .get(self.pos + offset + 1)
                                .map(|token| &token.kind),
                            Some(TokenKind::LParen) | Some(TokenKind::LBrace)
                        );
                    }
                }
                TokenKind::Shr => {
                    // `>>` can close two nested type-argument lists, but not
                    // when only one `<` is open: that is an ordinary shift in
                    // a comparison such as `index < words { ... crc >> 8 }`.
                    if depth < 2 {
                        return false;
                    }
                    depth -= 2;
                    if depth == 0 {
                        return matches!(
                            self.tokens
                                .get(self.pos + offset + 1)
                                .map(|token| &token.kind),
                            Some(TokenKind::LParen) | Some(TokenKind::LBrace)
                        );
                    }
                }
                TokenKind::LBrace | TokenKind::RBrace | TokenKind::Semicolon => {
                    // A comparison condition reaches a block/semicolon before
                    // any closing type-argument list; do not scan past it.
                    if depth > 0 {
                        return false;
                    }
                }
                _ => {}
            }
        }
        false
    }

    // ---------------------------------------------------------------------
    // Attributes, visibility, paths
    // ---------------------------------------------------------------------

    fn parse_extern_abi(&mut self) -> Result<String, ParseError> {
        self.bump(); // `extern` is lexed as an identifier.
        let token = self.bump();
        match token.kind {
            TokenKind::Str(abi) => Ok(abi),
            other => Err(ParseError::new(
                format!(
                    "expected a string ABI after `extern`, found {}",
                    other.describe()
                ),
                token.span,
            )),
        }
    }

    fn parse_attributes(&mut self) -> Result<Vec<Attribute>, ParseError> {
        let mut attrs = Vec::new();
        while self.at(&TokenKind::Hash) {
            let start = self.bump().span.start;
            self.expect(&TokenKind::LBracket)?;
            let name = self.expect_ident()?.name;
            let mut args = Vec::new();
            if self.eat(&TokenKind::LParen) {
                let mut depth = 0usize;
                let mut current = String::new();
                loop {
                    if self.at(&TokenKind::Eof) {
                        return self.error("unterminated attribute");
                    }
                    if depth == 0 && self.at(&TokenKind::RParen) {
                        self.bump();
                        break;
                    }
                    let token = self.bump();
                    match token.kind {
                        TokenKind::LParen => {
                            depth += 1;
                            current.push('(');
                        }
                        TokenKind::RParen => {
                            depth = depth.saturating_sub(1);
                            current.push(')');
                        }
                        TokenKind::Comma if depth == 0 => {
                            if !current.trim().is_empty() {
                                args.push(current.trim().to_string());
                            }
                            current.clear();
                        }
                        TokenKind::Ident(value) => current.push_str(&value),
                        TokenKind::Int(value) | TokenKind::Float(value) => current.push_str(&value),
                        TokenKind::Str(value) => {
                            current.push_str(&quote_attribute_string(&value));
                        }
                        other => current.push_str(other.describe().trim_matches('`')),
                    }
                }
                if !current.trim().is_empty() {
                    args.push(current.trim().to_string());
                }
            }
            let end = self.expect(&TokenKind::RBracket)?.span.end;
            attrs.push(Attribute {
                name,
                args,
                span: Span::new(start, end),
            });
        }
        Ok(attrs)
    }

    fn parse_visibility(&mut self) -> Result<Visibility, ParseError> {
        if self.eat(&TokenKind::Pub) {
            if self.at(&TokenKind::LParen) {
                let start = self.peek().span.start;
                let mut depth = 0usize;
                while !self.at(&TokenKind::Eof) {
                    if self.at(&TokenKind::LParen) {
                        depth += 1;
                    } else if self.at(&TokenKind::RParen) {
                        depth -= 1;
                        self.bump();
                        if depth == 0 {
                            break;
                        }
                        continue;
                    }
                    self.bump();
                }
                // Silently widening a restricted visibility to `pub` is a
                // module-boundary vulnerability, so reject the unsupported
                // form until it has real semantics.
                return Err(ParseError::new(
                    "restricted visibility `pub(...)` is not supported; use `pub` or private",
                    Span::new(start, self.previous_end()),
                ));
            }
            Ok(Visibility::Public)
        } else {
            Ok(Visibility::Private)
        }
    }

    fn parse_module_name(&mut self) -> Result<Path, ParseError> {
        let start = self.peek().span.start;
        let mut segments = vec![self.expect_path_segment()?];
        while self.eat(&TokenKind::Dot) {
            segments.push(self.expect_path_segment()?);
        }
        let end = segments
            .last()
            .map(|segment| segment.span.end)
            .unwrap_or(start);
        Ok(Path {
            segments,
            args: Vec::new(),
            lifetime_args: Vec::new(),
            span: Span::new(start, end),
        })
    }

    fn parse_path(&mut self, allow_type_args: bool) -> Result<Path, ParseError> {
        let start = self.peek().span.start;
        let mut segments = vec![self.expect_path_segment()?];
        let mut args = Vec::new();
        let mut lifetime_args = Vec::new();

        loop {
            if (allow_type_args || self.generic_call_ahead()) && self.at(&TokenKind::Lt) {
                let parsed = self.parse_type_args()?;
                args = parsed.0;
                lifetime_args = parsed.1;
            }
            if !self.eat(&TokenKind::ColonColon) {
                break;
            }
            if self.at(&TokenKind::Lt) {
                let parsed = self.parse_type_args()?;
                args = parsed.0;
                lifetime_args = parsed.1;
                break;
            }
            segments.push(self.expect_path_segment()?);
        }

        let end = segments
            .last()
            .map(|segment| segment.span.end)
            .unwrap_or(start);
        Ok(Path {
            segments,
            args,
            lifetime_args,
            span: Span::new(start, end),
        })
    }

    fn parse_type_args(&mut self) -> Result<(Vec<Type>, Vec<String>), ParseError> {
        self.expect(&TokenKind::Lt)?;
        let mut args = Vec::new();
        let mut lifetimes = Vec::new();
        if self.eat_gt() {
            return Ok((args, lifetimes));
        }
        loop {
            if let TokenKind::Lifetime(lifetime) = self.peek_kind().clone() {
                self.bump();
                lifetimes.push(format!("'{lifetime}"));
            } else {
                args.push(self.parse_type()?);
            }
            if self.eat(&TokenKind::Comma) {
                if self.eat_gt() {
                    break;
                }
                continue;
            }
            if self.eat_gt() {
                break;
            }
            return self.error("expected `,` or `>` in type arguments");
        }
        Ok((args, lifetimes))
    }

    fn parse_import(&mut self) -> Result<Import, ParseError> {
        let start = self.expect(&TokenKind::Import)?.span.start;
        let mut segments = vec![self.expect_path_segment()?];
        let mut items = Vec::new();

        loop {
            let separator = if self.eat(&TokenKind::ColonColon) {
                2
            } else if self.eat(&TokenKind::Dot) {
                1
            } else {
                0
            };
            if separator == 0 {
                break;
            }
            if self.at(&TokenKind::LBrace) {
                self.bump();
                if !self.at(&TokenKind::RBrace) {
                    loop {
                        items.push(self.expect_path_segment()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                break;
            }
            if self.at(&TokenKind::Star) {
                return self
                    .error("glob imports are not supported; import the module by name instead");
            }
            segments.push(self.expect_path_segment()?);
        }

        let alias = if self.eat(&TokenKind::As) {
            let alias = self.expect_ident()?;
            return Err(ParseError::new(
                "import aliases are not supported; import the module by its declared name",
                Span::new(start, alias.span.end),
            ));
        } else {
            None
        };
        let end = self.expect(&TokenKind::Semicolon)?.span.end;
        let path_span = Span::new(
            start,
            segments
                .last()
                .map(|segment| segment.span.end)
                .unwrap_or(start),
        );
        Ok(Import {
            path: Path {
                segments,
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span: path_span,
            },
            items,
            alias,
            span: Span::new(start, end),
        })
    }

    // ---------------------------------------------------------------------
    // Items
    // ---------------------------------------------------------------------

    fn parse_item_after_modifiers(
        &mut self,
        attrs: Vec<Attribute>,
        vis: Visibility,
        is_async: bool,
        is_unsafe: bool,
    ) -> Result<Item, ParseError> {
        if (is_async || is_unsafe) && !self.at(&TokenKind::Fn) {
            let modifier = if is_async { "async" } else { "unsafe" };
            return self.error(format!("`{modifier}` is only supported on functions"));
        }
        match self.peek_kind() {
            TokenKind::Struct => self.parse_struct(attrs, vis).map(Item::Struct),
            TokenKind::Enum => self.parse_enum(attrs, vis).map(Item::Enum),
            TokenKind::Fn => self.parse_fn(attrs, vis, is_async, is_unsafe).map(Item::Fn),
            TokenKind::Trait => self.parse_trait(attrs, vis).map(Item::Trait),
            TokenKind::Effect => self.parse_effect(attrs, vis).map(Item::Effect),
            TokenKind::Impl => self.parse_impl(attrs).map(Item::Impl),
            TokenKind::Const => self.parse_const(vis).map(Item::Const),
            TokenKind::Type => self.parse_type_alias(vis).map(Item::TypeAlias),
            other => Err(ParseError::new(
                format!("expected an item, found {}", other.describe()),
                self.peek().span,
            )),
        }
    }

    fn parse_struct(
        &mut self,
        attrs: Vec<Attribute>,
        vis: Visibility,
    ) -> Result<StructDef, ParseError> {
        let start = self.expect(&TokenKind::Struct)?.span.start;
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;

        let mut fields = Vec::new();
        let mut tuple_fields = Vec::new();
        let mut invariants = Vec::new();

        if self.eat(&TokenKind::LParen) {
            if !self.at(&TokenKind::RParen) {
                loop {
                    tuple_fields.push(self.parse_type()?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RParen)?;
            while self.at_contract_keyword("invariant")
                && self.token_at(1).kind == TokenKind::LBrace
            {
                self.bump();
                invariants.push(self.parse_block()?);
            }
            self.expect(&TokenKind::Semicolon)?;
        } else if self.eat(&TokenKind::LBrace) {
            while !self.at(&TokenKind::RBrace) {
                if self.at_contract_keyword("invariant")
                    && self.token_at(1).kind == TokenKind::LBrace
                {
                    self.bump();
                    invariants.push(self.parse_block()?);
                    continue;
                }
                if !invariants.is_empty() {
                    return self.error("fields must be declared before struct invariants");
                }
                let _field_attrs = self.parse_attributes()?;
                let field_vis = self.parse_visibility()?;
                let field_name = self.expect_ident()?;
                self.expect(&TokenKind::Colon)?;
                let ty = self.parse_type()?;
                let field_span = Span::new(field_name.span.start, ty.span().end);
                fields.push(FieldDef {
                    name: field_name,
                    ty,
                    vis: field_vis,
                    span: field_span,
                });
                if !self.eat(&TokenKind::Comma) {
                    if self.at(&TokenKind::RBrace)
                        || (self.at_contract_keyword("invariant")
                            && self.token_at(1).kind == TokenKind::LBrace)
                    {
                        continue;
                    }
                    break;
                }
            }
            let close = self.expect(&TokenKind::RBrace)?;
            let end = close.span.end;
            return Ok(StructDef {
                name,
                vis,
                generics,
                fields,
                tuple_fields,
                invariants,
                attrs,
                span: Span::new(start, end),
            });
        } else {
            let close = self.expect(&TokenKind::Semicolon)?;
            let end = close.span.end;
            return Ok(StructDef {
                name,
                vis,
                generics,
                fields,
                tuple_fields,
                invariants,
                attrs,
                span: Span::new(start, end),
            });
        }
        #[allow(unreachable_code)]
        let end = self.peek().span.end;
        Ok(StructDef {
            name,
            vis,
            generics,
            fields,
            tuple_fields,
            invariants,
            attrs,
            span: Span::new(start, end),
        })
    }

    fn parse_enum(
        &mut self,
        attrs: Vec<Attribute>,
        vis: Visibility,
    ) -> Result<EnumDef, ParseError> {
        let start = self.expect(&TokenKind::Enum)?.span.start;
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::LBrace)?;

        let mut variants = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let variant_name = self.expect_ident()?;
            let variant_start = variant_name.span.start;

            let fields = if self.eat(&TokenKind::LParen) {
                let mut types = Vec::new();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        types.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RParen)?;
                VariantFields::Tuple(types)
            } else if self.eat(&TokenKind::LBrace) {
                let mut fields = Vec::new();
                while !self.at(&TokenKind::RBrace) {
                    let _attrs = self.parse_attributes()?;
                    let field_vis = self.parse_visibility()?;
                    let field_name = self.expect_ident()?;
                    self.expect(&TokenKind::Colon)?;
                    let ty = self.parse_type()?;
                    let field_span = Span::new(field_name.span.start, ty.span().end);
                    fields.push(FieldDef {
                        name: field_name,
                        ty,
                        vis: field_vis,
                        span: field_span,
                    });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
                self.expect(&TokenKind::RBrace)?;
                VariantFields::Struct(fields)
            } else {
                VariantFields::Unit
            };

            let variant_end = self.peek().span.start;
            if self.at(&TokenKind::Eq) {
                return self.error(
                    "explicit enum discriminants are not supported; variants use their declaration order",
                );
            }

            variants.push(EnumVariant {
                name: variant_name,
                fields,
                span: Span::new(variant_start, variant_end),
            });

            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let close = self.expect(&TokenKind::RBrace)?;

        let end = close.span.end;
        Ok(EnumDef {
            name,
            vis,
            generics,
            variants,
            attrs,
            span: Span::new(start, end),
        })
    }

    fn parse_generics(&mut self) -> Result<Vec<GenericParam>, ParseError> {
        if !self.eat(&TokenKind::Lt) {
            return Ok(Vec::new());
        }

        let mut params = Vec::new();
        if self.eat_gt() {
            return Ok(params);
        }

        loop {
            let token = self.peek().clone();
            let name = match token.kind {
                TokenKind::Ident(name) => Ident::new(name, token.span),
                TokenKind::Lifetime(name) => Ident::new(format!("'{name}"), token.span),
                _ => {
                    return Err(ParseError::new(
                        format!(
                            "expected generic parameter, found {}",
                            token.kind.describe()
                        ),
                        token.span,
                    ));
                }
            };
            self.bump();

            let mut bounds = Vec::new();
            let mut lifetime_bounds = Vec::new();
            if self.eat(&TokenKind::Colon) {
                loop {
                    if let TokenKind::Lifetime(lifetime) = self.peek_kind().clone() {
                        self.bump();
                        lifetime_bounds.push(format!("'{lifetime}"));
                    } else {
                        bounds.push(self.parse_path(true)?);
                    }
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
            }

            params.push(GenericParam {
                name,
                bounds,
                lifetime_bounds,
                span: token.span,
            });

            if self.eat(&TokenKind::Comma) {
                if self.eat_gt() {
                    break;
                }
                continue;
            }
            if self.eat_gt() {
                break;
            }
            return self.error("expected `,` or `>` after generic parameter");
        }

        Ok(params)
    }

    fn parse_for_lifetimes(&mut self) -> Result<Vec<String>, ParseError> {
        self.expect(&TokenKind::For)?;
        self.expect(&TokenKind::Lt)?;
        let mut lifetimes = Vec::new();
        if self.eat_gt() {
            return Ok(lifetimes);
        }
        loop {
            let token = self.peek().clone();
            let TokenKind::Lifetime(name) = token.kind else {
                return self.error("expected a lifetime parameter after `for<`");
            };
            self.bump();
            lifetimes.push(format!("'{name}"));
            if self.eat(&TokenKind::Comma) {
                if self.eat_gt() {
                    break;
                }
                continue;
            }
            if self.eat_gt() {
                break;
            }
            return self.error("expected `,` or `>` in higher-ranked lifetime list");
        }
        Ok(lifetimes)
    }

    fn parse_where_clause(&mut self) -> Result<Vec<WherePredicate>, ParseError> {
        if !self.eat(&TokenKind::Where) {
            return Ok(Vec::new());
        }

        let mut predicates = Vec::new();
        loop {
            if self.at(&TokenKind::LBrace) || self.at(&TokenKind::Semicolon) {
                break;
            }
            let for_lifetimes = if self.at(&TokenKind::For) {
                self.parse_for_lifetimes()?
            } else {
                Vec::new()
            };
            let ty = self.parse_type()?;
            self.expect(&TokenKind::Colon)?;
            let mut bounds = Vec::new();
            loop {
                bounds.push(self.parse_path(true)?);
                if !self.eat(&TokenKind::Plus) {
                    break;
                }
            }
            predicates.push(WherePredicate {
                for_lifetimes,
                span: ty.span(),
                ty,
                bounds,
            });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        Ok(predicates)
    }

    fn parse_fn(
        &mut self,
        attrs: Vec<Attribute>,
        vis: Visibility,
        is_async: bool,
        is_unsafe: bool,
    ) -> Result<FnDef, ParseError> {
        let start = self.expect(&TokenKind::Fn)?.span.start;
        let abi = attrs
            .iter()
            .find(|attribute| attribute.name == "ffi")
            .and_then(|attribute| attribute.args.first().cloned());
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;

        self.expect(&TokenKind::LParen)?;
        let mut params = Vec::new();
        let mut variadic = false;
        if !self.at(&TokenKind::RParen) {
            loop {
                if (self.at(&TokenKind::DotDot) && self.token_at(1).kind == TokenKind::Dot)
                    || (self.at(&TokenKind::Dot)
                        && self.token_at(1).kind == TokenKind::Dot
                        && self.token_at(2).kind == TokenKind::Dot)
                {
                    let dots = if self.at(&TokenKind::DotDot) { 2 } else { 3 };
                    for _ in 0..dots {
                        self.bump();
                    }
                    variadic = true;
                    break;
                }
                params.push(self.parse_param()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RParen)?;

        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };

        let mut effects = Vec::new();
        if self.at(&TokenKind::Bang) && self.token_at(1).kind == TokenKind::LBrace {
            self.bump();
            self.bump();
            if !self.at(&TokenKind::RBrace) {
                loop {
                    effects.push(self.parse_path(true)?);
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::RBrace)?;
        }

        let where_clause = self.parse_where_clause()?;

        let mut contract = Contract::default();
        loop {
            let target = if self.at_contract_keyword("requires") {
                self.bump();
                &mut contract.requires
            } else if self.at_contract_keyword("ensures") {
                self.bump();
                &mut contract.ensures
            } else {
                break;
            };
            // The function body starts with `{`; never treat it as a struct
            // literal continuing the contract expression.
            self.no_struct_init += 1;
            let expr = self.parse_expr();
            self.no_struct_init -= 1;
            target.push(expr?);
        }

        let (body, end) = if self.at(&TokenKind::LBrace) {
            let block = self.parse_block()?;
            let end = block.span.end;
            (Some(block), end)
        } else {
            let semicolon = self.expect(&TokenKind::Semicolon)?;
            (None, semicolon.span.end)
        };

        Ok(FnDef {
            name,
            vis,
            is_async,
            abi,
            is_unsafe,
            generics,
            params,
            variadic,
            ret,
            effects,
            where_clause,
            contract,
            body,
            attrs,
            span: Span::new(start, end),
        })
    }

    fn parse_param(&mut self) -> Result<Param, ParseError> {
        let start = self.peek().span.start;

        if self.at(&TokenKind::SelfValue) {
            let token = self.bump();
            return Ok(Param {
                name: Ident::new("self", token.span),
                ty: Type::Infer(token.span),
                is_self: true,
                is_mut: false,
                span: token.span,
            });
        }

        if self.at(&TokenKind::Amp) {
            let amp = self.bump();
            let lifetime = match self.peek_kind().clone() {
                TokenKind::Lifetime(name) => {
                    self.bump();
                    Some(format!("'{name}"))
                }
                _ => None,
            };
            let mutable = self.eat(&TokenKind::Mut);
            if self.at(&TokenKind::SelfValue) {
                let token = self.bump();
                let span = Span::new(amp.span.start, token.span.end);
                return Ok(Param {
                    name: Ident::new("self", token.span),
                    ty: Type::Ref {
                        lifetime,
                        mutable,
                        inner: Box::new(Type::Infer(token.span)),
                        span,
                    },
                    is_self: true,
                    is_mut: mutable,
                    span,
                });
            }
            return self.error("expected `self` after `&` in parameter list");
        }

        let is_mut = self.eat(&TokenKind::Mut);
        let name = self.expect_ident()?;
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        Ok(Param {
            name,
            span: Span::new(start, ty.span().end),
            ty,
            is_self: false,
            is_mut,
        })
    }

    fn parse_trait(
        &mut self,
        attrs: Vec<Attribute>,
        vis: Visibility,
    ) -> Result<TraitDef, ParseError> {
        let start = self.expect(&TokenKind::Trait)?.span.start;
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;

        let mut supertraits = Vec::new();
        if self.eat(&TokenKind::Colon) {
            loop {
                supertraits.push(self.parse_path(true)?);
                if !self.eat(&TokenKind::Plus) {
                    break;
                }
            }
        }

        self.expect(&TokenKind::LBrace)?;
        let mut assoc_types = Vec::new();
        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let item_attrs = self.parse_attributes()?;
            let _ = self.parse_visibility()?;
            if self.at(&TokenKind::Type) {
                let start = self.bump().span.start;
                let name = self.expect_ident()?;
                let generics = self.parse_generics()?;
                let end = self.expect(&TokenKind::Semicolon)?.span.end;
                assoc_types.push(AssocTypeDecl {
                    name,
                    generics,
                    span: Span::new(start, end),
                });
                continue;
            }
            let is_async = self.eat(&TokenKind::Async);
            let is_unsafe = self.eat(&TokenKind::Unsafe);
            methods.push(self.parse_fn(item_attrs, Visibility::Public, is_async, is_unsafe)?);
        }
        let close = self.expect(&TokenKind::RBrace)?;
        let end = close.span.end;

        Ok(TraitDef {
            name,
            vis,
            generics,
            supertraits,
            assoc_types,
            methods,
            attrs,
            span: Span::new(start, end),
        })
    }

    fn parse_effect(
        &mut self,
        attrs: Vec<Attribute>,
        vis: Visibility,
    ) -> Result<EffectDef, ParseError> {
        let start = self.expect(&TokenKind::Effect)?.span.start;
        let name = self.expect_ident()?;
        self.expect(&TokenKind::LBrace)?;

        let mut methods = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let item_attrs = self.parse_attributes()?;
            let _ = self.parse_visibility()?;
            let is_async = self.eat(&TokenKind::Async);
            let is_unsafe = self.eat(&TokenKind::Unsafe);
            methods.push(self.parse_fn(item_attrs, Visibility::Public, is_async, is_unsafe)?);
        }
        let close = self.expect(&TokenKind::RBrace)?;
        let end = close.span.end;

        Ok(EffectDef {
            name,
            vis,
            methods,
            attrs,
            span: Span::new(start, end),
        })
    }

    fn parse_impl(&mut self, attrs: Vec<Attribute>) -> Result<ImplBlock, ParseError> {
        let start = self.expect(&TokenKind::Impl)?.span.start;
        let generics = self.parse_generics()?;
        let first = self.parse_type()?;

        let (trait_path, self_ty) = if self.eat(&TokenKind::For) {
            let trait_path = match first {
                Type::Path(path) => path,
                other => {
                    return Err(ParseError::new(
                        "expected a trait path before `for`",
                        other.span(),
                    ));
                }
            };
            (Some(trait_path), self.parse_type()?)
        } else {
            (None, first)
        };

        self.expect(&TokenKind::LBrace)?;
        let mut items = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let item_attrs = self.parse_attributes()?;
            let item_vis = self.parse_visibility()?;
            let is_async = self.eat(&TokenKind::Async);
            let is_unsafe = self.eat(&TokenKind::Unsafe);
            items.push(self.parse_item_after_modifiers(item_attrs, item_vis, is_async, is_unsafe)?);
        }
        let end = self.expect(&TokenKind::RBrace)?.span.end;

        Ok(ImplBlock {
            generics,
            trait_path,
            self_ty,
            items,
            attrs,
            span: Span::new(start, end),
        })
    }

    fn parse_const(&mut self, vis: Visibility) -> Result<ConstDef, ParseError> {
        let start = self.expect(&TokenKind::Const)?.span.start;
        let name = self.expect_ident()?;
        self.expect(&TokenKind::Colon)?;
        let ty = self.parse_type()?;
        self.expect(&TokenKind::Eq)?;
        let value = self.parse_expr()?;
        let end = self.expect(&TokenKind::Semicolon)?.span.end;

        Ok(ConstDef {
            name,
            vis,
            ty,
            value,
            span: Span::new(start, end),
        })
    }

    fn parse_type_alias(&mut self, vis: Visibility) -> Result<TypeAlias, ParseError> {
        let start = self.expect(&TokenKind::Type)?.span.start;
        let name = self.expect_ident()?;
        let generics = self.parse_generics()?;
        self.expect(&TokenKind::Eq)?;
        let ty = self.parse_type()?;
        let end = self.expect(&TokenKind::Semicolon)?.span.end;

        Ok(TypeAlias {
            name,
            vis,
            generics,
            ty,
            span: Span::new(start, end),
        })
    }

    // ---------------------------------------------------------------------
    // Types
    // ---------------------------------------------------------------------

    fn parse_type(&mut self) -> Result<Type, ParseError> {
        match self.peek_kind() {
            TokenKind::Amp => {
                let amp = self.bump();
                let lifetime = match self.peek_kind().clone() {
                    TokenKind::Lifetime(name) => {
                        self.bump();
                        Some(format!("'{name}"))
                    }
                    _ => None,
                };
                let mutable = self.eat(&TokenKind::Mut);
                let inner = self.parse_type()?;
                let span = Span::new(amp.span.start, inner.span().end);
                Ok(Type::Ref {
                    lifetime,
                    mutable,
                    inner: Box::new(inner),
                    span,
                })
            }
            TokenKind::AmpAmp => {
                let amp = self.bump();
                let mutable = self.eat(&TokenKind::Mut);
                let inner = self.parse_type()?;
                let inner_span = inner.span();
                let inner_ref = Type::Ref {
                    lifetime: None,
                    mutable,
                    inner: Box::new(inner),
                    span: Span::new(amp.span.end, inner_span.end),
                };
                Ok(Type::Ref {
                    lifetime: None,
                    mutable: false,
                    inner: Box::new(inner_ref),
                    span: Span::new(amp.span.start, inner_span.end),
                })
            }
            TokenKind::Star => {
                let star = self.bump();
                let mutable = if self.eat(&TokenKind::Mut) {
                    true
                } else if self.eat(&TokenKind::Const) {
                    false
                } else {
                    return self.error("expected `const` or `mut` after `*`");
                };
                let inner = self.parse_type()?;
                let span = Span::new(star.span.start, inner.span().end);
                Ok(Type::Pointer {
                    mutable,
                    inner: Box::new(inner),
                    span,
                })
            }
            TokenKind::LParen => {
                let open = self.bump();
                if self.at(&TokenKind::RParen) {
                    let close = self.bump();
                    return Ok(Type::Unit(Span::new(open.span.start, close.span.end)));
                }
                let mut types = Vec::new();
                let mut had_comma = false;
                loop {
                    types.push(self.parse_type()?);
                    if self.eat(&TokenKind::Comma) {
                        had_comma = true;
                        if self.at(&TokenKind::RParen) {
                            break;
                        }
                    } else {
                        break;
                    }
                }
                let close = self.expect(&TokenKind::RParen)?;
                let span = Span::new(open.span.start, close.span.end);
                if types.len() == 1 && !had_comma {
                    Ok(types.remove(0))
                } else {
                    Ok(Type::Tuple(types, span))
                }
            }
            TokenKind::For => {
                let start = self.peek().span.start;
                let for_lifetimes = self.parse_for_lifetimes()?;
                let ty = self.parse_type()?;
                match ty {
                    Type::Fn {
                        for_lifetimes: inner,
                        params,
                        ret,
                        span,
                    } => {
                        if !inner.is_empty() {
                            return self.error("nested `for<...>` binders are not supported");
                        }
                        Ok(Type::Fn {
                            for_lifetimes,
                            params,
                            ret,
                            span: Span::new(start, span.end),
                        })
                    }
                    _ => self
                        .error("`for<...>` binders are only supported on function pointer types"),
                }
            }
            TokenKind::Fn => {
                let start = self.bump().span.start;
                self.expect(&TokenKind::LParen)?;
                let mut params = Vec::new();
                if !self.at(&TokenKind::RParen) {
                    loop {
                        params.push(self.parse_type()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                self.expect(&TokenKind::RParen)?;
                let ret = if self.eat(&TokenKind::Arrow) {
                    Some(Box::new(self.parse_type()?))
                } else {
                    None
                };
                let end = ret
                    .as_ref()
                    .map(|ty| ty.span().end)
                    .unwrap_or_else(|| self.peek().span.start);
                Ok(Type::Fn {
                    for_lifetimes: Vec::new(),
                    params,
                    ret,
                    span: Span::new(start, end),
                })
            }
            TokenKind::LBracket => {
                let start = self.bump().span.start;
                let element = self.parse_type()?;
                if self.eat(&TokenKind::Semicolon) {
                    let len = self.parse_expr()?;
                    let close = self.expect(&TokenKind::RBracket)?;
                    Ok(Type::Array {
                        element: Box::new(element),
                        len: Some(Box::new(len)),
                        span: Span::new(start, close.span.end),
                    })
                } else {
                    let close = self.expect(&TokenKind::RBracket)?;
                    Ok(Type::Slice(
                        Box::new(element),
                        Span::new(start, close.span.end),
                    ))
                }
            }
            TokenKind::Bang => {
                let token = self.bump();
                Ok(Type::Never(token.span))
            }
            TokenKind::Dyn => {
                let start = self.bump().span.start;
                let mut bounds = Vec::new();
                loop {
                    let path = self.parse_path(false)?;
                    let mut bindings = Vec::new();
                    let mut end = path.span.end;
                    if self.eat(&TokenKind::Lt) {
                        loop {
                            let name = self.expect_ident()?;
                            let mut args = Vec::new();
                            if self.eat(&TokenKind::Lt) {
                                loop {
                                    args.push(self.parse_type()?);
                                    if self.eat(&TokenKind::Comma) {
                                        continue;
                                    }
                                    self.expect(&TokenKind::Gt)?;
                                    break;
                                }
                            }
                            self.expect(&TokenKind::Eq)?;
                            let ty = self.parse_type()?;
                            end = ty.span().end;
                            bindings.push(AssocBinding {
                                name,
                                args,
                                ty,
                                span: Span::new(start, end),
                            });
                            if self.eat(&TokenKind::Comma) {
                                continue;
                            }
                            self.expect(&TokenKind::Gt)?;
                            break;
                        }
                    }
                    bounds.push(DynBound {
                        path,
                        bindings,
                        span: Span::new(start, end),
                    });
                    if !self.eat(&TokenKind::Plus) {
                        break;
                    }
                }
                let end = bounds.last().map(|bound| bound.span.end).unwrap_or(start);
                Ok(Type::Dyn {
                    bounds,
                    span: Span::new(start, end),
                })
            }
            TokenKind::Ident(name) if name == "_" => {
                let token = self.bump();
                Ok(Type::Infer(token.span))
            }
            TokenKind::Ident(_)
            | TokenKind::SelfType
            | TokenKind::SelfValue
            | TokenKind::Crate
            | TokenKind::Super => Ok(Type::Path(self.parse_path(true)?)),
            other => Err(ParseError::new(
                format!("expected a type, found {}", other.describe()),
                self.peek().span,
            )),
        }
    }

    // ---------------------------------------------------------------------
    // Expressions
    // ---------------------------------------------------------------------

    pub fn parse_expr(&mut self) -> Result<Expr, ParseError> {
        self.parse_assignment()
    }

    fn parse_assignment(&mut self) -> Result<Expr, ParseError> {
        let target = self.parse_binary(0)?;
        if self.at(&TokenKind::DotDot) || self.at(&TokenKind::DotDotEq) {
            let inclusive = self.eat(&TokenKind::DotDotEq);
            if !inclusive {
                self.expect(&TokenKind::DotDot)?;
            }
            let end = self.parse_binary(0)?;
            let span = target.span().merge(end.span());
            return Ok(Expr::Range {
                start: Some(Box::new(target)),
                end: Some(Box::new(end)),
                inclusive,
                span,
            });
        }
        if self.eat(&TokenKind::Eq) {
            let value = self.parse_assignment()?;
            let span = target.span().merge(value.span());
            Ok(Expr::Assign {
                target: Box::new(target),
                value: Box::new(value),
                span,
            })
        } else {
            Ok(target)
        }
    }

    fn parse_binary(&mut self, min_precedence: u8) -> Result<Expr, ParseError> {
        let mut lhs = self.parse_unary()?;
        loop {
            let op = match self.peek_kind() {
                TokenKind::Plus => BinOp::Add,
                TokenKind::Minus => BinOp::Sub,
                TokenKind::Star => BinOp::Mul,
                TokenKind::Slash => BinOp::Div,
                TokenKind::Percent => BinOp::Rem,
                TokenKind::EqEq => BinOp::Eq,
                TokenKind::Ne => BinOp::Ne,
                TokenKind::Lt => BinOp::Lt,
                TokenKind::Le => BinOp::Le,
                TokenKind::Gt => BinOp::Gt,
                TokenKind::Ge => BinOp::Ge,
                TokenKind::AmpAmp => BinOp::And,
                TokenKind::PipePipe => BinOp::Or,
                TokenKind::Amp => BinOp::BitAnd,
                TokenKind::Pipe => BinOp::BitOr,
                TokenKind::Caret => BinOp::BitXor,
                TokenKind::Shl => BinOp::Shl,
                TokenKind::Shr => BinOp::Shr,
                _ => break,
            };
            let precedence = op.precedence();
            if precedence < min_precedence {
                break;
            }
            self.bump();
            let rhs = self.parse_binary(precedence + 1)?;
            let span = lhs.span().merge(rhs.span());
            lhs = Expr::Binary {
                op,
                lhs: Box::new(lhs),
                rhs: Box::new(rhs),
                span,
            };
        }
        Ok(lhs)
    }

    fn parse_unary(&mut self) -> Result<Expr, ParseError> {
        if self.at(&TokenKind::AmpAmp) {
            let token = self.bump();
            let operand = self.parse_unary()?;
            let span = token.span.merge(operand.span());
            let inner = Expr::Unary {
                op: UnOp::Ref,
                expr: Box::new(operand),
                span,
            };
            return Ok(Expr::Unary {
                op: UnOp::Ref,
                expr: Box::new(inner),
                span,
            });
        }
        let op = match self.peek_kind() {
            TokenKind::Minus => Some(UnOp::Neg),
            TokenKind::Bang => Some(UnOp::Not),
            TokenKind::Star => Some(UnOp::Deref),
            TokenKind::Amp => {
                if self.token_at(1).kind == TokenKind::Mut {
                    self.bump();
                    self.bump();
                    let expr = self.parse_unary()?;
                    let span = expr.span();
                    return Ok(Expr::Unary {
                        op: UnOp::RefMut,
                        expr: Box::new(expr),
                        span,
                    });
                }
                Some(UnOp::Ref)
            }
            _ => None,
        };

        if let Some(op) = op {
            let start = self.bump().span.start;
            let expr = self.parse_unary()?;
            let span = Span::new(start, expr.span().end);
            Ok(Expr::Unary {
                op,
                expr: Box::new(expr),
                span,
            })
        } else {
            self.parse_postfix()
        }
    }

    fn parse_postfix(&mut self) -> Result<Expr, ParseError> {
        let mut expr = self.parse_primary()?;
        loop {
            if self.eat(&TokenKind::Dot) {
                if self.eat(&TokenKind::Await) {
                    let span = Span::new(expr.span().start, self.previous_end());
                    expr = Expr::Await {
                        expr: Box::new(expr),
                        span,
                    };
                } else {
                    match self.peek_kind().clone() {
                        TokenKind::Int(raw) => {
                            let token = self.bump();
                            let field = Ident::new(raw, token.span);
                            let span = expr.span().merge(field.span);
                            expr = Expr::Field {
                                base: Box::new(expr),
                                field,
                                span,
                            };
                        }
                        // `tuple.0.1` lexes the second selector as one float
                        // token (`0.1`). Split it back into field selectors so
                        // nested tuple access has a canonical source spelling.
                        TokenKind::Float(raw) => {
                            let token = self.bump();
                            if raw.is_empty()
                                || raw.split('.').any(|segment| {
                                    segment.is_empty()
                                        || !segment.chars().all(|ch| ch.is_ascii_digit())
                                })
                            {
                                return Err(ParseError::new(
                                    format!("invalid tuple field selector `{raw}`"),
                                    token.span,
                                ));
                            }
                            for segment in raw.split('.') {
                                let field = Ident::new(segment.to_string(), token.span);
                                let span = expr.span().merge(field.span);
                                expr = Expr::Field {
                                    base: Box::new(expr),
                                    field,
                                    span,
                                };
                            }
                        }
                        _ => {
                            let field = self.expect_ident()?;
                            let span = expr.span().merge(field.span);
                            expr = Expr::Field {
                                base: Box::new(expr),
                                field,
                                span,
                            };
                        }
                    }
                }
            } else if self.at(&TokenKind::LParen) {
                let args = self.parse_call_args()?;
                let span = Span::new(expr.span().start, self.previous_end());
                if let Expr::Path(path) = &expr {
                    if path.segments.len() == 1
                        && path.segments[0].name == "future_task"
                        && args.len() == 1
                    {
                        let future = args.into_iter().next().expect("checked length");
                        let awaited = Expr::Await {
                            expr: Box::new(future),
                            span,
                        };
                        let block = Block {
                            stmts: vec![Stmt::Expr {
                                expr: awaited,
                                semicolon: false,
                            }],
                            span,
                        };
                        let async_block = Expr::AsyncBlock { block, span };
                        let spawned = self.call_expr("spawn", vec![async_block], span);
                        expr = self.call_expr("join_handle", vec![spawned], span);
                        continue;
                    }
                }
                expr = Expr::Call {
                    callee: Box::new(expr),
                    args,
                    span,
                };
            } else if self.eat(&TokenKind::LBracket) {
                let index = self.parse_expr()?;
                let close = self.expect(&TokenKind::RBracket)?;
                let span = Span::new(expr.span().start, close.span.end);
                expr = Expr::Index {
                    base: Box::new(expr),
                    index: Box::new(index),
                    span,
                };
            } else if self.eat(&TokenKind::Question) {
                let span = Span::new(expr.span().start, self.previous_end());
                expr = Expr::Try {
                    expr: Box::new(expr),
                    span,
                };
            } else if self.eat(&TokenKind::As) {
                let ty = self.parse_type()?;
                let span = Span::new(expr.span().start, ty.span().end);
                expr = Expr::Cast {
                    expr: Box::new(expr),
                    ty,
                    span,
                };
            } else {
                break;
            }
        }
        Ok(expr)
    }

    fn parse_call_args(&mut self) -> Result<Vec<Expr>, ParseError> {
        self.expect(&TokenKind::LParen)?;
        let mut args = Vec::new();
        if !self.at(&TokenKind::RParen) {
            loop {
                args.push(self.parse_expr()?);
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
            }
        }
        self.expect(&TokenKind::RParen)?;
        Ok(args)
    }

    fn looks_like_struct_init(&self) -> bool {
        if self.no_struct_init > 0 || !self.at(&TokenKind::LBrace) {
            return false;
        }
        matches!(
            (&self.token_at(1).kind, &self.token_at(2).kind),
            (TokenKind::RBrace, _)
                | (TokenKind::Ident(_), TokenKind::Colon)
                | (TokenKind::Ident(_), TokenKind::Comma)
                | (TokenKind::Ident(_), TokenKind::RBrace)
        )
    }

    fn parse_variadic_combinator(&mut self, name: &str, start: usize) -> Result<Expr, ParseError> {
        self.expect(&TokenKind::LParen)?;
        let mut args = Vec::new();
        let mut branches: Vec<(Expr, Option<Ident>, Expr)> = Vec::new();
        let mut branch_out: Option<Expr> = None;
        if !self.at(&TokenKind::RParen) {
            loop {
                let value = self.parse_expr()?;
                if name == "select" && self.eat(&TokenKind::FatArrow) {
                    let binding = if self.eat(&TokenKind::Pipe) {
                        let ident = self.expect_ident()?;
                        self.expect(&TokenKind::Pipe)?;
                        Some(ident)
                    } else {
                        None
                    };
                    let body = self.parse_expr()?;
                    branches.push((value, binding, body));
                } else if !branches.is_empty() {
                    if matches!(
                        value,
                        Expr::Unary {
                            op: UnOp::RefMut,
                            ..
                        }
                    ) && branch_out.is_none()
                    {
                        branch_out = Some(value);
                    } else {
                        return Err(ParseError::new(
                            "`select!` cannot mix branch bodies with plain task arguments",
                            value.span(),
                        ));
                    }
                } else {
                    args.push(value);
                }
                if !self.eat(&TokenKind::Comma) {
                    break;
                }
                if self.at(&TokenKind::RParen) {
                    break;
                }
            }
        }
        let close = self.expect(&TokenKind::RParen)?;
        let span = Span::new(start, close.span.end);
        if args.is_empty() && branches.is_empty() {
            return Err(ParseError::new(
                format!("`{name}!` requires at least one argument"),
                span,
            ));
        }
        if !branches.is_empty() {
            return self.expand_select_branches(branches, branch_out, span);
        }
        if name == "join" {
            let items = args
                .into_iter()
                .map(|arg| {
                    let call = self.call_expr("join_task", vec![arg], span);
                    Expr::Await {
                        expr: Box::new(call),
                        span,
                    }
                })
                .collect();
            return Ok(Expr::Array { items, span });
        }
        if name == "timeout" {
            if args.len() != 3 {
                return Err(ParseError::new(
                    "`timeout!` expects an async call, milliseconds, and a &mut output slot",
                    span,
                ));
            }
            let mut args = args.into_iter();
            let call = args.next().unwrap();
            let millis = args.next().unwrap();
            let out = args.next().unwrap();
            let task_name = Ident::new("__saq_timeout_task", span);
            let spawn_call = self.call_expr("spawn", vec![call], span);
            let handle_call = self.call_expr("join_handle", vec![spawn_call], span);
            let mut stmts = vec![Stmt::Let(LetStmt {
                mutable: false,
                name: task_name.clone(),
                ty: None,
                init: Some(handle_call),
                span,
            })];
            let task_expr = Expr::Path(Path {
                segments: vec![task_name],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            });
            let timeout_call = self.call_expr("timeout_into", vec![task_expr, millis, out], span);
            stmts.push(Stmt::Expr {
                expr: Expr::Await {
                    expr: Box::new(timeout_call),
                    span,
                },
                semicolon: false,
            });
            return Ok(Expr::Block(Block { stmts, span }));
        }
        if name == "select"
            && args.last().is_some_and(|arg| {
                matches!(
                    arg,
                    Expr::Unary {
                        op: UnOp::RefMut,
                        ..
                    }
                )
            })
        {
            if args.len() < 2 {
                return Err(ParseError::new(
                    "`select!` with an output slot requires at least one task handle",
                    span,
                ));
            }
            let out = args.pop().unwrap();
            let set_name = Ident::new("__saq_select_set", span);
            let set_expr = || {
                Expr::Path(Path {
                    segments: vec![set_name.clone()],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })
            };
            let set_init = self.call_expr("join_set_for", vec![out.clone()], span);
            let mut stmts = vec![Stmt::Let(LetStmt {
                mutable: false,
                name: set_name.clone(),
                ty: None,
                init: Some(set_init),
                span,
            })];
            for arg in args {
                let call = self.call_expr("join_set_push", vec![set_expr(), arg], span);
                stmts.push(Stmt::Expr {
                    expr: call,
                    semicolon: true,
                });
            }
            let select_call = self.call_expr("join_set_select_first", vec![set_expr(), out], span);
            stmts.push(Stmt::Expr {
                expr: Expr::Await {
                    expr: Box::new(select_call),
                    span,
                },
                semicolon: false,
            });
            return Ok(Expr::Block(Block { stmts, span }));
        }
        let set_name = Ident::new("__saq_select_set", span);
        let set_expr = || {
            Expr::Path(Path {
                segments: vec![set_name.clone()],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })
        };
        let set_init = self.call_expr("join_set_i32", Vec::new(), span);
        let mut stmts = vec![Stmt::Let(LetStmt {
            mutable: false,
            name: set_name.clone(),
            ty: None,
            init: Some(set_init),
            span,
        })];
        for arg in args {
            let call = self.call_expr("join_set_push_i32", vec![set_expr(), arg], span);
            stmts.push(Stmt::Expr {
                expr: call,
                semicolon: true,
            });
        }
        let select_call = self.call_expr("join_set_select", vec![set_expr()], span);
        stmts.push(Stmt::Expr {
            expr: Expr::Await {
                expr: Box::new(select_call),
                span,
            },
            semicolon: false,
        });
        Ok(Expr::Block(Block { stmts, span }))
    }

    fn expand_select_branches(
        &self,
        branches: Vec<(Expr, Option<Ident>, Expr)>,
        out_slot: Option<Expr>,
        span: Span,
    ) -> Result<Expr, ParseError> {
        if branches.iter().any(|(_, binding, _)| binding.is_some()) && out_slot.is_none() {
            return Err(ParseError::new(
                "`select!` branch bindings require a trailing `&mut out` slot",
                span,
            ));
        }
        let generic = out_slot.is_some();
        let set_name = Ident::new("__saq_select_set", span);
        let index_name = Ident::new("__saq_select_index", span);
        let set_expr = || {
            Expr::Path(Path {
                segments: vec![set_name.clone()],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })
        };
        let index_expr = || {
            Expr::Path(Path {
                segments: vec![index_name.clone()],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })
        };
        let mut stmts = vec![Stmt::Let(LetStmt {
            mutable: false,
            name: set_name.clone(),
            ty: None,
            init: Some(if let Some(out) = &out_slot {
                self.call_expr("join_set_for", vec![out.clone()], span)
            } else {
                self.call_expr("join_set_i32", Vec::new(), span)
            }),
            span,
        })];
        for (handle, _, _) in &branches {
            let push = self.call_expr(
                if generic {
                    "join_set_push"
                } else {
                    "join_set_push_i32"
                },
                vec![set_expr(), handle.clone()],
                span,
            );
            stmts.push(Stmt::Expr {
                expr: push,
                semicolon: true,
            });
        }
        stmts.push(Stmt::Let(LetStmt {
            mutable: true,
            name: index_name.clone(),
            ty: None,
            init: Some(Expr::Unary {
                op: UnOp::Neg,
                expr: Box::new(Expr::Literal(Literal {
                    kind: LiteralKind::Int("1".to_string()),
                    span,
                })),
                span,
            }),
            span,
        }));
        let select_call = if let Some(out) = &out_slot {
            self.call_expr(
                "join_set_select_index_value",
                vec![
                    set_expr(),
                    out.clone(),
                    Expr::Unary {
                        op: UnOp::RefMut,
                        expr: Box::new(index_expr()),
                        span,
                    },
                ],
                span,
            )
        } else {
            let value_name = Ident::new("__saq_select_value", span);
            let value_expr = Expr::Path(Path {
                segments: vec![value_name.clone()],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            });
            stmts.insert(
                1,
                Stmt::Let(LetStmt {
                    mutable: true,
                    name: value_name,
                    ty: None,
                    init: Some(Expr::Literal(Literal {
                        kind: LiteralKind::Int("0".to_string()),
                        span,
                    })),
                    span,
                }),
            );
            self.call_expr(
                "join_set_select_index_into",
                vec![
                    set_expr(),
                    Expr::Unary {
                        op: UnOp::RefMut,
                        expr: Box::new(value_expr),
                        span,
                    },
                    Expr::Unary {
                        op: UnOp::RefMut,
                        expr: Box::new(index_expr()),
                        span,
                    },
                ],
                span,
            )
        };
        stmts.push(Stmt::Expr {
            expr: Expr::Await {
                expr: Box::new(select_call),
                span,
            },
            semicolon: true,
        });
        let out_base = match &out_slot {
            Some(Expr::Unary {
                op: UnOp::RefMut,
                expr,
                ..
            }) => Some(expr.as_ref().clone()),
            Some(_) => {
                return Err(ParseError::new(
                    "`select!` branch out slot must be `&mut variable`",
                    span,
                ))
            }
            None => None,
        };
        let mut next: Option<Box<Expr>> = None;
        for (index, (_, binding, body)) in branches.into_iter().enumerate().rev() {
            let cond = Expr::Binary {
                op: BinOp::Eq,
                lhs: Box::new(index_expr()),
                rhs: Box::new(Expr::Literal(Literal {
                    kind: LiteralKind::Int((index as i64).to_string()),
                    span,
                })),
                span,
            };
            let mut body_stmts = Vec::new();
            if let Some(binding) = binding {
                body_stmts.push(Stmt::Let(LetStmt {
                    mutable: false,
                    name: binding,
                    ty: None,
                    init: Some(out_base.clone().expect("binding requires out slot")),
                    span,
                }));
            }
            body_stmts.push(Stmt::Expr {
                expr: body,
                semicolon: false,
            });
            let then_branch = Block {
                stmts: body_stmts,
                span,
            };
            next = Some(Box::new(Expr::If {
                cond: Box::new(cond),
                then_branch,
                else_branch: next,
                span,
            }));
        }
        stmts.push(Stmt::Expr {
            expr: *next.expect("select branches are non-empty"),
            semicolon: false,
        });
        Ok(Expr::Block(Block { stmts, span }))
    }

    fn call_expr(&self, name: &str, args: Vec<Expr>, span: Span) -> Expr {
        Expr::Call {
            callee: Box::new(Expr::Path(Path {
                segments: vec![Ident::new(name, span)],
                args: Vec::new(),
                lifetime_args: Vec::new(),
                span,
            })),
            args,
            span,
        }
    }

    fn parse_closure(&mut self) -> Result<Expr, ParseError> {
        let start_token = self.bump();
        let start = start_token.span.start;
        let empty_params = matches!(start_token.kind, TokenKind::PipePipe);
        let mut params = Vec::new();
        if !empty_params {
            if !self.at(&TokenKind::Pipe) {
                loop {
                    let name = self.expect_ident()?;
                    let ty = if self.eat(&TokenKind::Colon) {
                        Some(self.parse_type()?)
                    } else {
                        None
                    };
                    params.push(ClosureParam { name, ty });
                    if !self.eat(&TokenKind::Comma) {
                        break;
                    }
                }
            }
            self.expect(&TokenKind::Pipe)?;
        }
        let ret = if self.eat(&TokenKind::Arrow) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let body = if self.at(&TokenKind::LBrace) {
            let block = self.parse_block()?;
            Expr::Block(block)
        } else {
            self.parse_expr()?
        };
        let end = body.span().end;
        Ok(Expr::Closure {
            params,
            ret,
            body: Box::new(body),
            span: Span::new(start, end),
        })
    }

    fn parse_primary(&mut self) -> Result<Expr, ParseError> {
        match self.peek_kind().clone() {
            TokenKind::Int(_) => {
                let token = self.bump();
                let TokenKind::Int(value) = token.kind else {
                    unreachable!()
                };
                Ok(Expr::Literal(Literal {
                    kind: LiteralKind::Int(value),
                    span: token.span,
                }))
            }
            TokenKind::Float(_) => {
                let token = self.bump();
                let TokenKind::Float(value) = token.kind else {
                    unreachable!()
                };
                Ok(Expr::Literal(Literal {
                    kind: LiteralKind::Float(value),
                    span: token.span,
                }))
            }
            TokenKind::Str(_) => {
                let token = self.bump();
                let TokenKind::Str(value) = token.kind else {
                    unreachable!()
                };
                Ok(Expr::Literal(Literal {
                    kind: LiteralKind::String(value),
                    span: token.span,
                }))
            }
            TokenKind::Char(value) => {
                let token = self.bump();
                Ok(Expr::Literal(Literal {
                    kind: LiteralKind::Char(value),
                    span: token.span,
                }))
            }
            TokenKind::True | TokenKind::False => {
                let token = self.bump();
                let value = matches!(token.kind, TokenKind::True);
                Ok(Expr::Literal(Literal {
                    kind: LiteralKind::Bool(value),
                    span: token.span,
                }))
            }
            TokenKind::Ident(_)
            | TokenKind::SelfValue
            | TokenKind::SelfType
            | TokenKind::Crate
            | TokenKind::Super => {
                let path = self.parse_path(false)?;
                if path.segments.len() == 1 && self.at(&TokenKind::Bang) {
                    let name = path.segments[0].name.clone();
                    if name == "join" || name == "select" || name == "timeout" {
                        self.bump();
                        return self.parse_variadic_combinator(&name, path.span.start);
                    }
                }
                if self.looks_like_struct_init() {
                    self.parse_struct_init(path)
                } else {
                    Ok(Expr::Path(path))
                }
            }
            TokenKind::LParen => {
                let open = self.bump();
                if self.at(&TokenKind::RParen) {
                    let close = self.bump();
                    return Ok(Expr::Tuple(
                        Vec::new(),
                        Span::new(open.span.start, close.span.end),
                    ));
                }
                // Parentheses make a struct literal unambiguous even when the
                // surrounding `if`/`match`/`while` condition disables bare `{`.
                let saved = self.no_struct_init;
                self.no_struct_init = 0;
                let first = self.parse_expr();
                self.no_struct_init = saved;
                let first = first?;
                if self.eat(&TokenKind::Comma) {
                    let mut items = vec![first];
                    while !self.at(&TokenKind::RParen) {
                        items.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let close = self.expect(&TokenKind::RParen)?;
                    Ok(Expr::Tuple(
                        items,
                        Span::new(open.span.start, close.span.end),
                    ))
                } else {
                    let close = self.expect(&TokenKind::RParen)?;
                    Ok(Expr::Paren(
                        Box::new(first),
                        Span::new(open.span.start, close.span.end),
                    ))
                }
            }
            TokenKind::LBrace => Ok(Expr::Block(self.parse_block()?)),
            TokenKind::LBracket => {
                let open = self.bump();
                let mut items = Vec::new();
                if !self.at(&TokenKind::RBracket) {
                    loop {
                        items.push(self.parse_expr()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                }
                let close = self.expect(&TokenKind::RBracket)?;
                Ok(Expr::Array {
                    items,
                    span: Span::new(open.span.start, close.span.end),
                })
            }
            TokenKind::If => self.parse_if(),
            TokenKind::Match => self.parse_match(),
            TokenKind::While => self.parse_while(),
            TokenKind::Loop => self.parse_loop(),
            TokenKind::For => self.parse_for(),
            TokenKind::Handle => self.parse_handle(),
            TokenKind::Catch => self.parse_catch(),
            TokenKind::Unsafe if self.token_at(1).kind == TokenKind::LBrace => {
                let start = self.bump().span.start;
                let block = self.parse_block()?;
                let span = Span::new(start, block.span.end);
                Ok(Expr::UnsafeBlock { block, span })
            }
            TokenKind::Pipe | TokenKind::PipePipe => self.parse_closure(),
            TokenKind::Await => {
                let start = self.bump().span.start;
                let expr = self.parse_unary()?;
                let span = Span::new(start, expr.span().end);
                Ok(Expr::Await {
                    expr: Box::new(expr),
                    span,
                })
            }
            TokenKind::Scope => {
                let start = self.bump().span.start;
                let block = self.parse_block()?;
                let span = Span::new(start, block.span.end);
                Ok(Expr::Scope { block, span })
            }
            TokenKind::Process => {
                let start = self.bump().span.start;
                let block = self.parse_block()?;
                let span = Span::new(start, block.span.end);
                Ok(Expr::Process { block, span })
            }
            TokenKind::Async => {
                let start = self.bump().span.start;
                if self.eat(&TokenKind::Move) {
                    return self.error(
                        "`async move` capture modes are not supported; use `async { ... }`",
                    );
                }
                let block = self.parse_block()?;
                let span = Span::new(start, block.span.end);
                Ok(Expr::AsyncBlock { block, span })
            }
            TokenKind::Return => {
                let start = self.bump().span.start;
                if self.at(&TokenKind::Semicolon) || self.at(&TokenKind::RBrace) {
                    return Ok(Expr::Return(None, Span::new(start, start)));
                }
                let expr = self.parse_expr()?;
                let span = Span::new(start, expr.span().end);
                Ok(Expr::Return(Some(Box::new(expr)), span))
            }
            TokenKind::Break => {
                let start = self.bump().span.start;
                if self.at(&TokenKind::Semicolon) || self.at(&TokenKind::RBrace) {
                    return Ok(Expr::Break(None, Span::new(start, start)));
                }
                let expr = self.parse_expr()?;
                let span = Span::new(start, expr.span().end);
                Ok(Expr::Break(Some(Box::new(expr)), span))
            }
            TokenKind::Continue => {
                let token = self.bump();
                Ok(Expr::Continue(token.span))
            }
            other => Err(ParseError::new(
                format!("expected an expression, found {}", other.describe()),
                self.peek().span,
            )),
        }
    }

    fn parse_struct_init(&mut self, path: Path) -> Result<Expr, ParseError> {
        let start = path.span.start;
        self.expect(&TokenKind::LBrace)?;
        let mut fields = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let name = self.expect_ident()?;
            let value = if self.eat(&TokenKind::Colon) {
                self.parse_expr()?
            } else {
                let span = name.span;
                Expr::Path(Path {
                    segments: vec![name.clone()],
                    args: Vec::new(),
                    lifetime_args: Vec::new(),
                    span,
                })
            };
            let span = Span::new(name.span.start, value.span().end);
            fields.push(FieldInit { name, value, span });
            if !self.eat(&TokenKind::Comma) {
                break;
            }
        }
        let close = self.expect(&TokenKind::RBrace)?;
        Ok(Expr::StructInit {
            path,
            fields,
            span: Span::new(start, close.span.end),
        })
    }

    fn parse_if(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::If)?.span.start;
        self.no_struct_init += 1;
        let cond = self.parse_expr();
        self.no_struct_init -= 1;
        let cond = cond?;
        let then_branch = self.parse_block()?;

        let else_branch = if self.eat(&TokenKind::Else) {
            if self.at(&TokenKind::If) {
                Some(Box::new(self.parse_if()?))
            } else if self.at(&TokenKind::LBrace) {
                Some(Box::new(Expr::Block(self.parse_block()?)))
            } else {
                return self.error("expected `if` or a block after `else`");
            }
        } else {
            None
        };

        let end = else_branch
            .as_ref()
            .map(|expr| expr.span().end)
            .unwrap_or(then_branch.span.end);

        Ok(Expr::If {
            cond: Box::new(cond),
            then_branch,
            else_branch,
            span: Span::new(start, end),
        })
    }

    fn parse_while(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::While)?.span.start;
        self.no_struct_init += 1;
        let cond = self.parse_expr();
        self.no_struct_init -= 1;
        let cond = cond?;
        let body = self.parse_block()?;
        let end = body.span.end;
        Ok(Expr::While {
            cond: Box::new(cond),
            body,
            span: Span::new(start, end),
        })
    }

    fn parse_loop(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Loop)?.span.start;
        let body = self.parse_block()?;
        let end = body.span.end;
        Ok(Expr::Loop {
            body,
            span: Span::new(start, end),
        })
    }

    fn parse_for(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::For)?.span.start;
        let pattern = self.parse_pattern()?;
        self.expect(&TokenKind::In)?;
        self.no_struct_init += 1;
        let iter = self.parse_expr();
        self.no_struct_init -= 1;
        let iter = iter?;
        let body = self.parse_block()?;
        let end = body.span.end;
        Ok(Expr::For {
            pattern,
            iter: Box::new(iter),
            body,
            span: Span::new(start, end),
        })
    }

    fn parse_handle(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Handle)?.span.start;
        let effect = self.parse_path(false)?;
        self.expect(&TokenKind::With)?;
        let handler = self.parse_expr()?;
        let body = self.parse_block()?;
        let end = body.span.end;
        Ok(Expr::Handle {
            effect,
            handler: Box::new(handler),
            body,
            span: Span::new(start, end),
        })
    }

    fn parse_catch(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Catch)?.span.start;
        let body = self.parse_block()?;
        self.expect(&TokenKind::With)?;
        let param = self.expect_ident()?;
        let handler = self.parse_block()?;
        let end = handler.span.end;
        Ok(Expr::Catch {
            body,
            param,
            handler,
            span: Span::new(start, end),
        })
    }

    fn parse_match(&mut self) -> Result<Expr, ParseError> {
        let start = self.expect(&TokenKind::Match)?.span.start;
        self.no_struct_init += 1;
        let scrutinee = self.parse_expr();
        self.no_struct_init -= 1;
        let scrutinee = scrutinee?;
        self.expect(&TokenKind::LBrace)?;

        let mut arms = Vec::new();
        while !self.at(&TokenKind::RBrace) {
            let pattern = self.parse_pattern()?;
            let guard = if self.eat(&TokenKind::If) {
                Some(self.parse_expr()?)
            } else {
                None
            };
            self.expect(&TokenKind::FatArrow)?;
            let body = self.parse_expr()?;
            let span = pattern.span().merge(body.span());
            arms.push(MatchArm {
                pattern,
                guard,
                body,
                span,
            });
            if !self.eat(&TokenKind::Comma) && !self.at(&TokenKind::RBrace) {
                return self.error("expected `,` or `}` after match arm");
            }
        }
        let close = self.expect(&TokenKind::RBrace)?;

        Ok(Expr::Match {
            scrutinee: Box::new(scrutinee),
            arms,
            span: Span::new(start, close.span.end),
        })
    }

    fn parse_pattern(&mut self) -> Result<Pattern, ParseError> {
        let first = self.parse_pattern_primary()?;
        if !self.at(&TokenKind::Pipe) {
            return Ok(first);
        }
        let start = first.span().start;
        let mut alternatives = vec![first];
        while self.eat(&TokenKind::Pipe) {
            alternatives.push(self.parse_pattern_primary()?);
        }
        let end = alternatives
            .last()
            .map(|pattern| pattern.span().end)
            .unwrap_or(start);
        Ok(Pattern::Or(alternatives, Span::new(start, end)))
    }

    fn parse_pattern_primary(&mut self) -> Result<Pattern, ParseError> {
        match self.peek_kind() {
            TokenKind::Ident(name) if name == "_" => {
                let token = self.bump();
                Ok(Pattern::Wildcard(token.span))
            }
            TokenKind::Int(_)
            | TokenKind::Float(_)
            | TokenKind::Str(_)
            | TokenKind::Char(_)
            | TokenKind::True
            | TokenKind::False => {
                let expr = self.parse_primary()?;
                let Expr::Literal(literal) = expr else {
                    return self.error("expected a literal pattern");
                };
                Ok(Pattern::Literal(literal))
            }
            TokenKind::Mut => {
                let start = self.bump().span.start;
                let name = self.expect_ident()?;
                Ok(Pattern::Binding {
                    mutable: true,
                    span: Span::new(start, name.span.end),
                    name,
                    subpattern: None,
                })
            }
            TokenKind::LParen => {
                let open = self.bump();
                let mut patterns = Vec::new();
                let mut had_comma = false;
                if !self.at(&TokenKind::RParen) {
                    loop {
                        patterns.push(self.parse_pattern()?);
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                        had_comma = true;
                        if self.at(&TokenKind::RParen) {
                            break;
                        }
                    }
                }
                let close = self.expect(&TokenKind::RParen)?;
                if patterns.len() == 1 && !had_comma {
                    Ok(patterns.pop().expect("one pattern"))
                } else {
                    Ok(Pattern::Tuple(
                        patterns,
                        Span::new(open.span.start, close.span.end),
                    ))
                }
            }
            TokenKind::Ident(_)
            | TokenKind::SelfType
            | TokenKind::SelfValue
            | TokenKind::Crate
            | TokenKind::Super => {
                let path = self.parse_path(false)?;
                if self.eat(&TokenKind::LParen) {
                    let mut elems = Vec::new();
                    if !self.at(&TokenKind::RParen) {
                        loop {
                            elems.push(self.parse_pattern()?);
                            if !self.eat(&TokenKind::Comma) {
                                break;
                            }
                            if self.at(&TokenKind::RParen) {
                                break;
                            }
                        }
                    }
                    let close = self.expect(&TokenKind::RParen)?;
                    Ok(Pattern::TupleStruct {
                        span: Span::new(path.span.start, close.span.end),
                        path,
                        elems,
                    })
                } else if self.eat(&TokenKind::LBrace) {
                    let mut fields = Vec::new();
                    let mut rest = false;
                    while !self.at(&TokenKind::RBrace) {
                        if self.eat(&TokenKind::DotDot) {
                            rest = true;
                            break;
                        }
                        let name = self.expect_ident()?;
                        let pattern = if self.eat(&TokenKind::Colon) {
                            self.parse_pattern()?
                        } else {
                            Pattern::Path(Path {
                                span: name.span,
                                segments: vec![name.clone()],
                                args: Vec::new(),
                                lifetime_args: Vec::new(),
                            })
                        };
                        fields.push((name, pattern));
                        if !self.eat(&TokenKind::Comma) {
                            break;
                        }
                    }
                    let close = self.expect(&TokenKind::RBrace)?;
                    Ok(Pattern::Struct {
                        span: Span::new(path.span.start, close.span.end),
                        path,
                        fields,
                        rest,
                    })
                } else {
                    Ok(Pattern::Path(path))
                }
            }
            other => Err(ParseError::new(
                format!("expected a pattern, found {}", other.describe()),
                self.peek().span,
            )),
        }
    }

    // ---------------------------------------------------------------------
    // Blocks and statements
    // ---------------------------------------------------------------------

    fn parse_block(&mut self) -> Result<Block, ParseError> {
        let start = self.expect(&TokenKind::LBrace)?.span.start;
        let mut stmts = Vec::new();

        while !self.at(&TokenKind::RBrace) {
            if self.at(&TokenKind::Eof) {
                return self.error("unterminated block");
            }
            let stmt_start = self.pos;
            match self.parse_block_statement() {
                Ok(stmt) => stmts.push(stmt),
                Err(error) => {
                    let failure_pos = self.pos;
                    self.errors.push(error);
                    self.recover_statement(stmt_start);
                    if self.pos == failure_pos {
                        self.bump();
                    }
                }
            }
        }

        let close = self.expect(&TokenKind::RBrace)?;
        Ok(Block {
            stmts,
            span: Span::new(start, close.span.end),
        })
    }

    fn parse_block_statement(&mut self) -> Result<Stmt, ParseError> {
        if self.at(&TokenKind::Let) || self.at(&TokenKind::Var) {
            return Ok(Stmt::Let(self.parse_let()?));
        }
        if self.at(&TokenKind::Return) {
            let start = self.bump().span.start;
            if self.eat(&TokenKind::Semicolon) {
                return Ok(Stmt::Return(None, Span::new(start, self.peek().span.start)));
            }
            let expr = self.parse_expr()?;
            let end = self.expect(&TokenKind::Semicolon)?.span.end;
            return Ok(Stmt::Return(Some(expr), Span::new(start, end)));
        }
        if self.at(&TokenKind::Break) {
            let span = self.bump().span;
            self.expect(&TokenKind::Semicolon)?;
            return Ok(Stmt::Break(span));
        }
        if self.at(&TokenKind::Continue) {
            let span = self.bump().span;
            self.expect(&TokenKind::Semicolon)?;
            return Ok(Stmt::Continue(span));
        }
        if matches!(
            self.peek_kind(),
            TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Trait
                | TokenKind::Impl
                | TokenKind::Effect
                | TokenKind::Const
                | TokenKind::Type
        ) {
            let item_start = self.peek().span.start;
            let attrs = self.parse_attributes()?;
            let vis = self.parse_visibility()?;
            let is_async = self.eat(&TokenKind::Async);
            let is_unsafe = self.eat(&TokenKind::Unsafe);
            let mut item = self.parse_item_after_modifiers(attrs, vis, is_async, is_unsafe)?;
            item.set_span_start(item_start);
            return Ok(Stmt::Item(item));
        }

        let expr = self.parse_expr()?;
        let block_like = matches!(
            expr,
            Expr::If { .. }
                | Expr::Match { .. }
                | Expr::While { .. }
                | Expr::Loop { .. }
                | Expr::For { .. }
                | Expr::Block(_)
                | Expr::AsyncBlock { .. }
                | Expr::Scope { .. }
                | Expr::Process { .. }
        );
        if self.eat(&TokenKind::Semicolon) {
            Ok(Stmt::Expr {
                expr,
                semicolon: true,
            })
        } else if self.at(&TokenKind::RBrace) || block_like {
            Ok(Stmt::Expr {
                expr,
                semicolon: false,
            })
        } else {
            self.error("expected `;` or `}` after expression")
        }
    }

    /// Skip to the next statement boundary inside a block. The closing brace is
    /// left for `parse_block` so recovery cannot swallow the rest of the file.
    fn recover_statement(&mut self, start: usize) {
        let mut depth = 0i32;
        let end = self.pos.min(self.tokens.len());
        for token in &self.tokens[start.min(end)..end] {
            match token.kind {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => depth = (depth - 1).max(0),
                _ => {}
            }
        }
        if self.pos == start {
            self.bump();
        }
        while !self.at(&TokenKind::Eof) {
            if depth == 0 {
                if self.at(&TokenKind::Semicolon) {
                    self.bump();
                    return;
                }
                if self.at(&TokenKind::RBrace) {
                    return;
                }
                if self.pos > start && self.at_statement_start() {
                    return;
                }
            }
            match self.peek_kind() {
                TokenKind::LBrace => depth += 1,
                TokenKind::RBrace => {
                    depth = (depth - 1).max(0);
                    if depth == 0 {
                        return;
                    }
                }
                _ => {}
            }
            self.bump();
        }
    }

    fn at_statement_start(&self) -> bool {
        matches!(
            self.peek_kind(),
            TokenKind::Let
                | TokenKind::Var
                | TokenKind::Return
                | TokenKind::Break
                | TokenKind::Continue
                | TokenKind::Fn
                | TokenKind::Struct
                | TokenKind::Enum
                | TokenKind::Trait
                | TokenKind::Impl
                | TokenKind::Effect
                | TokenKind::Const
                | TokenKind::Type
                | TokenKind::Hash
        ) || matches!(self.peek_kind(), TokenKind::Ident(name) if name == "extern")
    }

    fn parse_let(&mut self) -> Result<LetStmt, ParseError> {
        let start = self.peek().span.start;
        let mutable = if self.eat(&TokenKind::Var) {
            true
        } else {
            self.expect(&TokenKind::Let)?;
            self.eat(&TokenKind::Mut)
        };

        let name = self.expect_ident()?;
        let ty = if self.eat(&TokenKind::Colon) {
            Some(self.parse_type()?)
        } else {
            None
        };
        let init = if self.eat(&TokenKind::Eq) {
            Some(self.parse_expr()?)
        } else {
            None
        };
        let end = self.expect(&TokenKind::Semicolon)?.span.end;

        Ok(LetStmt {
            mutable,
            name,
            ty,
            init,
            span: Span::new(start, end),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"
        module example.main;

        import std.io;
        import std.async::{Task, spawn};

        effect Network {
            async fn get(url: String) -> Result<Response, NetworkError>;
        }

        pub struct User {
            pub id: u64,
            name: String,
        }

        enum Status {
            Pending,
            Running,
            Failed(String),
        }

        trait Repository<T> {
            type Error;
            async fn load(id: u64) -> Result<T, RepositoryError>;
        }

        impl Repository<User> for UserRepository {
            async fn load(id: u64) -> Result<User, RepositoryError> {
                let response = await Network.get("https://example.com/users")?;
                decode<User>(response)
            }
        }

        pub async fn fetch(id: u64) -> Result<User, RepositoryError> !{Network} {
            let repository = UserRepository {};
            let user = repository.load(id).await?;
            if user.id == 0 {
                return Err(RepositoryError::NotFound);
            }
            Ok(user)
        }
    "#;

    #[test]
    fn parses_the_reference_shape() {
        let output = parse_module(SAMPLE);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        let module = output.module.expect("module");
        assert_eq!(module.name.as_dotted_string(), "example.main");
        assert_eq!(module.imports.len(), 2);
        assert!(module
            .items
            .iter()
            .any(|item| matches!(item, Item::Effect(_))));
        assert!(module
            .items
            .iter()
            .any(|item| matches!(item, Item::Struct(_))));
        assert!(module
            .items
            .iter()
            .any(|item| matches!(item, Item::Enum(_))));
        assert!(module
            .items
            .iter()
            .any(|item| matches!(item, Item::Trait(_))));
        assert!(module
            .items
            .iter()
            .any(|item| matches!(item, Item::Impl(_))));
        assert!(module.items.iter().any(|item| matches!(item, Item::Fn(_))));
    }

    #[test]
    fn parses_function_bodies() {
        let source = r#"
            module demo;
            fn add(a: i32, b: i32) -> i32 { a + b }
            fn control(x: i32) -> i32 {
                let mut y = x * 2;
                if y > 10 { y = y - 1; } else { y = y + 1; }
                match y {
                    0 => 1,
                    n if n > 0 => n,
                    _ => 0,
                }
            }
        "#;
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
    }

    #[test]
    fn comparison_blocks_are_not_mistaken_for_generic_arguments() {
        let source = r#"
            module demo;
            fn main() -> i32 {
                var index = 0;
                let words = 4;
                while index < words {
                    let value = index >> 1;
                    index = index + value + 1;
                }
                index
            }
        "#;
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
    }

    #[test]
    fn parses_generic_types_and_nested_angle_brackets() {
        let source = r#"
            module demo;
            fn first<T: Clone>(values: Vec<Vec<T>>) -> Option<T> {
                values[0][0]
            }
        "#;
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
    }

    #[test]
    fn item_spans_end_at_their_closing_token() {
        let source = r#"
            module demo;
            struct Point { x: i32 }
            enum Choice { A, B }
            trait Marker { fn mark(&self) -> i32; }
            effect Logger { fn log(&self, value: i32); }
            fn main() -> i32 { 0 }
        "#;
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        let items = &output.module.expect("module").items;
        assert_eq!(items.len(), 5);
        for pair in items.windows(2) {
            assert!(
                pair[0].span().end <= pair[1].span().start,
                "item span overlap: {:?} then {:?}",
                &source[pair[0].span().start..pair[0].span().end],
                &source[pair[1].span().start..pair[1].span().end]
            );
        }
        assert!(source[items[0].span().start..items[0].span().end]
            .trim_end()
            .ends_with('}'));
    }

    #[test]
    fn item_spans_include_attributes_and_visibility() {
        let source = r#"
            module demo;
            #[repr(C)]
            pub struct Point { pub x: i32 }
            pub fn main() -> i32 { 0 }
        "#;
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        let items = &output.module.expect("module").items;
        let struct_text = &source[items[0].span().start..items[0].span().end];
        assert!(struct_text.starts_with("#[repr(C)]"), "{struct_text:?}");
        assert!(struct_text.contains("pub struct Point"), "{struct_text:?}");
        let fn_text = &source[items[1].span().start..items[1].span().end];
        assert!(fn_text.starts_with("pub fn main"), "{fn_text:?}");
    }

    #[test]
    fn reports_a_useful_error() {
        let output = parse_module("module demo; fn f( { }");
        assert!(!output.errors.is_empty());
        assert!(output.errors[0].message.contains("expected"));
    }

    #[test]
    fn recovers_and_reports_multiple_top_level_errors() {
        let source = r#"
            module demo;
            fn broken( { }
            struct Bad { value: }
            fn good() -> i32 { 42 }
        "#;
        let output = parse_module(source);
        assert!(output.errors.len() >= 2, "{:?}", output.errors);
        assert!(output.module.is_none());

        let lexed = lex(source);
        let mut parser = Parser::new(lexed.tokens);
        let module = parser.parse_module().expect("module header parses");
        assert!(
            parser.errors.len() >= 2,
            "expected multiple recovered errors, got {:?}",
            parser.errors
        );
        assert!(module
            .items
            .iter()
            .any(|item| { matches!(item, Item::Fn(function) if function.name.name == "good") }));
    }

    #[test]
    fn recovers_inside_function_bodies_and_keeps_later_statements() {
        let source = r#"
            module demo;
            fn broken() -> i32 {
                let invalid = ;
                let valid = 2;
                missing(;
                valid
            }
            fn good() -> i32 { 42 }
        "#;
        let lexed = lex(source);
        let mut parser = Parser::new(lexed.tokens);
        let module = parser.parse_module().expect("module header parses");
        assert!(
            parser.errors.len() >= 2,
            "expected multiple body errors, got {:?}",
            parser.errors
        );
        let broken = module
            .items
            .iter()
            .find_map(|item| match item {
                Item::Fn(function) if function.name.name == "broken" => Some(function),
                _ => None,
            })
            .expect("broken function is retained");
        assert!(
            broken
                .body
                .as_ref()
                .is_some_and(|body| !body.stmts.is_empty()),
            "statements after the first body error should be retained"
        );
        assert!(module
            .items
            .iter()
            .any(|item| { matches!(item, Item::Fn(function) if function.name.name == "good") }));
    }

    #[test]
    fn parses_nested_type_arguments_in_expression_position() {
        let source = r#"
            module demo;
            fn id<T>(value: T) -> T { value }
            struct W<T> { value: T }
            fn main() -> i32 {
                let wrapped = W<i32> { value: 42 };
                id<W<i32>>(wrapped).value
            }
        "#;
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert!(output.module.is_some());
    }

    #[test]
    fn parenthesized_struct_literals_are_allowed_in_conditions() {
        let source = "module demo; struct Point { x: i32 } fn f() -> i32 { if (Point { x: 1 }).x > 0 { 1 } else { 0 } }";
        let output = parse_module(source);
        assert!(output.errors.is_empty(), "{:?}", output.errors);
        assert!(output.module.is_some());
    }

    #[test]
    fn expression_precedence_is_correct() {
        let expr = parse_expression("1 + 2 * 3").unwrap();
        match expr {
            Expr::Binary {
                op: BinOp::Add,
                rhs,
                ..
            } => match *rhs {
                Expr::Binary { op: BinOp::Mul, .. } => {}
                other => panic!("expected multiplication, got {other:?}"),
            },
            other => panic!("expected addition, got {other:?}"),
        }
    }
}

#[test]
fn parses_extern_c_declarations() {
    let source = r#"
        module demo;
        #[ffi(C)]
        extern "C" fn abs(value: i32) -> i32;
        extern "C" fn write(fd: i32, ptr: *const u8, len: usize) -> i64;
        fn main() -> i32 { abs(-1) }
    "#;
    let output = parse_module(source);
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let module = output.module.expect("module");
    let functions: Vec<_> = module
        .items
        .iter()
        .filter_map(|item| match item {
            Item::Fn(function) => Some(function),
            _ => None,
        })
        .collect();
    assert_eq!(functions.len(), 3);
    assert_eq!(functions[0].abi.as_deref(), Some("C"));
    assert!(functions[0].body.is_none());
    assert_eq!(functions[1].abi.as_deref(), Some("C"));
    assert!(functions[2].abi.is_none());
}

#[test]
fn parses_dyn_associated_bindings_and_generic_associated_types() {
    let source = r#"
        module demo;
        trait Container {
            type Item;
            type Output<T>;
            fn get(&self) -> Self::Item;
        }
        fn read(value: &dyn Container<Item = i32>) -> i32 {
            value.get()
        }
        struct IntBox {}
        impl Container for IntBox {
            type Item = i32;
            type Output<T> = T;
            fn get(&self) -> Self::Item { 1 }
        }
    "#;
    let output = parse_module(source);
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let module = output.module.expect("module");
    let trait_def = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Trait(definition) => Some(definition),
            _ => None,
        })
        .expect("trait");
    assert_eq!(trait_def.assoc_types.len(), 2);
    assert_eq!(trait_def.assoc_types[0].name.name, "Item");
    assert!(trait_def.assoc_types[0].generics.is_empty());
    assert_eq!(trait_def.assoc_types[1].name.name, "Output");
    assert_eq!(trait_def.assoc_types[1].generics.len(), 1);
    let alias = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Impl(block) => block.items.iter().find_map(|item| match item {
                Item::TypeAlias(alias) if alias.name.name == "Output" => Some(alias),
                _ => None,
            }),
            _ => None,
        })
        .expect("gat alias");
    assert_eq!(alias.generics.len(), 1);
}

#[test]
fn skips_doc_comments_as_trivia() {
    let source = r#"
        /// Module item documentation.
        module demo;
        /// A documented struct.
        struct Point {
            /// The x coordinate.
            pub x: i32,
        }
        fn main() -> i32 {
            /// Local documentation.
            let point = Point { x: 42 };
            point.x
        }
    "#;
    let output = parse_module(source);
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let module = output.module.expect("module");
    assert_eq!(module.items.len(), 2);
}

#[test]
fn parses_numeric_range_for_iterables() {
    let exclusive = parse_expression("0..5").expect("range");
    assert!(matches!(
        exclusive,
        Expr::Range {
            inclusive: false,
            ..
        }
    ));
    let inclusive = parse_expression("0..=5").expect("inclusive range");
    assert!(matches!(
        inclusive,
        Expr::Range {
            inclusive: true,
            ..
        }
    ));
}

#[test]
fn lowers_future_task_to_spawned_async_block() {
    let expr = parse_expression("future_task(work())").expect("future_task");
    let Expr::Call { callee, args, .. } = expr else {
        panic!("expected outer call");
    };
    let Expr::Path(path) = *callee else {
        panic!("expected join_handle path");
    };
    assert_eq!(path.segments[0].name, "join_handle");
    assert_eq!(args.len(), 1);
    let Expr::Call { callee, args, .. } = &args[0] else {
        panic!("expected spawn call");
    };
    let Expr::Path(path) = callee.as_ref() else {
        panic!("expected spawn path");
    };
    assert_eq!(path.segments[0].name, "spawn");
    assert_eq!(args.len(), 1);
    let Expr::AsyncBlock { block, .. } = &args[0] else {
        panic!("expected async block");
    };
    let Stmt::Expr { expr, semicolon } = &block.stmts[0] else {
        panic!("expected await expression");
    };
    assert!(!semicolon);
    assert!(matches!(expr, Expr::Await { .. }));
}

#[test]
fn parses_gat_bindings_on_trait_objects() {
    let source = r#"
        module demo;
        trait Factory {
            type Output<T>;
            fn get(&self) -> Self::Output<i32>;
        }
        fn read(value: &dyn Factory<Output<i32> = i32>) -> i32 { value.get() }
    "#;
    let output = parse_module(source);
    assert!(output.errors.is_empty(), "{:?}", output.errors);
    let module = output.module.expect("module");
    let function = module
        .items
        .iter()
        .find_map(|item| match item {
            Item::Fn(function) if function.name.name == "read" => Some(function),
            _ => None,
        })
        .expect("read");
    let Type::Ref { inner, .. } = &function.params[0].ty else {
        panic!("expected reference");
    };
    let Type::Dyn { bounds, .. } = inner.as_ref() else {
        panic!("expected dyn");
    };
    assert_eq!(bounds[0].bindings[0].name.name, "Output");
    assert_eq!(bounds[0].bindings[0].args.len(), 1);
}

#[test]
fn rejects_restricted_visibility_instead_of_widening_it() {
    let output = parse_module("module demo; pub(crate) fn hidden() -> i32 { 1 }");
    assert!(
        output
            .errors
            .iter()
            .any(|error| error.message.contains("restricted visibility")),
        "{:?}",
        output.errors
    );
}

#[test]
fn rejects_enum_discriminants_instead_of_dropping_them() {
    let output = parse_module("module demo; enum E { A = 5, B }");
    assert!(
        output
            .errors
            .iter()
            .any(|error| error.message.contains("discriminants are not supported")),
        "{:?}",
        output.errors
    );
}

#[test]
fn flattens_nested_tuple_field_selectors() {
    let expr = parse_expression("value.0.1").expect("nested tuple field");
    let Expr::Field { base, field, .. } = expr else {
        panic!("expected outer field");
    };
    assert_eq!(field.name, "1");
    let Expr::Field { field, .. } = base.as_ref() else {
        panic!("expected inner field");
    };
    assert_eq!(field.name, "0");
}

#[test]
fn parenthesized_single_pattern_is_grouping_not_a_tuple() {
    let output =
        parse_module("module demo; fn f(value: i32) -> i32 { match value { (answer) => answer } }");
    assert!(output.is_ok(), "{:?}", output.errors);
    let module = output.module.expect("module");
    let Item::Fn(function) = &module.items[0] else {
        panic!("expected function");
    };
    let Stmt::Expr {
        expr: Expr::Match { arms, .. },
        ..
    } = &function.body.as_ref().expect("body").stmts[0]
    else {
        panic!("expected match statement");
    };
    assert!(matches!(arms[0].pattern, Pattern::Path(_)));
}

#[test]
fn quoted_attribute_arguments_keep_their_string_boundaries() {
    let output = parse_module(
        "module demo; #[safety(\"caller must keep, the pointer valid\")] unsafe extern \"C\" fn f(p: *const u8) -> i32;",
    );
    assert!(output.is_ok(), "{:?}", output.errors);
    let module = output.module.expect("module");
    let Item::Fn(function) = &module.items[0] else {
        panic!("expected function");
    };
    assert_eq!(
        function.attrs[0].args,
        vec!["\"caller must keep, the pointer valid\"".to_string()]
    );
}
