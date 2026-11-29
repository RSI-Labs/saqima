//! Stable module ABI descriptors and compatibility checks.
//!
//! The v0 implementation is deliberately a *contract checker*, not a code
//! generator. It defines the vocabulary that the compiler will emit into
//! artifact metadata and that the loader/coordinator will validate.

use saqima_common::{INTERFACE_FORMAT_VERSION, MODULE_ABI_VERSION, RUNTIME_ABI_VERSION};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CallingConvention {
    /// Platform C ABI (System V, Windows x64, AAPCS64, ...).
    C,
    /// Saqima internal ABI. Fast, but only valid within one build graph.
    SaqimaInternal,
    /// Frozen Saqima stable ABI. Used at cross-repo / cross-version boundaries.
    SaqimaStable,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OwnershipContract {
    Copy,
    Transfer,
    BorrowShared,
    BorrowMut,
    OpaqueHandle,
    RuntimeOwned,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ErrorContract {
    None,
    StatusCode,
    ResultStorage,
    Trap,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StableType {
    Unit,
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Pointer,
    Slice,
    OpaqueHandle,
    ReprCStruct(String),
    VTable(String),
    Never,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FunctionAbi {
    pub symbol: String,
    pub convention: CallingConvention,
    pub params: Vec<StableType>,
    pub ret: StableType,
    pub ownership: OwnershipContract,
    pub error: ErrorContract,
    pub is_async: bool,
}

/// The stable operation interface for an async function.
///
/// The compiler-generated state machine is never part of this contract.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AsyncOperationAbi {
    pub operation: String,
    pub poll_symbol: String,
    pub cancel_symbol: String,
    pub destroy_symbol: String,
    pub runtime_requirement: String,
    pub completion_ownership: OwnershipContract,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Endianness {
    Little,
    Big,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PointerWidth {
    Bits32,
    Bits64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TargetInfo {
    pub triple: String,
    pub arch: String,
    pub os: String,
    pub cpu_features: Vec<String>,
    pub endianness: Endianness,
    pub pointer_width: PointerWidth,
}

impl TargetInfo {
    pub fn host() -> Self {
        let arch = std::env::consts::ARCH.to_string();
        let os = std::env::consts::OS.to_string();
        let triple = match (arch.as_str(), os.as_str()) {
            ("aarch64", "macos") => "aarch64-apple-darwin",
            ("x86_64", "macos") => "x86_64-apple-darwin",
            ("aarch64", "linux") => "aarch64-unknown-linux-gnu",
            ("x86_64", "linux") => "x86_64-unknown-linux-gnu",
            ("x86_64", "windows") => "x86_64-pc-windows-msvc",
            ("aarch64", "windows") => "aarch64-pc-windows-msvc",
            _ => "unknown-unknown-unknown",
        }
        .to_string();

        Self {
            triple,
            arch,
            os,
            cpu_features: Vec::new(),
            endianness: if cfg!(target_endian = "little") {
                Endianness::Little
            } else {
                Endianness::Big
            },
            pointer_width: if cfg!(target_pointer_width = "64") {
                PointerWidth::Bits64
            } else {
                PointerWidth::Bits32
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleAbiDescriptor {
    pub module: String,
    pub abi_version: u32,
    pub interface_format_version: u32,
    pub runtime_abi_requirements: Vec<String>,
    pub target: TargetInfo,
    pub compiler_fingerprint: String,
    pub dependencies: Vec<String>,
    pub exports: Vec<FunctionAbi>,
    pub async_operations: Vec<AsyncOperationAbi>,
    pub effect_interfaces: Vec<String>,
}

impl ModuleAbiDescriptor {
    pub fn v0(module: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            abi_version: MODULE_ABI_VERSION,
            interface_format_version: INTERFACE_FORMAT_VERSION,
            runtime_abi_requirements: vec!["runtime-abi-v1".to_string()],
            target: TargetInfo::host(),
            compiler_fingerprint: "saqc-0.1.0".to_string(),
            dependencies: Vec::new(),
            exports: Vec::new(),
            async_operations: Vec::new(),
            effect_interfaces: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum CompatibilityError {
    #[error("module ABI version {artifact} is incompatible with host ABI version {host}")]
    AbiVersion { artifact: u32, host: u32 },
    #[error("interface format version {artifact} is incompatible with host format version {host}")]
    InterfaceFormat { artifact: u32, host: u32 },
    #[error("target triple mismatch: artifact {artifact}, host {host}")]
    TargetTriple { artifact: String, host: String },
    #[error("CPU feature mismatch: artifact {artifact:?}, host {host:?}")]
    CpuFeatures {
        artifact: Vec<String>,
        host: Vec<String>,
    },
    #[error("artifact requires runtime capability `{0}` which the host does not provide")]
    MissingRuntime(String),
    #[error("artifact requires ABI dependency `{0}` which is not available")]
    MissingDependency(String),
    #[error("artifact exports an async operation `{0}` without a stable poll/cancel/destroy ABI")]
    InvalidAsyncOperation(String),
}

/// Check whether an artifact can be loaded on a host.
pub fn check_compatibility(
    artifact: &ModuleAbiDescriptor,
    host: &TargetInfo,
    host_abi_version: u32,
    host_interface_format_version: u32,
    host_runtime_capabilities: &[String],
    available_dependencies: &[String],
) -> Result<(), Vec<CompatibilityError>> {
    let mut errors = Vec::new();

    if artifact.abi_version != host_abi_version {
        errors.push(CompatibilityError::AbiVersion {
            artifact: artifact.abi_version,
            host: host_abi_version,
        });
    }
    if artifact.interface_format_version != host_interface_format_version {
        errors.push(CompatibilityError::InterfaceFormat {
            artifact: artifact.interface_format_version,
            host: host_interface_format_version,
        });
    }
    if artifact.target.triple != host.triple {
        errors.push(CompatibilityError::TargetTriple {
            artifact: artifact.target.triple.clone(),
            host: host.triple.clone(),
        });
    }

    let missing_features: Vec<_> = artifact
        .target
        .cpu_features
        .iter()
        .filter(|feature| !host.cpu_features.contains(feature))
        .cloned()
        .collect();
    if !missing_features.is_empty() {
        errors.push(CompatibilityError::CpuFeatures {
            artifact: artifact.target.cpu_features.clone(),
            host: host.cpu_features.clone(),
        });
    }

    for requirement in &artifact.runtime_abi_requirements {
        if !host_runtime_capabilities.contains(requirement) {
            errors.push(CompatibilityError::MissingRuntime(requirement.clone()));
        }
    }

    for dependency in &artifact.dependencies {
        if !available_dependencies.contains(dependency) {
            errors.push(CompatibilityError::MissingDependency(dependency.clone()));
        }
    }

    for operation in &artifact.async_operations {
        if operation.poll_symbol.is_empty()
            || operation.cancel_symbol.is_empty()
            || operation.destroy_symbol.is_empty()
        {
            errors.push(CompatibilityError::InvalidAsyncOperation(
                operation.operation.clone(),
            ));
        }
    }

    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors)
    }
}

/// The runtime capabilities every v0 artifact may assume.
pub fn default_runtime_capabilities() -> Vec<String> {
    vec![
        "runtime-abi-v1".to_string(),
        format!("runtime-abi-v{RUNTIME_ABI_VERSION}"),
        "async".to_string(),
        "effects".to_string(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact() -> ModuleAbiDescriptor {
        ModuleAbiDescriptor::v0("demo")
    }

    #[test]
    fn a_matching_artifact_is_compatible() {
        let artifact = artifact();
        let host = artifact.target.clone();
        assert!(check_compatibility(
            &artifact,
            &host,
            MODULE_ABI_VERSION,
            INTERFACE_FORMAT_VERSION,
            &default_runtime_capabilities(),
            &[]
        )
        .is_ok());
    }

    #[test]
    fn target_mismatch_is_rejected() {
        let artifact = artifact();
        let mut host = artifact.target.clone();
        host.triple = "x86_64-unknown-linux-gnu".to_string();
        let errors = check_compatibility(
            &artifact,
            &host,
            MODULE_ABI_VERSION,
            INTERFACE_FORMAT_VERSION,
            &default_runtime_capabilities(),
            &[],
        )
        .unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::TargetTriple { .. })));
    }

    #[test]
    fn missing_runtime_and_dependency_are_rejected() {
        let mut artifact = artifact();
        artifact
            .runtime_abi_requirements
            .push("async-runtime-v1".to_string());
        artifact.dependencies.push("std.network".to_string());
        let host = artifact.target.clone();
        let errors = check_compatibility(
            &artifact,
            &host,
            MODULE_ABI_VERSION,
            INTERFACE_FORMAT_VERSION,
            &default_runtime_capabilities(),
            &[],
        )
        .unwrap_err();
        assert!(errors.iter().any(|error| matches!(
            error,
            CompatibilityError::MissingRuntime(value) if value == "async-runtime-v1"
        )));
        assert!(errors.iter().any(|error| matches!(
            error,
            CompatibilityError::MissingDependency(value) if value == "std.network"
        )));
    }

    #[test]
    fn abi_version_mismatch_is_rejected() {
        let artifact = artifact();
        let host = artifact.target.clone();
        let errors = check_compatibility(
            &artifact,
            &host,
            MODULE_ABI_VERSION + 1,
            INTERFACE_FORMAT_VERSION,
            &default_runtime_capabilities(),
            &[],
        )
        .unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::AbiVersion { .. })));
    }

    #[test]
    fn async_operations_need_a_complete_handle_protocol() {
        let mut artifact = artifact();
        artifact.async_operations.push(AsyncOperationAbi {
            operation: "fetch".to_string(),
            poll_symbol: "saq_fetch_poll".to_string(),
            cancel_symbol: String::new(),
            destroy_symbol: "saq_fetch_destroy".to_string(),
            runtime_requirement: "async-runtime-v1".to_string(),
            completion_ownership: OwnershipContract::RuntimeOwned,
        });
        let host = artifact.target.clone();
        let errors = check_compatibility(
            &artifact,
            &host,
            MODULE_ABI_VERSION,
            INTERFACE_FORMAT_VERSION,
            &default_runtime_capabilities(),
            &[],
        )
        .unwrap_err();
        assert!(errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::InvalidAsyncOperation(_))));
    }
}
