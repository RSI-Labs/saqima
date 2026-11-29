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
            Some("textDocument/hover") | Some("textDocument/definition") => {
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": Value::Null }),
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
