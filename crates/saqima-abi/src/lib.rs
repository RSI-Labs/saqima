//! Stable module ABI descriptors and compatibility checks.
//!
//! The v0 implementation is deliberately a *contract checker*, not a code
//! generator. It defines the vocabulary that the compiler will emit into
//! artifact metadata and that the loader/coordinator will validate.

use saqima_common::{
    ARTIFACT_FORMAT_VERSION, INTERFACE_FORMAT_VERSION, LANGUAGE_EDITION, MODULE_ABI_VERSION,
    RUNTIME_ABI_VERSION,
};
use serde::{Deserialize, Serialize};

pub mod plugin;

pub use plugin::{
    PluginAbiError, PluginDescriptor, PluginExport, SaqPluginDescriptorV1, SaqPluginExportV1,
    SaqPluginHostV1, PLUGIN_ABI_VERSION, PLUGIN_DESCRIPTOR_MAGIC, PLUGIN_DESCRIPTOR_SYMBOL,
};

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
    /// Ownership of the returned value. `RuntimeOwned` for compiler-managed
    /// stable-boundary values, explicit `Copy`/`Transfer`/borrow kinds for
    /// annotated C exports.
    pub ownership: OwnershipContract,
    /// Per-parameter ownership contracts. Empty for descriptors produced
    /// before per-parameter contracts were recorded.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub param_ownership: Vec<OwnershipContract>,
    /// Caller obligations attached to unsafe or pointer-bearing exports.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub safety: Option<String>,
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

/// Layout revision of compiler-generated generic trait dictionaries.
pub const GENERIC_DICTIONARY_LAYOUT_VERSION: u32 = 1;

fn default_generic_dictionary_layout_version() -> u32 {
    GENERIC_DICTIONARY_LAYOUT_VERSION
}

/// One effect operation exported at the stable boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EffectOperationAbi {
    pub effect: String,
    pub operation: String,
    pub symbol: String,
    pub convention: CallingConvention,
    pub params: Vec<StableType>,
    pub ret: StableType,
    pub runtime_requirement: String,
}

/// A generic trait dictionary/shim crossing the stable boundary.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct GenericDictionaryAbi {
    pub shim: String,
    pub trait_path: String,
    pub layout_version: u32,
    pub convention: CallingConvention,
    pub methods: Vec<String>,
    pub constraints: Vec<String>,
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

/// Platform ABI family inferred from the target triple.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PlatformAbi {
    SystemV,
    Aapcs64,
    WindowsX64,
    WindowsArm64,
    Unknown,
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

    /// Platform ABI family used for stable-boundary calling conventions.
    pub fn platform_abi(&self) -> PlatformAbi {
        if self.os == "windows" {
            return match self.arch.as_str() {
                "x86_64" => PlatformAbi::WindowsX64,
                "aarch64" => PlatformAbi::WindowsArm64,
                _ => PlatformAbi::Unknown,
            };
        }
        match self.arch.as_str() {
            "x86_64" if self.os == "linux" || self.os == "macos" => PlatformAbi::SystemV,
            "aarch64" if self.os == "linux" || self.os == "macos" => PlatformAbi::Aapcs64,
            _ => PlatformAbi::Unknown,
        }
    }

    /// Validate target-specific stable ABI invariants.
    pub fn validate_platform_abi(&self) -> Result<(), String> {
        if self.os == "windows" {
            if !self.triple.contains("-windows-") {
                return Err(format!(
                    "Windows target triple `{}` does not contain `-windows-`",
                    self.triple
                ));
            }
            if self.pointer_width != PointerWidth::Bits64 {
                return Err("Windows stable ABI requires 64-bit pointers".to_string());
            }
            if self.endianness != Endianness::Little {
                return Err("Windows stable ABI requires little-endian layout".to_string());
            }
            if !matches!(self.arch.as_str(), "x86_64" | "aarch64") {
                return Err(format!(
                    "Windows stable ABI does not support architecture `{}`",
                    self.arch
                ));
            }
        }
        if self.platform_abi() == PlatformAbi::Unknown {
            return Err(format!("unsupported stable-ABI target `{}`", self.triple));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleAbiDescriptor {
    pub module: String,
    pub abi_version: u32,
    #[serde(default)]
    pub abi_minor: u32,
    pub interface_format_version: u32,
    #[serde(default)]
    pub interface_format_minor: u32,
    #[serde(default = "default_artifact_format")]
    pub artifact_format_version: u32,
    #[serde(default = "default_language_edition")]
    pub language_edition: String,
    #[serde(default = "default_compiler_version")]
    pub compiler_version: String,
    pub runtime_abi_requirements: Vec<String>,
    pub target: TargetInfo,
    pub compiler_fingerprint: String,
    pub dependencies: Vec<String>,
    pub exports: Vec<FunctionAbi>,
    pub async_operations: Vec<AsyncOperationAbi>,
    pub effect_interfaces: Vec<String>,
    #[serde(default)]
    pub effect_operations: Vec<EffectOperationAbi>,
    #[serde(default)]
    pub generic_dictionaries: Vec<GenericDictionaryAbi>,
}

fn default_language_edition() -> String {
    LANGUAGE_EDITION.to_string()
}

fn default_compiler_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

fn default_artifact_format() -> u32 {
    ARTIFACT_FORMAT_VERSION
}

impl ModuleAbiDescriptor {
    pub fn v0(module: impl Into<String>) -> Self {
        Self {
            module: module.into(),
            abi_version: MODULE_ABI_VERSION,
            abi_minor: 0,
            interface_format_version: INTERFACE_FORMAT_VERSION,
            interface_format_minor: 1,
            artifact_format_version: ARTIFACT_FORMAT_VERSION,
            language_edition: LANGUAGE_EDITION.to_string(),
            compiler_version: env!("CARGO_PKG_VERSION").to_string(),
            runtime_abi_requirements: vec!["runtime-abi-v1".to_string()],
            target: TargetInfo::host(),
            compiler_fingerprint: "saqc-0.1.0".to_string(),
            dependencies: Vec::new(),
            exports: Vec::new(),
            async_operations: Vec::new(),
            effect_interfaces: Vec::new(),
            effect_operations: Vec::new(),
            generic_dictionaries: Vec::new(),
        }
    }
}

/// Resource limits and version ranges of the loading host/toolchain.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbiHost {
    pub module_abi_version: u32,
    pub module_abi_minor: u32,
    pub interface_format_version: u32,
    pub interface_format_minor: u32,
    pub artifact_format_version: u32,
    pub language_editions: Vec<String>,
    pub target: TargetInfo,
    pub runtime_capabilities: Vec<String>,
    pub available_dependencies: Vec<String>,
    #[serde(default = "default_generic_dictionary_layout_version")]
    pub generic_dictionary_layout_version: u32,

    pub compiler_fingerprint: String,
    pub compiler_version: String,
}

impl AbiHost {
    pub fn current() -> Self {
        let target = TargetInfo::host();
        Self {
            module_abi_version: MODULE_ABI_VERSION,
            module_abi_minor: 0,
            interface_format_version: INTERFACE_FORMAT_VERSION,
            interface_format_minor: 1,
            artifact_format_version: ARTIFACT_FORMAT_VERSION,
            language_editions: vec![LANGUAGE_EDITION.to_string()],
            runtime_capabilities: default_runtime_capabilities(),
            available_dependencies: Vec::new(),
            generic_dictionary_layout_version: GENERIC_DICTIONARY_LAYOUT_VERSION,
            compiler_fingerprint: format!("saqc {} ({})", env!("CARGO_PKG_VERSION"), target.triple),
            compiler_version: env!("CARGO_PKG_VERSION").to_string(),
            target,
        }
    }
}

/// One named conformance rule and its result, suitable for CLI/JSON output.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityCheck {
    pub rule: String,
    pub passed: bool,
    pub detail: String,
}

/// Complete cross-version admission result.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CompatibilityReport {
    pub compatible: bool,
    pub cross_compiler: bool,
    pub artifact_compiler: String,
    pub host_compiler: String,
    pub checks: Vec<CompatibilityCheck>,
    pub errors: Vec<CompatibilityError>,
}

impl CompatibilityReport {
    fn new(artifact: &ModuleAbiDescriptor, host: &AbiHost) -> Self {
        Self {
            compatible: true,
            cross_compiler: artifact.compiler_fingerprint != host.compiler_fingerprint,
            artifact_compiler: artifact.compiler_fingerprint.clone(),
            host_compiler: host.compiler_fingerprint.clone(),
            checks: Vec::new(),
            errors: Vec::new(),
        }
    }

    fn check(&mut self, rule: impl Into<String>, passed: bool, detail: impl Into<String>) {
        self.checks.push(CompatibilityCheck {
            rule: rule.into(),
            passed,
            detail: detail.into(),
        });
        if !passed {
            self.compatible = false;
        }
    }

    fn fail(&mut self, error: CompatibilityError) {
        self.compatible = false;
        self.errors.push(error);
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum CompatibilityError {
    #[error("module ABI version {artifact} is incompatible with host ABI version {host}")]
    AbiVersion { artifact: u32, host: u32 },
    #[error("module ABI minor {artifact} is newer than host ABI minor {host}")]
    AbiMinor { artifact: u32, host: u32 },
    #[error("interface format version {artifact} is incompatible with host format version {host}")]
    InterfaceFormat { artifact: u32, host: u32 },
    #[error("interface format minor {artifact} is newer than host format minor {host}")]
    InterfaceFormatMinor { artifact: u32, host: u32 },
    #[error("artifact format version {artifact} is newer than host format version {host}")]
    ArtifactFormat { artifact: u32, host: u32 },
    #[error("language edition `{artifact}` is not supported by the host (supported: {host:?})")]
    LanguageEdition { artifact: String, host: Vec<String> },
    #[error("target triple mismatch: artifact {artifact}, host {host}")]
    TargetTriple { artifact: String, host: String },
    #[error("platform ABI mismatch: artifact {artifact}, host {host}")]
    PlatformAbi {
        artifact: String,
        host: String,
        detail: String,
    },
    #[error("endianness mismatch: artifact {artifact:?}, host {host:?}")]
    Endianness {
        artifact: Endianness,
        host: Endianness,
    },
    #[error("pointer width mismatch: artifact {artifact:?}, host {host:?}")]
    PointerWidth {
        artifact: PointerWidth,
        host: PointerWidth,
    },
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
    #[error(
        "effect operation `{effect}::{operation}` is incomplete or uses an unstable convention"
    )]
    InvalidEffectOperation { effect: String, operation: String },
    #[error("effect operation `{effect}::{operation}` is declared more than once")]
    DuplicateEffectOperation { effect: String, operation: String },
    #[error("generic dictionary layout {artifact} is incompatible with host layout {host}")]
    GenericDictionaryLayout { artifact: u32, host: u32 },
    #[error("generic dictionary `{0}` is incomplete or uses an unstable convention")]
    InvalidGenericDictionary(String),
    #[error("generic dictionary `{0}` is declared more than once")]
    DuplicateGenericDictionary(String),
    #[error(
        "artifact was built by a different compiler (`{artifact}` vs host `{host}`) and exports internal-ABI symbol `{symbol}`"
    )]
    InternalAbi {
        artifact: String,
        host: String,
        symbol: String,
    },
}

/// Check a descriptor against a host with explicit major/minor version ranges.
///
/// Cross-compiler sharing is allowed only on the frozen boundary: an artifact
/// with a different compiler fingerprint must not export `SaqimaInternal`
/// functions. ABI and interface minor upgrades are backward compatible; a
/// newer minor than the host understands is rejected.
pub fn check_artifact_compatibility(
    artifact: &ModuleAbiDescriptor,
    host: &AbiHost,
) -> CompatibilityReport {
    let mut report = CompatibilityReport::new(artifact, host);

    let abi_major_ok = artifact.abi_version == host.module_abi_version;
    report.check(
        "module-abi-major",
        abi_major_ok,
        format!(
            "artifact {}, host {}",
            artifact.abi_version, host.module_abi_version
        ),
    );
    if !abi_major_ok {
        report.fail(CompatibilityError::AbiVersion {
            artifact: artifact.abi_version,
            host: host.module_abi_version,
        });
    } else {
        let minor_ok = artifact.abi_minor <= host.module_abi_minor;
        report.check(
            "module-abi-minor",
            minor_ok,
            format!(
                "artifact {}.{}, host {}.{}",
                artifact.abi_version,
                artifact.abi_minor,
                host.module_abi_version,
                host.module_abi_minor
            ),
        );
        if !minor_ok {
            report.fail(CompatibilityError::AbiMinor {
                artifact: artifact.abi_minor,
                host: host.module_abi_minor,
            });
        }
    }

    let interface_major_ok = artifact.interface_format_version == host.interface_format_version;
    report.check(
        "interface-format-major",
        interface_major_ok,
        format!(
            "artifact {}, host {}",
            artifact.interface_format_version, host.interface_format_version
        ),
    );
    if !interface_major_ok {
        report.fail(CompatibilityError::InterfaceFormat {
            artifact: artifact.interface_format_version,
            host: host.interface_format_version,
        });
    } else {
        let minor_ok = artifact.interface_format_minor <= host.interface_format_minor;
        report.check(
            "interface-format-minor",
            minor_ok,
            format!(
                "artifact {}.{}, host {}.{}",
                artifact.interface_format_version,
                artifact.interface_format_minor,
                host.interface_format_version,
                host.interface_format_minor
            ),
        );
        if !minor_ok {
            report.fail(CompatibilityError::InterfaceFormatMinor {
                artifact: artifact.interface_format_minor,
                host: host.interface_format_minor,
            });
        }
    }

    let artifact_format_ok = artifact.artifact_format_version <= host.artifact_format_version;
    report.check(
        "artifact-format",
        artifact_format_ok,
        format!(
            "artifact {}, host {}",
            artifact.artifact_format_version, host.artifact_format_version
        ),
    );
    if !artifact_format_ok {
        report.fail(CompatibilityError::ArtifactFormat {
            artifact: artifact.artifact_format_version,
            host: host.artifact_format_version,
        });
    }

    let edition_ok = host
        .language_editions
        .iter()
        .any(|edition| edition == &artifact.language_edition);
    report.check(
        "language-edition",
        edition_ok,
        format!("artifact `{}`", artifact.language_edition),
    );
    if !edition_ok {
        report.fail(CompatibilityError::LanguageEdition {
            artifact: artifact.language_edition.clone(),
            host: host.language_editions.clone(),
        });
    }

    let triple_ok = artifact.target.triple == host.target.triple;
    report.check(
        "target-triple",
        triple_ok,
        format!(
            "artifact `{}`, host `{}`",
            artifact.target.triple, host.target.triple
        ),
    );
    if !triple_ok {
        report.fail(CompatibilityError::TargetTriple {
            artifact: artifact.target.triple.clone(),
            host: host.target.triple.clone(),
        });
    }

    let artifact_platform = artifact.target.platform_abi();
    let host_platform = host.target.platform_abi();
    let artifact_valid = artifact.target.validate_platform_abi();
    let host_valid = host.target.validate_platform_abi();
    let platform_ok = artifact_platform == host_platform
        && artifact_platform != PlatformAbi::Unknown
        && artifact_valid.is_ok()
        && host_valid.is_ok();
    report.check(
        "target-platform-abi",
        platform_ok,
        format!(
            "artifact `{}` ({artifact_platform:?}), host `{}` ({host_platform:?})",
            artifact.target.triple, host.target.triple
        ),
    );
    if !platform_ok {
        let detail = artifact_valid
            .err()
            .or_else(|| host_valid.err())
            .unwrap_or_else(|| "platform ABIs differ".to_string());
        report.fail(CompatibilityError::PlatformAbi {
            artifact: artifact.target.triple.clone(),
            host: host.target.triple.clone(),
            detail,
        });
    }

    let endian_ok = artifact.target.endianness == host.target.endianness;
    report.check(
        "target-endianness",
        endian_ok,
        format!(
            "artifact {:?}, host {:?}",
            artifact.target.endianness, host.target.endianness
        ),
    );
    if !endian_ok {
        report.fail(CompatibilityError::Endianness {
            artifact: artifact.target.endianness,
            host: host.target.endianness,
        });
    }

    let pointer_ok = artifact.target.pointer_width == host.target.pointer_width;
    report.check(
        "pointer-width",
        pointer_ok,
        format!(
            "artifact {:?}, host {:?}",
            artifact.target.pointer_width, host.target.pointer_width
        ),
    );
    if !pointer_ok {
        report.fail(CompatibilityError::PointerWidth {
            artifact: artifact.target.pointer_width,
            host: host.target.pointer_width,
        });
    }

    let missing_features: Vec<_> = artifact
        .target
        .cpu_features
        .iter()
        .filter(|feature| !host.target.cpu_features.contains(feature))
        .cloned()
        .collect();
    report.check(
        "cpu-features",
        missing_features.is_empty(),
        if missing_features.is_empty() {
            "all artifact features are available".to_string()
        } else {
            format!("missing {missing_features:?}")
        },
    );
    if !missing_features.is_empty() {
        report.fail(CompatibilityError::CpuFeatures {
            artifact: artifact.target.cpu_features.clone(),
            host: host.target.cpu_features.clone(),
        });
    }

    let mut missing_runtime = Vec::new();
    for requirement in &artifact.runtime_abi_requirements {
        if !host.runtime_capabilities.contains(requirement) {
            missing_runtime.push(requirement.clone());
        }
    }
    for operation in &artifact.async_operations {
        if !host
            .runtime_capabilities
            .contains(&operation.runtime_requirement)
        {
            missing_runtime.push(operation.runtime_requirement.clone());
        }
    }
    for operation in &artifact.effect_operations {
        if !host
            .runtime_capabilities
            .contains(&operation.runtime_requirement)
        {
            missing_runtime.push(operation.runtime_requirement.clone());
        }
    }
    report.check(
        "runtime-capabilities",
        missing_runtime.is_empty(),
        if missing_runtime.is_empty() {
            "all runtime capabilities are available".to_string()
        } else {
            format!("missing {missing_runtime:?}")
        },
    );
    for requirement in missing_runtime {
        report.fail(CompatibilityError::MissingRuntime(requirement));
    }

    let missing_dependencies: Vec<_> = artifact
        .dependencies
        .iter()
        .filter(|dependency| !host.available_dependencies.contains(dependency))
        .cloned()
        .collect();
    report.check(
        "dependencies",
        missing_dependencies.is_empty(),
        if missing_dependencies.is_empty() {
            "all dependencies are available".to_string()
        } else {
            format!("missing {missing_dependencies:?}")
        },
    );
    for dependency in missing_dependencies {
        report.fail(CompatibilityError::MissingDependency(dependency));
    }

    let mut invalid_async = Vec::new();
    for operation in &artifact.async_operations {
        if operation.poll_symbol.is_empty()
            || operation.cancel_symbol.is_empty()
            || operation.destroy_symbol.is_empty()
        {
            invalid_async.push(operation.operation.clone());
        }
    }
    report.check(
        "async-handle-abi",
        invalid_async.is_empty(),
        if invalid_async.is_empty() {
            "poll/cancel/destroy symbols are complete".to_string()
        } else {
            format!("incomplete operations {invalid_async:?}")
        },
    );
    for operation in invalid_async {
        report.fail(CompatibilityError::InvalidAsyncOperation(operation));
    }

    let mut invalid_effects = Vec::new();
    let mut seen_effects = std::collections::BTreeSet::new();
    let mut duplicate_effects = Vec::new();
    for operation in &artifact.effect_operations {
        let stable =
            !report.cross_compiler || operation.convention != CallingConvention::SaqimaInternal;
        if operation.symbol.is_empty()
            || operation.effect.is_empty()
            || operation.operation.is_empty()
            || !stable
        {
            invalid_effects.push((operation.effect.clone(), operation.operation.clone()));
        }
        if !seen_effects.insert((operation.effect.clone(), operation.operation.clone())) {
            duplicate_effects.push((operation.effect.clone(), operation.operation.clone()));
        }
    }
    report.check(
        "effect-abi",
        invalid_effects.is_empty() && duplicate_effects.is_empty(),
        if invalid_effects.is_empty() && duplicate_effects.is_empty() {
            format!(
                "{} effect operation(s) are stable",
                artifact.effect_operations.len()
            )
        } else if !invalid_effects.is_empty() {
            format!("incomplete operations {invalid_effects:?}")
        } else {
            format!("duplicate operations {duplicate_effects:?}")
        },
    );
    for (effect, operation) in invalid_effects {
        report.fail(CompatibilityError::InvalidEffectOperation { effect, operation });
    }
    for (effect, operation) in duplicate_effects {
        report.fail(CompatibilityError::DuplicateEffectOperation { effect, operation });
    }

    let mut invalid_dictionaries = Vec::new();
    let mut seen_dictionaries = std::collections::BTreeSet::new();
    let mut duplicate_dictionaries = Vec::new();
    for dictionary in &artifact.generic_dictionaries {
        let stable =
            !report.cross_compiler || dictionary.convention != CallingConvention::SaqimaInternal;
        if dictionary.shim.is_empty()
            || dictionary.trait_path.is_empty()
            || dictionary.methods.is_empty()
            || !stable
        {
            invalid_dictionaries.push(dictionary.shim.clone());
        }
        if !seen_dictionaries.insert(dictionary.shim.clone()) {
            duplicate_dictionaries.push(dictionary.shim.clone());
        }
    }
    let layouts_ok = artifact
        .generic_dictionaries
        .iter()
        .all(|dictionary| dictionary.layout_version == host.generic_dictionary_layout_version);
    report.check(
        "generic-dictionary-abi",
        layouts_ok && invalid_dictionaries.is_empty() && duplicate_dictionaries.is_empty(),
        if !layouts_ok {
            format!(
                "artifact layouts {:?}, host {}",
                artifact
                    .generic_dictionaries
                    .iter()
                    .map(|dictionary| dictionary.layout_version)
                    .collect::<Vec<_>>(),
                host.generic_dictionary_layout_version
            )
        } else if !invalid_dictionaries.is_empty() {
            format!("incomplete dictionaries {invalid_dictionaries:?}")
        } else if !duplicate_dictionaries.is_empty() {
            format!("duplicate dictionaries {duplicate_dictionaries:?}")
        } else {
            format!(
                "{} dictionary shim(s) match layout {}",
                artifact.generic_dictionaries.len(),
                host.generic_dictionary_layout_version
            )
        },
    );
    let _ = layouts_ok;
    if !layouts_ok {
        let artifact_layouts: std::collections::BTreeSet<_> = artifact
            .generic_dictionaries
            .iter()
            .map(|dictionary| dictionary.layout_version)
            .collect();
        for layout in artifact_layouts {
            if layout != host.generic_dictionary_layout_version {
                report.fail(CompatibilityError::GenericDictionaryLayout {
                    artifact: layout,
                    host: host.generic_dictionary_layout_version,
                });
            }
        }
    }
    for shim in invalid_dictionaries {
        report.fail(CompatibilityError::InvalidGenericDictionary(shim));
    }
    for shim in duplicate_dictionaries {
        report.fail(CompatibilityError::DuplicateGenericDictionary(shim));
    }

    let internal_exports = if report.cross_compiler {
        artifact
            .exports
            .iter()
            .filter(|export| export.convention == CallingConvention::SaqimaInternal)
            .map(|export| export.symbol.clone())
            .collect::<Vec<_>>()
    } else {
        Vec::new()
    };
    report.check(
        "stable-boundary",
        internal_exports.is_empty(),
        if internal_exports.is_empty() {
            if report.cross_compiler {
                "cross-compiler artifact exports only stable symbols".to_string()
            } else {
                "same compiler fingerprint; internal symbols are allowed".to_string()
            }
        } else {
            format!("internal symbols {internal_exports:?} across compilers")
        },
    );
    for symbol in internal_exports {
        report.fail(CompatibilityError::InternalAbi {
            artifact: artifact.compiler_fingerprint.clone(),
            host: host.compiler_fingerprint.clone(),
            symbol,
        });
    }

    report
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
    let host = AbiHost {
        module_abi_version: host_abi_version,
        module_abi_minor: artifact.abi_minor,
        interface_format_version: host_interface_format_version,
        interface_format_minor: artifact.interface_format_minor,
        artifact_format_version: artifact.artifact_format_version,
        language_editions: vec![artifact.language_edition.clone()],
        target: host.clone(),
        runtime_capabilities: host_runtime_capabilities.to_vec(),
        available_dependencies: available_dependencies.to_vec(),
        generic_dictionary_layout_version: GENERIC_DICTIONARY_LAYOUT_VERSION,
        compiler_fingerprint: artifact.compiler_fingerprint.clone(),
        compiler_version: artifact.compiler_version.clone(),
    };
    let report = check_artifact_compatibility(artifact, &host);
    if report.errors.is_empty() {
        Ok(())
    } else {
        Err(report.errors)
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

    fn windows_target(arch: &str) -> TargetInfo {
        TargetInfo {
            triple: format!("{arch}-pc-windows-msvc"),
            arch: arch.to_string(),
            os: "windows".to_string(),
            cpu_features: Vec::new(),
            endianness: Endianness::Little,
            pointer_width: PointerWidth::Bits64,
        }
    }

    #[test]
    fn windows_targets_are_conformant_and_distinct() {
        let mut artifact = artifact();
        artifact.target = windows_target("x86_64");
        let mut host = AbiHost::current();
        host.target = windows_target("x86_64");
        let report = check_artifact_compatibility(&artifact, &host);
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report
            .checks
            .iter()
            .any(|check| check.rule == "target-platform-abi" && check.passed));

        let mut host = AbiHost::current();
        host.target = windows_target("aarch64");
        let report = check_artifact_compatibility(&artifact, &host);
        assert!(!report.compatible);
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::PlatformAbi { .. })));

        let mut malformed = artifact.clone();
        malformed.target.pointer_width = PointerWidth::Bits32;
        let mut host = AbiHost::current();
        host.target = malformed.target.clone();
        let report = check_artifact_compatibility(&malformed, &host);
        assert!(!report.compatible);
        assert!(report.errors.iter().any(|error| matches!(
            error,
            CompatibilityError::PlatformAbi { detail, .. } if detail.contains("64-bit")
        )));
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

    fn fixture(text: &str) -> ModuleAbiDescriptor {
        let mut descriptor: ModuleAbiDescriptor = serde_json::from_str(text).unwrap();
        descriptor.target = TargetInfo::host();
        descriptor
    }

    fn current_host() -> AbiHost {
        AbiHost::current()
    }

    #[test]
    fn cross_compiler_stable_fixture_is_accepted() {
        let artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report.cross_compiler);
        assert!(report.errors.is_empty());
        assert!(report
            .checks
            .iter()
            .any(|check| check.rule == "stable-boundary" && check.passed));
    }

    #[test]
    fn cross_compiler_internal_exports_are_rejected() {
        let artifact = fixture(include_str!("../fixtures/v1-internal.json"));
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(!report.compatible);
        assert!(report.errors.iter().any(|error| matches!(
            error,
            CompatibilityError::InternalAbi { symbol, .. } if symbol == "saq_demo_internal_hidden"
        )));

        let mut same_compiler = artifact;
        same_compiler.compiler_fingerprint = current_host().compiler_fingerprint;
        let report = check_artifact_compatibility(&same_compiler, &current_host());
        assert!(report.compatible, "{:?}", report.errors);
        assert!(!report.cross_compiler);
    }

    #[test]
    fn older_minor_and_artifact_formats_are_backward_compatible() {
        let artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        let mut host = current_host();
        host.module_abi_minor = 1;
        host.interface_format_version = artifact.interface_format_version;
        host.interface_format_minor = 1;
        host.artifact_format_version = 2;
        let report = check_artifact_compatibility(&artifact, &host);
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report
            .checks
            .iter()
            .any(|check| check.rule == "module-abi-minor" && check.passed));
        assert!(report
            .checks
            .iter()
            .any(|check| check.rule == "artifact-format" && check.passed));
    }

    #[test]
    fn newer_minor_and_major_versions_are_rejected() {
        let future = fixture(include_str!("../fixtures/v1-minor1-future.json"));
        let report = check_artifact_compatibility(&future, &current_host());
        assert!(!report.compatible);
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::AbiMinor { .. })));

        let major = fixture(include_str!("../fixtures/v2-major.json"));
        let report = check_artifact_compatibility(&major, &current_host());
        assert!(!report.compatible);
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::AbiVersion { .. })));
    }

    #[test]
    fn artifact_language_and_layout_mismatches_are_rejected() {
        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.language_edition = "2025".to_string();
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::LanguageEdition { .. })));

        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.artifact_format_version = 99;
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::ArtifactFormat { .. })));

        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.target.endianness = if artifact.target.endianness == Endianness::Little {
            Endianness::Big
        } else {
            Endianness::Little
        };
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::Endianness { .. })));

        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.target.pointer_width = if artifact.target.pointer_width == PointerWidth::Bits64 {
            PointerWidth::Bits32
        } else {
            PointerWidth::Bits64
        };
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::PointerWidth { .. })));
    }

    #[test]
    fn interface_and_artifact_versions_are_checked_independently() {
        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.interface_format_version = 2;
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::InterfaceFormat { .. })));

        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.interface_format_minor = current_host().interface_format_minor + 1;
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::InterfaceFormatMinor { .. })));
    }

    #[test]
    fn cross_version_dependency_and_runtime_capabilities_are_required() {
        let mut artifact = fixture(include_str!("../fixtures/v1-stable.json"));
        artifact.dependencies.push("core.math".to_string());
        artifact
            .runtime_abi_requirements
            .push("runtime-abi-v99".to_string());
        let report = check_artifact_compatibility(&artifact, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::MissingDependency(value) if value == "core.math")));
        assert!(report.errors.iter().any(|error| matches!(
            error,
            CompatibilityError::MissingRuntime(value) if value == "runtime-abi-v99"
        )));
    }

    #[test]
    fn versioned_fixture_matrix_has_expected_outcomes() {
        let cases: [(&str, &str, bool); 6] = [
            (
                "v1-stable",
                include_str!("../fixtures/v1-stable.json"),
                true,
            ),
            (
                "v1-internal",
                include_str!("../fixtures/v1-internal.json"),
                false,
            ),
            (
                "v1-minor1-future",
                include_str!("../fixtures/v1-minor1-future.json"),
                false,
            ),
            ("v2-major", include_str!("../fixtures/v2-major.json"), false),
            (
                "v1-conformance",
                include_str!("../fixtures/v1-conformance.json"),
                true,
            ),
            (
                "v2-dictionary-layout",
                include_str!("../fixtures/v2-dictionary-layout.json"),
                false,
            ),
        ];
        for (name, text, expected) in cases {
            let artifact = fixture(text);
            let report = check_artifact_compatibility(&artifact, &current_host());
            assert_eq!(report.compatible, expected, "{name}: {:?}", report.errors);
        }
    }

    #[test]
    fn conformance_matrix_accepts_async_effect_and_dictionary_artifacts() {
        let artifact = fixture(include_str!("../fixtures/v1-conformance.json"));
        assert_eq!(artifact.async_operations.len(), 1);
        assert_eq!(artifact.effect_operations.len(), 1);
        assert_eq!(artifact.generic_dictionaries.len(), 1);

        let mut hosts = vec![("current", current_host())];
        let mut newer = current_host();
        newer.module_abi_minor += 1;
        newer.interface_format_minor += 1;
        newer.artifact_format_version += 1;
        hosts.push(("newer-minors", newer));
        let mut same_compiler = current_host();
        same_compiler.compiler_fingerprint = artifact.compiler_fingerprint.clone();
        hosts.push(("same-compiler", same_compiler));

        for (name, host) in hosts {
            let report = check_artifact_compatibility(&artifact, &host);
            assert!(report.compatible, "{name}: {:?}", report.errors);
            for rule in ["async-handle-abi", "effect-abi", "generic-dictionary-abi"] {
                assert!(
                    report
                        .checks
                        .iter()
                        .any(|check| check.rule == rule && check.passed),
                    "{name}: missing passed `{rule}`"
                );
            }
        }
    }

    #[test]
    fn conformance_matrix_rejects_future_and_incomplete_contracts() {
        let future = fixture(include_str!("../fixtures/v2-dictionary-layout.json"));
        let report = check_artifact_compatibility(&future, &current_host());
        assert!(!report.compatible);
        assert!(report.errors.iter().any(|error| matches!(
            error,
            CompatibilityError::GenericDictionaryLayout {
                artifact: 2,
                host: 1
            }
        )));

        let mut host_without_effects = current_host();
        host_without_effects
            .runtime_capabilities
            .retain(|capability| capability != "effects");
        let artifact = fixture(include_str!("../fixtures/v1-conformance.json"));
        let report = check_artifact_compatibility(&artifact, &host_without_effects);
        assert!(report.errors.iter().any(|error| matches!(
            error,
            CompatibilityError::MissingRuntime(value) if value == "effects"
        )));

        let mut incomplete = fixture(include_str!("../fixtures/v1-conformance.json"));
        incomplete.effect_operations[0].symbol.clear();
        let report = check_artifact_compatibility(&incomplete, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::InvalidEffectOperation { .. })));

        let mut duplicate = fixture(include_str!("../fixtures/v1-conformance.json"));
        duplicate
            .effect_operations
            .push(duplicate.effect_operations[0].clone());
        let report = check_artifact_compatibility(&duplicate, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::DuplicateEffectOperation { .. })));

        let mut internal_dictionary = fixture(include_str!("../fixtures/v1-conformance.json"));
        internal_dictionary.generic_dictionaries[0].convention = CallingConvention::SaqimaInternal;
        let report = check_artifact_compatibility(&internal_dictionary, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::InvalidGenericDictionary(_))));

        let mut duplicate_dictionary = fixture(include_str!("../fixtures/v1-conformance.json"));
        duplicate_dictionary
            .generic_dictionaries
            .push(duplicate_dictionary.generic_dictionaries[0].clone());
        let report = check_artifact_compatibility(&duplicate_dictionary, &current_host());
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, CompatibilityError::DuplicateGenericDictionary(_))));

        let mut future_host = current_host();
        future_host.generic_dictionary_layout_version = 2;
        let report = check_artifact_compatibility(
            &fixture(include_str!("../fixtures/v1-conformance.json")),
            &future_host,
        );
        assert!(!report.compatible);
        assert!(report.errors.iter().any(|error| matches!(
            error,
            CompatibilityError::GenericDictionaryLayout {
                artifact: 1,
                host: 2
            }
        )));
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
