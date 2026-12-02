//! Small C preprocessor used by `saq header-import`.
//!
//! It implements the parts of the C preprocessor needed by ABI headers:
//! quoted/angle includes with include guards and `#pragma once`, object-like
//! and function-like macros, `#undef`, `#if`/`#ifdef`/`#ifndef`/`#elif`/
//! `#else`/`#endif`, `#error`, `#warning` and `#pragma once`.
//!
//! It is intentionally a header preprocessor, not a C compiler: macro bodies
//! are token-ish text, and only simple integer/boolean expressions are
//! evaluated in conditionals.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
enum MacroDef {
    Object(String),
    Function {
        params: Vec<String>,
        variadic: bool,
        body: String,
    },
}

#[derive(Debug, Clone, Default)]
pub struct PreprocessOptions {
    pub include_dirs: Vec<PathBuf>,
    pub defines: Vec<(String, String)>,
}

#[derive(Debug)]
struct Conditional {
    parent_active: bool,
    active: bool,
    seen_true: bool,
    in_else: bool,
}

pub struct Preprocessor {
    macros: BTreeMap<String, MacroDef>,
    include_dirs: Vec<PathBuf>,
    once: BTreeSet<PathBuf>,
    include_stack: Vec<PathBuf>,
}

impl Preprocessor {
    pub fn new(options: &PreprocessOptions) -> Self {
        let mut macros = BTreeMap::new();
        for (name, value) in &options.defines {
            macros.insert(name.clone(), MacroDef::Object(value.clone()));
        }
        Self {
            macros,
            include_dirs: options.include_dirs.clone(),
            once: BTreeSet::new(),
            include_stack: Vec::new(),
        }
    }

    /// Preprocess a root source string. `root` is used to resolve quoted
    /// includes; it may be a non-existent display path for synthetic input.
    pub fn process(&mut self, source: &str, root: &Path) -> Result<String, String> {
        let canonical_root = canonical_or_absolute(root);
        self.process_source(source, &canonical_root)
    }

    fn process_source(&mut self, source: &str, path: &Path) -> Result<String, String> {
        if self.include_stack.len() > 64 {
            return Err("include depth exceeds 64".to_string());
        }
        let source = strip_comments(&join_continuations(source));
        let mut output = String::new();
        let mut conditionals: Vec<Conditional> = Vec::new();
        let mut active = true;

        for (line_number, raw_line) in source.lines().enumerate() {
            let trimmed = raw_line.trim_start();
            if !trimmed.starts_with('#') {
                if active {
                    output.push_str(&self.expand_macros(raw_line, 0)?);
                }
                output.push('\n');
                continue;
            }
            let directive = raw_line.trim_start().trim_start_matches('#').trim_start();
            let (name, rest) = split_directive(directive);
            match name {
                "include" => {
                    if active {
                        let included = self.include(rest.trim(), path)?;
                        output.push_str(&included);
                    }
                }
                "define" => {
                    if active {
                        self.define(rest.trim())?;
                    }
                }
                "undef" => {
                    if active {
                        let name = rest.split_whitespace().next().unwrap_or("");
                        if !name.is_empty() {
                            self.macros.remove(name);
                        }
                    }
                }
                "ifdef" => {
                    let name = rest.split_whitespace().next().unwrap_or("");
                    let condition = self.macros.contains_key(name);
                    push_conditional(&mut conditionals, active, condition);
                    active = conditionals.last().is_some_and(|value| value.active);
                }
                "ifndef" => {
                    let name = rest.split_whitespace().next().unwrap_or("");
                    let condition = !self.macros.contains_key(name);
                    push_conditional(&mut conditionals, active, condition);
                    active = conditionals.last().is_some_and(|value| value.active);
                }
                "if" => {
                    let condition = if active {
                        self.eval_condition(rest.trim())?
                    } else {
                        false
                    };
                    push_conditional(&mut conditionals, active, condition);
                    active = conditionals.last().is_some_and(|value| value.active);
                }
                "elif" => {
                    let Some(current) = conditionals.last() else {
                        return Err(format!("unexpected #elif on line {}", line_number + 1));
                    };
                    let parent_active = current.parent_active;
                    let seen_true = current.seen_true;
                    let in_else = current.in_else;
                    if in_else {
                        return Err("#elif after #else".to_string());
                    }
                    let condition = if parent_active && !seen_true {
                        self.eval_condition(rest.trim())?
                    } else {
                        false
                    };
                    if let Some(current) = conditionals.last_mut() {
                        current.active = parent_active && !seen_true && condition;
                        current.seen_true = seen_true || condition;
                    }
                    active = conditionals.last().is_some_and(|value| value.active);
                }
                "else" => {
                    let Some(current) = conditionals.last_mut() else {
                        return Err(format!("unexpected #else on line {}", line_number + 1));
                    };
                    if current.in_else {
                        return Err("duplicate #else".to_string());
                    }
                    current.in_else = true;
                    current.active = current.parent_active && !current.seen_true;
                    current.seen_true = true;
                    active = current.active;
                }
                "endif" => {
                    if conditionals.pop().is_none() {
                        return Err(format!("unexpected #endif on line {}", line_number + 1));
                    }
                    active = conditionals.last().is_none_or(|value| value.active);
                }
                "error" => {
                    if active {
                        return Err(format!("#error {}", rest.trim()));
                    }
                }
                "warning" => {}
                "pragma" => {
                    if active && rest.trim() == "once" {
                        self.once.insert(path.to_path_buf());
                    }
                }
                "line" | "" => {}
                other => {
                    return Err(format!("unsupported preprocessor directive `#{other}`"));
                }
            }
        }
        if !conditionals.is_empty() {
            return Err("unterminated conditional directive".to_string());
        }
        Ok(output)
    }

    fn include(&mut self, rest: &str, current: &Path) -> Result<String, String> {
        let rest = rest.trim();
        let (target, quoted) = if let Some(value) = rest.strip_prefix('"') {
            let Some(end) = value.find('"') else {
                return Err("unterminated #include path".to_string());
            };
            (&value[..end], true)
        } else if let Some(value) = rest.strip_prefix('<') {
            let Some(end) = value.find('>') else {
                return Err("unterminated <...> include".to_string());
            };
            (&value[..end], false)
        } else {
            return Err("invalid #include path".to_string());
        };
        if let Some(system) = system_header(target) {
            return self.process_source(system, Path::new(target));
        }
        let resolved = self.resolve_include(target, current, quoted)?;
        let canonical = canonical_or_absolute(&resolved);
        if self.once.contains(&canonical) {
            return Ok(String::new());
        }
        if self.include_stack.contains(&canonical) {
            return Err(format!("recursive include of `{}`", resolved.display()));
        }
        let source = std::fs::read_to_string(&resolved)
            .map_err(|error| format!("cannot include `{}`: {error}", resolved.display()))?;
        self.include_stack.push(canonical.clone());
        let result = self.process_source(&source, &canonical);
        self.include_stack.pop();
        result
    }

    fn resolve_include(
        &self,
        target: &str,
        current: &Path,
        quoted: bool,
    ) -> Result<PathBuf, String> {
        let mut candidates = Vec::new();
        if quoted {
            if let Some(parent) = current.parent() {
                candidates.push(parent.join(target));
            }
        }
        for directory in &self.include_dirs {
            candidates.push(directory.join(target));
        }
        if !quoted {
            candidates.push(PathBuf::from(target));
        }
        for candidate in candidates {
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        Err(format!("include file `{target}` not found"))
    }

    fn define(&mut self, text: &str) -> Result<(), String> {
        if text.is_empty() {
            return Err("empty #define".to_string());
        }
        let bytes = text.as_bytes();
        let mut end = 0;
        while end < bytes.len() && (bytes[end].is_ascii_alphanumeric() || bytes[end] == b'_') {
            end += 1;
        }
        if end == 0 || !(bytes[0].is_ascii_alphabetic() || bytes[0] == b'_') {
            return Err(format!("invalid macro name in `{text}`"));
        }
        let name = &text[..end];
        let rest = &text[end..];
        let definition = if rest.starts_with('(') {
            let Some(close) = matching_paren(rest, 0) else {
                return Err(format!("unterminated macro parameter list for `{name}`"));
            };
            let params_text = &rest[1..close];
            let body = rest[close + 1..].trim().to_string();
            let mut params = Vec::new();
            let mut variadic = false;
            for (index, param) in split_top_level(params_text, ',').into_iter().enumerate() {
                let param = param.trim();
                if param == "..." {
                    variadic = true;
                    params.push("__VA_ARGS__".to_string());
                } else if let Some(param) = param.strip_suffix("...") {
                    variadic = true;
                    params.push(param.trim().to_string());
                } else if !param.is_empty() {
                    params.push(param.to_string());
                } else if index > 0 {
                    return Err(format!("empty macro parameter for `{name}`"));
                }
            }
            MacroDef::Function {
                params,
                variadic,
                body,
            }
        } else {
            MacroDef::Object(rest.trim().to_string())
        };
        if let Some(existing) = self.macros.get(name) {
            let same = match (existing, &definition) {
                (MacroDef::Object(a), MacroDef::Object(b)) => a == b,
                (
                    MacroDef::Function {
                        params: a,
                        variadic: av,
                        body: ab,
                    },
                    MacroDef::Function {
                        params: b,
                        variadic: bv,
                        body: bb,
                    },
                ) => a == b && av == bv && ab == bb,
                _ => false,
            };
            if !same {
                return Err(format!("macro `{name}` redefined with a different body"));
            }
        }
        self.macros.insert(name.to_string(), definition);
        Ok(())
    }

    fn eval_condition(&self, text: &str) -> Result<bool, String> {
        let text = replace_defined(text, &self.macros);
        let expanded = self.expand_macros(&text, 0)?;
        let tokens = condition_tokens(&expanded)?;
        let mut parser = ConditionParser { tokens, index: 0 };
        let value = parser.parse_or()?;
        if parser.index != parser.tokens.len() {
            return Err(format!("unexpected token in #if expression `{text}`"));
        }
        Ok(value != 0)
    }

    fn expand_macros(&self, text: &str, depth: usize) -> Result<String, String> {
        if depth > 64 {
            return Err("macro expansion depth exceeds 64".to_string());
        }
        let mut output = String::new();
        let chars: Vec<char> = text.chars().collect();
        let mut index = 0;
        while index < chars.len() {
            let ch = chars[index];
            if ch == '"' || ch == '\'' {
                let quote = ch;
                output.push(ch);
                index += 1;
                while index < chars.len() {
                    let current = chars[index];
                    output.push(current);
                    index += 1;
                    if current == '\\' && index < chars.len() {
                        output.push(chars[index]);
                        index += 1;
                    } else if current == quote {
                        break;
                    }
                }
                continue;
            }
            if ch.is_ascii_alphabetic() || ch == '_' {
                let start = index;
                while index < chars.len()
                    && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
                {
                    index += 1;
                }
                let name: String = chars[start..index].iter().collect();
                let Some(definition) = self.macros.get(&name) else {
                    output.push_str(&name);
                    continue;
                };
                match definition {
                    MacroDef::Object(body) => {
                        if body.contains(&name) {
                            output.push_str(&name);
                        } else {
                            output.push_str(&self.expand_macros(body, depth + 1)?);
                        }
                    }
                    MacroDef::Function {
                        params,
                        variadic,
                        body,
                    } => {
                        let mut look = index;
                        while look < chars.len() && chars[look].is_whitespace() {
                            look += 1;
                        }
                        if look >= chars.len() || chars[look] != '(' {
                            output.push_str(&name);
                            continue;
                        }
                        let call_text: String = chars[look..].iter().collect();
                        let Some(close) = matching_paren(&call_text, 0) else {
                            return Err(format!("unterminated invocation of macro `{name}`"));
                        };
                        let args_text = &call_text[1..close];
                        let mut args: Vec<String> = split_top_level(args_text, ',')
                            .into_iter()
                            .map(|arg| self.expand_macros(arg.trim(), depth + 1))
                            .collect::<Result<Vec<_>, _>>()?;
                        if params.is_empty() && args.len() == 1 && args[0].is_empty() {
                            args.clear();
                        }
                        let expected = params.len();
                        if (!*variadic && args.len() != expected)
                            || (*variadic && args.len() < expected.saturating_sub(1))
                        {
                            return Err(format!(
                                "macro `{name}` expects {expected} argument(s), found {}",
                                args.len()
                            ));
                        }
                        let mut substitution = BTreeMap::new();
                        for (parameter, value) in params.iter().zip(args.iter()) {
                            substitution.insert(parameter.clone(), value.clone());
                        }
                        let body =
                            substitute_macro_body(body, &substitution, &args, params, *variadic)?;
                        output.push_str(&self.expand_macros(&body, depth + 1)?);
                        index = look + close + 1;
                        continue;
                    }
                }
            } else {
                output.push(ch);
                index += 1;
            }
        }
        Ok(output)
    }
}

fn push_conditional(stack: &mut Vec<Conditional>, parent_active: bool, condition: bool) {
    stack.push(Conditional {
        parent_active,
        active: parent_active && condition,
        seen_true: condition,
        in_else: false,
    });
}

fn split_directive(text: &str) -> (&str, &str) {
    let text = text.trim_start();
    let end = text
        .find(|ch: char| !ch.is_ascii_alphanumeric() && ch != '_')
        .unwrap_or(text.len());
    (&text[..end], &text[end..])
}

fn replace_defined(text: &str, macros: &BTreeMap<String, MacroDef>) -> String {
    let mut output = String::new();
    let chars: Vec<char> = text.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index].is_ascii_alphabetic() || chars[index] == '_' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            let name: String = chars[start..index].iter().collect();
            if name == "defined" {
                let mut look = index;
                while look < chars.len() && chars[look].is_whitespace() {
                    look += 1;
                }
                let (target, next) = if look < chars.len() && chars[look] == '(' {
                    let rest: String = chars[look..].iter().collect();
                    let Some(close) = matching_paren(&rest, 0) else {
                        output.push_str("defined");
                        continue;
                    };
                    (rest[1..close].trim().to_string(), look + close + 1)
                } else {
                    let start = look;
                    let mut end = look;
                    while end < chars.len()
                        && (chars[end].is_ascii_alphanumeric() || chars[end] == '_')
                    {
                        end += 1;
                    }
                    (chars[start..end].iter().collect(), end)
                };
                output.push(if macros.contains_key(&target) {
                    '1'
                } else {
                    '0'
                });
                index = next;
                continue;
            }
            output.push_str(&name);
        } else {
            output.push(chars[index]);
            index += 1;
        }
    }
    output
}

fn substitute_macro_body(
    body: &str,
    substitution: &BTreeMap<String, String>,
    args: &[String],
    params: &[String],
    variadic: bool,
) -> Result<String, String> {
    let mut output = String::new();
    let chars: Vec<char> = body.chars().collect();
    let mut index = 0;
    while index < chars.len() {
        if chars[index] == '#' && index + 1 < chars.len() && chars[index + 1] == '#' {
            let mut end = output.len();
            while end > 0 && output.as_bytes()[end - 1].is_ascii_whitespace() {
                end -= 1;
            }
            output.truncate(end);
            index += 2;
            while index < chars.len() && chars[index].is_whitespace() {
                index += 1;
            }
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            let token: String = chars[start..index].iter().collect();
            if let Some(value) = substitution.get(&token) {
                output.push_str(value.trim());
            } else {
                output.push_str(&token);
            }
            continue;
        }
        if chars[index] == '#' {
            let start = index + 1;
            let mut end = start;
            while end < chars.len() && chars[end].is_whitespace() {
                end += 1;
            }
            let name_start = end;
            while end < chars.len() && (chars[end].is_ascii_alphanumeric() || chars[end] == '_') {
                end += 1;
            }
            let token: String = chars[name_start..end].iter().collect();
            if let Some(value) = substitution.get(&token) {
                output.push('"');
                for ch in value.chars() {
                    if ch == '\\' || ch == '"' {
                        output.push('\\');
                    }
                    output.push(ch);
                }
                output.push('"');
                index = end;
                continue;
            }
        }
        if chars[index].is_ascii_alphabetic() || chars[index] == '_' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            let name: String = chars[start..index].iter().collect();
            if let Some(value) = substitution.get(&name) {
                output.push_str(value);
            } else if name == "__VA_ARGS__" && variadic && params.len() < args.len() {
                output.push_str(&args[params.len()..].join(", "));
            } else {
                output.push_str(&name);
            }
            continue;
        }
        output.push(chars[index]);
        index += 1;
    }
    Ok(output)
}

fn condition_tokens(text: &str) -> Result<Vec<ConditionToken>, String> {
    let chars: Vec<char> = text.chars().collect();
    let mut tokens = Vec::new();
    let mut index = 0;
    while index < chars.len() {
        let ch = chars[index];
        if ch.is_whitespace() {
            index += 1;
        } else if ch.is_ascii_digit() {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric()
                    || chars[index] == 'x'
                    || chars[index] == 'X')
            {
                index += 1;
            }
            let raw: String = chars[start..index].iter().collect();
            let raw = raw.trim_end_matches(['u', 'U', 'l', 'L']);
            let value =
                if let Some(hex) = raw.strip_prefix("0x").or_else(|| raw.strip_prefix("0X")) {
                    i64::from_str_radix(hex, 16)
                } else {
                    raw.parse::<i64>()
                }
                .map_err(|_| format!("invalid integer in #if: `{raw}`"))?;
            tokens.push(ConditionToken::Number(value));
        } else if ch.is_ascii_alphabetic() || ch == '_' {
            let start = index;
            while index < chars.len()
                && (chars[index].is_ascii_alphanumeric() || chars[index] == '_')
            {
                index += 1;
            }
            tokens.push(ConditionToken::Ident(chars[start..index].iter().collect()));
        } else {
            let remaining: String = chars[index..].iter().collect();
            let (operator, length) = if remaining.starts_with("&&") {
                (ConditionToken::And, 2)
            } else if remaining.starts_with("||") {
                (ConditionToken::Or, 2)
            } else if remaining.starts_with("==") {
                (ConditionToken::Eq, 2)
            } else if remaining.starts_with("!=") {
                (ConditionToken::Ne, 2)
            } else if remaining.starts_with("<=") {
                (ConditionToken::Le, 2)
            } else if remaining.starts_with(">=") {
                (ConditionToken::Ge, 2)
            } else {
                match ch {
                    '!' => (ConditionToken::Not, 1),
                    '<' => (ConditionToken::Lt, 1),
                    '>' => (ConditionToken::Gt, 1),
                    '+' => (ConditionToken::Plus, 1),
                    '-' => (ConditionToken::Minus, 1),
                    '*' => (ConditionToken::Star, 1),
                    '/' => (ConditionToken::Slash, 1),
                    '%' => (ConditionToken::Percent, 1),
                    '(' => (ConditionToken::LParen, 1),
                    ')' => (ConditionToken::RParen, 1),
                    _ => return Err(format!("unexpected character `{ch}` in #if")),
                }
            };
            tokens.push(operator);
            index += length;
        }
    }
    Ok(tokens)
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum ConditionToken {
    Number(i64),
    Ident(String),
    LParen,
    RParen,
    Not,
    And,
    Or,
    Eq,
    Ne,
    Lt,
    Gt,
    Le,
    Ge,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
}

struct ConditionParser {
    tokens: Vec<ConditionToken>,
    index: usize,
}

impl ConditionParser {
    fn peek(&self) -> Option<&ConditionToken> {
        self.tokens.get(self.index)
    }

    fn eat(&mut self, token: &ConditionToken) -> bool {
        if self.peek() == Some(token) {
            self.index += 1;
            true
        } else {
            false
        }
    }

    fn parse_or(&mut self) -> Result<i64, String> {
        let mut value = self.parse_and()?;
        while self.eat(&ConditionToken::Or) {
            let right = self.parse_and()?;
            value = i64::from(value != 0 || right != 0);
        }
        Ok(value)
    }

    fn parse_and(&mut self) -> Result<i64, String> {
        let mut value = self.parse_equality()?;
        while self.eat(&ConditionToken::And) {
            let right = self.parse_equality()?;
            value = i64::from(value != 0 && right != 0);
        }
        Ok(value)
    }

    fn parse_equality(&mut self) -> Result<i64, String> {
        let mut value = self.parse_relational()?;
        loop {
            if self.eat(&ConditionToken::Eq) {
                value = i64::from(value == self.parse_relational()?);
            } else if self.eat(&ConditionToken::Ne) {
                value = i64::from(value != self.parse_relational()?);
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_relational(&mut self) -> Result<i64, String> {
        let mut value = self.parse_additive()?;
        loop {
            if self.eat(&ConditionToken::Lt) {
                value = i64::from(value < self.parse_additive()?);
            } else if self.eat(&ConditionToken::Gt) {
                value = i64::from(value > self.parse_additive()?);
            } else if self.eat(&ConditionToken::Le) {
                value = i64::from(value <= self.parse_additive()?);
            } else if self.eat(&ConditionToken::Ge) {
                value = i64::from(value >= self.parse_additive()?);
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_additive(&mut self) -> Result<i64, String> {
        let mut value = self.parse_multiplicative()?;
        loop {
            if self.eat(&ConditionToken::Plus) {
                value = value.wrapping_add(self.parse_multiplicative()?);
            } else if self.eat(&ConditionToken::Minus) {
                value = value.wrapping_sub(self.parse_multiplicative()?);
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_multiplicative(&mut self) -> Result<i64, String> {
        let mut value = self.parse_unary()?;
        loop {
            if self.eat(&ConditionToken::Star) {
                value = value.wrapping_mul(self.parse_unary()?);
            } else if self.eat(&ConditionToken::Slash) {
                let right = self.parse_unary()?;
                if right == 0 {
                    return Err("division by zero in #if".to_string());
                }
                value /= right;
            } else if self.eat(&ConditionToken::Percent) {
                let right = self.parse_unary()?;
                if right == 0 {
                    return Err("division by zero in #if".to_string());
                }
                value %= right;
            } else {
                return Ok(value);
            }
        }
    }

    fn parse_unary(&mut self) -> Result<i64, String> {
        if self.eat(&ConditionToken::Not) {
            return Ok(i64::from(self.parse_unary()? == 0));
        }
        if self.eat(&ConditionToken::Minus) {
            return Ok(self.parse_unary()?.wrapping_neg());
        }
        self.parse_primary()
    }

    fn parse_primary(&mut self) -> Result<i64, String> {
        match self.tokens.get(self.index).cloned() {
            Some(ConditionToken::Number(value)) => {
                self.index += 1;
                Ok(value)
            }
            Some(ConditionToken::Ident(_)) => {
                self.index += 1;
                Ok(0)
            }
            Some(ConditionToken::LParen) => {
                self.index += 1;
                let value = self.parse_or()?;
                if !self.eat(&ConditionToken::RParen) {
                    return Err("missing `)` in #if".to_string());
                }
                Ok(value)
            }
            other => Err(format!("unexpected token in #if: {other:?}")),
        }
    }
}

fn system_header(name: &str) -> Option<&'static str> {
    match name {
        "stddef.h" => Some(
            "typedef unsigned long size_t;\ntypedef long ptrdiff_t;\n",
        ),
        "stdint.h" => Some(
            "typedef signed char int8_t;\ntypedef short int16_t;\ntypedef int int32_t;\ntypedef long long int64_t;\n\
             typedef unsigned char uint8_t;\ntypedef unsigned short uint16_t;\ntypedef unsigned int uint32_t;\ntypedef unsigned long long uint64_t;\n",
        ),
        "stdbool.h" => Some("#define bool _Bool\n#define true 1\n#define false 0\n"),
        "stdarg.h" | "limits.h" | "stdatomic.h" => Some(""),
        _ => None,
    }
}

fn join_continuations(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut chars = source.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&'\n') {
            chars.next();
            output.push(' ');
        } else if ch == '\\' && chars.peek() == Some(&'\r') {
            chars.next();
            if chars.peek() == Some(&'\n') {
                chars.next();
            }
            output.push(' ');
        } else {
            output.push(ch);
        }
    }
    output
}

fn strip_comments(source: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let bytes = source.as_bytes();
    let mut index = 0;
    let mut state = 0u8;
    while index < bytes.len() {
        let byte = bytes[index];
        match state {
            0 => {
                if byte == b'/' && bytes.get(index + 1) == Some(&b'/') {
                    state = 1;
                    index += 2;
                } else if byte == b'/' && bytes.get(index + 1) == Some(&b'*') {
                    state = 2;
                    index += 2;
                } else {
                    if byte == b'"' {
                        state = 3;
                    } else if byte == b'\'' {
                        state = 4;
                    }
                    out.push(byte as char);
                    index += 1;
                }
            }
            1 => {
                if byte == b'\n' {
                    out.push('\n');
                    state = 0;
                }
                index += 1;
            }
            2 => {
                if byte == b'*' && bytes.get(index + 1) == Some(&b'/') {
                    state = 0;
                    index += 2;
                } else {
                    if byte == b'\n' {
                        out.push('\n');
                    }
                    index += 1;
                }
            }
            3 => {
                out.push(byte as char);
                if byte == b'\\' {
                    if let Some(next) = bytes.get(index + 1) {
                        out.push(*next as char);
                        index += 2;
                        continue;
                    }
                }
                if byte == b'"' {
                    state = 0;
                }
                index += 1;
            }
            _ => {
                out.push(byte as char);
                if byte == b'\\' {
                    if let Some(next) = bytes.get(index + 1) {
                        out.push(*next as char);
                        index += 2;
                        continue;
                    }
                }
                if byte == b'\'' {
                    state = 0;
                }
                index += 1;
            }
        }
    }
    out
}

fn split_top_level(text: &str, separator: char) -> Vec<String> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in text.char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
            continue;
        }
        match ch {
            '"' => quoted = true,
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth -= 1,
            _ if ch == separator && depth == 0 => {
                parts.push(text[start..index].to_string());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].to_string());
    parts
}

fn matching_paren(text: &str, open: usize) -> Option<usize> {
    let mut depth = 0i32;
    let mut quoted = false;
    let mut escaped = false;
    for (index, ch) in text[open..].char_indices() {
        if quoted {
            if escaped {
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            }
            continue;
        }
        match ch {
            '"' => quoted = true,
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    return Some(open + index);
                }
            }
            _ => {}
        }
    }
    None
}

fn canonical_or_absolute(path: &Path) -> PathBuf {
    path.canonicalize().unwrap_or_else(|_| {
        if path.is_absolute() {
            path.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|current| current.join(path))
                .unwrap_or_else(|_| path.to_path_buf())
        }
    })
}
