//! Language-server foundation.
//!
//! The LSP is a thin adapter over the same compiler query database as the
//! command-line build. This crate starts with the two pieces that must be
//! correct before any JSON-RPC method is implemented: diagnostics from source
//! and the LSP `Content-Length` framing.

use std::io::{self, BufRead, Write};
use std::path::Path;

use saqima_common::Diagnostic;
use saqima_driver::{Compiler, DriverError, FunctionReuse};
use serde_json::{json, Value};

#[derive(Debug, Default, Clone)]
pub struct LanguageServer {
    compiler: Compiler,
}

impl LanguageServer {
    pub fn new() -> Self {
        Self {
            compiler: Compiler::new(),
        }
    }

    /// Open the language server with a persistent query database.
    pub fn with_query_database(path: impl AsRef<Path>) -> Result<Self, DriverError> {
        Ok(Self {
            compiler: Compiler::open_query_database(path)?,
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

    /// Parse and check a document without touching the filesystem.
    pub fn diagnostics(&self, uri: &str, source: &str) -> Vec<Value> {
        let output = self.compiler.check_source(source, uri);
        output.diagnostics.iter().map(diagnostic_to_lsp).collect()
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
        let diagnostics = output.diagnostics.iter().map(diagnostic_to_lsp).collect();
        (diagnostics, reuse)
    }
}

fn diagnostic_to_lsp(diagnostic: &Diagnostic) -> Value {
    let severity = match diagnostic.severity {
        saqima_common::Severity::Error => 1,
        saqima_common::Severity::Warning => 2,
        saqima_common::Severity::Note => 3,
        saqima_common::Severity::Help => 4,
    };
    let range = diagnostic
        .span
        .map(|span| {
            serde_json::json!({
                "start": { "line": 0, "character": span.start },
                "end": { "line": 0, "character": span.end },
            })
        })
        .unwrap_or_else(|| {
            serde_json::json!({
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
                                "definitionProvider": true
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
                    publish_diagnostics(server, writer, uri, text)?;
                }
            }
            Some("textDocument/hover") | Some("textDocument/definition") => {
                send(
                    writer,
                    &json!({ "jsonrpc": "2.0", "id": id, "result": Value::Null }),
                )?;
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
