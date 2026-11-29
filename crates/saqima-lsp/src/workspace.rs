//! Filesystem-backed workspace symbol index.
//!
//! The index is intentionally lightweight: every `.sqi` file under the
//! workspace root is parsed once and indexed with the same AST symbol walker
//! used by single-document completion/definition. It is not a full compiler
//! query graph; a file is reparsed when it is opened or changed.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use saqima_common::{CancellationToken, Span};

use crate::symbols::SymbolIndex;

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceFile {
    pub path: PathBuf,
    pub source: String,
    pub index: Option<SymbolIndex>,
}

#[derive(Debug, Clone, Default)]
pub(crate) struct WorkspaceIndex {
    files: BTreeMap<String, WorkspaceFile>,
}

impl WorkspaceIndex {
    pub(crate) fn load_with_cancel(root: &Path, cancellation: Option<&CancellationToken>) -> Self {
        let mut paths = Vec::new();
        collect_sources(root, &mut paths, cancellation);
        paths.sort();
        let mut index = Self::default();
        for path in paths {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                break;
            }
            let Ok(source) = std::fs::read_to_string(&path) else {
                continue;
            };
            let uri = uri_for_path(&path);
            let parsed = SymbolIndex::build(&source);
            index.files.insert(
                uri,
                WorkspaceFile {
                    path,
                    source,
                    index: parsed,
                },
            );
        }
        index
    }

    pub(crate) fn update(&mut self, uri: &str, source: &str) {
        let path = path_for_uri(uri);
        if let Some(file) = self.files.get_mut(uri) {
            file.source = source.to_string();
            file.index = SymbolIndex::build(source);
            return;
        }
        let Some(path) = path else {
            return;
        };
        self.files.insert(
            uri.to_string(),
            WorkspaceFile {
                path,
                source: source.to_string(),
                index: SymbolIndex::build(source),
            },
        );
    }

    pub(crate) fn reload(&mut self, uri: &str) {
        let Some(path) = self
            .files
            .get(uri)
            .map(|file| file.path.clone())
            .or_else(|| path_for_uri(uri))
        else {
            return;
        };
        match std::fs::read_to_string(&path) {
            Ok(source) => {
                self.files.insert(
                    uri.to_string(),
                    WorkspaceFile {
                        path,
                        source: source.clone(),
                        index: SymbolIndex::build(&source),
                    },
                );
            }
            Err(_) => {
                self.files.remove(uri);
            }
        }
    }

    pub(crate) fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Find a non-local declaration by name. The files are visited in URI
    /// order, which keeps the result stable when a name is duplicated.
    pub(crate) fn definition_with_cancel(
        &self,
        name: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Option<(String, Span)> {
        for (uri, file) in &self.files {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                return None;
            }
            let Some(index) = &file.index else {
                continue;
            };
            if let Some(definition) = index
                .defs
                .iter()
                .find(|definition| !definition.local && definition.name == name)
            {
                return Some((uri.clone(), definition.span));
            }
        }
        None
    }

    /// All declaration spans of `name` across the workspace.
    pub(crate) fn declarations_with_cancel(
        &self,
        name: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Vec<(String, Span)> {
        let mut declarations = Vec::new();
        for (uri, file) in &self.files {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                break;
            }
            let Some(index) = &file.index else {
                continue;
            };
            for definition in &index.defs {
                if !definition.local && definition.name == name {
                    declarations.push((uri.clone(), definition.span));
                }
            }
        }
        declarations
    }

    /// All identifier occurrences of `name` across the workspace. The result
    /// includes declarations; callers can filter them with `declarations`.
    pub(crate) fn occurrences_with_cancel(
        &self,
        name: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Vec<(String, Span)> {
        let mut occurrences = Vec::new();
        for (uri, file) in &self.files {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                break;
            }
            for span in crate::symbols::occurrences(&file.source, name, None) {
                occurrences.push((uri.clone(), span));
            }
        }
        occurrences
    }

    pub(crate) fn symbols_with_cancel(
        &self,
        query: &str,
        cancellation: Option<&CancellationToken>,
    ) -> Vec<WorkspaceSymbol> {
        let query = query.to_lowercase();
        let mut symbols = Vec::new();
        for (uri, file) in &self.files {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                break;
            }
            let Some(index) = &file.index else {
                continue;
            };
            for definition in &index.defs {
                if cancellation.is_some_and(CancellationToken::is_cancelled) {
                    return symbols;
                }
                if definition.local {
                    continue;
                }
                if !query.is_empty() && !definition.name.to_lowercase().contains(&query) {
                    continue;
                }
                symbols.push(WorkspaceSymbol {
                    name: definition.name.clone(),
                    kind: definition.kind.completion_kind(),
                    uri: uri.clone(),
                    span: definition.span,
                    container: file
                        .path
                        .file_name()
                        .map(|name| name.to_string_lossy().to_string())
                        .unwrap_or_default(),
                });
            }
        }
        symbols
    }

    pub(crate) fn source(&self, uri: &str) -> Option<&str> {
        self.files.get(uri).map(|file| file.source.as_str())
    }
}

#[derive(Debug, Clone)]
pub(crate) struct WorkspaceSymbol {
    pub name: String,
    pub kind: u32,
    pub uri: String,
    pub span: Span,
    pub container: String,
}

fn collect_sources(path: &Path, out: &mut Vec<PathBuf>, cancellation: Option<&CancellationToken>) {
    if cancellation.is_some_and(CancellationToken::is_cancelled) {
        return;
    }
    if path.is_dir() {
        let Ok(entries) = std::fs::read_dir(path) else {
            return;
        };
        for entry in entries.flatten() {
            if cancellation.is_some_and(CancellationToken::is_cancelled) {
                return;
            }
            let path = entry.path();
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy())
                .unwrap_or_default();
            if path.is_dir()
                && matches!(
                    name.as_ref(),
                    ".git" | "target" | ".saqima" | "node_modules"
                )
            {
                continue;
            }
            collect_sources(&path, out, cancellation);
        }
    } else if path.extension().and_then(|extension| extension.to_str()) == Some("sqi") {
        out.push(path.to_path_buf());
    }
}

pub(crate) fn uri_for_path(path: &Path) -> String {
    format!("file://{}", path.display())
}

pub(crate) fn path_for_uri(uri: &str) -> Option<PathBuf> {
    let path = uri.strip_prefix("file://")?;
    let mut decoded = String::with_capacity(path.len());
    let mut chars = path.chars();
    while let Some(ch) = chars.next() {
        if ch == '%' {
            let high = chars.next()?;
            let low = chars.next()?;
            let value = u8::from_str_radix(&format!("{high}{low}"), 16).ok()?;
            decoded.push(value as char);
        } else {
            decoded.push(ch);
        }
    }
    Some(PathBuf::from(decoded))
}
