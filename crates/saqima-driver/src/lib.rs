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

pub mod project;

pub use project::{Project, ProjectCheck, ProjectError, ProjectModule, ProjectModuleCheck};
pub use saqima_query::QueryStats;

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use saqima_abi::{
    AsyncOperationAbi, CallingConvention, ErrorContract, FunctionAbi, ModuleAbiDescriptor,
    OwnershipContract, StableType, TargetInfo,
};
use saqima_build::{ActionKey, ActionKeyBuilder, ActionKind};
use saqima_codegen_llvm::{emit_llvm_ir, CodegenOptions, CodegenUnit, FunctionDef};
use saqima_common::{
    hash_canonical_json, ContentHash, Diagnostic, INTERFACE_FORMAT_VERSION, MODULE_ABI_VERSION,
    RUNTIME_ABI_VERSION,
};
use saqima_interface::{InterfaceItem, ModuleInterface};
use saqima_ir::CanonicalModule;
use saqima_parser::parse_module;
use saqima_query::{QueryDatabase, QueryError, QueryKey};
use saqima_typeck::TypedProgram;
use serde::{Deserialize, Serialize};
use thiserror::Error;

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
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompilerFingerprint {
    pub version: String,
    pub target: TargetInfo,
}

impl CompilerFingerprint {
    pub fn current() -> Self {
        let target = TargetInfo::host();
        Self {
            version: format!("saqc {} ({})", env!("CARGO_PKG_VERSION"), target.triple),
            target,
        }
    }

    pub fn as_string(&self) -> String {
        self.version.clone()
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
        let typed = output
            .typed
            .as_ref()
            .ok_or_else(|| DriverError::MissingTyped(output.module.clone()))?;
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

        let ir = emit_llvm_ir(typed, options)?;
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
    pub fn function_hashes(
        &self,
        output: &CheckOutput,
    ) -> Option<std::collections::BTreeMap<String, ContentHash>> {
        output.ir.as_ref().map(|ir| ir.function_hashes())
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

    fn check_source_uncached(
        &self,
        source: &str,
        fallback_module: &str,
        source_hash: ContentHash,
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
                diagnostics: parsed
                    .errors
                    .into_iter()
                    .map(|error| Diagnostic::error("SAQ0001", error.message, error.span))
                    .collect(),
            };
        }

        let module = parsed.module.expect("parser returns a module on success");
        let interface = ModuleInterface::from_ast(&module);
        let interface_hash = interface.interface_content_hash();
        let abi = build_abi_descriptor(&interface, &self.fingerprint);
        let checked = saqima_typeck::check_module(&module);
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

fn build_abi_descriptor(
    interface: &ModuleInterface,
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
                abi.exports.push(FunctionAbi {
                    symbol: symbol.clone(),
                    convention: CallingConvention::SaqimaStable,
                    params: params.iter().map(|_| StableType::OpaqueHandle).collect(),
                    ret: StableType::OpaqueHandle,
                    ownership: OwnershipContract::RuntimeOwned,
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
            InterfaceItem::Effect { name, .. } => {
                abi.effect_interfaces.push(name.clone());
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
    }

    #[test]
    fn parse_errors_become_structured_diagnostics() {
        let compiler = Compiler::new();
        let output = compiler.check_source("module demo; fn f( { }", "fallback");
        assert!(!output.is_ok());
        assert_eq!(output.diagnostics.len(), 1);
        assert_eq!(output.diagnostics[0].code, "SAQ0001");
        assert!(output.diagnostics[0].span.is_some());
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
        assert!(text.contains("saqima-ir v1"));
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
        assert_eq!(reopened.query_stats().unwrap().entries, 1);

        let changed = reopened.check_source(
            "module demo.math; pub fn add(a: i32, b: i32) -> i32 { a * b }",
            "fallback",
        );
        assert_eq!(reopened.query_misses(), 1);
        assert_ne!(first.ir_hash(), changed.ir_hash());
        assert_eq!(reopened.query_stats().unwrap().entries, 2);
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
}
