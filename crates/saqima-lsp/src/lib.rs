//! Language-server foundation.
//!
//! The LSP is a thin adapter over the same compiler query database as the
//! command-line build. This crate starts with the two pieces that must be
//! correct before any JSON-RPC method is implemented: diagnostics from source
//! and the LSP `Content-Length` framing.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, BufRead, Write};
use std::path::Path;
use std::sync::{Arc, Mutex};

use saqima_common::{CancellationToken, Diagnostic};
use saqima_driver::{Compiler, DriverError, FunctionReuse};
use saqima_lint::{lint_source_with, LintOptions, PARSE_ERROR};

mod hover;
mod semantic;
mod symbols;
mod workspace;
use serde_json::{json, Value};

#[derive(Debug, Default)]
struct CancellationState {
    pending: BTreeSet<String>,
    active: BTreeMap<String, CancellationToken>,
}

impl CancellationState {
    fn cancel(&mut self, id: &Value) {
        let key = id.to_string();
        if let Some(token) = self.active.get(&key) {
            token.cancel();
        } else {
            self.pending.insert(key);
        }
    }
}

#[derive(Debug, Default, Clone)]
pub struct LanguageServer {
    compiler: Compiler,
    /// Latest text for each open document. LSP formatting and code actions use
    /// this snapshot rather than re-reading files from disk.
    documents: RefCell<BTreeMap<String, String>>,
    /// Parsed `.sqi` files under the workspace root.
    workspace: RefCell<workspace::WorkspaceIndex>,
    workspace_root: RefCell<Option<std::path::PathBuf>>,
    /// Cancellation tokens are written by the reader thread and read by the
    /// request dispatcher.
    cancellations: Arc<Mutex<CancellationState>>,
    active_token: RefCell<Option<CancellationToken>>,
}

impl LanguageServer {
    pub fn new() -> Self {
        Self {
            compiler: Compiler::new(),
            documents: RefCell::new(BTreeMap::new()),
            workspace: RefCell::new(workspace::WorkspaceIndex::default()),
            workspace_root: RefCell::new(None),
            cancellations: Arc::new(Mutex::new(CancellationState::default())),
            active_token: RefCell::new(None),
        }
    }

    /// Open the language server with a persistent query database.
    pub fn with_query_database(path: impl AsRef<Path>) -> Result<Self, DriverError> {
        Ok(Self {
            compiler: Compiler::open_query_database(path)?,
            documents: RefCell::new(BTreeMap::new()),
            workspace: RefCell::new(workspace::WorkspaceIndex::default()),
            workspace_root: RefCell::new(None),
            cancellations: Arc::new(Mutex::new(CancellationState::default())),
            active_token: RefCell::new(None),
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
        self.workspace.borrow_mut().update(uri, source);
    }

    /// Remove a closed document.
    pub fn remove_document(&self, uri: &str) {
        self.documents.borrow_mut().remove(uri);
        self.workspace.borrow_mut().reload(uri);
    }

    /// Scan a directory for `.sqi` files and build the workspace symbol index.
    pub fn set_workspace_root(&self, root: impl AsRef<Path>) {
        self.set_workspace_root_with_cancel(root, None);
    }

    fn set_workspace_root_with_cancel(
        &self,
        root: impl AsRef<Path>,
        cancellation: Option<&CancellationToken>,
    ) {
        let root = root.as_ref().to_path_buf();
        let index = workspace::WorkspaceIndex::load_with_cancel(&root, cancellation);
        *self.workspace_root.borrow_mut() = Some(root);
        *self.workspace.borrow_mut() = index;
    }

    pub fn workspace_file_count(&self) -> usize {
        self.workspace.borrow().file_count()
    }

    /// Mark a request as cancelled. If the request is already executing, its
    /// token is set immediately; otherwise it is remembered until dispatch.
    pub fn cancel_request(&self, id: &Value) {
        if let Ok(mut state) = self.cancellations.lock() {
            state.cancel(id);
        }
    }

    fn begin_request(&self, id: &Value) -> CancellationToken {
        let key = id.to_string();
        let token = CancellationToken::new();
        if let Ok(mut state) = self.cancellations.lock() {
            if state.pending.remove(&key) {
                token.cancel();
            }
            state.active.insert(key, token.clone());
        }
        *self.active_token.borrow_mut() = Some(token.clone());
        token
    }

    fn finish_request(&self, id: &Value) {
        if let Ok(mut state) = self.cancellations.lock() {
            state.active.remove(&id.to_string());
        }
        *self.active_token.borrow_mut() = None;
    }

    fn active_cancellation(&self) -> Option<CancellationToken> {
        self.active_token.borrow().clone()
    }

    fn check_with_active_cancellation(
        &self,
        source: &str,
        uri: &str,
    ) -> Option<saqima_driver::CheckOutput> {
        match self.active_cancellation() {
            Some(token) => self.compiler.check_source_cancellable(source, uri, &token),
            None => Some(self.compiler.check_source(source, uri)),
        }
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
        let checked = self.check_with_active_cancellation(&source, uri)?;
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
        let checked = self.check_with_active_cancellation(&source, uri)?;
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

    /// Resolve the symbol at `position` to its declaration, preferring the
    /// open document and falling back to the workspace index.
    pub fn definition(&self, uri: &str, line: usize, character: usize) -> Option<Value> {
        let source = self.document(uri)?;
        let offset = symbols::offset_at(&source, line, character);
        let (name, _) = symbols::identifier_at(&source, offset)?;
        if let Some(index) = symbols::SymbolIndex::build(&source) {
            if let Some(definition) = index.resolve(&name, offset) {
                return Some(json!({
                    "uri": uri,
                    "range": span_to_range(&source, definition.span),
                }));
            }
        }
        let cancellation = self.active_cancellation();
        if cancellation
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return None;
        }
        let workspace = self.workspace.borrow();
        let (definition_uri, definition_span) =
            workspace.definition_with_cancel(&name, cancellation.as_ref())?;
        let definition_source = workspace
            .source(&definition_uri)
            .map(str::to_string)
            .or_else(|| (definition_uri == uri).then(|| source.clone()))?;
        Some(json!({
            "uri": definition_uri,
            "range": span_to_range(&definition_source, definition_span),
        }))
    }

    /// Find all references to the symbol at `position`.
    ///
    /// Locals are restricted to their lexical scope. Module-level symbols are
    /// scanned across the workspace snapshot. The search is name-based, not
    /// type-directed, so unrelated same-name declarations can appear.
    pub fn references(
        &self,
        uri: &str,
        line: usize,
        character: usize,
        include_declaration: bool,
    ) -> Option<Vec<Value>> {
        let source = self.document(uri)?;
        let offset = symbols::offset_at(&source, line, character);
        let (name, _) = symbols::identifier_at(&source, offset)?;
        let local_definition = symbols::SymbolIndex::build(&source)
            .and_then(|index| index.resolve(&name, offset).cloned());
        let cancellation = self.active_cancellation();
        if cancellation
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return None;
        }
        let workspace = self.workspace.borrow();
        let mut declarations = Vec::new();
        let mut occurrences = Vec::new();
        if let Some(definition) = &local_definition {
            if definition.local {
                declarations.push((uri.to_string(), definition.span));
                let scope = definition.scope;
                for span in symbols::occurrences(&source, &name, scope) {
                    occurrences.push((uri.to_string(), span));
                }
            }
        }
        if occurrences.is_empty() {
            declarations.extend(workspace.declarations_with_cancel(&name, cancellation.as_ref()));
            occurrences.extend(workspace.occurrences_with_cancel(&name, cancellation.as_ref()));
            if workspace.source(uri).is_none() {
                for span in symbols::occurrences(&source, &name, None) {
                    occurrences.push((uri.to_string(), span));
                }
            }
        }
        if occurrences.is_empty() {
            return None;
        }
        occurrences.sort_by_key(|(uri, span)| (uri.clone(), span.start, span.end));
        occurrences.dedup_by_key(|(uri, span)| (uri.clone(), span.start, span.end));
        let declarations: std::collections::BTreeSet<(String, usize, usize)> = declarations
            .into_iter()
            .map(|(uri, span)| (uri, span.start, span.end))
            .collect();
        let mut locations = Vec::new();
        for (occurrence_uri, span) in occurrences {
            if !include_declaration
                && declarations.contains(&(occurrence_uri.clone(), span.start, span.end))
            {
                continue;
            }
            let occurrence_source = workspace
                .source(&occurrence_uri)
                .map(str::to_string)
                .or_else(|| (occurrence_uri == uri).then(|| source.clone()))?;
            locations.push(json!({
                "uri": occurrence_uri,
                "range": span_to_range(&occurrence_source, span),
            }));
        }
        Some(locations)
    }

    /// Workspace symbol search over all indexed `.sqi` files.
    pub fn workspace_symbols(&self, query: &str) -> Vec<Value> {
        let cancellation = self.active_cancellation();
        if cancellation
            .as_ref()
            .is_some_and(CancellationToken::is_cancelled)
        {
            return Vec::new();
        }
        let workspace = self.workspace.borrow();
        workspace
            .symbols_with_cancel(query, cancellation.as_ref())
            .into_iter()
            .filter_map(|symbol| {
                let source = workspace.source(&symbol.uri)?;
                Some(json!({
                    "name": symbol.name,
                    "kind": symbol.kind,
                    "containerName": symbol.container,
                    "location": {
                        "uri": symbol.uri,
                        "range": span_to_range(source, symbol.span),
                    }
                }))
            })
            .collect()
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
        let occurrences = symbols::definition_occurrences(&source, &name, definition, &index);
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
        let Some(output) = self.check_with_active_cancellation(source, uri) else {
            return Vec::new();
        };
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

/// Apply LSP `contentChanges`. A change without `range` is a full replacement;
/// changes with a range are incremental and applied in order.
fn apply_content_changes(source: &mut String, changes: &[Value]) {
    for change in changes {
        let Some(text) = change.get("text").and_then(Value::as_str) else {
            continue;
        };
        let Some(range) = change.get("range") else {
            *source = text.to_string();
            continue;
        };
        let start = position_offset(source, range.get("start"));
        let end = position_offset(source, range.get("end"));
        if start <= end && end <= source.len() {
            source.replace_range(start..end, text);
        }
    }
}

fn position_offset(source: &str, position: Option<&Value>) -> usize {
    let Some(position) = position else {
        return source.len();
    };
    let line = position.get("line").and_then(Value::as_u64).unwrap_or(0) as usize;
    let character = position
        .get("character")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    symbols::offset_at(source, line, character)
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
pub fn run_loop<R: BufRead + Send, W: Write>(
    server: &LanguageServer,
    reader: &mut R,
    writer: &mut W,
) -> io::Result<()> {
    let (sender, receiver) = std::sync::mpsc::channel::<io::Result<Vec<u8>>>();
    let cancellations = Arc::clone(&server.cancellations);
    std::thread::scope(|scope| {
        scope.spawn(move || loop {
            match read_message(reader) {
                Ok(Some(body)) => {
                    let cancelled_id = serde_json::from_slice::<Value>(&body)
                        .ok()
                        .filter(|message| {
                            message.get("method").and_then(Value::as_str) == Some("$/cancelRequest")
                        })
                        .and_then(|message| message.pointer("/params/id").cloned());
                    if let Some(id) = cancelled_id {
                        if let Ok(mut state) = cancellations.lock() {
                            state.cancel(&id);
                        }
                        continue;
                    }
                    if sender.send(Ok(body)).is_err() {
                        break;
                    }
                }
                Ok(None) => break,
                Err(error) => {
                    let _ = sender.send(Err(error));
                    break;
                }
            }
        });
        for body in receiver {
            let body = body?;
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
            let token = id.as_ref().map(|id| server.begin_request(id));
            if token.as_ref().is_some_and(CancellationToken::is_cancelled) {
                send_cancelled(writer, id.as_ref())?;
                if let Some(id) = &id {
                    server.finish_request(id);
                }
                continue;
            }
            match method {
                Some("initialize") => {
                    if let Some(params) = message.get("params") {
                        let root = params
                            .get("rootUri")
                            .and_then(Value::as_str)
                            .and_then(workspace::path_for_uri)
                            .or_else(|| {
                                params
                                    .get("rootPath")
                                    .and_then(Value::as_str)
                                    .map(std::path::PathBuf::from)
                            });
                        if let Some(root) = root {
                            server.set_workspace_root_with_cancel(root, token.as_ref());
                        }
                    }
                    send_or_cancelled(
                        writer,
                        &json!({
                            "jsonrpc": "2.0",
                            "id": id,
                            "result": {
                                "capabilities": {
                                    "textDocumentSync": {
                                        "openClose": true,
                                        "change": 2
                                    },
                                    "hoverProvider": true,
                                    "definitionProvider": true,
                                    "referencesProvider": true,
                                    "workspaceSymbolProvider": true,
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
                        id.as_ref(),
                        token.as_ref(),
                    )?;
                }
                Some("initialized") => {}
                Some("$/cancelRequest") => {
                    if let Some(id) = message.pointer("/params/id") {
                        server.cancel_request(id);
                    }
                }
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
                        let mut text = server.document(uri).unwrap_or_default();
                        if let Some(changes) =
                            params.get("contentChanges").and_then(Value::as_array)
                        {
                            apply_content_changes(&mut text, changes);
                        }
                        server.set_document(uri, &text);
                        publish_diagnostics(server, writer, uri, &text)?;
                    }
                }
                Some("textDocument/hover") => {
                    let uri = message
                        .pointer("/params/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (line, character) = lsp_position(&message, "/params/position");
                    let result = server.hover(uri, line, character).unwrap_or(Value::Null);
                    respond(writer, id.as_ref(), result, token.as_ref())?;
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
                    respond(writer, id.as_ref(), result, token.as_ref())?;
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
                    respond(writer, id.as_ref(), result, token.as_ref())?;
                }
                Some("textDocument/references") => {
                    let uri = message
                        .pointer("/params/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (line, character) = lsp_position(&message, "/params/position");
                    let include_declaration = message
                        .pointer("/params/context/includeDeclaration")
                        .and_then(Value::as_bool)
                        .unwrap_or(true);
                    let result = match server.references(uri, line, character, include_declaration)
                    {
                        Some(locations) => Value::Array(locations),
                        None => Value::Null,
                    };
                    respond(writer, id.as_ref(), result, token.as_ref())?;
                }
                Some("workspace/symbol") => {
                    let query = message
                        .pointer("/params/query")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    respond(
                        writer,
                        id.as_ref(),
                        Value::Array(server.workspace_symbols(query)),
                        token.as_ref(),
                    )?;
                }
                Some("textDocument/completion") => {
                    let uri = message
                        .pointer("/params/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (line, character) = lsp_position(&message, "/params/position");
                    let result: Vec<Value> = server.completions(uri, line, character);
                    respond(
                        writer,
                        id.as_ref(),
                        json!({ "isIncomplete": false, "items": result }),
                        token.as_ref(),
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
                    respond(writer, id.as_ref(), result, token.as_ref())?;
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
                    respond(writer, id.as_ref(), result, token.as_ref())?;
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
                    respond(writer, id.as_ref(), result, token.as_ref())?;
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
                    respond(writer, id.as_ref(), result, token.as_ref())?;
                }
                Some("textDocument/codeAction") => {
                    let uri = message
                        .pointer("/params/textDocument/uri")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    respond(
                        writer,
                        id.as_ref(),
                        Value::Array(server.code_actions(uri)),
                        token.as_ref(),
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
                    if let Some(id) = &id {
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
            if let Some(id) = &id {
                server.finish_request(id);
            }
        }
        Ok(())
    })
}

/// Run the language server over stdin/stdout.
pub fn run_stdio() -> io::Result<()> {
    let server = LanguageServer::new();
    let stdout = io::stdout();
    let mut reader = std::io::BufReader::new(io::stdin());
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

fn send_or_cancelled<W: Write>(
    writer: &mut W,
    response: &Value,
    id: Option<&Value>,
    token: Option<&CancellationToken>,
) -> io::Result<()> {
    if token.is_some_and(CancellationToken::is_cancelled) {
        send_cancelled(writer, id)
    } else {
        send(writer, response)
    }
}

fn respond<W: Write>(
    writer: &mut W,
    id: Option<&Value>,
    result: Value,
    token: Option<&CancellationToken>,
) -> io::Result<()> {
    send_or_cancelled(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": id.cloned().unwrap_or(Value::Null),
            "result": result
        }),
        id,
        token,
    )
}

fn send_cancelled<W: Write>(writer: &mut W, id: Option<&Value>) -> io::Result<()> {
    send(
        writer,
        &json!({
            "jsonrpc": "2.0",
            "id": id.cloned().unwrap_or(Value::Null),
            "error": {
                "code": -32800,
                "message": "request cancelled"
            }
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
    fn rename_does_not_touch_shadowed_locals() {
        let source = "module demo;\nfn main() -> i32 {\n    let value = 1;\n    { let value = 2; value }\n    value\n}\n";
        let server = LanguageServer::new();
        let uri = "file:///shadow.sqi";
        server.set_document(uri, source);
        let (line, character) = position_of(source, "value = 2", 0);
        let edit = server
            .rename(uri, line, character, "inner")
            .expect("inner rename");
        let edits = edit["changes"][uri].as_array().unwrap();
        assert_eq!(edits.len(), 2, "shadowed rename edits: {edits:?}");
        assert!(edits.iter().all(|edit| edit["newText"] == "inner"));
    }

    #[test]
    fn incremental_did_change_applies_ranges_in_order() {
        let mut source = "let value = 1;\nlet other = 2;".to_string();
        let changes = vec![
            json!({
                "range": {
                    "start": { "line": 0, "character": 4 },
                    "end": { "line": 0, "character": 9 }
                },
                "text": "answer"
            }),
            json!({
                "range": {
                    "start": { "line": 1, "character": 4 },
                    "end": { "line": 1, "character": 9 }
                },
                "text": "result"
            }),
        ];
        apply_content_changes(&mut source, &changes);
        assert_eq!(source, "let answer = 1;\nlet result = 2;");

        apply_content_changes(&mut source, &[json!({ "text": "let final_value = 3;\n" })]);
        assert_eq!(source, "let final_value = 3;\n");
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
    #[test]
    fn workspace_definition_and_references_across_files() {
        let directory = tempfile::tempdir().unwrap();
        let lib_source = "module lib;\npub fn helper() -> i32 {\n    1\n}\n";
        let main_source = "module app;\nimport lib;\nfn main() -> i32 {\n    helper()\n}\n";
        std::fs::write(directory.path().join("lib.sqi"), lib_source).unwrap();
        std::fs::write(directory.path().join("main.sqi"), main_source).unwrap();
        let lib_uri = crate::workspace::uri_for_path(&directory.path().join("lib.sqi"));
        let main_uri = crate::workspace::uri_for_path(&directory.path().join("main.sqi"));

        let server = LanguageServer::new();
        server.set_workspace_root(directory.path());
        assert_eq!(server.workspace_file_count(), 2);
        server.set_document(&lib_uri, lib_source);
        server.set_document(&main_uri, main_source);

        let (line, character) = position_of(main_source, "helper()", 0);
        let definition = server.definition(&main_uri, line, character).unwrap();
        assert_eq!(definition["uri"], lib_uri);
        assert_eq!(definition["range"]["start"]["line"], 1);

        let (line, character) = position_of(lib_source, "helper", 0);
        let references = server.references(&lib_uri, line, character, true).unwrap();
        let uris = references
            .iter()
            .filter_map(|location| location["uri"].as_str())
            .collect::<Vec<_>>();
        assert!(uris.contains(&lib_uri.as_str()));
        assert!(uris.contains(&main_uri.as_str()));
        let without_declaration = server.references(&lib_uri, line, character, false).unwrap();
        assert!(without_declaration.len() < references.len());
    }

    #[test]
    fn workspace_symbol_search_and_empty_index() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("lib.sqi"),
            "module lib;\npub fn helper() -> i32 { 1 }\n",
        )
        .unwrap();
        let server = LanguageServer::new();
        server.set_workspace_root(directory.path());
        let symbols = server.workspace_symbols("help");
        assert_eq!(symbols.len(), 1);
        assert_eq!(symbols[0]["name"], "helper");
        assert_eq!(symbols[0]["containerName"], "lib.sqi");
        assert!(!server.workspace_symbols("").is_empty());

        let empty = LanguageServer::new();
        assert!(empty.workspace_symbols("").is_empty());
        empty.set_document(
            "file:///standalone.sqi",
            "module demo; fn main() -> i32 { 0 }",
        );
        assert!(empty.definition("file:///standalone.sqi", 0, 0).is_none());
        assert!(empty
            .references("file:///standalone.sqi", 0, 0, true)
            .is_none());
    }

    #[test]
    fn workspace_scan_honors_a_preexisting_cancellation_token() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(
            directory.path().join("lib.sqi"),
            "module lib;\npub fn helper() -> i32 { 1 }\n",
        )
        .unwrap();
        let server = LanguageServer::new();
        let token = CancellationToken::new();
        token.cancel();
        server.set_workspace_root_with_cancel(directory.path(), Some(&token));
        assert_eq!(server.workspace_file_count(), 0);
        server.set_workspace_root(directory.path());
        assert_eq!(server.workspace_file_count(), 1);
    }

    #[test]
    fn json_rpc_cancellation_interrupts_a_workspace_scan() {
        let directory = tempfile::tempdir().unwrap();
        let mut source = String::from("module lib;\n");
        for index in 0..3000 {
            source.push_str(&format!(
                "pub fn filler_{index}(value: i32) -> i32 {{ value + {index} }}\n"
            ));
        }
        source.push_str("pub fn target() -> i32 { 42 }\n");
        std::fs::write(directory.path().join("lib.sqi"), source).unwrap();
        let root_uri = format!("file://{}", directory.path().display());

        let mut input = Vec::new();
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "rootUri": root_uri }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&initialize).unwrap().as_slice(),
        )
        .unwrap();
        let cancelled = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "workspace/symbol",
            "params": { "query": "" }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&cancelled).unwrap().as_slice(),
        )
        .unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":2}}"#,
        )
        .unwrap();
        let searched = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "workspace/symbol",
            "params": { "query": "target" }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&searched).unwrap().as_slice(),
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
        assert_eq!(response(&messages, 2)["error"]["code"], -32800);
        let found = response(&messages, 3)["result"]
            .as_array()
            .expect("workspace symbols");
        assert!(found.iter().any(|symbol| symbol["name"] == "target"));
    }

    #[test]
    fn json_rpc_workspace_definition_references_and_symbols() {
        let directory = tempfile::tempdir().unwrap();
        let lib_source = "module lib;\npub fn helper() -> i32 {\n    1\n}\n";
        let main_source = "module app;\nimport lib;\nfn main() -> i32 {\n    helper()\n}\n";
        std::fs::write(directory.path().join("lib.sqi"), lib_source).unwrap();
        std::fs::write(directory.path().join("main.sqi"), main_source).unwrap();
        let root_uri = format!("file://{}", directory.path().display());
        let lib_uri = crate::workspace::uri_for_path(&directory.path().join("lib.sqi"));
        let main_uri = crate::workspace::uri_for_path(&directory.path().join("main.sqi"));
        let (line, character) = position_of(main_source, "helper()", 0);
        let (lib_line, lib_character) = position_of(lib_source, "helper", 0);

        let mut input = Vec::new();
        let initialize = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "rootUri": root_uri }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&initialize).unwrap().as_slice(),
        )
        .unwrap();
        for (uri, text) in [(&lib_uri, lib_source), (&main_uri, main_source)] {
            let open = json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": { "textDocument": { "uri": uri, "text": text } }
            });
            write_message(&mut input, serde_json::to_vec(&open).unwrap().as_slice()).unwrap();
        }
        let definition = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": main_uri },
                "position": { "line": line, "character": character }
            }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&definition).unwrap().as_slice(),
        )
        .unwrap();
        let references = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/references",
            "params": {
                "textDocument": { "uri": lib_uri },
                "position": { "line": lib_line, "character": lib_character },
                "context": { "includeDeclaration": true }
            }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&references).unwrap().as_slice(),
        )
        .unwrap();
        let symbols = json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "workspace/symbol",
            "params": { "query": "helper" }
        });
        write_message(&mut input, serde_json::to_vec(&symbols).unwrap().as_slice()).unwrap();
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

        let mut reader = std::io::Cursor::new(input);
        let mut output = Vec::new();
        run_loop(&LanguageServer::new(), &mut reader, &mut output).unwrap();
        let messages = decode_messages(output);
        let initialize = response(&messages, 1);
        assert_eq!(
            initialize["result"]["capabilities"]["referencesProvider"],
            true
        );
        assert_eq!(
            initialize["result"]["capabilities"]["workspaceSymbolProvider"],
            true
        );
        let definition = response(&messages, 2);
        assert_eq!(definition["result"]["uri"], lib_uri);
        let references = response(&messages, 3);
        assert!(references["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|location| location["uri"] == main_uri));
        let symbols = response(&messages, 4);
        assert!(symbols["result"]
            .as_array()
            .unwrap()
            .iter()
            .any(|symbol| symbol["name"] == "helper"));
    }

    #[test]
    fn json_rpc_cancellation_skips_the_cancelled_request() {
        let directory = tempfile::tempdir().unwrap();
        let source = "module demo; fn main() -> i32 { 0 }\n";
        let uri = crate::workspace::uri_for_path(&directory.path().join("main.sqi"));
        let (line, character) = position_of(source, "main", 0);
        let mut input = Vec::new();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","id":1,"method":"initialize","params":{}}"#,
        )
        .unwrap();
        let open = json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": { "textDocument": { "uri": uri, "text": source } }
        });
        write_message(&mut input, serde_json::to_vec(&open).unwrap().as_slice()).unwrap();
        write_message(
            &mut input,
            br#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":2}}"#,
        )
        .unwrap();
        let cancelled = json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/references",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": true }
            }
        });
        write_message(
            &mut input,
            serde_json::to_vec(&cancelled).unwrap().as_slice(),
        )
        .unwrap();
        let normal = json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/references",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": line, "character": character },
                "context": { "includeDeclaration": true }
            }
        });
        write_message(&mut input, serde_json::to_vec(&normal).unwrap().as_slice()).unwrap();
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
        assert_eq!(response(&messages, 2)["error"]["code"], -32800);
        assert!(response(&messages, 3)["result"].is_array());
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
