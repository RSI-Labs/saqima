//! Language-server foundation.
//!
//! The LSP is a thin adapter over the same compiler query database as the
//! command-line build. This crate starts with the two pieces that must be
//! correct before any JSON-RPC method is implemented: diagnostics from source
//! and the LSP `Content-Length` framing.

use std::cell::RefCell;
use std::collections::BTreeMap;
use std::io::{self, BufRead, Write};
use std::path::Path;

use saqima_common::Diagnostic;
use saqima_driver::{Compiler, DriverError, FunctionReuse};
use saqima_lint::{lint_source_with, LintOptions, PARSE_ERROR};

mod hover;
mod semantic;
mod symbols;
use serde_json::{json, Value};

#[derive(Debug, Default, Clone)]
pub struct LanguageServer {
    compiler: Compiler,
    /// Latest text for each open document. LSP formatting and code actions use
    /// this snapshot rather than re-reading files from disk.
    documents: RefCell<BTreeMap<String, String>>,
}

impl LanguageServer {
    pub fn new() -> Self {
        Self {
            compiler: Compiler::new(),
            documents: RefCell::new(BTreeMap::new()),
        }
    }

    /// Open the language server with a persistent query database.
    pub fn with_query_database(path: impl AsRef<Path>) -> Result<Self, DriverError> {
        Ok(Self {
            compiler: Compiler::open_query_database(path)?,
            documents: RefCell::new(BTreeMap::new()),
        })
    }

    pub fn query_hits(&self) -> u64 {
        self.compiler.query_hits()
    }

    pub fn query_misses(&self) -> u64 {
        self.compiler.query_misses()
    }

    pub fn query_stats(&self) -> Option<saqima_driver::QueryStats> {
        self.compiler.query_stats()
    }

    /// Store the latest text of an open document.
    pub fn set_document(&self, uri: &str, source: &str) {
        self.documents
            .borrow_mut()
            .insert(uri.to_string(), source.to_string());
    }

    /// Remove a closed document.
    pub fn remove_document(&self, uri: &str) {
        self.documents.borrow_mut().remove(uri);
    }

    pub fn document(&self, uri: &str) -> Option<String> {
        self.documents.borrow().get(uri).cloned()
    }

    /// Compute the edits for `textDocument/formatting`.
    ///
    /// Returns `None` when the document is unknown or cannot be parsed, and an
    /// empty array when it is already canonical.
    pub fn format_document(&self, uri: &str) -> Option<Vec<Value>> {
        let source = self.document(uri)?;
        let formatted = saqima_format::format_source(&source).ok()?;
        if formatted == source {
            return Some(Vec::new());
        }
        Some(vec![json!({
            "range": full_document_range(&source),
            "newText": formatted,
        })])
    }

    /// Compute machine-applicable lint quick fixes for `textDocument/codeAction`.
    pub fn code_actions(&self, uri: &str) -> Vec<Value> {
        let Some(source) = self.document(uri) else {
            return Vec::new();
        };
        let output = lint_source_with(&source, &LintOptions::default());
        output
            .diagnostics
            .iter()
            .filter_map(|diagnostic| {
                let fix = diagnostic.fix.as_ref()?;
                Some(json!({
                    "title": format!("Fix {}: {}", diagnostic.rule, diagnostic.message),
                    "kind": "quickfix",
                    "isPreferred": diagnostic.rule == saqima_lint::MISSING_DOCS,
                    "diagnostics": [lint_to_lsp(diagnostic, &source)],
                    "edit": {
                        "changes": {
                            uri: [{
                                "range": span_to_range(&source, fix.span),
                                "newText": &fix.replacement,
                            }]
                        }
                    }
                }))
            })
            .collect()
    }

    /// LSP semantic-token data for the entire document.
    pub fn semantic_tokens(&self, uri: &str) -> Option<Vec<u32>> {
        let source = self.document(uri)?;
        Some(semantic::semantic_tokens(&source))
    }

    /// Hover type/signature information for the symbol at `position`.
    pub fn hover(&self, uri: &str, line: usize, character: usize) -> Option<Value> {
        let source = self.document(uri)?;
        let offset = symbols::offset_at(&source, line, character);
        let (name, span) = symbols::identifier_at(&source, offset)?;
        let index = symbols::SymbolIndex::build(&source)?;
        let definition = index.resolve(&name, offset)?;
        let checked = self.compiler.check_source(&source, uri);
        let text = checked
            .typed
            .as_ref()
            .and_then(|program| hover::hover(program, &name, offset, definition.kind))
            .unwrap_or_else(|| definition.detail.clone());
        Some(json!({
            "contents": {
                "kind": "markdown",
                "value": format!("```saqima\n{text}\n```"),
            },
            "range": span_to_range(&source, span),
        }))
    }

    /// Signature help for the innermost call at `position`.
    pub fn signature_help(&self, uri: &str, line: usize, character: usize) -> Option<Value> {
        let source = self.document(uri)?;
        let offset = symbols::offset_at(&source, line, character);
        let checked = self.compiler.check_source(&source, uri);
        let program = checked.typed.as_ref()?;
        let help = hover::signature_help(program, offset)?;
        let parameters: Vec<Value> = help
            .parameters
            .iter()
            .map(|parameter| json!({ "label": parameter }))
            .collect();
        Some(json!({
            "signatures": [{
                "label": help.label,
                "parameters": parameters,
            }],
            "activeSignature": 0,
            "activeParameter": help.active_parameter,
        }))
    }

    /// Completion items for the identifier prefix at `position`.
    pub fn completions(&self, uri: &str, line: usize, character: usize) -> Vec<Value> {
        let Some(source) = self.document(uri) else {
            return Vec::new();
        };
        // Keep keyword/builtin completion working while the user is editing an
        // incomplete document; the AST index is only added when parsing works.
        let index = symbols::SymbolIndex::build(&source).unwrap_or_default();
        let offset = symbols::offset_at(&source, line, character);
        let prefix = symbols::prefix_at(&source, offset);
        index
            .completions(offset, &prefix)
            .into_iter()
            .map(|item| {
                json!({
                    "label": item.label,
                    "kind": item.kind,
                    "detail": item.detail,
                    "sortText": format!("{:02}:{}", item.kind, item.detail),
                })
            })
            .collect()
    }

    /// Resolve the symbol at `position` to its declaration.
    pub fn definition(&self, uri: &str, line: usize, character: usize) -> Option<Value> {
        let source = self.document(uri)?;
        let index = symbols::SymbolIndex::build(&source)?;
        let offset = symbols::offset_at(&source, line, character);
        let (name, _) = symbols::identifier_at(&source, offset)?;
        let definition = index.resolve(&name, offset)?;
        Some(json!({
            "uri": uri,
            "range": span_to_range(&source, definition.span),
        }))
    }

    /// Prepare a rename at `position`.
    pub fn prepare_rename(&self, uri: &str, line: usize, character: usize) -> Option<Value> {
        let source = self.document(uri)?;
        let index = symbols::SymbolIndex::build(&source)?;
        let offset = symbols::offset_at(&source, line, character);
        let (name, span) = symbols::identifier_at(&source, offset)?;
        index.resolve(&name, offset)?;
        Some(json!({
            "range": span_to_range(&source, span),
            "placeholder": name,
        }))
    }

    /// Rename the symbol at `position` throughout its lexical scope.
    ///
    /// Global declarations are renamed at every matching identifier token; local
    /// declarations are restricted to their enclosing function. This is a
    /// name-based v0 implementation, not type-directed rename.
    pub fn rename(
        &self,
        uri: &str,
        line: usize,
        character: usize,
        new_name: &str,
    ) -> Option<Value> {
        if !symbols::is_valid_identifier(new_name) {
            return None;
        }
        let source = self.document(uri)?;
        let index = symbols::SymbolIndex::build(&source)?;
        let offset = symbols::offset_at(&source, line, character);
        let (name, _) = symbols::identifier_at(&source, offset)?;
        let definition = index.resolve(&name, offset)?;
        let scope = if definition.local {
            definition.scope
        } else {
            None
        };
        let occurrences = symbols::occurrences(&source, &name, scope);
        if occurrences.is_empty() {
            return None;
        }
        let edits: Vec<Value> = occurrences
            .into_iter()
            .map(|span| {
                json!({
                    "range": span_to_range(&source, span),
                    "newText": new_name,
                })
            })
            .collect();
        Some(json!({
            "changes": { uri: edits }
        }))
    }

    /// Compiler diagnostics plus linter warnings. Linter parse errors are
    /// omitted because the compiler already reports the syntax error.
    pub fn diagnostics(&self, uri: &str, source: &str) -> Vec<Value> {
        let output = self.compiler.check_source(source, uri);
        let mut diagnostics: Vec<Value> = output
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic_to_lsp(diagnostic, source))
            .collect();
        let lint = lint_source_with(source, &LintOptions::default());
        diagnostics.extend(
            lint.diagnostics
                .iter()
                .filter(|diagnostic| diagnostic.rule != PARSE_ERROR)
                .map(|diagnostic| lint_to_lsp(diagnostic, source)),
        );
        diagnostics
    }

    pub fn check(&self, uri: &str, source: &str) -> saqima_driver::CheckOutput {
        self.compiler.check_source(source, uri)
    }

    /// Diagnostics plus the function-granular reuse report for this edit.
    ///
    /// The report is `None` when the server has no query database or checking
    /// failed. It lets an editor refresh only the functions whose canonical IR
    /// changed instead of treating the whole module as new.
    pub fn diagnostics_incremental(
        &self,
        uri: &str,
        source: &str,
    ) -> (Vec<Value>, Option<FunctionReuse>) {
        let (output, reuse) = self.compiler.check_incremental(source, uri);
        let diagnostics = output
            .diagnostics
            .iter()
            .map(|diagnostic| diagnostic_to_lsp(diagnostic, source))
            .collect();
        (diagnostics, reuse)
    }
}

fn diagnostic_to_lsp(diagnostic: &Diagnostic, source: &str) -> Value {
    let severity = match diagnostic.severity {
        saqima_common::Severity::Error => 1,
        saqima_common::Severity::Warning => 2,
        saqima_common::Severity::Note => 3,
        saqima_common::Severity::Help => 4,
    };
    let range = diagnostic
        .span
        .map(|span| span_to_range(source, span))
        .unwrap_or_else(|| {
            json!({
                "start": { "line": 0, "character": 0 },
                "end": { "line": 0, "character": 0 },
            })
        });
    serde_json::json!({
        "range": range,
        "severity": severity,
        "code": &diagnostic.code,
        "source": "saqima",
        "message": &diagnostic.message,
    })
}

fn lint_to_lsp(diagnostic: &saqima_lint::LintDiagnostic, source: &str) -> Value {
    let severity = match diagnostic.severity {
        saqima_common::Severity::Error => 1,
        saqima_common::Severity::Warning => 2,
        saqima_common::Severity::Note => 3,
        saqima_common::Severity::Help => 4,
    };
    json!({
        "range": span_to_range(source, diagnostic.span),
        "severity": severity,
        "code": &diagnostic.rule,
        "source": "saqlint",
        "message": &diagnostic.message,
    })
}

fn lsp_position(message: &Value, pointer: &str) -> (usize, usize) {
    let line = message
        .pointer(&format!("{pointer}/line"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let character = message
        .pointer(&format!("{pointer}/character"))
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    (line, character)
}

fn span_to_range(source: &str, span: saqima_common::Span) -> Value {
    json!({
        "start": position_to_lsp(source, span.start),
        "end": position_to_lsp(source, span.end),
    })
}

fn position_to_lsp(source: &str, offset: usize) -> Value {
    let offset = offset.min(source.len());
    let before = &source[..offset];
    let line = before.bytes().filter(|byte| *byte == b'\n').count();
    let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
    // LSP columns are UTF-16 code units.
    let character = source[line_start..offset].encode_utf16().count();
    json!({ "line": line, "character": character })
}

fn full_document_range(source: &str) -> Value {
    json!({
        "start": { "line": 0, "character": 0 },
        "end": position_to_lsp(source, source.len()),
    })
}

/// Read one `Content-Length` framed LSP message.
pub fn read_message<R: BufRead>(reader: &mut R) -> io::Result<Option<Vec<u8>>> {
    let mut content_length: Option<usize> = None;
    let mut line = String::new();
    loop {
        line.clear();
        let read = reader.read_line(&mut line)?;
        if read == 0 {
            return Ok(None);
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            break;
        }
        if let Some(value) = trimmed.strip_prefix("Content-Length:") {
            content_length = value.trim().parse().ok();
        }
    }

    let length = content_length
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing Content-Length"))?;
    let mut body = vec![0u8; length];
    reader.read_exact(&mut body)?;
    Ok(Some(body))
}

/// Write one `Content-Length` framed LSP message.
pub fn write_message<W: Write>(writer: &mut W, body: &[u8]) -> io::Result<()> {
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())?;
    writer.write_all(body)?;
    writer.flush()
}

/// Run the JSON-RPC loop over any reader/writer pair.
pub fn run_loop<R: BufRead, W: Write>(
    server: &LanguageServer,
    reader: &mut R,
    writer: &mut W,
) -> io::Result<()> {
    while let Some(body) = read_message(reader)? {
        let message: Value = match serde_json::from_slice(&body) {
            Ok(message) => message,
            Err(error) => {
                send(
                    writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": Value::Null,
                        "error": { "code": -32700, "message": error.to_string() }
                    }),
                )?;
                continue;
            }
        };

        let method = message.get("method").and_then(Value::as_str);
        let id = message.get("id").cloned();
        match method {
            Some("initialize") => {
                send(
                    writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": {
                            "capabilities": {
                                "textDocumentSync": 1,
                                "hoverProvider": true,
                                "definitionProvider": true,
                                "completionProvider": {
                                    "triggerCharacters": [".", ":"]
                                },
                                "signatureHelpProvider": {
                                    "triggerCharacters": ["(", ","]
                                },
                                "semanticTokensProvider": {
                                    "legend": {
                                        "tokenTypes": semantic::TOKEN_TYPES,
                                        "tokenModifiers": semantic::TOKEN_MODIFIERS
                                    },
                                    "full": true
                                },
                                "renameProvider": {
                                    "prepareProvider": true
                                },
                                "documentFormattingProvider": true,
                                "codeActionProvider": true
                            },
                            "serverInfo": {
                                "name": "saqima-lsp",
                                "version": env!("CARGO_PKG_VERSION")
                            }
                        }
                    }),
                )?;
            }
            Some("initialized") => {}
            Some("shutdown") => {
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": Value::Null }),
                )?;
            }
            Some("exit") => break,
            Some("textDocument/didOpen") => {
                if let Some(params) = message.get("params") {
                    let uri = params
                        .pointer("/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let text = params
                        .pointer("/textDocument/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    server.set_document(uri, text);
                    publish_diagnostics(server, writer, uri, text)?;
                }
            }
            Some("textDocument/didChange") => {
                if let Some(params) = message.get("params") {
                    let uri = params
                        .pointer("/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let text = params
                        .pointer("/contentChanges/0/text")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    server.set_document(uri, text);
                    publish_diagnostics(server, writer, uri, text)?;
                }
            }
            Some("textDocument/hover") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (line, character) = lsp_position(&message, "/params/position");
                let result = server.hover(uri, line, character).unwrap_or(Value::Null);
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/signatureHelp") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (line, character) = lsp_position(&message, "/params/position");
                let result = server
                    .signature_help(uri, line, character)
                    .unwrap_or(Value::Null);
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/definition") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (line, character) = lsp_position(&message, "/params/position");
                let result = server
                    .definition(uri, line, character)
                    .unwrap_or(Value::Null);
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/completion") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (line, character) = lsp_position(&message, "/params/position");
                let result: Vec<Value> = server.completions(uri, line, character);
                send(
                    writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": { "isIncomplete": false, "items": result }
                    }),
                )?;
            }
            Some("textDocument/prepareRename") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (line, character) = lsp_position(&message, "/params/position");
                let result = server
                    .prepare_rename(uri, line, character)
                    .unwrap_or(Value::Null);
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/rename") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let (line, character) = lsp_position(&message, "/params/position");
                let new_name = message
                    .pointer("/params/newName")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let result = server
                    .rename(uri, line, character, new_name)
                    .unwrap_or(Value::Null);
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/semanticTokens/full") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let result = match server.semantic_tokens(uri) {
                    Some(data) => json!({ "data": data }),
                    None => Value::Null,
                };
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/formatting") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let result = match server.format_document(uri) {
                    Some(edits) => Value::Array(edits),
                    None => Value::Null,
                };
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": result }),
                )?;
            }
            Some("textDocument/codeAction") => {
                let uri = message
                    .pointer("/params/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                send(
                    writer,
                    &json!({
                        "jsonrpc": "2.0",
                        "id": id,
                        "result": Value::Array(server.code_actions(uri)),
                    }),
                )?;
            }
            Some("textDocument/didClose") => {
                if let Some(params) = message.get("params") {
                    let uri = params
                        .pointer("/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    server.remove_document(uri);
                    send(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "method": "textDocument/publishDiagnostics",
                            "params": { "uri": uri, "diagnostics": [] }
                        }),
                    )?;
                }
            }
            Some(other) => {
                if let Some(id) = id {
                    send(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "error": {
                                "code": -32601,
                                "message": format!("method `{other}` is not implemented")
                            }
                        }),
                    )?;
                }
            }
            None => {}
        }
    }
    Ok(())
}

/// Run the language server over stdin/stdout.
pub fn run_stdio() -> io::Result<()> {
    let server = LanguageServer::new();
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = stdin.lock();
    let mut writer = stdout.lock();
    run_loop(&server, &mut reader, &mut writer)
}

fn publish_diagnostics<W: Write>(
    server: &LanguageServer,
    writer: &mut W,
    uri: &str,
    text: &str,
) -> io::Result<()> {
    let diagnostics = server.diagnostics(uri, text);
    send(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/publishDiagnostics",
            "params": { "uri": uri, "diagnostics": diagnostics }
        }),
    )
}

fn send<W: Write>(writer: &mut W, value: &Value) -> io::Result<()> {
    let body = serde_json::to_vec(value)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    write_message(writer, &body)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diagnostics_are_structured() {
        let server = LanguageServer::new();
        let diagnostics = server.diagnostics("file:///demo.sqi", "module demo; fn f( { }");
        assert_eq!(diagnostics.len(), 1);
        assert_eq!(diagnostics[0]["source"], "saqima");
        assert_eq!(diagnostics[0]["severity"], 1);
    }

    fn decode_messages(output: Vec<u8>) -> Vec<Value> {
        let mut cursor = std::io::Cursor::new(output);
        let mut messages = Vec::new();
        while let Some(body) = read_message(&mut cursor).unwrap() {
            messages.push(serde_json::from_slice(&body).unwrap());
        }
        messages
    }

    fn response(messages: &[Value], id: i64) -> &Value {
        messages
            .iter()
            .find(|message| message["id"] == id)
            .expect("response")
    }

    const SYMBOLS_SOURCE: &str = "module demo;\n\nfn add(a: i32, b: i32) -> i32 { a + b }\n\nfn main() -> i32 {\n    let value = 1;\n    add(value, 2)\n}\n";

    fn position_of(source: &str, needle: &str, delta: usize) -> (usize, usize) {
        let offset = source.find(needle).expect("needle") + delta;
        let before = &source[..offset];
        let line = before.bytes().filter(|byte| *byte == b'\n').count();
        let line_start = before.rfind('\n').map(|index| index + 1).unwrap_or(0);
        let character = source[line_start..offset].encode_utf16().count();
        (line, character)
    }

    #[test]
    fn semantic_tokens_classify_the_document() {
        let server = LanguageServer::new();
        let uri = "file:///semantic.sqi";
        let source = "module demo;\n// note\nstruct Point { x: i32 }\nfn add(value: i32) -> i32 { value + 1 }\n";
        server.set_document(uri, source);
        let data = server.semantic_tokens(uri).expect("semantic tokens");
        assert!(!data.is_empty());
        assert_eq!(data.len() % 5, 0);
        let types = data.chunks(5).map(|chunk| chunk[3]).collect::<Vec<_>>();
        // struct=2, function=11, keyword=14, comment=16, number=18.
        assert!(types.contains(&2));
        assert!(types.contains(&11));
        assert!(types.contains(&14));
        assert!(types.contains(&16));
        assert!(types.contains(&18));
        assert_eq!(
            server.semantic_tokens(uri).unwrap(),
            data,
            "semantic tokens must be deterministic"
        );
        assert!(server.semantic_tokens("file:///missing.sqi").is_none());
    }

    #[test]
    fn semantic_tokens_survive_incomplete_source_and_multiline_comments() {
        let server = LanguageServer::new();
        server.set_document(
            "file:///broken.sqi",
            "module demo;\n/* first\n second */\nfn main( {",
        );
        let data = server.semantic_tokens("file:///broken.sqi").unwrap();
        assert_eq!(data.len() % 5, 0);
        assert!(!data.is_empty());
    }

    #[test]
    fn json_rpc_semantic_tokens_full() {
        let source = "module demo;\nstruct Point { x: i32 }\nfn main() -> i32 { 1 }\n";
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        let open = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": "file:///semantic.sqi", "text": source } }
        });
        write_message(&mut input, serde_json::to_vec(&open).unwrap().as_slice()).unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":2,"method":"textDocument/semanticTokens/full","params":{"textDocument":{"uri":"file:///semantic.sqi"}}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":3,"method":"shutdown","params":null}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();

        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&LanguageServer::new(), &mut reader, &mut output).unwrap();
        let messages = decode_messages(output);
        let init = response(&messages, 1);
        assert_eq!(
            init["result"]["capabilities"]["semanticTokensProvider"]["full"],
            true
        );
        assert!(
            init["result"]["capabilities"]["semanticTokensProvider"]["legend"]["tokenTypes"]
                .as_array()
                .is_some_and(|types| types.iter().any(|value| value == "struct"))
        );
        let semantic = response(&messages, 2);
        let data = semantic["result"]["data"].as_array().unwrap();
        assert!(!data.is_empty());
        assert_eq!(data.len() % 5, 0);
    }

    #[test]
    fn hover_shows_local_and_function_types() {
        let server = LanguageServer::new();
        let uri = "file:///hover.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);
        let (line, character) = position_of(SYMBOLS_SOURCE, "value, 2", 0);
        let hover = server.hover(uri, line, character).expect("local hover");
        let text = hover["contents"]["value"].as_str().unwrap();
        assert!(text.contains("let value: i32"), "{text}");

        let (line, character) = position_of(SYMBOLS_SOURCE, "add(value", 0);
        let hover = server.hover(uri, line, character).expect("function hover");
        let text = hover["contents"]["value"].as_str().unwrap();
        assert!(text.contains("fn add"), "{text}");
        assert!(text.contains("i32"), "{text}");
    }

    #[test]
    fn hover_shows_struct_fields_and_handles_unknown_symbols() {
        let server = LanguageServer::new();
        let uri = "file:///hover-struct.sqi";
        let source = "module demo;\nstruct Point { x: i32 }\nfn main() -> i32 { let p = Point { x: 1 }; p.x }\n";
        server.set_document(uri, source);
        let (line, character) = position_of(source, "Point {", 0);
        let hover = server.hover(uri, line, character).expect("struct hover");
        assert!(hover["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("struct Point"));
        let (line, character) = position_of(source, "module", 0);
        assert!(server.hover(uri, line, character).is_none());
        assert!(server.hover("file:///missing.sqi", 0, 0).is_none());
    }

    #[test]
    fn signature_help_tracks_the_active_argument() {
        let server = LanguageServer::new();
        let uri = "file:///signature.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);
        let needle = "add(value, ";
        let (line, character) = position_of(SYMBOLS_SOURCE, needle, needle.len());
        let help = server
            .signature_help(uri, line, character)
            .expect("signature help");
        assert_eq!(help["activeParameter"], 1);
        assert!(help["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("fn add"));
        assert_eq!(
            help["signatures"][0]["parameters"]
                .as_array()
                .unwrap()
                .len(),
            2
        );

        let (line, character) = position_of(SYMBOLS_SOURCE, "let value", 4);
        assert!(server.signature_help(uri, line, character).is_none());
        assert!(server.signature_help("file:///missing.sqi", 0, 0).is_none());
    }

    #[test]
    fn signature_help_skips_method_receivers() {
        let server = LanguageServer::new();
        let uri = "file:///method-signature.sqi";
        let source = "module demo;\nstruct Counter { value: i32 }\nimpl Counter { fn add(&mut self, delta: i32) -> i32 { self.value = self.value + delta; self.value } }\nfn main() -> i32 { let mut c = Counter { value: 1 }; c.add(2) }\n";
        server.set_document(uri, source);
        let needle = "c.add(";
        let (line, character) = position_of(source, needle, needle.len());
        let help = server
            .signature_help(uri, line, character)
            .expect("method signature");
        assert!(help["signatures"][0]["label"]
            .as_str()
            .unwrap()
            .contains("delta: i32"));
        assert_eq!(
            help["signatures"][0]["parameters"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn json_rpc_hover_and_signature_help() {
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        let open = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": "file:///hover.sqi", "text": SYMBOLS_SOURCE } }
        });
        write_message(&mut input, serde_json::to_vec(&open).unwrap().as_slice()).unwrap();
        let value_position = position_of(SYMBOLS_SOURCE, "value, 2", 0);
        let hover = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/hover",
            "params": {
                "textDocument": { "uri": "file:///hover.sqi" },
                "position": { "line": value_position.0, "character": value_position.1 },
            }
        });
        write_message(&mut input, serde_json::to_vec(&hover).unwrap().as_slice()).unwrap();
        let needle = "add(value, ";
        let call_position = position_of(SYMBOLS_SOURCE, needle, needle.len());
        let signature = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/signatureHelp",
            "params": {
                "textDocument": { "uri": "file:///hover.sqi" },
                "position": { "line": call_position.0, "character": call_position.1 },
            }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&signature).unwrap().as_slice(),
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":4,"method":"shutdown","params":null}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();

        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&LanguageServer::new(), &mut reader, &mut output).unwrap();
        let messages = decode_messages(output);
        let init = response(&messages, 1);
        assert!(init["result"]["capabilities"]["hoverProvider"]
            .as_bool()
            .unwrap());
        assert!(init["result"]["capabilities"]["signatureHelpProvider"].is_object());
        let hover = response(&messages, 2);
        assert!(hover["result"]["contents"]["value"]
            .as_str()
            .unwrap()
            .contains("let value: i32"));
        let signature = response(&messages, 3);
        assert_eq!(signature["result"]["activeParameter"], 1);
    }

    #[test]
    fn completion_lists_symbols_locals_and_keywords() {
        let server = LanguageServer::new();
        let uri = "file:///symbols.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);
        let (line, character) = position_of(SYMBOLS_SOURCE, "add(value", 0);
        let items = server.completions(uri, line, character);
        assert!(items.iter().any(|item| item["label"] == "add"));
        assert!(items.iter().any(|item| item["label"] == "value"));
        assert!(items.iter().any(|item| item["label"] == "assert"));
        assert!(items.iter().any(|item| item["label"] == "fn"));

        let (line, character) = position_of(SYMBOLS_SOURCE, "add(value", 2);
        let items = server.completions(uri, line, character);
        assert!(items.iter().any(|item| item["label"] == "add"));
        assert!(!items.iter().any(|item| item["label"] == "fn"));
        assert!(server.completions("file:///missing.sqi", 0, 0).is_empty());

        // Incomplete source still gets keyword completion.
        server.set_document("file:///broken.sqi", "module demo; fn main( {");
        let items = server.completions("file:///broken.sqi", 0, 0);
        assert!(items.iter().any(|item| item["label"] == "fn"));
    }

    #[test]
    fn definition_resolves_functions_and_locals() {
        let server = LanguageServer::new();
        let uri = "file:///symbols.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);

        let (line, character) = position_of(SYMBOLS_SOURCE, "add(value", 0);
        let definition = server
            .definition(uri, line, character)
            .expect("function definition");
        assert_eq!(definition["uri"], uri);
        assert_eq!(definition["range"]["start"]["line"], 2);
        assert_eq!(definition["range"]["start"]["character"], 3);

        let (line, character) = position_of(SYMBOLS_SOURCE, "value, 2", 0);
        let definition = server
            .definition(uri, line, character)
            .expect("local definition");
        assert_eq!(definition["range"]["start"]["line"], 5);
        assert_eq!(definition["range"]["start"]["character"], 8);
    }

    #[test]
    fn definition_and_rename_return_null_for_unknown_symbols() {
        let server = LanguageServer::new();
        let uri = "file:///symbols.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);
        let (line, character) = position_of(SYMBOLS_SOURCE, "module", 1);
        assert!(server.definition(uri, line, character).is_none());
        assert!(server.rename(uri, line, character, "other").is_none());
        assert!(server.definition("file:///missing.sqi", 0, 0).is_none());
    }

    #[test]
    fn rename_rewrites_declaration_and_uses() {
        let server = LanguageServer::new();
        let uri = "file:///symbols.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);
        let (line, character) = position_of(SYMBOLS_SOURCE, "add(value", 0);
        let edit = server.rename(uri, line, character, "sum").expect("rename");
        let edits = edit["changes"][uri].as_array().expect("edits");
        assert_eq!(edits.len(), 2);
        assert!(edits.iter().all(|edit| edit["newText"] == "sum"));

        let (line, character) = position_of(SYMBOLS_SOURCE, "value, 2", 0);
        let edit = server
            .rename(uri, line, character, "amount")
            .expect("local rename");
        let edits = edit["changes"][uri].as_array().unwrap();
        assert_eq!(edits.len(), 2);
    }

    #[test]
    fn rename_rejects_invalid_identifiers_and_prepares_ranges() {
        let server = LanguageServer::new();
        let uri = "file:///symbols.sqi";
        server.set_document(uri, SYMBOLS_SOURCE);
        let (line, character) = position_of(SYMBOLS_SOURCE, "add(value", 0);
        assert!(server.rename(uri, line, character, "let").is_none());
        assert!(server.rename(uri, line, character, "1bad").is_none());
        let prepared = server
            .prepare_rename(uri, line, character)
            .expect("prepare rename");
        assert_eq!(prepared["placeholder"], "add");
        assert_eq!(prepared["range"]["start"]["line"], 6);
    }

    #[test]
    fn json_rpc_completion_definition_rename() {
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        let open = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": "file:///symbols.sqi", "text": SYMBOLS_SOURCE } }
        });
        write_message(&mut input, serde_json::to_vec(&open).unwrap().as_slice()).unwrap();
        let position = position_of(SYMBOLS_SOURCE, "add(value", 0);
        let position_json = json!({ "line": position.0, "character": position.1 });
        for (id, method) in [
            (2, "textDocument/completion"),
            (3, "textDocument/definition"),
            (4, "textDocument/prepareRename"),
        ] {
            let request = json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": method,
                "params": {
                    "textDocument": { "uri": "file:///symbols.sqi" },
                    "position": position_json,
                }
            });
            write_message(&mut input, serde_json::to_vec(&request).unwrap().as_slice()).unwrap();
        }
        let rename = json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": "file:///symbols.sqi" },
                "position": position_json,
                "newName": "sum",
            }
        });
        write_message(&mut input, serde_json::to_vec(&rename).unwrap().as_slice()).unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":6,"method":"shutdown","params":null}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();

        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&LanguageServer::new(), &mut reader, &mut output).unwrap();
        let messages = decode_messages(output);
        let init = response(&messages, 1);
        assert!(init["result"]["capabilities"]["completionProvider"].is_object());
        assert_eq!(
            init["result"]["capabilities"]["renameProvider"]["prepareProvider"],
            true
        );
        let completion = response(&messages, 2);
        assert!(completion["result"]["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["label"] == "add"));
        let definition = response(&messages, 3);
        assert_eq!(definition["result"]["range"]["start"]["line"], 2);
        let prepared = response(&messages, 4);
        assert_eq!(prepared["result"]["placeholder"], "add");
        let rename = response(&messages, 5);
        assert_eq!(
            rename["result"]["changes"]["file:///symbols.sqi"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
    }

    #[test]
    fn formatting_returns_a_full_document_edit() {
        let server = LanguageServer::new();
        let uri = "file:///fmt.sqi";
        let source = "module demo; fn main()->i32{1}\n";
        server.set_document(uri, source);
        let edits = server.format_document(uri).expect("format edits");
        assert_eq!(edits.len(), 1);
        assert_eq!(
            edits[0]["newText"],
            saqima_format::format_source(source).unwrap()
        );
        assert_eq!(edits[0]["range"]["start"]["line"], 0);
        assert_eq!(edits[0]["range"]["start"]["character"], 0);
    }

    #[test]
    fn formatting_returns_none_for_invalid_or_unknown_documents() {
        let server = LanguageServer::new();
        assert!(server.format_document("file:///missing.sqi").is_none());
        server.set_document("file:///bad.sqi", "module demo; fn main( {");
        assert!(server.format_document("file:///bad.sqi").is_none());
    }

    #[test]
    fn code_actions_include_machine_applicable_lint_fixes() {
        let server = LanguageServer::new();
        let uri = "file:///lint.sqi";
        server.set_document(uri, "module demo;\n\npub struct Point { pub x: i32 }\n");
        let actions = server.code_actions(uri);
        let action = actions
            .iter()
            .find(|action| {
                action["title"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("missing-docs")
            })
            .expect("missing-docs fix");
        assert_eq!(action["kind"], "quickfix");
        let edit = &action["edit"]["changes"][uri][0];
        assert!(edit["newText"].as_str().unwrap().contains("///"));
        assert_eq!(edit["range"]["start"]["line"], 2);
    }

    #[test]
    fn code_actions_are_empty_for_clean_or_unknown_documents() {
        let server = LanguageServer::new();
        assert!(server.code_actions("file:///missing.sqi").is_empty());
        server.set_document(
            "file:///clean.sqi",
            "module demo;\n/// Point.\npub struct Point { pub x: i32 }\nfn main() -> i32 { let x = 1; x }\n",
        );
        assert!(server.code_actions("file:///clean.sqi").is_empty());
    }

    #[test]
    fn json_rpc_formats_and_offers_code_actions() {
        let source = "module demo;\n\npub struct Point { pub x: i32 }\n";
        let changed = "module demo;\n\npub struct Point { pub x: i32, pub y: i32 }\n";
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        let open = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": "file:///demo.sqi", "text": source } }
        });
        write_message(&mut input, serde_json::to_vec(&open).unwrap().as_slice()).unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":2,"method":"textDocument/formatting","params":{"textDocument":{"uri":"file:///demo.sqi"},"options":{"tabSize":1,"insertSpaces":true}}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":3,"method":"textDocument/codeAction","params":{"textDocument":{"uri":"file:///demo.sqi"},"range":{"start":{"line":0,"character":0},"end":{"line":0,"character":0}},"context":{"diagnostics":[]}}}"#,
        )
        .unwrap();
        let change = serde_json::json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": "file:///demo.sqi" },
                "contentChanges": [{ "text": changed }]
            }
        });
        write_message(&mut input, serde_json::to_vec(&change).unwrap().as_slice()).unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":4,"method":"textDocument/formatting","params":{"textDocument":{"uri":"file:///demo.sqi"},"options":{}}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":"file:///demo.sqi"}}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":5,"method":"shutdown","params":null}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();

        let server = LanguageServer::new();
        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&server, &mut reader, &mut output).unwrap();
        let messages = decode_messages(output);
        let initialize = response(&messages, 1);
        assert_eq!(
            initialize["result"]["capabilities"]["documentFormattingProvider"],
            true
        );
        assert_eq!(
            initialize["result"]["capabilities"]["codeActionProvider"],
            true
        );

        let formatting = response(&messages, 2);
        assert!(formatting["result"].is_array());
        assert_eq!(
            formatting["result"][0]["newText"],
            saqima_format::format_source(source).unwrap()
        );

        let actions = response(&messages, 3);
        assert!(actions["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|action| action["title"]
                .as_str()
                .unwrap_or_default()
                .contains("missing-docs")));

        let changed_format = response(&messages, 4);
        assert!(changed_format["result"][0]["newText"]
            .as_str()
            .unwrap()
            .contains("y: i32"));

        assert!(messages.iter().any(|message| {
            message["method"] == "textDocument/publishDiagnostics"
                && message["params"]["diagnostics"]
                    .as_array()
                    .is_some_and(|diagnostics| {
                        diagnostics
                            .iter()
                            .any(|diagnostic| diagnostic["code"] == "missing-docs")
                    })
        }));

        // didClose removes the document, so a later format returns null.
        let mut after_close = Vec::new();
        write_message(
            &mut after_close,
            br#"{"jsonrpc":"2.0","id":6,"method":"textDocument/formatting","params":{"textDocument":{"uri":"file:///demo.sqi"}}}"#,
        )
        .unwrap();
        write_message(
            &mut after_close,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();
        let mut reader = std::io::Cursor::new(after_close);
        let mut output = Vec::new();
        run_loop(&server, &mut reader, &mut output).unwrap();
        let messages = decode_messages(output);
        assert!(response(&messages, 6)["result"].is_null());
    }

    #[test]
    fn framing_roundtrip() {
        let mut buffer = Vec::new();
        write_message(&mut buffer, br#"{"jsonrpc":"2.0","id":1}"#).unwrap();
        let mut cursor = std::io::Cursor::new(buffer);
        let message = read_message(&mut cursor).unwrap().unwrap();
        assert_eq!(message, br#"{"jsonrpc":"2.0","id":1}"#);
    }

    #[test]
    fn missing_length_is_rejected() {
        let mut cursor = std::io::Cursor::new(b"\r\n".to_vec());
        assert!(read_message(&mut cursor).is_err());
    }

    #[test]
    fn json_rpc_loop_initializes_and_publishes_diagnostics() {
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///demo.sqi","text":"module demo; fn f( { }"}}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":2,"method":"shutdown","params":null}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();

        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&LanguageServer::new(), &mut reader, &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("textDocumentSync"));
        assert!(output.contains("documentFormattingProvider"));
        assert!(output.contains("codeActionProvider"));
        assert!(output.contains("textDocument/publishDiagnostics"));
        assert!(output.contains("SAQ0001"));
    }

    #[test]
    fn unknown_method_returns_an_error() {
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":9,"method":"workspace/unknown","params":{}}"#,
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"exit","params":null}"#,
        )
        .unwrap();
        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&LanguageServer::new(), &mut reader, &mut output).unwrap();
        let output = String::from_utf8(output).unwrap();
        assert!(output.contains("-32601"));
    }
}

#[cfg(test)]
mod query_tests {
    use super::*;

    #[test]
    fn diagnostics_are_memoized_in_the_persistent_database() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lsp-query.db");
        let server = LanguageServer::with_query_database(&path).unwrap();
        let source = "module demo; fn f() -> i32 { 42 }";
        let first = server.diagnostics("file:///demo.sqi", source);
        assert!(first.is_empty());
        assert_eq!(server.query_misses(), 1);
        let second = server.diagnostics("file:///demo.sqi", source);
        assert!(second.is_empty());
        assert_eq!(server.query_hits(), 1);
        // One check row plus one function-body row.
        assert_eq!(server.query_stats().unwrap().entries, 2);

        let changed = server.diagnostics("file:///demo.sqi", "module demo; fn f() -> i32 { 43 }");
        assert!(changed.is_empty());
        assert_eq!(server.query_misses(), 2);
        // New check row and a new function-body row.
        assert_eq!(server.query_stats().unwrap().entries, 4);
    }
}

#[cfg(test)]
mod function_reuse_tests {
    use super::*;

    #[test]
    fn language_server_reports_only_the_changed_function() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("lsp-functions.db");
        let server = LanguageServer::with_query_database(&path).unwrap();
        let uri = "file:///reuse.sqi";
        let first = r#"
            module demo.reuse;
            fn stable(a: i32) -> i32 { a + 1 }
            fn changing(a: i32) -> i32 { a * 2 }
            fn main() -> i32 { stable(1) }
        "#;
        let (diagnostics, report) = server.diagnostics_incremental(uri, first);
        assert!(diagnostics.is_empty());
        let report = report.expect("function report");
        assert_eq!(report.invalidated.len(), 3);
        assert!(report.reused.is_empty());
        assert_eq!(report.bodies_checked.len(), 3);
        assert!(report.bodies_skipped.is_empty());

        let edited = first.replace("a * 2", "a * 3");
        let (diagnostics, report) = server.diagnostics_incremental(uri, &edited);
        assert!(diagnostics.is_empty());
        let report = report.expect("function report");
        assert_eq!(
            report.reused,
            std::collections::BTreeSet::from(["stable".to_string(), "main".to_string(),])
        );
        assert_eq!(
            report.invalidated,
            std::collections::BTreeSet::from(["changing".to_string(),])
        );
    }
}
