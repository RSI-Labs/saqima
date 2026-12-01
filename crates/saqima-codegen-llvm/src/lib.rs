//! Native code generation boundary.
//!
//! The real backend will lower canonical Saqima IR to LLVM IR and emit object
//! files. For the first vertical slice the crate provides:
//!
//! * a backend trait that the driver and build coordinator can target,
//! * deterministic stub output used by cache and incremental tests,
//! * an explicit "LLVM not enabled" path so a missing native toolchain never
//!   silently produces an empty object.
//!
//! Enabling LLVM is a build-time decision (`--features llvm` in a future
//! revision); the default workspace must remain buildable on a machine without
//! `llvm-config`.

use saqima_common::hash_bytes;
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub mod c_header;
pub use c_header::emit_c_header;
pub mod typed;
pub use typed::{
    compile_ir_text_to_executable, compile_ir_text_to_object, compile_ir_to_object,
    compile_to_executable, emit_llvm_ir, emit_llvm_ir_from_canonical, link_llvm_ir,
    link_object_files, link_relocatable_objects,
};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OptLevel {
    O0,
    O1,
    O2,
    O3,
    Os,
    Oz,
}

impl OptLevel {
    pub fn as_str(self) -> &'static str {
        match self {
            OptLevel::O0 => "0",
            OptLevel::O1 => "1",
            OptLevel::O2 => "2",
            OptLevel::O3 => "3",
            OptLevel::Os => "s",
            OptLevel::Oz => "z",
        }
    }
}

/// Source location for one generated function.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugFunction {
    pub name: String,
    pub line: u32,
}

/// Optional source map supplied when debug info is requested.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct DebugMap {
    pub file: String,
    pub functions: std::collections::BTreeMap<String, DebugFunction>,
    /// Source line for every statement in declaration/emission order, for
    /// non-async functions.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub statements: std::collections::BTreeMap<String, Vec<u32>>,
    /// Source line for every non-task `await`, in async emission order.
    #[serde(default, skip_serializing_if = "std::collections::BTreeMap::is_empty")]
    pub awaits: std::collections::BTreeMap<String, Vec<u32>>,
}

/// Debug information container emitted by the backend.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum DebugInfoFormat {
    /// Platform default: DWARF/dSYM on Unix, PDB on Windows.
    #[default]
    Dwarf,
    /// DWARF split into `.dwo` object files (ELF/Unix).
    SplitDwarf,
    /// CodeView objects linked into a `.pdb` (Windows).
    Pdb,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AllocatorMode {
    #[default]
    System,
    Tracking,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AllocatorOptions {
    #[serde(default)]
    pub mode: AllocatorMode,
    /// Fail after this many allocation calls; `None` means unlimited.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fail_after: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodegenOptions {
    pub opt_level: OptLevel,
    pub debug_info: bool,
    pub target: String,
    pub cpu_features: Vec<String>,
    pub panic_abort: bool,
    pub emit_debug_symbols: bool,
    /// Emit the effect-runtime definitions (one module per executable).
    pub effect_runtime: bool,
    /// Emit the async task/thread-runtime definitions (one module per executable).
    pub task_runtime: bool,
    /// Function called by the generated C `main` wrapper. `None` uses
    /// `main`, which is the normal executable path. The test runner points this
    /// at a `#[test]` function.
    pub entry_function: Option<String>,
    /// Source map used to emit DWARF locations. `None` disables debug metadata
    /// even when `debug_info` is true.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub debug_map: Option<DebugMap>,
    /// Emit ThinLTO bitcode objects and link with `-flto=thin`.
    #[serde(default, skip_serializing_if = "is_false")]
    pub thin_lto: bool,
    /// Debug information container.
    #[serde(default)]
    pub debug_format: DebugInfoFormat,
    /// Language allocator selection and fault injection.
    #[serde(default)]
    pub allocator: AllocatorOptions,
}

fn is_false(value: &bool) -> bool {
    !*value
}

impl Default for CodegenOptions {
    fn default() -> Self {
        Self {
            opt_level: OptLevel::O0,
            debug_info: true,
            target: "host".to_string(),
            cpu_features: Vec::new(),
            panic_abort: false,
            emit_debug_symbols: true,
            effect_runtime: true,
            task_runtime: true,
            entry_function: None,
            debug_map: None,
            thin_lto: false,
            debug_format: DebugInfoFormat::Dwarf,
            allocator: AllocatorOptions::default(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionDef {
    pub name: String,
    pub params: Vec<String>,
    pub return_type: Option<String>,
    /// Placeholder for canonical IR until the IR crate lands.
    pub body: String,
    pub is_async: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodegenUnit {
    pub module: String,
    pub functions: Vec<FunctionDef>,
    pub globals: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CodegenOutput {
    pub object: Vec<u8>,
    pub target: String,
    pub opt_level: OptLevel,
    pub deterministic_hash: String,
}

#[derive(Debug, Error, PartialEq, Eq)]
pub enum CodegenError {
    #[error("LLVM support is not enabled in this build")]
    LlvmNotEnabled,
    #[error("unsupported target `{0}`")]
    UnsupportedTarget(String),
    #[error("invalid codegen unit: {0}")]
    InvalidUnit(String),
    #[error("LLVM error: {0}")]
    Llvm(String),
    #[error("unsupported code generation: {0}")]
    Unsupported(String),
    #[error("I/O error: {0}")]
    Io(String),
    #[error("clang failed: {0}")]
    ClangFailed(String),
}

pub trait CodegenBackend {
    fn emit(
        &self,
        unit: &CodegenUnit,
        options: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError>;
}

/// Deterministic placeholder backend.
///
/// It emits a tiny container with a magic header and canonical JSON. This is
/// enough to exercise the CAS, cache keys and incremental invalidation before
/// the real LLVM lowering exists. It must never be used for execution.
#[derive(Debug, Default, Clone, Copy)]
pub struct StubBackend;

impl CodegenBackend for StubBackend {
    fn emit(
        &self,
        unit: &CodegenUnit,
        options: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError> {
        if unit.module.is_empty() {
            return Err(CodegenError::InvalidUnit(
                "module name is empty".to_string(),
            ));
        }
        let payload = serde_json::to_vec(&(unit, options))
            .map_err(|error| CodegenError::InvalidUnit(error.to_string()))?;
        let digest = hash_bytes(&payload);
        let mut object = Vec::with_capacity(8 + payload.len());
        object.extend_from_slice(b"SAQOBJ\0\0");
        object.extend_from_slice(&payload);

        Ok(CodegenOutput {
            object,
            target: options.target.clone(),
            opt_level: options.opt_level,
            deterministic_hash: saqima_common::to_hex(&digest),
        })
    }
}

/// The real LLVM backend.
///
/// The implementation will use `inkwell`/`llvm-sys`, translate canonical IR,
/// and emit target objects. Until the feature is wired, the backend fails
/// closed rather than returning an empty object.
#[derive(Debug, Clone)]
pub struct LlvmBackend {
    pub llvm_version: String,
}

impl LlvmBackend {
    pub fn new(llvm_version: impl Into<String>) -> Self {
        Self {
            llvm_version: llvm_version.into(),
        }
    }
}

impl CodegenBackend for LlvmBackend {
    fn emit(
        &self,
        _unit: &CodegenUnit,
        _options: &CodegenOptions,
    ) -> Result<CodegenOutput, CodegenError> {
        Err(CodegenError::LlvmNotEnabled)
    }
}

pub fn object_symbol(module: &str, function: &str) -> String {
    format!("saq_{}_{}", module.replace('.', "_"), function)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn unit() -> CodegenUnit {
        CodegenUnit {
            module: "demo.math".to_string(),
            functions: vec![FunctionDef {
                name: "add".to_string(),
                params: vec!["i32".to_string(), "i32".to_string()],
                return_type: Some("i32".to_string()),
                body: "a + b".to_string(),
                is_async: false,
            }],
            globals: Vec::new(),
        }
    }

    #[test]
    fn stub_output_is_deterministic() {
        let backend = StubBackend;
        let options = CodegenOptions::default();
        let first = backend.emit(&unit(), &options).unwrap();
        let second = backend.emit(&unit(), &options).unwrap();
        assert_eq!(first.object, second.object);
        assert_eq!(first.deterministic_hash, second.deterministic_hash);
        assert!(first.object.starts_with(b"SAQOBJ\0\0"));
    }

    #[test]
    fn options_change_the_object_identity() {
        let backend = StubBackend;
        let unit = unit();
        let debug = backend.emit(&unit, &CodegenOptions::default()).unwrap();
        let release = backend
            .emit(
                &unit,
                &CodegenOptions {
                    opt_level: OptLevel::O2,
                    debug_info: false,
                    ..CodegenOptions::default()
                },
            )
            .unwrap();
        assert_ne!(debug.deterministic_hash, release.deterministic_hash);
    }

    #[test]
    fn llvm_backend_fails_closed() {
        let backend = LlvmBackend::new("18");
        assert_eq!(
            backend.emit(&unit(), &CodegenOptions::default()),
            Err(CodegenError::LlvmNotEnabled)
        );
    }

    #[test]
    fn symbols_are_stable() {
        assert_eq!(object_symbol("demo.math", "add"), "saq_demo_math_add");
    }
}
