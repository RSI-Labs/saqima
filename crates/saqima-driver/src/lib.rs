//! Compiler driver for the first vertical slice.
//!
//! The driver turns source text into:
//!
//! 1. structured diagnostics,
//! 2. an immutable module interface (`.smi`),
//! 3. a stable ABI descriptor,
//! 4. a complete action key for the build coordinator.
//!
//! Machine code is emitted by `saqima-codegen-llvm`; this crate also provides
//! project-level loading, module ordering and cross-module checking.

pub mod c_header_import;
pub mod c_preprocessor;
pub mod project;
pub mod thin_lto;

pub use project::{Project, ProjectCheck, ProjectError, ProjectModule, ProjectModuleCheck};
pub use saqima_query::QueryStats;
pub use thin_lto::{ThinLtoIndex, ThinLtoModule};

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use saqima_abi::{
    AsyncOperationAbi, CallingConvention, EffectOperationAbi, ErrorContract, FunctionAbi,
    GenericDictionaryAbi, ModuleAbiDescriptor, OwnershipContract, StableType, TargetInfo,
    GENERIC_DICTIONARY_LAYOUT_VERSION,
};
use saqima_ast::{Attribute, Item, Module};
use saqima_build::{ActionKey, ActionKeyBuilder, ActionKind};
use saqima_codegen_llvm::{
    emit_llvm_ir, emit_llvm_ir_from_canonical, CodegenOptions, CodegenUnit, DebugFunction,
    DebugMap, FunctionDef,
};
use saqima_common::{
    hash_canonical_json, CancellationToken, ContentHash, Diagnostic, Span,
    INTERFACE_FORMAT_VERSION, MODULE_ABI_VERSION, RUNTIME_ABI_VERSION,
};
use saqima_interface::{InterfaceItem, ModuleInterface};
use saqima_ir::{CanonicalFunction, CanonicalModule};
use saqima_parser::parse_module;
use saqima_query::{QueryDatabase, QueryError, QueryKey};
use saqima_typeck::{
    metadata_from_attributes, AssocImpl, AssocTemplate, CachedFunctionBody, EnumInfo, Externals,
    FieldInfo, FnSig, FunctionBodyCache, FunctionBodyKey, OwnershipKind, StructInfo, StructLayout,
    Ty, TypeChecker, TypedBlock, TypedExpr, TypedExprKind, TypedProgram, TypedStmt, VariantInfo,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Build a DWARF source map from typed spans. The map contains one entry per
/// function/method and is attached to `CodegenOptions` by debug-aware callers.
pub fn debug_map_from_program(
    program: &TypedProgram,
    source: &str,
    file: impl Into<String>,
) -> DebugMap {
    let mut functions = std::collections::BTreeMap::new();
    let mut statements = std::collections::BTreeMap::new();
    let mut awaits = std::collections::BTreeMap::new();
    let source_lines = SourceLines::new(source);
    for function in program.functions.values().chain(program.methods.values()) {
        functions.insert(
            function.name.clone(),
            DebugFunction {
                name: function.name.clone(),
                line: source_lines.line(function.span.start),
            },
        );
        let mut lines = Vec::new();
        if function.is_async {
            for stmt in &function.body.stmts {
                lines.push(source_lines.line(statement_span(stmt).start));
            }
            let mut await_lines = Vec::new();
            collect_await_lines(&function.body, &source_lines, &mut await_lines);
            if !await_lines.is_empty() {
                awaits.insert(function.name.clone(), await_lines);
            }
        } else {
            collect_statement_lines(&function.body, &source_lines, &mut lines);
        }
        if !lines.is_empty() {
            statements.insert(function.name.clone(), lines);
        }
    }
    DebugMap {
        file: file.into(),
        functions,
        statements,
        awaits,
    }
}

fn statement_span(stmt: &TypedStmt) -> saqima_common::Span {
    match stmt {
        TypedStmt::Let { span, .. }
        | TypedStmt::While { span, .. }
        | TypedStmt::Loop { span, .. }
        | TypedStmt::For { span, .. } => *span,
        TypedStmt::Expr(expr) => expr.span,
        TypedStmt::Return(_, span) | TypedStmt::Break(span) | TypedStmt::Continue(span) => *span,
    }
}

fn collect_statement_lines(block: &TypedBlock, source: &SourceLines, out: &mut Vec<u32>) {
    for stmt in &block.stmts {
        out.push(source.line(statement_span(stmt).start));
        match stmt {
            TypedStmt::While { body, .. }
            | TypedStmt::Loop { body, .. }
            | TypedStmt::For { body, .. } => collect_statement_lines(body, source, out),
            _ => {}
        }
    }
}

fn collect_await_lines(block: &TypedBlock, source: &SourceLines, out: &mut Vec<u32>) {
    for stmt in &block.stmts {
        let await_expr = match stmt {
            TypedStmt::Let {
                init: Some(expr), ..
            }
            | TypedStmt::Expr(expr)
            | TypedStmt::Return(Some(expr), _) => Some(expr),
            _ => None,
        };
        if let Some(TypedExpr {
            kind: TypedExprKind::Await { expr },
            span,
            ..
        }) = await_expr
        {
            if !matches!(expr.ty, Ty::Task(_)) {
                out.push(source.line(span.start));
            }
        }
    }
    if let Some(TypedExpr {
        kind: TypedExprKind::Await { expr },
        span,
        ..
    }) = block.tail.as_deref()
    {
        if !matches!(expr.ty, Ty::Task(_)) {
            out.push(source.line(span.start));
        }
    }
}

/// Precomputed line starts, so debug-map construction is O(spans log lines)
/// instead of rescanning the whole source for every span.
struct SourceLines {
    starts: Vec<usize>,
}

impl SourceLines {
    fn new(source: &str) -> Self {
        let mut starts = vec![0];
        for (index, byte) in source.bytes().enumerate() {
            if byte == b'\n' {
                starts.push(index + 1);
            }
        }
        Self { starts }
    }

    fn line(&self, offset: usize) -> u32 {
        self.starts.partition_point(|start| *start <= offset) as u32
    }
}

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("failed to read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("query database error: {0}")]
    Query(#[from] QueryError),
    #[error("codegen error: {0}")]
    Codegen(#[from] saqima_codegen_llvm::CodegenError),
    #[error("source did not produce typed HIR for module `{0}`")]
    MissingTyped(String),
    #[error("query value encoding error: {0}")]
    Encoding(#[from] serde_json::Error),
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckOutput {
    pub module: String,
    pub source_hash: ContentHash,
    pub interface: Option<ModuleInterface>,
    pub interface_hash: Option<ContentHash>,
    pub abi: Option<ModuleAbiDescriptor>,
    pub typed: Option<TypedProgram>,
    /// Versioned canonical IR; only present when checking succeeded.
    pub ir: Option<CanonicalModule>,
    pub diagnostics: Vec<Diagnostic>,
    /// Bodies loaded from the persistent body cache during this check. Not
    /// serialized: a cached `CheckOutput` did not perform any body checking.
    #[serde(skip)]
    pub reused_bodies: BTreeSet<String>,
    /// Bodies checked during this run.
    #[serde(skip)]
    pub rechecked_bodies: BTreeSet<String>,
}

impl CheckOutput {
    pub fn is_ok(&self) -> bool {
        self.interface.is_some()
            && self.typed.is_some()
            && self
                .diagnostics
                .iter()
                .all(|diagnostic| !diagnostic.is_error())
    }

    pub fn interface_hash(&self) -> Option<ContentHash> {
        self.interface_hash
    }

    pub fn ir_hash(&self) -> Option<ContentHash> {
        self.ir.as_ref().map(CanonicalModule::content_hash)
    }

    /// Lower the canonical IR without invoking clang or the linker. This is
    /// the cheap half of a build and catches unsupported codegen paths before
    /// `saq check` reports success.
    pub fn codegen_preflight(&self) -> Vec<Diagnostic> {
        let Some(ir) = &self.ir else {
            return Vec::new();
        };
        match emit_llvm_ir_from_canonical(ir, &CodegenOptions::default()) {
            Ok(_) => Vec::new(),
            Err(error) => vec![Diagnostic::error(
                "SAQ3001",
                format!("codegen preflight failed: {error}"),
                Span::empty(0),
            )],
        }
    }
}

/// Result of indexing a checked module into function-granular query rows.
///
/// `reused` functions were fetched from the database and their canonical hash
/// verified. `invalidated` functions had no reusable row and were written.
/// `removed` names existed in the previous module index but not in this one.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionReuse {
    pub ir_hash: Option<ContentHash>,
    pub module_reused: bool,
    pub reused: BTreeSet<String>,
    pub invalidated: BTreeSet<String>,
    pub removed: BTreeSet<String>,
    pub stored_bytes: u64,
    /// Unchanged bodies whose type check was skipped.
    pub bodies_skipped: BTreeSet<String>,
    /// Bodies type-checked in this run.
    pub bodies_checked: BTreeSet<String>,
}

impl FunctionReuse {
    pub fn total(&self) -> usize {
        self.reused.len() + self.invalidated.len()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct FunctionIndex {
    ir_hash: ContentHash,
    functions: BTreeMap<String, ContentHash>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilerFingerprint {
    pub version: String,
    pub target: TargetInfo,
}

impl CompilerFingerprint {
    pub fn current() -> Self {
        let target = TargetInfo::host();
        let build = option_env!("SAQIMA_BUILD_HASH").unwrap_or("unversioned");
        Self {
            version: format!(
                "saqc {} [build {}] ({})",
                env!("CARGO_PKG_VERSION"),
                build,
                target.triple
            ),
            target,
        }
    }

    pub fn as_string(&self) -> String {
        self.version.clone()
    }
}

pub(crate) fn body_query_key(key: &FunctionBodyKey, fingerprint: &str) -> QueryKey {
    QueryKey::new(
        "function-body",
        format!("{}#{}", key.module, key.function),
        key.body_hash,
        format!("{fingerprint};{}", key.compiler),
    )
}

pub(crate) struct QueryBodyCache {
    query: Arc<Mutex<QueryDatabase>>,
    fingerprint: String,
    hits: Arc<AtomicU64>,
    misses: Arc<AtomicU64>,
    errors: Arc<AtomicU64>,
}

impl QueryBodyCache {
    pub(crate) fn new(
        query: Arc<Mutex<QueryDatabase>>,
        fingerprint: String,
        hits: Arc<AtomicU64>,
        misses: Arc<AtomicU64>,
        errors: Arc<AtomicU64>,
    ) -> Self {
        Self {
            query,
            fingerprint,
            hits,
            misses,
            errors,
        }
    }
}

impl FunctionBodyCache for QueryBodyCache {
    fn load(
        &self,
        key: &FunctionBodyKey,
        world: &BTreeMap<String, ContentHash>,
    ) -> Option<CachedFunctionBody> {
        let query_key = body_query_key(key, &self.fingerprint);
        let mut database = match self.query.lock() {
            Ok(database) => database,
            Err(_) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                return None;
            }
        };
        match database.get(&query_key) {
            Ok(Some(bytes)) => match serde_json::from_slice::<CachedFunctionBody>(&bytes) {
                Ok(body)
                    if body.function.module == key.module
                        && body.function.name == key.function
                        && body
                            .dependencies
                            .iter()
                            .all(|(dependency, hash)| world.get(dependency) == Some(hash)) =>
                {
                    self.hits.fetch_add(1, Ordering::Relaxed);
                    Some(body)
                }
                Ok(_) | Err(_) => {
                    self.errors.fetch_add(1, Ordering::Relaxed);
                    self.misses.fetch_add(1, Ordering::Relaxed);
                    None
                }
            },
            Ok(None) => {
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
            Err(_) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                self.misses.fetch_add(1, Ordering::Relaxed);
                None
            }
        }
    }

    fn store(&self, key: &FunctionBodyKey, body: &CachedFunctionBody) {
        let query_key = body_query_key(key, &self.fingerprint);
        let bytes = match serde_json::to_vec(body) {
            Ok(bytes) => bytes,
            Err(_) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        let mut database = match self.query.lock() {
            Ok(database) => database,
            Err(_) => {
                self.errors.fetch_add(1, Ordering::Relaxed);
                return;
            }
        };
        if database.put(&query_key, &bytes).is_err() {
            self.errors.fetch_add(1, Ordering::Relaxed);
        }
    }
}

#[derive(Debug, Clone)]
pub struct Compiler {
    pub fingerprint: CompilerFingerprint,
    query: Option<Arc<Mutex<QueryDatabase>>>,
    query_hits: Arc<AtomicU64>,
    query_misses: Arc<AtomicU64>,
    query_errors: Arc<AtomicU64>,
    codegen_hits: Arc<AtomicU64>,
    codegen_misses: Arc<AtomicU64>,
    codegen_errors: Arc<AtomicU64>,
    body_hits: Arc<AtomicU64>,
    body_misses: Arc<AtomicU64>,
    body_errors: Arc<AtomicU64>,
}

impl Default for Compiler {
    fn default() -> Self {
        Self::new()
    }
}

impl Compiler {
    pub fn new() -> Self {
        Self {
            fingerprint: CompilerFingerprint::current(),
            query: None,
            query_hits: Arc::new(AtomicU64::new(0)),
            query_misses: Arc::new(AtomicU64::new(0)),
            query_errors: Arc::new(AtomicU64::new(0)),
            codegen_hits: Arc::new(AtomicU64::new(0)),
            codegen_misses: Arc::new(AtomicU64::new(0)),
            codegen_errors: Arc::new(AtomicU64::new(0)),
            body_hits: Arc::new(AtomicU64::new(0)),
            body_misses: Arc::new(AtomicU64::new(0)),
            body_errors: Arc::new(AtomicU64::new(0)),
        }
    }

    pub fn with_query_database(mut self, database: QueryDatabase) -> Self {
        self.query = Some(Arc::new(Mutex::new(database)));
        self
    }

    pub fn open_query_database(path: impl AsRef<Path>) -> Result<Self, DriverError> {
        let database = QueryDatabase::open(path)?;
        Ok(Self::new().with_query_database(database))
    }

    pub fn open_query_database_in_memory() -> Result<Self, DriverError> {
        let database = QueryDatabase::open_in_memory()?;
        Ok(Self::new().with_query_database(database))
    }

    pub fn query_stats(&self) -> Option<QueryStats> {
        self.query
            .as_ref()
            .and_then(|query| query.lock().ok())
            .and_then(|database| database.stats().ok())
    }

    pub fn query_hits(&self) -> u64 {
        self.query_hits.load(Ordering::Relaxed)
    }

    pub fn query_misses(&self) -> u64 {
        self.query_misses.load(Ordering::Relaxed)
    }

    pub fn query_errors(&self) -> u64 {
        self.query_errors.load(Ordering::Relaxed)
    }

    pub fn has_query_database(&self) -> bool {
        self.query.is_some()
    }

    pub fn codegen_query_hits(&self) -> u64 {
        self.codegen_hits.load(Ordering::Relaxed)
    }

    pub fn codegen_query_misses(&self) -> u64 {
        self.codegen_misses.load(Ordering::Relaxed)
    }

    pub fn codegen_query_errors(&self) -> u64 {
        self.codegen_errors.load(Ordering::Relaxed)
    }

    pub fn body_cache_hits(&self) -> u64 {
        self.body_hits.load(Ordering::Relaxed)
    }

    pub fn body_cache_misses(&self) -> u64 {
        self.body_misses.load(Ordering::Relaxed)
    }

    pub fn body_cache_errors(&self) -> u64 {
        self.body_errors.load(Ordering::Relaxed)
    }

    /// Emit LLVM IR through the persistent query cache.
    ///
    /// The key is the canonical IR identity plus the complete codegen option
    /// set, not the source hash. A whitespace-only or comment-only edit still
    /// misses the check query but hits codegen because the IR is unchanged.
    pub fn emit_llvm_ir(
        &self,
        output: &CheckOutput,
        options: &CodegenOptions,
    ) -> Result<String, DriverError> {
        let input_hash = ContentHash::new(hash_canonical_json(&(output.ir_hash(), options))?);
        let key = QueryKey::new(
            "codegen",
            output.module.clone(),
            input_hash,
            self.fingerprint.as_string(),
        );

        if let Some(query) = &self.query {
            let cached = query
                .lock()
                .ok()
                .and_then(|mut database| database.get(&key).ok().flatten());
            match cached {
                Some(bytes) => match String::from_utf8(bytes) {
                    Ok(ir) if !ir.is_empty() => {
                        self.codegen_hits.fetch_add(1, Ordering::Relaxed);
                        return Ok(ir);
                    }
                    Ok(_) | Err(_) => {
                        self.codegen_errors.fetch_add(1, Ordering::Relaxed);
                    }
                },
                None => {
                    if query.lock().is_err() {
                        self.codegen_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
            self.codegen_misses.fetch_add(1, Ordering::Relaxed);
        }

        let ir = match &output.ir {
            Some(canonical) => emit_llvm_ir_from_canonical(canonical, options)?,
            None => {
                let typed = output
                    .typed
                    .as_ref()
                    .ok_or_else(|| DriverError::MissingTyped(output.module.clone()))?;
                emit_llvm_ir(typed, options)?
            }
        };
        if let Some(query) = &self.query {
            if let Ok(mut database) = query.lock() {
                if database.put(&key, ir.as_bytes()).is_err() {
                    self.codegen_errors.fetch_add(1, Ordering::Relaxed);
                }
            } else {
                self.codegen_errors.fetch_add(1, Ordering::Relaxed);
            }
        }
        Ok(ir)
    }

    /// Per-function identities from the canonical IR.
    pub fn function_hashes(&self, output: &CheckOutput) -> Option<BTreeMap<String, ContentHash>> {
        output.ir.as_ref().map(|ir| ir.function_hashes())
    }

    /// Split a checked module into content-addressed function rows and report
    /// which canonical function values were reused.
    ///
    /// Function values are immutable: the query key contains the function
    /// content hash, so reverting a function or sharing it between module
    /// versions reuses the existing row. The module index is a mutable pointer
    /// used only to detect removals and an unchanged module.
    ///
    /// This is value-level reuse. The type checker still checks the whole
    /// module; see docs/24 for why skipping function bodies needs a separate
    /// dependency analysis.
    pub fn index_functions(
        &self,
        output: &CheckOutput,
    ) -> Result<Option<FunctionReuse>, DriverError> {
        let Some(query) = &self.query else {
            return Ok(None);
        };
        let Some(ir) = &output.ir else {
            return Ok(None);
        };
        let Some(mut database) = query.lock().ok() else {
            return Ok(None);
        };
        let hashes = ir.function_hashes();
        let index_key = QueryKey::new(
            "function-index",
            output.module.clone(),
            ContentHash::ZERO,
            self.fingerprint.as_string(),
        );
        let previous: Option<FunctionIndex> = database
            .get(&index_key)?
            .and_then(|bytes| serde_json::from_slice(&bytes).ok());
        let module_reused = previous
            .as_ref()
            .is_some_and(|index| Some(index.ir_hash) == output.ir_hash());

        let mut report = FunctionReuse {
            ir_hash: output.ir_hash(),
            module_reused,
            bodies_skipped: output.reused_bodies.clone(),
            bodies_checked: output.rechecked_bodies.clone(),
            ..FunctionReuse::default()
        };
        if let Some(previous) = &previous {
            report.removed = previous
                .functions
                .keys()
                .filter(|name| !hashes.contains_key(*name))
                .cloned()
                .collect();
        }

        for (name, hash) in &hashes {
            let key = QueryKey::new(
                "function",
                format!("{}#{name}", output.module),
                *hash,
                self.fingerprint.as_string(),
            );
            let reusable = database
                .get(&key)?
                .and_then(|bytes| serde_json::from_slice::<CanonicalFunction>(&bytes).ok())
                .is_some_and(|function| function.hash() == *hash);
            if reusable {
                report.reused.insert(name.clone());
                continue;
            }
            let function = ir
                .functions
                .get(name)
                .expect("function hash map must match the module");
            let bytes = serde_json::to_vec(function)?;
            database.put(&key, &bytes)?;
            report.invalidated.insert(name.clone());
            report.stored_bytes += bytes.len() as u64;
        }

        let index = FunctionIndex {
            ir_hash: output.ir_hash().unwrap_or(ContentHash::ZERO),
            functions: hashes,
        };
        database.put(&index_key, &serde_json::to_vec(&index)?)?;
        Ok(Some(report))
    }

    /// Fetch one canonical function from the persistent function cache. The
    /// decoded value is hash-checked against the current function, so a stale
    /// or tampered row is treated as a miss.
    pub fn cached_function(
        &self,
        output: &CheckOutput,
        name: &str,
    ) -> Result<Option<CanonicalFunction>, DriverError> {
        let Some(query) = &self.query else {
            return Ok(None);
        };
        let Some(ir) = &output.ir else {
            return Ok(None);
        };
        let Some(function) = ir.functions.get(name) else {
            return Ok(None);
        };
        let hash = function.hash();
        let key = QueryKey::new(
            "function",
            format!("{}#{name}", output.module),
            hash,
            self.fingerprint.as_string(),
        );
        let Some(mut database) = query.lock().ok() else {
            return Ok(None);
        };
        let Some(bytes) = database.get(&key)? else {
            return Ok(None);
        };
        let Ok(cached) = serde_json::from_slice::<CanonicalFunction>(&bytes) else {
            return Ok(None);
        };
        if cached.hash() == hash {
            Ok(Some(cached))
        } else {
            Ok(None)
        }
    }

    /// Check a source and index its canonical functions. Returns the reuse
    /// report when a query database is configured and checking succeeded.
    pub fn check_incremental(
        &self,
        source: &str,
        fallback_module: &str,
    ) -> (CheckOutput, Option<FunctionReuse>) {
        let output = self.check_source(source, fallback_module);
        let reuse = self.index_functions(&output).ok().flatten();
        (output, reuse)
    }

    pub fn check_path(&self, path: impl AsRef<Path>) -> Result<CheckOutput, DriverError> {
        let path = path.as_ref();
        let source = std::fs::read_to_string(path).map_err(|source| DriverError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        let fallback = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("module");
        Ok(self.check_source(&source, fallback))
    }

    pub fn check_source(&self, source: &str, fallback_module: &str) -> CheckOutput {
        let source_hash = ModuleInterface::source_hash(source);
        let key = QueryKey::new(
            "check",
            fallback_module,
            source_hash,
            self.fingerprint.as_string(),
        );
        if let Some(query) = &self.query {
            if let Ok(mut database) = query.lock() {
                match database.get(&key) {
                    Ok(Some(bytes)) => match serde_json::from_slice::<CheckOutput>(&bytes) {
                        Ok(output) if output.source_hash == source_hash => {
                            self.query_hits.fetch_add(1, Ordering::Relaxed);
                            return output;
                        }
                        Ok(_) | Err(_) => {
                            self.query_errors.fetch_add(1, Ordering::Relaxed);
                        }
                    },
                    Ok(None) => {}
                    Err(_) => {
                        self.query_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            } else {
                self.query_errors.fetch_add(1, Ordering::Relaxed);
            }
            self.query_misses.fetch_add(1, Ordering::Relaxed);
        }

        let output = self.check_source_uncached(source, fallback_module, source_hash);
        if let Some(query) = &self.query {
            if let Ok(mut database) = query.lock() {
                if let Ok(bytes) = serde_json::to_vec(&output) {
                    if database.put(&key, &bytes).is_err() {
                        self.query_errors.fetch_add(1, Ordering::Relaxed);
                    }
                }
            }
        }
        output
    }

    /// Check with cooperative cancellation for an in-flight request.
    ///
    /// Returns `None` when the token is already cancelled or becomes cancelled
    /// while checking. The caller should answer with the protocol's cancelled
    /// error instead of partial diagnostics.
    pub fn check_source_cancellable(
        &self,
        source: &str,
        fallback_module: &str,
        cancellation: &CancellationToken,
    ) -> Option<CheckOutput> {
        if cancellation.is_cancelled() {
            return None;
        }
        let source_hash = ModuleInterface::source_hash(source);
        let output = self.check_source_with_externals_uncached(
            source,
            fallback_module,
            source_hash,
            Externals::default(),
            Some(cancellation.clone()),
        );
        if cancellation.is_cancelled() {
            None
        } else {
            Some(output)
        }
    }

    /// Check a source module against decoded `.smi` interface externals.
    pub fn check_source_with_interface(
        &self,
        source: &str,
        fallback_module: &str,
        interface: &ModuleInterface,
    ) -> CheckOutput {
        self.check_source_with_interfaces(source, fallback_module, std::slice::from_ref(interface))
    }

    /// Check a source module against several decoded `.smi` interfaces.
    pub fn check_source_with_interfaces(
        &self,
        source: &str,
        fallback_module: &str,
        interfaces: &[ModuleInterface],
    ) -> CheckOutput {
        let source_hash = ModuleInterface::source_hash(source);
        match externals_from_interfaces(interfaces) {
            Ok(externals) => self.check_source_with_externals_uncached(
                source,
                fallback_module,
                source_hash,
                externals,
                None,
            ),
            Err(message) => CheckOutput {
                module: fallback_module.to_string(),
                source_hash,
                interface: None,
                interface_hash: None,
                abi: None,
                typed: None,
                ir: None,
                diagnostics: vec![Diagnostic::error("SAQ2001", message, Span::empty(0))],
                reused_bodies: BTreeSet::new(),
                rechecked_bodies: BTreeSet::new(),
            },
        }
    }

    fn check_source_uncached(
        &self,
        source: &str,
        fallback_module: &str,
        source_hash: ContentHash,
    ) -> CheckOutput {
        self.check_source_with_externals_uncached(
            source,
            fallback_module,
            source_hash,
            Externals::default(),
            None,
        )
    }

    fn check_source_with_externals_uncached(
        &self,
        source: &str,
        fallback_module: &str,
        source_hash: ContentHash,
        externals: Externals,
        cancellation: Option<CancellationToken>,
    ) -> CheckOutput {
        let parsed = parse_module(source);
        if !parsed.errors.is_empty() {
            return CheckOutput {
                module: fallback_module.to_string(),
                source_hash,
                interface: None,
                interface_hash: None,
                abi: None,
                typed: None,
                ir: None,
                diagnostics: {
                    let mut diagnostics = Vec::new();
                    let mut previous: Option<Span> = None;
                    for error in parsed.errors {
                        let mut diagnostic =
                            Diagnostic::error("SAQ0001", error.message.clone(), error.span);
                        if let Some(span) = previous {
                            diagnostic = diagnostic
                                .with_related("previous syntax error before parser recovery", span);
                        }
                        if error.message.contains("expected `;`")
                            || error.message.contains("expected `;` or `}`")
                        {
                            diagnostic = diagnostic.with_fix(
                                "insert `;`",
                                Span::new(error.span.start, error.span.start),
                                ";",
                            );
                        }
                        previous = Some(error.span);
                        diagnostics.push(diagnostic);
                    }
                    diagnostics
                },
                reused_bodies: BTreeSet::new(),
                rechecked_bodies: BTreeSet::new(),
            };
        }

        let module = parsed.module.expect("parser returns a module on success");
        let interface = ModuleInterface::from_ast(&module);
        let interface_hash = interface.interface_content_hash();
        let abi = build_abi_descriptor(&interface, &module, &self.fingerprint);
        let body_cache = self.query.as_ref().map(|query| {
            Box::new(QueryBodyCache {
                query: Arc::clone(query),
                fingerprint: self.fingerprint.as_string(),
                hits: Arc::clone(&self.body_hits),
                misses: Arc::clone(&self.body_misses),
                errors: Arc::clone(&self.body_errors),
            }) as Box<dyn FunctionBodyCache>
        });
        let mut checker = TypeChecker::with_externals(module, externals).with_source(source);
        if let Some(cancellation) = cancellation {
            checker = checker.with_cancellation(cancellation);
        }
        if let Some(cache) = body_cache {
            checker = checker.with_body_cache(cache);
        }
        let checked = checker.run();
        let ir = checked.program.as_ref().map(CanonicalModule::from_typed);
        CheckOutput {
            module: interface.module.clone(),
            source_hash,
            interface: Some(interface),
            interface_hash: Some(interface_hash),
            abi: Some(abi),
            typed: checked.program,
            ir,
            diagnostics: checked.diagnostics,
            reused_bodies: checked.reused_bodies,
            rechecked_bodies: checked.rechecked_bodies,
        }
    }

    /// Build a codegen unit from the public interface.
    ///
    /// The bodies are placeholders until canonical IR lands. This is enough to
    /// exercise the backend boundary, the ActionKey and the CAS end to end.
    pub fn codegen_unit(&self, output: &CheckOutput) -> Option<CodegenUnit> {
        let interface = output.interface.as_ref()?;
        let mut functions = Vec::new();
        for item in &interface.items {
            if let InterfaceItem::Function {
                name,
                is_async,
                params,
                ret,
                ..
            } = item
            {
                functions.push(FunctionDef {
                    name: name.clone(),
                    params: params.iter().map(|param| param.ty.clone()).collect(),
                    return_type: ret.clone(),
                    body: format!("stub:{name}"),
                    is_async: *is_async,
                });
            }
        }
        Some(CodegenUnit {
            module: interface.module.clone(),
            functions,
            globals: Vec::new(),
        })
    }

    pub fn action_key(
        &self,
        action: ActionKind,
        output: &CheckOutput,
        optimization: &str,
        dependency_interfaces: &[ContentHash],
        codegen_flags: &[String],
    ) -> Option<ActionKey> {
        let source_hash = output.source_hash;
        let mut builder = ActionKeyBuilder::new(action, output.module.clone())
            .source_hash(source_hash)
            .compiler_fingerprint(self.fingerprint.as_string())
            .target(self.fingerprint.target.triple.clone())
            .optimization(optimization)
            .env(&[("SOURCE_DATE_EPOCH", "0")]);
        for dependency in dependency_interfaces {
            builder = builder.dependency_interface(dependency);
        }
        for flag in codegen_flags {
            builder = builder.codegen_flag(flag.clone());
        }
        Some(builder.build())
    }
}

/// Build a type-checking external surface from one decoded `.smi` interface.
///
/// This is deliberately a *consumer* of the stable interface model: it never
/// reads the producing module's private AST or typed program. Function, struct
/// and enum signatures are parsed back into the checker's type vocabulary.
pub fn externals_from_interface(interface: &ModuleInterface) -> Result<Externals, String> {
    let mut known = BTreeMap::new();
    for item in &interface.items {
        match item {
            InterfaceItem::Struct { name, .. } => {
                known.insert(name.clone(), false);
            }
            InterfaceItem::Enum { name, .. } => {
                known.insert(name.clone(), true);
            }
            _ => {}
        }
    }

    let mut externals = Externals::default();
    for item in &interface.items {
        match item {
            InterfaceItem::Struct {
                name,
                generics,
                fields,
                ..
            } => {
                let (generic_params, lifetime_params, generic_bounds) =
                    interface_generics(generics)?;
                let fields = fields
                    .iter()
                    .enumerate()
                    .map(|(index, field)| {
                        Ok(FieldInfo {
                            name: field.name.clone(),
                            ty: parse_interface_type(&field.ty, &generic_params, &known)?,
                            index,
                            public: field.public,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                let is_tuple = !fields.is_empty()
                    && fields
                        .iter()
                        .all(|field| field.name.parse::<usize>().is_ok());
                externals.structs.insert(
                    name.clone(),
                    StructInfo {
                        name: name.clone(),
                        module: String::new(),
                        layout: StructLayout::Default,
                        fields,
                        lifetime_params,
                        generic_params,
                        generic_bounds,
                        invariants: Vec::new(),
                        invariant_self: None,
                        is_tuple,
                        non_copy: false,
                        is_public: true,
                    },
                );
            }
            InterfaceItem::Enum {
                name,
                generics,
                variants,
            } => {
                let (generic_params, lifetime_params, generic_bounds) =
                    interface_generics(generics)?;
                let variants = variants
                    .iter()
                    .map(|variant| {
                        let fields = variant
                            .fields
                            .iter()
                            .map(|field| {
                                let ty = field.split_once(": ").map(|(_, ty)| ty).unwrap_or(field);
                                parse_interface_type(ty, &generic_params, &known)
                            })
                            .collect::<Result<Vec<_>, String>>()?;
                        let field_names = variant
                            .fields
                            .iter()
                            .map(|field| {
                                field
                                    .split_once(": ")
                                    .map(|(name, _)| name.to_string())
                                    .unwrap_or_default()
                            })
                            .collect();
                        Ok(VariantInfo {
                            name: variant.name.clone(),
                            fields,
                            field_names,
                        })
                    })
                    .collect::<Result<Vec<_>, String>>()?;
                externals.enums.insert(
                    name.clone(),
                    EnumInfo {
                        name: name.clone(),
                        variants,
                        lifetime_params,
                        generic_params,
                        generic_bounds,
                        non_copy: false,
                        is_public: true,
                    },
                );
            }
            InterfaceItem::Function {
                name,
                signature: function_signature,
                is_async,
                generics,
                params,
                ret,
                effects,
                ..
            } => {
                let (generic_params, lifetime_params, generic_bounds) =
                    interface_generics(generics)?;
                let params_names = params
                    .iter()
                    .map(|param| (param.name.clone(), param.ty.clone()))
                    .collect::<Vec<_>>();
                let params = params
                    .iter()
                    .map(|param| parse_interface_type(&param.ty, &generic_params, &known))
                    .collect::<Result<Vec<_>, String>>()?;
                let ret = match ret {
                    Some(ret) => parse_interface_type(ret, &generic_params, &known)?,
                    None => Ty::Unit,
                };
                let mut signature = FnSig {
                    module: if interface_signature_is_c_declaration(function_signature) {
                        "__c".to_string()
                    } else {
                        interface.module.clone()
                    },
                    name: name.clone(),
                    params,
                    ret,
                    effects: effects.iter().cloned().collect(),
                    lifetime_params,
                    is_unsafe: function_signature.starts_with("unsafe "),
                    generic_bounds,
                    generic_params,
                    is_async: *is_async,
                    variadic: interface_signature_is_variadic(function_signature),
                    ffi_contract: None,
                    plugin: None,
                    is_public: true,
                };
                let (_, attributes) = split_signature_attributes(function_signature);
                if !attributes.is_empty() {
                    let param_names = params_names
                        .iter()
                        .map(|(name, _)| name.clone())
                        .collect::<Vec<_>>();
                    if let Ok(contract) = metadata_from_attributes(&attributes, &param_names) {
                        signature.ffi_contract = contract;
                    }
                }
                if externals
                    .functions
                    .insert(name.clone(), signature)
                    .is_some()
                {
                    return Err(format!(
                        "interface `{}` declares function `{name}` more than once",
                        interface.module
                    ));
                }
            }
            InterfaceItem::Trait {
                name,
                generics,
                supertraits,
                assoc_types,
                methods,
            } => {
                let (owner_params, owner_lifetimes, owner_bounds) = interface_generics(generics)?;
                let mut parsed = BTreeMap::new();
                for method in methods {
                    let (method_name, signature) = parse_interface_signature(
                        method,
                        &interface.module,
                        name,
                        &known,
                        &owner_params,
                        &owner_lifetimes,
                        &owner_bounds,
                        true,
                    )?;
                    if parsed.insert(method_name.clone(), signature).is_some() {
                        return Err(format!(
                            "trait `{name}` declares method `{method_name}` more than once"
                        ));
                    }
                }
                let mut closure: BTreeSet<String> = supertraits.iter().cloned().collect();
                closure.insert(name.clone());
                externals.trait_supertraits.insert(name.clone(), closure);
                let mut assoc_names = Vec::new();
                let mut assoc_params = BTreeMap::new();
                for assoc in assoc_types {
                    let (assoc_name, params) = parse_assoc_decl(assoc)?;
                    if !assoc_names.contains(&assoc_name) {
                        assoc_names.push(assoc_name.clone());
                    }
                    if !params.is_empty() {
                        assoc_params.insert(assoc_name, params);
                    }
                }
                externals
                    .trait_assoc_types
                    .insert(name.clone(), assoc_names);
                if !assoc_params.is_empty() {
                    externals
                        .trait_assoc_type_params
                        .insert(name.clone(), assoc_params);
                }
                externals.trait_methods.insert(name.clone(), parsed);
                externals.traits.insert(name.clone());
            }
            InterfaceItem::Effect { name, methods } => {
                let mut parsed = BTreeMap::new();
                for method in methods {
                    let (method_name, signature) = parse_interface_signature(
                        method,
                        &interface.module,
                        name,
                        &known,
                        &[],
                        &[],
                        &BTreeMap::new(),
                        false,
                    )?;
                    if parsed.insert(method_name.clone(), signature).is_some() {
                        return Err(format!(
                            "effect `{name}` declares operation `{method_name}` more than once"
                        ));
                    }
                }
                externals.effect_methods.insert(name.clone(), parsed);
                externals.effects.insert(name.clone());
            }
            InterfaceItem::Impl {
                trait_path,
                self_ty,
                methods,
                assoc_types,
            } => {
                // Impl blocks are exported through the interface as a self type
                // plus method signature strings. Recover the impl generics from
                // the self type so imported methods can participate in method
                // lookup, specialization selection and cross-module dispatch.
                // Interfaces produced by older compilers may contain impls for
                // types that are not part of this module's struct/enum table
                // (for example an imported type or a builtin generic). Skip
                // those impls instead of making the whole interface unusable.
                let impl_generics = impl_type_generics(self_ty, &known);
                let Ok(parsed_self) = parse_interface_type(self_ty, &impl_generics, &known) else {
                    continue;
                };
                let trait_name = trait_path
                    .as_deref()
                    .map(|path| path.rsplit('.').next().unwrap_or(path).to_string());
                let mut types = BTreeMap::new();
                let mut templates = BTreeMap::new();
                if let Some(trait_name) = &trait_name {
                    for binding in assoc_types {
                        let Some((decl, ty_text)) = binding.split_once('=') else {
                            return Err(format!(
                                "interface `{}` has malformed associated type binding `{binding}`",
                                interface.module
                            ));
                        };
                        let (assoc_name, params) = parse_assoc_decl(decl)?;
                        let mut scope = impl_generics.clone();
                        scope.extend(params.iter().cloned());
                        let ty = parse_interface_type(ty_text.trim(), &scope, &known)?;
                        if params.is_empty() {
                            types.insert(assoc_name, ty);
                        } else {
                            templates.insert(assoc_name, AssocTemplate { params, ty });
                        }
                    }
                    if !types.is_empty() || !templates.is_empty() {
                        let binding = AssocImpl {
                            pattern: parsed_self.clone(),
                            types: types.clone(),
                            templates: templates.clone(),
                        };
                        let key = format!("{trait_name}|{}", parsed_self.display());
                        externals.assoc_impls.insert(key, binding.clone());
                        if let Ty::Generic(name, _) = &parsed_self {
                            externals
                                .assoc_impls
                                .insert(format!("{trait_name}|{name}"), binding);
                        }
                    }
                    let key = format!("{trait_name}|{}", parsed_self.display());
                    externals.trait_impls.insert(key.clone());
                    externals
                        .trait_impl_modules
                        .insert(key, interface.module.clone());
                    if let Ty::Generic(name, _) = &parsed_self {
                        let head = format!("{trait_name}|{name}");
                        externals.trait_impls.insert(head.clone());
                        externals
                            .trait_impl_modules
                            .insert(head, interface.module.clone());
                    }
                    externals.impl_records.push(saqima_typeck::TraitImplRecord {
                        trait_name: trait_name.clone(),
                        self_ty: parsed_self.clone(),
                        generics: impl_generics.clone(),
                        module: interface.module.clone(),
                        is_effect: false,
                    });
                }
                for method in methods {
                    let Ok((method_name, mut signature)) = parse_interface_signature(
                        method,
                        &interface.module,
                        &parsed_self.display(),
                        &known,
                        &impl_generics,
                        &[],
                        &BTreeMap::new(),
                        true,
                    ) else {
                        continue;
                    };
                    for param in &mut signature.params {
                        *param = substitute_self(param, &parsed_self);
                        *param = substitute_associated_types(
                            param,
                            &types,
                            &templates,
                            &signature.generic_params,
                            &known,
                        );
                    }
                    signature.ret = substitute_self(&signature.ret, &parsed_self);
                    signature.ret = substitute_associated_types(
                        &signature.ret,
                        &types,
                        &templates,
                        &signature.generic_params,
                        &known,
                    );
                    if externals
                        .methods
                        .insert(signature.name.clone(), signature)
                        .is_some()
                    {
                        return Err(format!(
                            "interface `{}` declares method `{method_name}` for `{}` more than once",
                            interface.module,
                            parsed_self.display()
                        ));
                    }
                }
            }
            InterfaceItem::Const { .. } | InterfaceItem::TypeAlias { .. } => {}
        }
    }
    Ok(externals)
}

/// Recover the type parameters of an impl self type from its textual form.
///
/// Interface impl items do not carry a separate generic list, so any identifier
/// in the self type that is not a known struct/enum, primitive or keyword is
/// treated as a type parameter. This covers `Wrapper<T>` and `Pair<T, U>`.
fn impl_type_generics(self_ty: &str, known: &BTreeMap<String, bool>) -> Vec<String> {
    let mut generics = Vec::new();
    let mut current = String::new();
    let mut lifetime = false;
    for ch in self_ty.chars().chain(std::iter::once(' ')) {
        if ch == '\'' && current.is_empty() {
            lifetime = true;
            continue;
        }
        if ch.is_ascii_alphanumeric() || ch == '_' {
            current.push(ch);
            continue;
        }
        if !current.is_empty() {
            let name = std::mem::take(&mut current);
            if lifetime {
                lifetime = false;
                continue;
            }
            let is_keyword = matches!(
                name.as_str(),
                "Self" | "mut" | "const" | "dyn" | "impl" | "struct" | "enum" | "fn" | "for"
            );
            if !is_keyword
                && !known.contains_key(&name)
                && primitive_type(&name).is_none()
                && !generics.contains(&name)
            {
                generics.push(name);
            }
        }
        lifetime = false;
    }
    generics
}

/// Replace `Self` inside an interface signature with the impl self type.
fn substitute_self(ty: &Ty, self_ty: &Ty) -> Ty {
    match ty {
        Ty::Param(name) if name == "Self" => self_ty.clone(),
        Ty::Array(element, length) => {
            Ty::Array(Box::new(substitute_self(element, self_ty)), *length)
        }
        Ty::Generic(name, args) => Ty::Generic(
            name.clone(),
            args.iter()
                .map(|arg| substitute_self(arg, self_ty))
                .collect(),
        ),
        Ty::Dyn { traits, bindings } => Ty::Dyn {
            traits: traits.clone(),
            bindings: bindings
                .iter()
                .map(|(name, binding)| {
                    (
                        name.clone(),
                        saqima_typeck::DynBinding {
                            args: binding
                                .args
                                .iter()
                                .map(|arg| substitute_self(arg, self_ty))
                                .collect(),
                            ty: substitute_self(&binding.ty, self_ty),
                        },
                    )
                })
                .collect(),
        },
        Ty::Task(inner) => Ty::Task(Box::new(substitute_self(inner, self_ty))),
        Ty::Ref { mutable, inner } => Ty::Ref {
            mutable: *mutable,
            inner: Box::new(substitute_self(inner, self_ty)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_self(inner, self_ty)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_self(param, self_ty))
                .collect(),
            ret: Box::new(substitute_self(ret, self_ty)),
        },
        other => other.clone(),
    }
}

#[allow(clippy::too_many_arguments)]
fn parse_interface_signature(
    text: &str,
    module: &str,
    owner: &str,
    known: &BTreeMap<String, bool>,
    owner_generics: &[String],
    owner_lifetimes: &[String],
    owner_bounds: &BTreeMap<String, Vec<String>>,
    allow_self: bool,
) -> Result<(String, FnSig), String> {
    let (text, _) = split_signature_attributes(text);
    let mut rest = text.trim();
    let mut is_async = false;
    let mut is_unsafe = false;
    if let Some(stripped) = rest.strip_prefix("async ") {
        is_async = true;
        rest = stripped;
    }
    if let Some(stripped) = rest.strip_prefix("unsafe ") {
        is_unsafe = true;
        rest = stripped;
    }
    let mut rest = rest
        .strip_prefix("fn ")
        .ok_or_else(|| format!("invalid method signature `{text}`"))?;
    let name_end = rest
        .find(['<', '('])
        .ok_or_else(|| format!("method signature `{text}` has no parameter list"))?;
    let method_name = rest[..name_end].trim();
    if method_name.is_empty() {
        return Err(format!("method signature `{text}` has an empty name"));
    }
    rest = &rest[name_end..];
    let mut method_generics = Vec::new();
    let mut method_lifetimes = Vec::new();
    let mut method_bounds = BTreeMap::new();
    if rest.starts_with('<') {
        let (group, after) = take_balanced(rest, '<', '>')
            .ok_or_else(|| format!("method `{method_name}` has an unterminated generic list"))?;
        let generic_texts = split_top_level(group, ',')
            .into_iter()
            .map(str::to_string)
            .collect::<Vec<_>>();
        let parsed = interface_generics(&generic_texts)?;
        method_generics = parsed.0;
        method_lifetimes = parsed.1;
        method_bounds = parsed.2;
        rest = after;
    }
    if !rest.starts_with('(') {
        return Err(format!("method `{method_name}` has no parameter list"));
    }
    let (params_text, after) = take_balanced(rest, '(', ')')
        .ok_or_else(|| format!("method `{method_name}` has an unterminated parameter list"))?;
    rest = after.trim();

    let (ret_text, effect_text) = match rest.find(" !{") {
        Some(index) => {
            let effects = rest[index + 3..]
                .strip_suffix('}')
                .ok_or_else(|| format!("method `{method_name}` has an unterminated effect list"))?;
            (rest[..index].trim(), Some(effects))
        }
        None => (rest, None),
    };
    let ret_text = ret_text.strip_prefix("-> ").map(str::trim);
    let mut generics = owner_generics.to_vec();
    generics.extend(method_generics);
    let mut lifetimes = owner_lifetimes.to_vec();
    lifetimes.extend(method_lifetimes);
    let mut generic_bounds = owner_bounds.clone();
    generic_bounds.extend(method_bounds);
    let mut type_generics = generics.clone();
    type_generics.push("Self".to_string());

    let mut params = Vec::new();
    for param in split_top_level(params_text, ',') {
        let param = param.trim();
        if param.is_empty() {
            continue;
        }
        match param {
            "&self" => params.push(Ty::Ref {
                mutable: false,
                inner: Box::new(Ty::Param("Self".to_string())),
            }),
            "&mut self" => params.push(Ty::Ref {
                mutable: true,
                inner: Box::new(Ty::Param("Self".to_string())),
            }),
            "self" | "mut self" => params.push(Ty::Param("Self".to_string())),
            other => {
                if !allow_self && (other == "self" || other.ends_with(" self")) {
                    return Err(format!("effect operation `{method_name}` cannot take self"));
                }
                let (_, ty) = other
                    .split_once(':')
                    .ok_or_else(|| format!("malformed parameter `{other}` in `{text}`"))?;
                let ty = ty.trim().strip_prefix("mut ").unwrap_or(ty.trim());
                params.push(parse_interface_type(ty, &type_generics, known)?);
            }
        }
    }
    let ret = match ret_text {
        Some(ret) => parse_interface_type(ret, &type_generics, known)?,
        None => Ty::Unit,
    };
    let effects = effect_text
        .map(|text| {
            split_top_level(text, ',')
                .into_iter()
                .map(str::trim)
                .filter(|effect| !effect.is_empty())
                .map(str::to_string)
                .collect::<BTreeSet<_>>()
        })
        .unwrap_or_default();
    Ok((
        method_name.to_string(),
        FnSig {
            module: module.to_string(),
            name: format!("{owner}::{method_name}"),
            params,
            ret,
            effects,
            lifetime_params: lifetimes,
            generic_params: generics,
            generic_bounds,
            is_async,
            is_unsafe,
            variadic: false,
            ffi_contract: None,
            plugin: None,
            is_public: true,
        },
    ))
}

fn take_balanced(text: &str, open: char, close: char) -> Option<(&str, &str)> {
    if !text.starts_with(open) {
        return None;
    }
    let mut depth = 0i32;
    for (index, ch) in text.char_indices() {
        if ch == open {
            depth += 1;
        } else if ch == close {
            depth -= 1;
            if depth == 0 {
                return Some((
                    &text[open.len_utf8()..index],
                    &text[index + close.len_utf8()..],
                ));
            }
        }
    }
    None
}

pub fn externals_from_interfaces(interfaces: &[ModuleInterface]) -> Result<Externals, String> {
    let mut externals = Externals::default();
    for interface in interfaces {
        let other = externals_from_interface(interface)?;
        externals.merge(&other)?;
    }
    Ok(externals)
}

type InterfaceGenerics = (Vec<String>, Vec<String>, BTreeMap<String, Vec<String>>);

/// Split trailing `#[ownership(...)]` / `#[safety(...)]` annotations from a
/// public interface signature. Attributes are appended at the end by
/// `format_fn_signature`.
fn split_signature_attributes(text: &str) -> (&str, Vec<Attribute>) {
    let Some(start) = text.find(" #[") else {
        return (text, Vec::new());
    };
    let mut rest = &text[start..];
    let mut attributes = Vec::new();
    loop {
        let rest_trimmed = rest.trim_start();
        let Some(full_body) = rest_trimmed.strip_prefix("#[") else {
            break;
        };
        let Some(close) = matching_bracket(full_body) else {
            break;
        };
        let body = &full_body[..close];
        let (name, args) = match body.split_once('(') {
            Some((name, args)) => {
                let args = args.strip_suffix(')').unwrap_or(args);
                (
                    name.trim().to_string(),
                    split_contract_args(args)
                        .into_iter()
                        .filter(|arg| !arg.is_empty())
                        .collect(),
                )
            }
            None => (body.trim().to_string(), Vec::new()),
        };
        attributes.push(Attribute {
            name,
            args,
            span: saqima_common::Span::empty(0),
        });
        rest = &full_body[close + 1..];
    }
    (&text[..start], attributes)
}

fn split_contract_args(text: &str) -> Vec<String> {
    let mut parts = Vec::new();
    let mut current = String::new();
    let mut quoted = false;
    let mut escaped = false;
    for ch in text.chars() {
        if quoted {
            if escaped {
                current.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                quoted = false;
            } else {
                current.push(ch);
            }
        } else if ch == '"' {
            quoted = true;
        } else if ch == ',' {
            parts.push(current.trim().to_string());
            current.clear();
        } else {
            current.push(ch);
        }
    }
    parts.push(current.trim().to_string());
    parts
}

fn matching_bracket(text: &str) -> Option<usize> {
    // `text` starts immediately after the opening `[`.
    let mut depth = 1i32;
    for (index, ch) in text.char_indices() {
        match ch {
            '[' => depth += 1,
            ']' => {
                depth -= 1;
                if depth == 0 {
                    return Some(index);
                }
            }
            _ => {}
        }
    }
    None
}

fn interface_signature_is_c_declaration(signature: &str) -> bool {
    signature.starts_with("extern \"C\" ") || signature.starts_with("unsafe extern \"C\" ")
}

fn interface_signature_is_variadic(signature: &str) -> bool {
    let Some(open) = signature.find('(') else {
        return false;
    };
    let mut depth = 0i32;
    for (offset, ch) in signature[open..].char_indices() {
        match ch {
            '(' => depth += 1,
            ')' => {
                depth -= 1;
                if depth == 0 {
                    let params = &signature[open + 1..open + offset];
                    return params.trim_end().ends_with("...");
                }
            }
            _ => {}
        }
    }
    false
}

fn interface_generics(generics: &[String]) -> Result<InterfaceGenerics, String> {
    let mut names = Vec::new();
    let mut lifetimes = Vec::new();
    let mut bounds = BTreeMap::new();
    for generic in generics {
        let (name, generic_bounds) = match generic.split_once(':') {
            Some((name, rest)) => (
                name.trim(),
                rest.split('+')
                    .map(str::trim)
                    .filter(|bound| !bound.is_empty())
                    .map(str::to_string)
                    .collect::<Vec<_>>(),
            ),
            None => (generic.trim(), Vec::new()),
        };
        if name.is_empty() {
            return Err("interface contains an empty generic parameter".to_string());
        }
        if name.starts_with('\'') {
            lifetimes.push(name.to_string());
        } else {
            names.push(name.to_string());
            if !generic_bounds.is_empty() {
                bounds.insert(name.to_string(), generic_bounds);
            }
        }
    }
    Ok((names, lifetimes, bounds))
}

fn parse_assoc_decl(text: &str) -> Result<(String, Vec<String>), String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("empty associated type declaration".to_string());
    }
    if let Some((name, args)) = split_named_generic(text) {
        let params = split_top_level(args, ',')
            .into_iter()
            .filter(|param| !param.is_empty())
            .map(|param| {
                param
                    .split_once(':')
                    .map(|(name, _)| name.trim())
                    .unwrap_or(param.trim())
                    .to_string()
            })
            .collect();
        Ok((name.trim().to_string(), params))
    } else {
        Ok((text.to_string(), Vec::new()))
    }
}

fn substitute_associated_types(
    ty: &Ty,
    types: &BTreeMap<String, Ty>,
    templates: &BTreeMap<String, AssocTemplate>,
    generics: &[String],
    known: &BTreeMap<String, bool>,
) -> Ty {
    match ty {
        Ty::Param(name) => {
            let Some((base, assoc_text)) = name.split_once("::") else {
                return ty.clone();
            };
            if base != "Self" {
                return ty.clone();
            }
            let (assoc, args) = match split_named_generic(assoc_text) {
                Some((assoc, args)) => {
                    let args = split_top_level(args, ',')
                        .into_iter()
                        .filter(|arg| !arg.trim().is_empty())
                        .map(|arg| parse_interface_type(arg, generics, known))
                        .collect::<Result<Vec<_>, _>>();
                    match args {
                        Ok(args) => (assoc.trim(), args),
                        Err(_) => return ty.clone(),
                    }
                }
                None => (assoc_text.trim(), Vec::new()),
            };
            if let Some(binding) = types.get(assoc) {
                return binding.clone();
            }
            if let Some(template) = templates.get(assoc) {
                if template.params.len() == args.len() {
                    let substitution: BTreeMap<String, Ty> =
                        template.params.iter().cloned().zip(args).collect();
                    return substitute_ty(&template.ty, &substitution);
                }
            }
            ty.clone()
        }
        Ty::Array(element, length) => Ty::Array(
            Box::new(substitute_associated_types(
                element, types, templates, generics, known,
            )),
            *length,
        ),
        Ty::Generic(name, args) => Ty::Generic(
            name.clone(),
            args.iter()
                .map(|arg| substitute_associated_types(arg, types, templates, generics, known))
                .collect(),
        ),
        Ty::Dyn { traits, bindings } => Ty::Dyn {
            traits: traits.clone(),
            bindings: bindings
                .iter()
                .map(|(name, binding)| {
                    (
                        name.clone(),
                        saqima_typeck::DynBinding {
                            args: binding
                                .args
                                .iter()
                                .map(|arg| {
                                    substitute_associated_types(
                                        arg, types, templates, generics, known,
                                    )
                                })
                                .collect(),
                            ty: substitute_associated_types(
                                &binding.ty,
                                types,
                                templates,
                                generics,
                                known,
                            ),
                        },
                    )
                })
                .collect(),
        },
        Ty::Task(inner) => Ty::Task(Box::new(substitute_associated_types(
            inner, types, templates, generics, known,
        ))),
        Ty::Ref { mutable, inner } => Ty::Ref {
            mutable: *mutable,
            inner: Box::new(substitute_associated_types(
                inner, types, templates, generics, known,
            )),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_associated_types(
                inner, types, templates, generics, known,
            )),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_associated_types(param, types, templates, generics, known))
                .collect(),
            ret: Box::new(substitute_associated_types(
                ret, types, templates, generics, known,
            )),
        },
        other => other.clone(),
    }
}

fn substitute_ty(ty: &Ty, substitution: &BTreeMap<String, Ty>) -> Ty {
    match ty {
        Ty::Param(name) => {
            if let Some(value) = substitution.get(name) {
                return value.clone();
            }
            if let Some((prefix, suffix)) = name.split_once("::") {
                if let Some(value) = substitution.get(prefix) {
                    return Ty::Param(format!("{}::{suffix}", value.display()));
                }
            }
            ty.clone()
        }
        Ty::Array(element, length) => {
            Ty::Array(Box::new(substitute_ty(element, substitution)), *length)
        }
        Ty::Generic(name, args) => Ty::Generic(
            name.clone(),
            args.iter()
                .map(|arg| substitute_ty(arg, substitution))
                .collect(),
        ),
        Ty::Dyn { traits, bindings } => Ty::Dyn {
            traits: traits.clone(),
            bindings: bindings
                .iter()
                .map(|(name, binding)| {
                    (
                        name.clone(),
                        saqima_typeck::DynBinding {
                            args: binding
                                .args
                                .iter()
                                .map(|arg| substitute_ty(arg, substitution))
                                .collect(),
                            ty: substitute_ty(&binding.ty, substitution),
                        },
                    )
                })
                .collect(),
        },
        Ty::Task(inner) => Ty::Task(Box::new(substitute_ty(inner, substitution))),
        Ty::Ref { mutable, inner } => Ty::Ref {
            mutable: *mutable,
            inner: Box::new(substitute_ty(inner, substitution)),
        },
        Ty::Ptr { mutable, inner } => Ty::Ptr {
            mutable: *mutable,
            inner: Box::new(substitute_ty(inner, substitution)),
        },
        Ty::Fn { params, ret } => Ty::Fn {
            params: params
                .iter()
                .map(|param| substitute_ty(param, substitution))
                .collect(),
            ret: Box::new(substitute_ty(ret, substitution)),
        },
        other => other.clone(),
    }
}

fn parse_interface_type(
    text: &str,
    generics: &[String],
    known: &BTreeMap<String, bool>,
) -> Result<Ty, String> {
    let text = text.trim();
    if text.is_empty() {
        return Err("interface contains an empty type".to_string());
    }
    if text == "()" || text == "Unit" {
        return Ok(Ty::Unit);
    }
    if text == "!" || text == "Never" {
        return Ok(Ty::Never);
    }
    if let Some(rest) = text.strip_prefix('&') {
        let (rest, lifetime) = match rest.split_once(' ') {
            Some((lifetime, rest)) if lifetime.starts_with('\'') => {
                (rest, Some(lifetime.to_string()))
            }
            _ => (rest, None),
        };
        let _ = lifetime;
        let mutable = rest
            .strip_prefix("mut ")
            .map(|rest| (true, rest))
            .unwrap_or((false, rest));
        return Ok(Ty::Ref {
            mutable: mutable.0,
            inner: Box::new(parse_interface_type(mutable.1, generics, known)?),
        });
    }
    if let Some(rest) = text.strip_prefix("*mut ") {
        return Ok(Ty::Ptr {
            mutable: true,
            inner: Box::new(parse_interface_type(rest, generics, known)?),
        });
    }
    if let Some(rest) = text.strip_prefix("*const ") {
        return Ok(Ty::Ptr {
            mutable: false,
            inner: Box::new(parse_interface_type(rest, generics, known)?),
        });
    }
    if let Some(rest) = text.strip_prefix("dyn ") {
        let mut traits = std::collections::BTreeSet::new();
        let mut bindings = BTreeMap::new();
        for bound in split_top_level(rest, '+') {
            let bound = bound.trim();
            if bound.is_empty() {
                continue;
            }
            let (trait_name, args_text) = match split_named_generic(bound) {
                Some((name, args)) => (name.trim(), Some(args)),
                None => (bound, None),
            };
            if !generics.is_empty() && trait_name.is_empty() {
                return Err(format!("invalid trait bound `{bound}` in `{text}`"));
            }
            traits.insert(trait_name.to_string());
            let Some(args_text) = args_text else {
                continue;
            };
            for arg in split_top_level(args_text, ',') {
                let arg = arg.trim();
                if arg.is_empty() {
                    continue;
                }
                let Some((left, right)) = arg.split_once('=') else {
                    // Generic arguments on the trait itself are not part of
                    // `Ty::Dyn`; associated bindings are.
                    continue;
                };
                let left = left.trim();
                let (owner, assoc_text) = match left.rsplit_once("::") {
                    Some((owner, assoc)) => (owner, assoc),
                    None => (trait_name, left),
                };
                let (assoc_name, assoc_args_text) = match split_named_generic(assoc_text) {
                    Some((name, args)) => (name.trim(), args),
                    None => (assoc_text, ""),
                };
                let args = split_top_level(assoc_args_text, ',')
                    .into_iter()
                    .filter(|arg| !arg.trim().is_empty())
                    .map(|arg| parse_interface_type(arg, generics, known))
                    .collect::<Result<Vec<_>, _>>()?;
                let assoc_key = if args.is_empty() {
                    assoc_name.to_string()
                } else {
                    format!(
                        "{}<{}>",
                        assoc_name,
                        args.iter().map(Ty::display).collect::<Vec<_>>().join(", ")
                    )
                };
                let ty = parse_interface_type(right.trim(), generics, known)?;
                bindings.insert(
                    format!("{owner}::{assoc_key}"),
                    saqima_typeck::DynBinding { args, ty },
                );
            }
        }
        return Ok(Ty::Dyn { traits, bindings });
    }
    if let Some(inner) = text
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
    {
        let (element, length) = inner
            .split_once(';')
            .ok_or_else(|| format!("invalid array type `{text}`"))?;
        let length = length
            .trim()
            .parse::<usize>()
            .map_err(|_| format!("invalid array length in `{text}`"))?;
        return Ok(Ty::Array(
            Box::new(parse_interface_type(element, generics, known)?),
            length,
        ));
    }
    if let Some(inner) = text
        .strip_prefix("Task<")
        .and_then(|rest| rest.strip_suffix('>'))
    {
        return Ok(Ty::Task(Box::new(parse_interface_type(
            inner, generics, known,
        )?)));
    }
    if let Some(rest) = text.strip_prefix("for") {
        if rest.starts_with('<') {
            let (_, after) = take_balanced(rest, '<', '>')
                .ok_or_else(|| format!("unterminated higher-ranked binder in `{text}`"))?;
            return parse_interface_fn_type(after.trim(), generics, known);
        }
    }
    if text.starts_with("fn(") {
        return parse_interface_fn_type(text, generics, known);
    }
    if generics.iter().any(|generic| generic == text) {
        return Ok(Ty::Param(text.to_string()));
    }
    if let Some(primitive) = primitive_type(text) {
        return Ok(primitive);
    }
    if let Some((base, assoc_text)) = text.split_once("::") {
        if (base == "Self" || generics.iter().any(|generic| generic == base))
            && !assoc_text.contains("::")
        {
            let (assoc, args_text) = match split_named_generic(assoc_text) {
                Some((name, args)) => (name.trim(), args),
                None => (assoc_text, ""),
            };
            let args = split_top_level(args_text, ',')
                .into_iter()
                .filter(|arg| !arg.trim().is_empty())
                .map(|arg| parse_interface_type(arg, generics, known))
                .collect::<Result<Vec<_>, _>>()?;
            let suffix = if args.is_empty() {
                String::new()
            } else {
                format!(
                    "<{}>",
                    args.iter().map(Ty::display).collect::<Vec<_>>().join(", ")
                )
            };
            return Ok(Ty::Param(format!("{base}::{assoc}{suffix}")));
        }
    }
    if let Some((name, args)) = split_named_generic(text) {
        if generics.iter().any(|generic| generic == name) {
            return Ok(Ty::Param(name.to_string()));
        }
        let parts = split_top_level(args, ',');
        let mut type_args = Vec::new();
        for arg in parts {
            if arg.trim().starts_with('\'') {
                continue;
            }
            type_args.push(parse_interface_type(arg, generics, known)?);
        }
        let Some(is_enum) = known.get(name).copied() else {
            return Err(format!("unknown interface type `{name}`"));
        };
        if type_args.is_empty() {
            return Ok(if is_enum {
                Ty::Enum(name.to_string())
            } else {
                Ty::Struct(name.to_string())
            });
        }
        return Ok(Ty::Generic(name.to_string(), type_args));
    }
    if generics.iter().any(|generic| generic == "Self") && text == "Self" {
        return Ok(Ty::Param("Self".to_string()));
    }
    match known.get(text) {
        Some(false) => Ok(Ty::Struct(text.to_string())),
        Some(true) => Ok(Ty::Enum(text.to_string())),
        None if text == "Self" => Ok(Ty::Param("Self".to_string())),
        None => Err(format!("unknown interface type `{text}`")),
    }
}

fn parse_interface_fn_type(
    text: &str,
    generics: &[String],
    known: &BTreeMap<String, bool>,
) -> Result<Ty, String> {
    let rest = text
        .strip_prefix("fn")
        .ok_or_else(|| format!("invalid function type `{text}`"))?;
    let (params, after) =
        take_balanced(rest, '(', ')').ok_or_else(|| format!("invalid function type `{text}`"))?;
    let mut param_types = Vec::new();
    for param in split_top_level(params, ',') {
        if param.is_empty() {
            continue;
        }
        param_types.push(parse_interface_type(param, generics, known)?);
    }
    let after = after.trim();
    let ret = if let Some(rest) = after.strip_prefix("->") {
        parse_interface_type(rest.trim(), generics, known)?
    } else if after.is_empty() {
        Ty::Unit
    } else {
        return Err(format!("invalid function type `{text}`"));
    };
    Ok(Ty::Fn {
        params: param_types,
        ret: Box::new(ret),
    })
}

fn primitive_type(text: &str) -> Option<Ty> {
    Some(match text {
        "bool" => Ty::Bool,
        "i8" => Ty::I8,
        "i16" => Ty::I16,
        "i32" => Ty::I32,
        "i64" => Ty::I64,
        "i128" => Ty::I128,
        "u8" => Ty::U8,
        "u16" => Ty::U16,
        "u32" => Ty::U32,
        "u64" => Ty::U64,
        "u128" => Ty::U128,
        "usize" => Ty::Usize,
        "isize" => Ty::Isize,
        "f32" => Ty::F32,
        "f64" => Ty::F64,
        "char" => Ty::Char,
        "String" => Ty::String,
        "str" => Ty::Str,
        _ => return None,
    })
}

fn split_named_generic(text: &str) -> Option<(&str, &str)> {
    let open = text.find('<')?;
    let name = text[..open].trim();
    if name.is_empty() || !text.ends_with('>') {
        return None;
    }
    Some((name, &text[open + 1..text.len() - 1]))
}

fn split_top_level(text: &str, separator: char) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut depth = 0i32;
    let mut start = 0;
    for (index, ch) in text.char_indices() {
        match ch {
            '<' | '[' | '(' => depth += 1,
            '>' | ']' | ')' => depth -= 1,
            _ if ch == separator && depth == 0 => {
                parts.push(text[start..index].trim());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }
    parts.push(text[start..].trim());
    parts
}

fn abi_ownership(kind: OwnershipKind) -> OwnershipContract {
    match kind {
        OwnershipKind::Copy => OwnershipContract::Copy,
        OwnershipKind::Transfer => OwnershipContract::Transfer,
        OwnershipKind::BorrowShared => OwnershipContract::BorrowShared,
        OwnershipKind::BorrowMut => OwnershipContract::BorrowMut,
        OwnershipKind::OpaqueHandle => OwnershipContract::OpaqueHandle,
        OwnershipKind::RuntimeOwned => OwnershipContract::RuntimeOwned,
    }
}

fn abi_export_contract(
    module: &Module,
    name: &str,
    param_count: usize,
) -> (OwnershipContract, Vec<OwnershipContract>, Option<String>) {
    let contract = module.items.iter().find_map(|item| {
        let Item::Fn(function) = item else {
            return None;
        };
        if function.name.name != name {
            return None;
        }
        let names = function
            .params
            .iter()
            .map(|param| param.name.name.clone())
            .collect::<Vec<_>>();
        metadata_from_attributes(&function.attrs, &names)
            .ok()
            .flatten()
    });
    match contract {
        Some(contract) => (
            abi_ownership(contract.ret),
            contract
                .params
                .iter()
                .copied()
                .map(abi_ownership)
                .take(param_count)
                .collect(),
            contract.safety,
        ),
        None => (OwnershipContract::RuntimeOwned, Vec::new(), None),
    }
}

fn build_abi_descriptor(
    interface: &ModuleInterface,
    module: &Module,
    fingerprint: &CompilerFingerprint,
) -> ModuleAbiDescriptor {
    let mut abi = ModuleAbiDescriptor::v0(interface.module.clone());
    abi.compiler_fingerprint = fingerprint.as_string();
    abi.target = fingerprint.target.clone();
    abi.runtime_abi_requirements = interface.runtime_abi_requirements.clone();
    if abi.runtime_abi_requirements.is_empty() {
        abi.runtime_abi_requirements
            .push(format!("runtime-abi-v{RUNTIME_ABI_VERSION}"));
    }
    abi.dependencies = interface
        .dependencies
        .iter()
        .map(|dependency| dependency.path.clone())
        .collect();

    for item in &interface.items {
        match item {
            InterfaceItem::Function {
                name,
                is_async,
                params,
                ..
            } => {
                let symbol = format!("saq_{}_{}", interface.module.replace('.', "_"), name);
                let (ownership, param_ownership, safety) =
                    abi_export_contract(module, name, params.len());
                abi.exports.push(FunctionAbi {
                    symbol: symbol.clone(),
                    convention: CallingConvention::SaqimaStable,
                    params: params.iter().map(|_| StableType::OpaqueHandle).collect(),
                    ret: StableType::OpaqueHandle,
                    ownership,
                    param_ownership,
                    safety,
                    error: ErrorContract::StatusCode,
                    is_async: *is_async,
                });
                if *is_async {
                    abi.async_operations.push(AsyncOperationAbi {
                        operation: name.clone(),
                        poll_symbol: format!("{symbol}_poll"),
                        cancel_symbol: format!("{symbol}_cancel"),
                        destroy_symbol: format!("{symbol}_destroy"),
                        runtime_requirement: format!("runtime-abi-v{RUNTIME_ABI_VERSION}"),
                        completion_ownership: OwnershipContract::RuntimeOwned,
                    });
                }
            }
            InterfaceItem::Effect { name, methods } => {
                abi.effect_interfaces.push(name.clone());
                for method in methods {
                    let signature = method.trim().strip_prefix("fn ").unwrap_or(method.trim());
                    let operation = signature
                        .split('(')
                        .next()
                        .unwrap_or_default()
                        .trim()
                        .to_string();
                    if operation.is_empty() {
                        continue;
                    }
                    let params = signature
                        .split_once('(')
                        .and_then(|(_, rest)| rest.rsplit_once(')').map(|(params, _)| params))
                        .map(|params| {
                            split_top_level(params, ',')
                                .into_iter()
                                .filter(|param| !param.is_empty())
                                .map(|_| StableType::OpaqueHandle)
                                .collect()
                        })
                        .unwrap_or_default();
                    abi.effect_operations.push(EffectOperationAbi {
                        effect: name.clone(),
                        operation: operation.clone(),
                        symbol: format!(
                            "saq_effect_{}_{}_{}",
                            interface.module.replace('.', "_"),
                            name.to_lowercase(),
                            operation
                        ),
                        convention: CallingConvention::SaqimaStable,
                        params,
                        ret: StableType::OpaqueHandle,
                        runtime_requirement: "effects".to_string(),
                    });
                }
            }
            InterfaceItem::Trait {
                name,
                generics,
                methods,
                ..
            } => {
                abi.generic_dictionaries.push(GenericDictionaryAbi {
                    shim: format!("saq_dict_{}_{}", interface.module.replace('.', "_"), name),
                    trait_path: format!("{}::{}", interface.module, name),
                    layout_version: GENERIC_DICTIONARY_LAYOUT_VERSION,
                    convention: CallingConvention::SaqimaStable,
                    methods: methods
                        .iter()
                        .filter_map(|method| {
                            method
                                .trim()
                                .strip_prefix("fn ")
                                .unwrap_or(method.trim())
                                .split('(')
                                .next()
                                .map(|name| name.trim().to_string())
                                .filter(|name| !name.is_empty())
                        })
                        .collect(),
                    constraints: generics.clone(),
                });
            }
            _ => {}
        }
    }

    abi
}

/// The version tuple embedded in every artifact.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct VersionTuple {
    pub module_abi: u32,
    pub interface_format: u32,
    pub runtime_abi: u32,
}

impl Default for VersionTuple {
    fn default() -> Self {
        Self {
            module_abi: MODULE_ABI_VERSION,
            interface_format: INTERFACE_FORMAT_VERSION,
            runtime_abi: RUNTIME_ABI_VERSION,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compiler_fingerprint_embeds_the_build_identity() {
        let fingerprint = CompilerFingerprint::current();
        assert!(fingerprint.version.contains("build "));
        assert!(fingerprint.version.contains(env!("SAQIMA_BUILD_HASH")));
    }

    const SOURCE: &str = r#"
        module demo.math;

        pub struct Vector {
            pub x: f64,
            pub y: f64,
        }

        pub fn add(a: i32, b: i32) -> i32 {
            let result = a + b;
            result
        }

        pub effect Network {
            fn get() -> i32;
        }

        pub async fn fetch(url: String) -> i32 !{Network} {
            1
        }
    "#;

    #[test]
    fn abi_descriptor_records_effect_operations_and_generic_dictionaries() {
        use saqima_abi::{check_artifact_compatibility, AbiHost};

        let source = r#"
            module demo.boundary;
            pub trait Show {
                fn show(&self) -> i32;
            }
            pub effect Telemetry {
                fn record(event: String) -> i32;
            }
            pub fn render<T: Show>(value: T) -> i32 {
                value.show()
            }
        "#;
        let compiler = Compiler::new();
        let output = compiler.check_source(source, "boundary.sqi");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let abi = output.abi.expect("abi descriptor");
        assert_eq!(abi.effect_operations.len(), 1);
        assert_eq!(abi.effect_operations[0].effect, "Telemetry");
        assert_eq!(abi.effect_operations[0].operation, "record");
        assert_eq!(abi.generic_dictionaries.len(), 1);
        let dictionary = &abi.generic_dictionaries[0];
        assert_eq!(dictionary.trait_path, "demo.boundary::Show");
        assert_eq!(dictionary.layout_version, GENERIC_DICTIONARY_LAYOUT_VERSION);
        assert_eq!(dictionary.methods, vec!["show".to_string()]);
        assert!(dictionary.shim.starts_with("saq_dict_"));

        let report = check_artifact_compatibility(&abi, &AbiHost::current());
        assert!(report.compatible, "{:?}", report.errors);
        for rule in ["effect-abi", "generic-dictionary-abi"] {
            assert!(
                report
                    .checks
                    .iter()
                    .any(|check| check.rule == rule && check.passed),
                "missing passed `{rule}`"
            );
        }
    }

    #[test]
    fn check_produces_interface_and_abi() {
        let compiler = Compiler::new();
        let output = compiler.check_source(SOURCE, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        assert_eq!(output.module, "demo.math");
        let interface = output.interface.unwrap();
        assert_eq!(interface.items.len(), 4);
        let abi = output.abi.unwrap();
        assert_eq!(abi.exports.len(), 2);
        assert_eq!(abi.async_operations.len(), 1);
        assert!(abi.effect_interfaces.contains(&"Network".to_string()));
        assert_eq!(abi.effect_operations.len(), 1);
        assert_eq!(abi.effect_operations[0].effect, "Network");
        assert_eq!(abi.effect_operations[0].operation, "get");
        assert!(!abi.effect_operations[0].symbol.is_empty());
        assert_eq!(abi.abi_version, MODULE_ABI_VERSION);
        assert_eq!(abi.abi_minor, 0);
        assert_eq!(abi.interface_format_version, INTERFACE_FORMAT_VERSION);
        assert_eq!(abi.interface_format_minor, 1);
        assert_eq!(
            abi.artifact_format_version,
            saqima_common::ARTIFACT_FORMAT_VERSION
        );
        assert_eq!(abi.language_edition, saqima_common::LANGUAGE_EDITION);
        assert_eq!(abi.compiler_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn parse_errors_become_structured_diagnostics() {
        let compiler = Compiler::new();
        let output = compiler.check_source("module demo; fn f( { }", "fallback");
        assert!(!output.is_ok());
        assert!(!output.diagnostics.is_empty());
        assert_eq!(output.diagnostics[0].code, "SAQ0001");
        assert!(output.diagnostics[0].span.is_some());
    }

    #[test]
    fn codegen_preflight_reports_unsupported_canonical_ir() {
        let compiler = Compiler::new();
        let mut output = compiler.check_source("module demo; fn main() -> i32 { 0 }", "fallback");
        assert!(output.is_ok());
        assert!(output.codegen_preflight().is_empty());
        output
            .ir
            .as_mut()
            .unwrap()
            .program
            .functions
            .get_mut("main")
            .unwrap()
            .ret = Ty::Error;
        let diagnostics = output.codegen_preflight();
        assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
        assert_eq!(diagnostics[0].code, "SAQ3001");
        assert!(diagnostics[0].message.contains("codegen preflight failed"));
    }

    #[test]
    fn parse_diagnostics_include_fixes_and_related_locations() {
        let compiler = Compiler::new();
        let output = compiler.check_source(
            "module demo; fn f() -> i32 { let x = 1 let y = 2; let z = 3 let w = 4; x + y + z + w }",
            "fallback",
        );
        assert!(!output.is_ok());
        assert!(
            output.diagnostics.len() >= 2,
            "expected multiple recovered errors, got {:?}",
            output.diagnostics
        );
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| !diagnostic.fixes.is_empty()),
            "missing machine-applicable semicolon fix: {:?}",
            output.diagnostics
        );
        assert!(
            output
                .diagnostics
                .iter()
                .any(|diagnostic| !diagnostic.related.is_empty()),
            "missing related previous-error location: {:?}",
            output.diagnostics
        );
    }

    #[test]
    fn codegen_unit_exposes_public_functions() {
        let compiler = Compiler::new();
        let output = compiler.check_source(SOURCE, "fallback");
        let unit = compiler.codegen_unit(&output).expect("codegen unit");
        assert_eq!(unit.module, "demo.math");
        assert_eq!(unit.functions.len(), 2);
        assert!(unit.functions.iter().any(|function| function.name == "add"));
        assert!(unit.functions.iter().any(|function| function.is_async));
    }

    #[test]
    fn action_keys_change_with_optimization_and_dependencies() {
        let compiler = Compiler::new();
        let output = compiler.check_source(SOURCE, "fallback");
        let debug = compiler
            .action_key(ActionKind::Codegen, &output, "debug", &[], &[])
            .unwrap();
        let release = compiler
            .action_key(ActionKind::Codegen, &output, "release", &[], &[])
            .unwrap();
        assert_ne!(debug.digest(), release.digest());

        let dep = ContentHash::new(saqima_common::hash_str("dep"));
        let with_dep = compiler
            .action_key(ActionKind::Codegen, &output, "debug", &[dep], &[])
            .unwrap();
        assert_ne!(debug.digest(), with_dep.digest());
    }

    #[test]
    fn check_produces_canonical_ir() {
        let compiler = Compiler::new();
        let output = compiler.check_source(SOURCE, "fallback");
        let ir = output.ir.as_ref().expect("canonical ir");
        assert_eq!(ir.ir_version, saqima_common::CANONICAL_IR_VERSION);
        assert_eq!(ir.module, "demo.math");
        assert!(ir.functions.contains_key("add"));
        assert_eq!(output.ir_hash(), Some(ir.content_hash()));
        let text = ir.to_text();
        assert!(text.contains(&format!(
            "saqima-ir v{}",
            saqima_common::CANONICAL_IR_VERSION
        )));
        assert!(text.contains("fn add"));
    }

    #[test]
    fn query_database_memoizes_checks_across_compilers() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("query.db");
        let compiler = Compiler::open_query_database(&db_path).unwrap();
        let first = compiler.check_source(SOURCE, "fallback");
        assert_eq!(compiler.query_hits(), 0);
        assert_eq!(compiler.query_misses(), 1);
        let second = compiler.check_source(SOURCE, "fallback");
        assert_eq!(compiler.query_hits(), 1);
        assert_eq!(first.ir_hash(), second.ir_hash());

        drop(compiler);
        let reopened = Compiler::open_query_database(&db_path).unwrap();
        let third = reopened.check_source(SOURCE, "fallback");
        assert_eq!(reopened.query_hits(), 1);
        assert_eq!(third.ir_hash(), first.ir_hash());
        // One check row plus two function-body rows.
        assert_eq!(reopened.query_stats().unwrap().entries, 3);

        let changed = reopened.check_source(
            "module demo.math; pub fn add(a: i32, b: i32) -> i32 { a * b }",
            "fallback",
        );
        assert_eq!(reopened.query_misses(), 1);
        assert_ne!(first.ir_hash(), changed.ir_hash());
        // New check row plus the changed function-body row.
        assert_eq!(reopened.query_stats().unwrap().entries, 5);
    }

    #[test]
    fn function_cache_invalidates_only_the_changed_function() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first_source = r#"
            module demo.reuse;
            fn stable(a: i32) -> i32 { a + 1 }
            fn changing(a: i32) -> i32 { a * 2 }
            fn removed(a: i32) -> i32 { a - 1 }
            fn main() -> i32 { stable(1) }
        "#;
        let (first, report) = compiler.check_incremental(first_source, "fallback");
        let report = report.expect("function report");
        assert_eq!(
            report.invalidated,
            BTreeSet::from([
                "stable".to_string(),
                "changing".to_string(),
                "removed".to_string(),
                "main".to_string(),
            ])
        );
        assert!(report.reused.is_empty());
        assert!(report.removed.is_empty());

        let cached = compiler
            .cached_function(&first, "stable")
            .unwrap()
            .expect("cached stable");
        assert_eq!(cached, first.ir.as_ref().unwrap().functions["stable"]);

        let edited_source = first_source.replace("a * 2", "a * 3");
        let (edited, report) = compiler.check_incremental(&edited_source, "fallback");
        let report = report.expect("function report");
        assert_eq!(
            report.reused,
            BTreeSet::from([
                "stable".to_string(),
                "removed".to_string(),
                "main".to_string()
            ])
        );
        assert_eq!(report.invalidated, BTreeSet::from(["changing".to_string()]));
        assert!(report.removed.is_empty());
        assert!(!report.module_reused);
        assert_ne!(first.ir_hash(), edited.ir_hash());
        assert_eq!(
            compiler
                .cached_function(&edited, "stable")
                .unwrap()
                .unwrap(),
            edited.ir.as_ref().unwrap().functions["stable"]
        );

        let removed_source = edited_source.replace("fn removed(a: i32) -> i32 { a - 1 }", "");
        let (_, report) = compiler.check_incremental(&removed_source, "fallback");
        let report = report.expect("function report");
        assert_eq!(report.removed, BTreeSet::from(["removed".to_string()]));
        assert_eq!(
            report.reused,
            BTreeSet::from([
                "stable".to_string(),
                "changing".to_string(),
                "main".to_string()
            ])
        );
        assert!(report.invalidated.is_empty());
    }

    #[test]
    fn function_body_cache_skips_unchanged_bodies() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let source = r#"
            module demo.reuse;
            fn stable(a: i32) -> i32 { a + 1 }
            fn changing(a: i32) -> i32 { a * 2 }
            fn main() -> i32 { stable(1) }
        "#;
        let (first, report) = compiler.check_incremental(source, "fallback");
        assert!(first.diagnostics.is_empty());
        let report = report.expect("function report");
        assert_eq!(report.bodies_checked.len(), 3);
        assert!(report.bodies_skipped.is_empty());
        assert_eq!(compiler.body_cache_hits(), 0);
        assert_eq!(compiler.body_cache_misses(), 3);

        // A longer replacement shifts every span after `changing`.
        let edited_source = source.replace("a * 2", "a * 200");
        let (edited, report) = compiler.check_incremental(&edited_source, "fallback");
        assert!(edited.diagnostics.is_empty());
        let report = report.expect("function report");
        assert_eq!(
            report.bodies_skipped,
            BTreeSet::from(["stable".to_string(), "main".to_string()])
        );
        assert_eq!(
            report.bodies_checked,
            BTreeSet::from(["changing".to_string()])
        );
        assert_eq!(compiler.body_cache_hits(), 2);
        assert_eq!(compiler.body_cache_misses(), 4);
        assert_eq!(compiler.body_cache_errors(), 0);

        let main = &edited.typed.as_ref().unwrap().functions["main"];
        assert_eq!(main.span.start, edited_source.find("fn main").unwrap());
        assert_eq!(
            main.span.end - main.span.start,
            "fn main() -> i32 { stable(1) }".len()
        );
    }

    #[test]
    fn function_body_cache_reuses_bodies_when_an_unrelated_function_is_added() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first = "module demo.reuse; fn a() -> i32 { 1 } fn b() -> i32 { 2 }";
        compiler.check_incremental(first, "fallback");
        assert_eq!(compiler.body_cache_misses(), 2);

        let added =
            "module demo.reuse; fn a() -> i32 { 1 } fn b() -> i32 { 2 } fn c() -> i32 { 3 }";
        let (output, report) = compiler.check_incremental(added, "fallback");
        assert!(output.diagnostics.is_empty());
        let report = report.expect("function report");
        assert_eq!(
            report.bodies_skipped,
            BTreeSet::from(["a".to_string(), "b".to_string()])
        );
        assert_eq!(report.bodies_checked, BTreeSet::from(["c".to_string()]));
        assert_eq!(compiler.body_cache_hits(), 2);
        assert_eq!(compiler.body_cache_misses(), 3);
    }

    #[test]
    fn signature_change_invalidates_only_dependent_bodies() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first = r#"
            module demo.reuse;
            fn base(a: i32) -> i32 { a + 1 }
            fn caller() -> i32 { let _ = base(1); 2 }
            fn unrelated() -> i32 { 2 }
        "#;
        let (output, _) = compiler.check_incremental(first, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        // `base` changes its signature; `caller` depends on it through a call,
        // while `unrelated` has no dependency on either body.
        let changed = first.replace(
            "fn base(a: i32) -> i32 { a + 1 }",
            "fn base(a: i64) -> i64 { a + 1 }",
        );
        let (output, report) = compiler.check_incremental(&changed, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let report = report.expect("function report");
        assert_eq!(
            report.bodies_skipped,
            BTreeSet::from(["unrelated".to_string()])
        );
        assert_eq!(
            report.bodies_checked,
            BTreeSet::from(["base".to_string(), "caller".to_string()])
        );
    }

    #[test]
    fn type_change_invalidates_only_users_of_the_type() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first = r#"
            module demo.reuse;
            struct P { x: i32 }
            fn read(p: P) -> i32 { p.x }
            fn unrelated() -> i32 { 2 }
        "#;
        let (output, _) = compiler.check_incremental(first, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        // Adding a field changes `P`'s fingerprint but not `read`'s source.
        let changed = first.replace("struct P { x: i32 }", "struct P { x: i32, z: i32 }");
        let (output, report) = compiler.check_incremental(&changed, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let report = report.expect("function report");
        assert_eq!(
            report.bodies_skipped,
            BTreeSet::from(["unrelated".to_string()])
        );
        assert_eq!(report.bodies_checked, BTreeSet::from(["read".to_string()]));
    }

    #[test]
    fn function_body_cache_does_not_hide_layout_errors() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let good = "module demo.reuse; struct P { x: i32 } fn f(p: P) -> i32 { p.x }";
        let (output, _) = compiler.check_incremental(good, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        // The body text is unchanged, but the struct layout changed. A stale
        // cached body would hide the missing field.
        let bad = "module demo.reuse; struct P { y: i32 } fn f(p: P) -> i32 { p.x }";
        let (output, report) = compiler.check_incremental(bad, "fallback");
        assert!(!output.is_ok());
        assert!(output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error()));
        assert!(report.is_none());
        assert_eq!(compiler.body_cache_hits(), 0);
    }

    #[test]
    fn reused_body_relocates_borrow_diagnostics() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let source =
            "module demo.reuse;\nfn bad() -> &i32 { let x = 1; &x }\nfn main() -> i32 { 0 }";
        let (first, _) = compiler.check_incremental(source, "fallback");
        let first_span = first
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "SAQ1020")
            .and_then(|diagnostic| diagnostic.span)
            .expect("lifetime diagnostic")
            .start;

        let shifted = format!("// leading comment shifts every span\n{source}");
        let delta = shifted.len() - source.len();
        let (second, _) = compiler.check_incremental(&shifted, "fallback");
        let second_span = second
            .diagnostics
            .iter()
            .find(|diagnostic| diagnostic.code == "SAQ1020")
            .and_then(|diagnostic| diagnostic.span)
            .expect("lifetime diagnostic")
            .start;
        assert_eq!(second_span, first_span + delta);
        assert!(compiler.body_cache_hits() >= 1);
    }

    #[test]
    fn associated_type_change_invalidates_projection_users() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first = r#"
            module demo.reuse;
            trait Container { type Item; fn get(&self) -> Self::Item; }
            struct IntBox { value: i32 }
            impl Container for IntBox {
                type Item = i32;
                fn get(&self) -> Self::Item { self.value }
            }
            fn read(value: IntBox) -> i32 { value.get() }
            fn unrelated() -> i32 { 2 }
        "#;
        let (output, _) = compiler.check_incremental(first, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        // The function source is unchanged, but the associated type is now
        // i64 while `get` still returns the i32 field.
        let changed = first.replace("type Item = i32;", "type Item = i64;");
        let (output, _) = compiler.check_incremental(&changed, "fallback");
        assert!(!output.is_ok());
        assert!(output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.is_error()));
        // `unrelated` has no projection or associated-type dependency.
        assert!(compiler.body_cache_hits() >= 1);
    }

    #[test]
    fn removing_a_trait_impl_invalidates_bound_callers() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first = r#"
            module demo.reuse;
            trait Show { fn show(&self) -> i32; }
            struct Number { value: i32 }
            impl Show for Number { fn show(&self) -> i32 { self.value } }
            fn relay<T: Show>(value: T) -> i32 { value.show() }
            fn caller() -> i32 { relay(Number { value: 1 }) }
            fn unrelated() -> i32 { 2 }
        "#;
        let (output, _) = compiler.check_incremental(first, "fallback");
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        let changed = first.replace(
            "impl Show for Number { fn show(&self) -> i32 { self.value } }",
            "",
        );
        let (output, _) = compiler.check_incremental(&changed, "fallback");
        assert!(!output.is_ok());
        assert!(output
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1018"));
        // `unrelated` has no dependency on the trait, impl, relay or caller.
        assert!(compiler.body_cache_hits() >= 1);
    }

    #[test]
    fn function_cache_reuses_everything_for_an_unchanged_module() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let source = "module demo.reuse; fn a() -> i32 { 1 } fn b() -> i32 { 2 }";
        let (_, first) = compiler.check_incremental(source, "fallback");
        assert_eq!(first.unwrap().invalidated.len(), 2);
        let (_, second) = compiler.check_incremental(source, "fallback");
        let second = second.expect("function report");
        assert!(second.module_reused);
        assert!(second.invalidated.is_empty());
        assert_eq!(
            second.reused,
            BTreeSet::from(["a".to_string(), "b".to_string()])
        );
        assert_eq!(second.stored_bytes, 0);
    }

    #[test]
    fn function_cache_reuses_a_reverted_body() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let first = "module demo.reuse; fn f(a: i32) -> i32 { a + 1 }";
        let second = "module demo.reuse; fn f(a: i32) -> i32 { a + 2 }";
        compiler.check_incremental(first, "fallback");
        let (_, edited) = compiler.check_incremental(second, "fallback");
        assert_eq!(
            edited.unwrap().invalidated,
            BTreeSet::from(["f".to_string()])
        );
        let (_, reverted) = compiler.check_incremental(first, "fallback");
        let reverted = reverted.expect("function report");
        assert!(reverted.invalidated.is_empty());
        assert_eq!(reverted.reused, BTreeSet::from(["f".to_string()]));
        assert!(!reverted.module_reused);
    }

    #[test]
    fn function_cache_requires_a_database() {
        let compiler = Compiler::new();
        let (_, report) =
            compiler.check_incremental("module demo.reuse; fn f() -> i32 { 1 }", "fallback");
        assert!(report.is_none());
        let output = compiler.check_source("module demo.reuse; fn f() -> i32 { 1 }", "fallback");
        assert!(compiler.cached_function(&output, "f").unwrap().is_none());
    }

    #[test]
    fn codegen_uses_canonical_ir_without_typed_hir() {
        let compiler = Compiler::new();
        let mut output = compiler.check_source("module demo; fn main() -> i32 { 42 }", "fallback");
        output.typed = None;
        let ir = compiler
            .emit_llvm_ir(&output, &CodegenOptions::default())
            .expect("canonical IR is sufficient");
        assert!(ir.contains("ret i32 42"));

        output.ir = None;
        let error = compiler
            .emit_llvm_ir(&output, &CodegenOptions::default())
            .unwrap_err();
        assert!(error.to_string().contains("typed HIR"));
    }

    #[test]
    fn codegen_ir_is_memoized_across_compilers() {
        let dir = tempfile::tempdir().unwrap();
        let db_path = dir.path().join("codegen.db");
        let options = CodegenOptions::default();

        let compiler = Compiler::open_query_database(&db_path).unwrap();
        let output = compiler.check_source(SOURCE, "fallback");
        let first = compiler.emit_llvm_ir(&output, &options).unwrap();
        assert!(first.contains("define i32 @saq_demo_math_add"));
        assert_eq!(compiler.codegen_query_hits(), 0);
        assert_eq!(compiler.codegen_query_misses(), 1);

        let second = compiler.emit_llvm_ir(&output, &options).unwrap();
        assert_eq!(first, second);
        assert_eq!(compiler.codegen_query_hits(), 1);
        assert_eq!(compiler.codegen_query_errors(), 0);
        drop(compiler);

        let reopened = Compiler::open_query_database(&db_path).unwrap();
        let output = reopened.check_source(SOURCE, "fallback");
        assert_eq!(reopened.query_hits(), 1);
        let third = reopened.emit_llvm_ir(&output, &options).unwrap();
        assert_eq!(first, third);
        assert_eq!(reopened.codegen_query_hits(), 1);
    }

    #[test]
    fn codegen_cache_is_keyed_by_options() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let output = compiler.check_source(SOURCE, "fallback");
        compiler
            .emit_llvm_ir(&output, &CodegenOptions::default())
            .unwrap();
        compiler
            .emit_llvm_ir(
                &output,
                &CodegenOptions {
                    debug_info: false,
                    ..CodegenOptions::default()
                },
            )
            .unwrap();
        assert_eq!(compiler.codegen_query_misses(), 2);
        assert_eq!(compiler.codegen_query_hits(), 0);
    }

    #[test]
    fn codegen_cache_survives_whitespace_only_edits() {
        let compiler = Compiler::open_query_database_in_memory().unwrap();
        let options = CodegenOptions::default();
        let first = compiler.check_source(SOURCE, "fallback");
        let first_ir = compiler.emit_llvm_ir(&first, &options).unwrap();
        let edited_source = format!("{SOURCE}\n// trailing comment\n");
        let edited = compiler.check_source(&edited_source, "fallback");
        assert_eq!(compiler.query_misses(), 2);
        assert_eq!(first.ir_hash(), edited.ir_hash());
        let second_ir = compiler.emit_llvm_ir(&edited, &options).unwrap();
        assert_eq!(first_ir, second_ir);
        assert_eq!(compiler.codegen_query_hits(), 1);
    }

    #[test]
    fn query_database_roundtrips_in_memory() {
        use saqima_common::hash_str;
        use saqima_query::{QueryDatabase, QueryKey};

        let mut db = QueryDatabase::open_in_memory().unwrap();
        let key = QueryKey::new(
            "check",
            "demo",
            ContentHash::new(hash_str("source")),
            "saqc test",
        );
        db.put(&key, b"value").unwrap();
        assert_eq!(db.get(&key).unwrap(), Some(b"value".to_vec()));
    }

    #[test]
    fn check_path_reports_io_errors() {
        let compiler = Compiler::new();
        let error = compiler.check_path("/definitely/not/here.sqi");
        assert!(matches!(error, Err(DriverError::Io { .. })));
    }

    #[test]
    fn check_path_reads_a_real_file() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("hello.sqi");
        std::fs::write(&path, "module hello; pub fn main() -> i32 { 0 }").unwrap();
        let compiler = Compiler::new();
        let output = compiler.check_path(&path).unwrap();
        assert!(output.is_ok());
        assert_eq!(output.module, "hello");
    }
    #[test]
    fn source_line_index_handles_multibyte_text_and_past_end_offsets() {
        let source = "a\nβ\n\nc";
        let lines = SourceLines::new(source);
        assert_eq!(lines.line(0), 1);
        assert_eq!(lines.line(2), 2);
        assert_eq!(lines.line(5), 3);
        assert_eq!(lines.line(6), 4);
        assert_eq!(lines.line(source.len() + 100), 4);
    }

    #[test]
    fn debug_map_records_statement_and_await_lines() {
        let source = "module demo;
fn add(a: i32, b: i32) -> i32 {
    let sum = a + b;
    sum
}
async fn step(value: i32) -> i32 {
    await yield_now();
    value + 1
}
async fn pipeline() -> i32 {
    let first = await step(40);
    let second = await step(first);
    second
}
fn main() -> i32 { pipeline() }
";
        let compiler = Compiler::new();
        let output = compiler.check_source(source, "lines.sqi");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let program = output.typed.expect("typed program");
        let map = debug_map_from_program(&program, source, "lines.sqi");
        println!(
            "statements={:?} awaits={:?} functions={:?}",
            map.statements,
            map.awaits,
            map.functions.keys().collect::<Vec<_>>()
        );
        assert_eq!(map.statements.get("add"), Some(&vec![3]));
        assert_eq!(map.statements.get("step"), Some(&vec![7]));
        assert_eq!(map.awaits.get("step"), Some(&vec![7]));
        assert_eq!(map.statements.get("pipeline"), Some(&vec![11, 12]));
        assert_eq!(map.awaits.get("pipeline"), Some(&vec![11, 12]));
        assert_eq!(map.functions.get("pipeline").unwrap().line, 10);
    }

    #[test]
    fn cross_version_smi_interface_import_typechecks() {
        use saqima_interface::{InterfaceArtifact, InterfaceHost};

        let decoded = InterfaceArtifact::decode_json(include_str!(
            "../../saqima-interface/fixtures/old-lib.smi.json"
        ))
        .unwrap();
        let report = decoded.check_compatibility(&InterfaceHost::current());
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report.cross_version);

        let compiler = Compiler::new();
        let source = r#"
            module app;
            import lib;
            fn main() -> i32 {
                let point = origin();
                add(point.x, 2)
            }
        "#;
        let output = compiler.check_source_with_interface(source, "app.sqi", &decoded.interface);
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        assert_eq!(
            output
                .typed
                .as_ref()
                .and_then(|program| program.functions.get("main"))
                .map(|function| &function.ret),
            Some(&Ty::I32)
        );

        let bad = compiler.check_source_with_interface(
            r#"
            module app;
            import lib;
            fn main() -> i32 { add(true, 2) }
            "#,
            "app.sqi",
            &decoded.interface,
        );
        assert!(!bad.is_ok());
        assert!(bad
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1004"));
    }

    #[test]
    fn cross_version_smi_reconstructs_trait_and_effect_methods() {
        use saqima_interface::{InterfaceArtifact, InterfaceHost};

        let artifact = InterfaceArtifact::decode_json(include_str!(
            "../../saqima-interface/fixtures/old-trait-lib.smi.json"
        ))
        .unwrap();
        let report = artifact.check_compatibility(&InterfaceHost::current());
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report.cross_version);

        let compiler = Compiler::new();
        let source = r#"
            module app;
            import lib;
            struct Local { x: i32 }
            impl Show for Local {
                fn show(&self) -> i32 { self.x }
                fn label(&self, prefix: i32) -> i32 { prefix + self.x }
            }
            fn describe<T: Show>(value: T) -> i32 {
                value.show() + value.label(1)
            }
            fn emit() -> i32 !{Telemetry} {
                Telemetry.record("boot")
            }
            fn main() -> i32 { describe(Local { x: 40 }) }
        "#;
        let output = compiler.check_source_with_interface(source, "app.sqi", &artifact.interface);
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        let wrong_trait_arity = compiler.check_source_with_interface(
            r#"
            module app;
            import lib;
            fn bad<T: Show>(value: T) -> i32 { value.show(1) }
            fn main() -> i32 { 0 }
            "#,
            "app.sqi",
            &artifact.interface,
        );
        assert!(!wrong_trait_arity.is_ok());
        assert!(wrong_trait_arity
            .diagnostics
            .iter()
            .any(|diagnostic| diagnostic.code == "SAQ1005"));

        let wrong_effect_arg = compiler.check_source_with_interface(
            r#"
            module app;
            import lib;
            fn emit() -> i32 !{Telemetry} { Telemetry.record(1) }
            fn main() -> i32 { 0 }
            "#,
            "app.sqi",
            &artifact.interface,
        );
        assert!(!wrong_effect_arg.is_ok());
    }

    #[test]
    fn smi_interface_reconstructs_associated_types_and_gats() {
        let lib_source = r#"
            module lib;
            pub trait Container {
                type Item;
                fn get(&self) -> Self::Item;
            }
            pub trait Factory {
                type Output<T>;
                fn make<T>(&self, value: T) -> Self::Output<T>;
            }
            pub struct Wrapper<T> { pub value: T }
            pub struct Number { pub value: i32 }
            pub struct Boxed { pub value: i32 }
            impl<T> Container for Wrapper<T> {
                type Item = T;
                fn get(&self) -> Self::Item { self.value }
            }
            impl Container for Number {
                type Item = i32;
                fn get(&self) -> Self::Item { self.value }
            }
            impl Factory for Boxed {
                type Output<T> = Wrapper<T>;
                fn make<T>(&self, value: T) -> Self::Output<T> {
                    Wrapper { value }
                }
            }
        "#;
        let parsed = parse_module(lib_source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let interface =
            ModuleInterface::from_ast(parsed.module.as_ref().expect("parsed lib module"));

        let externals = externals_from_interface(&interface).expect("decode associated types");
        assert_eq!(
            externals.trait_assoc_types.get("Container"),
            Some(&vec!["Item".to_string()])
        );
        assert_eq!(
            externals.trait_assoc_types.get("Factory"),
            Some(&vec!["Output".to_string()])
        );
        assert_eq!(
            externals
                .trait_assoc_type_params
                .get("Factory")
                .and_then(|params| params.get("Output")),
            Some(&vec!["T".to_string()])
        );
        let container = externals
            .assoc_impls
            .get("Container|Wrapper<T>")
            .expect("container assoc impl");
        assert_eq!(
            container.types.get("Item"),
            Some(&Ty::Param("T".to_string()))
        );
        assert_eq!(
            externals.methods["Wrapper<T>::get"].ret,
            Ty::Param("T".to_string())
        );
        let factory = externals
            .assoc_impls
            .get("Factory|Boxed")
            .expect("factory assoc impl");
        let template = factory.templates.get("Output").expect("GAT template");
        assert_eq!(template.params, ["T"]);
        assert_eq!(
            template.ty,
            Ty::Generic("Wrapper".to_string(), vec![Ty::Param("T".to_string())])
        );

        let app_source = r#"
            module app;
            import lib;
            fn main() -> i32 {
                let number = Number { value: 42 };
                let direct = number.get();
                let dynamic: &dyn Container<Item = i32> = &number;
                let via_dyn = dynamic.get();
                if direct == 42 && via_dyn == 42 { 42 } else { 1 }
            }
        "#;
        let output = Compiler::new().check_source_with_interface(app_source, "app.sqi", &interface);
        assert!(output.is_ok(), "{:?}", output.diagnostics);

        let artifact =
            saqima_interface::InterfaceArtifact::new(interface.clone(), "associated-test");
        let bytes = artifact.encode_binary().expect("encode binary smi");
        let decoded =
            saqima_interface::InterfaceArtifact::decode_binary(&bytes).expect("decode binary smi");
        let decoded_externals =
            externals_from_interface(&decoded.interface).expect("decode binary associated types");
        assert_eq!(
            decoded_externals
                .assoc_impls
                .get("Container|Wrapper<T>")
                .and_then(|binding| binding.types.get("Item")),
            Some(&Ty::Param("T".to_string()))
        );
        assert_eq!(
            decoded_externals
                .trait_assoc_type_params
                .get("Factory")
                .and_then(|params| params.get("Output")),
            Some(&vec!["T".to_string()])
        );
    }

    #[test]
    fn smi_interface_reconstructs_specialized_impl_methods() {
        let lib_source = r#"
            module lib;
            pub trait Show { fn show(&self) -> i32; }
            pub struct Wrapper<T> { pub value: T }
            pub struct Inner<T> { pub value: T }
            impl<T> Show for Wrapper<T> {
                fn show(&self) -> i32 { 1 }
            }
            impl<T> Show for Wrapper<Inner<T>> {
                fn show(&self) -> i32 { 2 }
            }
            impl Show for Wrapper<i32> {
                fn show(&self) -> i32 { 42 }
            }
        "#;
        let parsed = parse_module(lib_source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let interface =
            ModuleInterface::from_ast(parsed.module.as_ref().expect("parsed lib module"));

        let externals = externals_from_interface(&interface).expect("decode impl surface");
        for key in [
            "Wrapper<T>::show",
            "Wrapper<Inner<T>>::show",
            "Wrapper<i32>::show",
        ] {
            assert!(
                externals.methods.contains_key(key),
                "missing imported method `{key}`: {:?}",
                externals.methods.keys().collect::<Vec<_>>()
            );
        }
        assert!(externals.trait_impls.contains("Show|Wrapper<Inner<T>>"));
        assert_eq!(
            externals
                .trait_impl_modules
                .get("Show|Wrapper<Inner<T>>")
                .map(String::as_str),
            Some("lib")
        );

        // Interface-only imports cannot monomorphize generic bodies, but the
        // concrete specialization can be checked and called normally.
        let app_source = r#"
            module app;
            import lib;
            fn main() -> i32 {
                let specific = Wrapper { value: 7 };
                if specific.show() == 42 { 42 } else { 1 }
            }
        "#;
        let output = Compiler::new().check_source_with_interface(app_source, "app.sqi", &interface);
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let program = output.typed.expect("typed program");
        assert!(program.external_methods.contains_key("Wrapper<i32>::show"));
        assert!(program.external_methods.contains_key("Wrapper<T>::show"));
        assert!(program.trait_impls.contains("Show|Wrapper<Inner<T>>"));

        // Impls for types outside the module's struct/enum table (builtin
        // generics, imported types) are skipped rather than rejecting the
        // whole interface.
        let builtin_source = r#"
            module builtin_impl;
            pub trait Local { fn local(&self) -> i32; }
            impl Local for Vec<i32> { fn local(&self) -> i32 { 1 } }
        "#;
        let parsed = parse_module(builtin_source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let builtin_interface =
            ModuleInterface::from_ast(parsed.module.as_ref().expect("parsed builtin module"));
        assert!(externals_from_interface(&builtin_interface).is_ok());
    }

    #[test]
    fn binary_smi_fixture_decodes_and_typechecks() {
        use saqima_interface::InterfaceArtifact;
        let artifact = InterfaceArtifact::decode_binary(include_bytes!(
            "../../saqima-interface/fixtures/old-trait-lib.smi"
        ))
        .unwrap();
        assert_eq!(artifact.producer_version, "0.0.9");
        assert!(artifact.signature.is_none());
        artifact.verify_signature(false).unwrap();
        let compiler = Compiler::new();
        let source = r#"
            module app;
            import lib;
            struct Local { x: i32 }
            impl Show for Local {
                fn show(&self) -> i32 { self.x }
                fn label(&self, prefix: i32) -> i32 { prefix + self.x }
            }
            fn describe<T: Show>(value: T) -> i32 { value.show() + value.label(1) }
            fn main() -> i32 { describe(Local { x: 40 }) }
        "#;
        let output = compiler.check_source_with_interface(source, "app.sqi", &artifact.interface);
        assert!(output.is_ok(), "{:?}", output.diagnostics);
    }

    #[test]
    fn smi_interface_preserves_c_export_contracts() {
        let source = r#"
            module demo.contract;
            #[ffi(C)]
            #[ownership(text = borrow_shared, ret = copy)]
            #[safety("text must be valid, including commas")]
            pub extern "C" fn length(text: String) -> i32 { 0 }
            fn main() -> i32 { 0 }
        "#;
        let parsed = parse_module(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        let interface = ModuleInterface::from_ast(parsed.module.as_ref().expect("parsed module"));
        let length = interface
            .items
            .iter()
            .find_map(|item| match item {
                InterfaceItem::Function {
                    name, signature, ..
                } if name == "length" => Some(signature),
                _ => None,
            })
            .expect("length interface item");
        assert!(length.contains(" #[ownership("));
        let (base, parsed_attrs) = split_signature_attributes(length);
        assert_eq!(base, "fn length(text: String) -> i32");
        assert_eq!(parsed_attrs.len(), 2, "{parsed_attrs:?}");
        assert!(length.contains("text=borrow_shared"));
        assert!(length.contains("ret=copy"));
        assert!(length.contains("#[safety(\"text must be valid, including commas\")]"));

        let externals = externals_from_interface(&interface).expect("decode interface");
        let contract = externals.functions["length"]
            .ffi_contract
            .as_ref()
            .expect("decoded contract");
        assert_eq!(contract.params, [OwnershipKind::BorrowShared]);
        assert_eq!(contract.ret, OwnershipKind::Copy);
        assert_eq!(
            contract.safety.as_deref(),
            Some("text must be valid, including commas")
        );

        let artifact = saqima_interface::InterfaceArtifact::new(interface.clone(), "contract-test");
        let bytes = artifact.encode_binary().expect("encode binary smi");
        let decoded =
            saqima_interface::InterfaceArtifact::decode_binary(&bytes).expect("decode binary smi");
        let decoded_externals =
            externals_from_interface(&decoded.interface).expect("decode binary interface");
        let decoded_contract = decoded_externals.functions["length"]
            .ffi_contract
            .as_ref()
            .expect("binary smi contract");
        assert_eq!(decoded_contract.params, [OwnershipKind::BorrowShared]);
        assert_eq!(decoded_contract.ret, OwnershipKind::Copy);
        assert_eq!(
            decoded_contract.safety.as_deref(),
            Some("text must be valid, including commas")
        );
    }

    #[test]
    fn abi_descriptor_records_c_export_ownership_contracts() {
        let source = r#"
            module demo.contract;
            #[ffi(C)]
            #[ownership(text = borrow_shared, ret = copy)]
            #[safety("text must be a valid NUL-terminated string")]
            pub extern "C" fn length(text: String) -> i32 { 0 }
            fn main() -> i32 { 0 }
        "#;
        let output = Compiler::new().check_source(source, "contract.sqi");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let abi = output.abi.expect("abi descriptor");
        let export = abi
            .exports
            .iter()
            .find(|export| export.symbol == "saq_demo_contract_length")
            .expect("length export");
        assert_eq!(export.ownership, OwnershipContract::Copy);
        assert_eq!(
            export.param_ownership,
            vec![OwnershipContract::BorrowShared]
        );
        assert_eq!(
            export.safety.as_deref(),
            Some("text must be a valid NUL-terminated string")
        );
    }

    #[test]
    fn cross_compiler_stable_abi_fixture_links_and_runs() {
        use saqima_abi::{check_artifact_compatibility, AbiHost, ModuleAbiDescriptor, TargetInfo};
        use saqima_codegen_llvm::{link_llvm_ir, OptLevel};

        let source = r#"
            module demo.cross;
            #[ffi(C)]
            extern "C" fn old_add(a: i32, b: i32) -> i32;
            fn main() -> i32 {
                old_add(40, 2)
            }
        "#;
        let compiler = Compiler::new();
        let output = compiler.check_source(source, "cross.sqi");
        assert!(output.is_ok(), "{:?}", output.diagnostics);
        let current = output.abi.clone().expect("current descriptor");
        assert_eq!(current.compiler_version, env!("CARGO_PKG_VERSION"));
        assert_eq!(current.abi_version, MODULE_ABI_VERSION);
        assert_eq!(current.interface_format_version, INTERFACE_FORMAT_VERSION);

        let mut old: ModuleAbiDescriptor =
            serde_json::from_str(include_str!("../../saqima-abi/fixtures/v1-stable.json")).unwrap();
        old.target = TargetInfo::host();
        old.compiler_fingerprint = format!("saqc 0.0.9 ({})", old.target.triple);
        let host = AbiHost::current();
        let report = check_artifact_compatibility(&old, &host);
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report.cross_compiler);
        assert!(report
            .checks
            .iter()
            .any(|check| check.rule == "stable-boundary" && check.passed));

        let options = CodegenOptions {
            opt_level: OptLevel::O0,
            debug_info: false,
            effect_runtime: false,
            task_runtime: false,
            ..CodegenOptions::default()
        };
        let ir = compiler.emit_llvm_ir(&output, &options).unwrap();
        let directory = tempfile::tempdir().unwrap();
        let old_ir = directory.path().join("old-compiler.ll");
        let current_ir = directory.path().join("current.ll");
        let executable = directory.path().join("cross-version");
        std::fs::write(
            &old_ir,
            "define i32 @old_add(i32 %a, i32 %b) {\nentry:\n  %sum = add i32 %a, %b\n  ret i32 %sum\n}\n",
        )
        .unwrap();
        std::fs::write(&current_ir, ir).unwrap();
        link_llvm_ir(&[old_ir.clone(), current_ir.clone()], &executable, &options).unwrap();
        let status = std::process::Command::new(&executable).status().unwrap();
        assert_eq!(status.code(), Some(42));

        let bad_ir = directory.path().join("bad-old-compiler.ll");
        std::fs::write(
            &bad_ir,
            "define i32 @missing_add(i32 %a, i32 %b) {\nentry:\n  %sum = add i32 %a, %b\n  ret i32 %sum\n}\n",
        )
        .unwrap();
        let bad_executable = directory.path().join("cross-version-bad");
        assert!(link_llvm_ir(&[bad_ir, current_ir], &bad_executable, &options).is_err());
    }
}
