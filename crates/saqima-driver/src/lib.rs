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

use std::path::{Path, PathBuf};

use saqima_abi::{
    AsyncOperationAbi, CallingConvention, ErrorContract, FunctionAbi, ModuleAbiDescriptor,
    OwnershipContract, StableType, TargetInfo,
};
use saqima_build::{ActionKey, ActionKeyBuilder, ActionKind};
use saqima_codegen_llvm::{CodegenUnit, FunctionDef};
use saqima_common::{
    ContentHash, Diagnostic, INTERFACE_FORMAT_VERSION, MODULE_ABI_VERSION, RUNTIME_ABI_VERSION,
};
use saqima_interface::{InterfaceItem, ModuleInterface};
use saqima_parser::parse_module;
use saqima_typeck::TypedProgram;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum DriverError {
    #[error("failed to read {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
}

#[derive(Debug, Clone)]
pub struct CheckOutput {
    pub module: String,
    pub source_hash: ContentHash,
    pub interface: Option<ModuleInterface>,
    pub interface_hash: Option<ContentHash>,
    pub abi: Option<ModuleAbiDescriptor>,
    pub typed: Option<TypedProgram>,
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
        }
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
        let parsed = parse_module(source);
        if !parsed.errors.is_empty() {
            return CheckOutput {
                module: fallback_module.to_string(),
                source_hash: ModuleInterface::source_hash(source),
                interface: None,
                interface_hash: None,
                abi: None,
                typed: None,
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
        CheckOutput {
            module: interface.module.clone(),
            source_hash: ModuleInterface::source_hash(source),
            interface: Some(interface),
            interface_hash: Some(interface_hash),
            abi: Some(abi),
            typed: checked.program,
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
