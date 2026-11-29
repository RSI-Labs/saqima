//! Versioned `.smi` artifact envelope and compatibility gate.
//!
//! The bare `ModuleInterface` model is the semantic interface. An artifact
//! envelope adds decoder metadata that is *not* part of the interface hash:
//! producer version, format minor, module-ABI minor and a content checksum.
//! Decoding verifies that the envelope and the embedded interface agree, and
//! the gate rejects incompatible format/ABI/edition/runtime metadata before a
//! consumer ever typechecks against the interface.

use saqima_common::{
    ContentHash, INTERFACE_FORMAT_VERSION, LANGUAGE_EDITION, MODULE_ABI_VERSION,
    RUNTIME_ABI_VERSION,
};
use serde::{Deserialize, Serialize};

use crate::ModuleInterface;

pub const INTERFACE_ARTIFACT_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceArtifact {
    pub schema_version: u32,
    pub format_version: u32,
    #[serde(default)]
    pub format_minor: u32,
    pub module_abi_version: u32,
    #[serde(default)]
    pub module_abi_minor: u32,
    pub language_edition: String,
    pub producer_version: String,
    #[serde(default)]
    pub runtime_abi_requirements: Vec<String>,
    pub interface_hash: ContentHash,
    pub interface: ModuleInterface,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InterfaceDecodeError {
    #[error("invalid interface artifact JSON: {0}")]
    Json(String),
    #[error("unsupported interface artifact schema {0}")]
    Schema(u32),
    #[error("artifact metadata `{field}` is `{metadata}`, embedded interface has `{interface}`")]
    MetadataMismatch {
        field: &'static str,
        metadata: String,
        interface: String,
    },
    #[error("artifact interface hash {stored} does not match embedded interface {actual}")]
    HashMismatch {
        stored: ContentHash,
        actual: ContentHash,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceHost {
    pub format_version: u32,
    pub format_minor: u32,
    pub module_abi_version: u32,
    pub module_abi_minor: u32,
    pub language_editions: Vec<String>,
    pub runtime_capabilities: Vec<String>,
    pub compiler_version: String,
}

impl InterfaceHost {
    pub fn current() -> Self {
        Self {
            format_version: INTERFACE_FORMAT_VERSION,
            format_minor: 0,
            module_abi_version: MODULE_ABI_VERSION,
            module_abi_minor: 0,
            language_editions: vec![LANGUAGE_EDITION.to_string()],
            runtime_capabilities: default_runtime_capabilities(),
            compiler_version: env!("CARGO_PKG_VERSION").to_string(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceCheck {
    pub rule: String,
    pub passed: bool,
    pub detail: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceCompatibilityReport {
    pub compatible: bool,
    pub cross_version: bool,
    pub producer_version: String,
    pub host_compiler_version: String,
    pub checks: Vec<InterfaceCheck>,
    pub errors: Vec<InterfaceCompatibilityError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, thiserror::Error)]
pub enum InterfaceCompatibilityError {
    #[error("interface format major {artifact} is incompatible with host {host}")]
    FormatMajor { artifact: u32, host: u32 },
    #[error("interface format minor {artifact} is newer than host {host}")]
    FormatMinor { artifact: u32, host: u32 },
    #[error("module ABI major {artifact} is incompatible with host {host}")]
    AbiMajor { artifact: u32, host: u32 },
    #[error("module ABI minor {artifact} is newer than host {host}")]
    AbiMinor { artifact: u32, host: u32 },
    #[error("language edition `{artifact}` is not supported by the host (supported: {host:?})")]
    LanguageEdition { artifact: String, host: Vec<String> },
    #[error("interface requires runtime capability `{0}` which the host does not provide")]
    MissingRuntime(String),
}

impl InterfaceArtifact {
    pub fn new(interface: ModuleInterface, producer_version: impl Into<String>) -> Self {
        let interface = interface.canonicalized();
        Self {
            schema_version: INTERFACE_ARTIFACT_SCHEMA,
            format_version: interface.format_version,
            format_minor: 0,
            module_abi_version: interface.module_abi_version,
            module_abi_minor: 0,
            language_edition: interface.language_edition.clone(),
            producer_version: producer_version.into(),
            runtime_abi_requirements: interface.runtime_abi_requirements.clone(),
            interface_hash: interface.interface_content_hash(),
            interface,
        }
    }

    pub fn with_versions(mut self, format_minor: u32, module_abi_minor: u32) -> Self {
        self.format_minor = format_minor;
        self.module_abi_minor = module_abi_minor;
        self
    }

    pub fn decode_json(value: &str) -> Result<Self, InterfaceDecodeError> {
        let artifact: Self = serde_json::from_str(value)
            .map_err(|error| InterfaceDecodeError::Json(error.to_string()))?;
        artifact.validate()?;
        Ok(artifact)
    }

    pub fn decode_bytes(value: &[u8]) -> Result<Self, InterfaceDecodeError> {
        let artifact: Self = serde_json::from_slice(value)
            .map_err(|error| InterfaceDecodeError::Json(error.to_string()))?;
        artifact.validate()?;
        Ok(artifact)
    }

    pub fn encode_json(&self) -> Result<String, InterfaceDecodeError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| InterfaceDecodeError::Json(error.to_string()))
    }

    pub fn encode_bytes(&self) -> Result<Vec<u8>, InterfaceDecodeError> {
        serde_json::to_vec(self).map_err(|error| InterfaceDecodeError::Json(error.to_string()))
    }

    /// Validate envelope metadata and the embedded interface checksum.
    pub fn validate(&self) -> Result<(), InterfaceDecodeError> {
        if self.schema_version != INTERFACE_ARTIFACT_SCHEMA {
            return Err(InterfaceDecodeError::Schema(self.schema_version));
        }
        if self.format_version != self.interface.format_version {
            return Err(InterfaceDecodeError::MetadataMismatch {
                field: "format_version",
                metadata: self.format_version.to_string(),
                interface: self.interface.format_version.to_string(),
            });
        }
        if self.module_abi_version != self.interface.module_abi_version {
            return Err(InterfaceDecodeError::MetadataMismatch {
                field: "module_abi_version",
                metadata: self.module_abi_version.to_string(),
                interface: self.interface.module_abi_version.to_string(),
            });
        }
        if self.language_edition != self.interface.language_edition {
            return Err(InterfaceDecodeError::MetadataMismatch {
                field: "language_edition",
                metadata: self.language_edition.clone(),
                interface: self.interface.language_edition.clone(),
            });
        }
        let mut metadata_requirements = self.runtime_abi_requirements.clone();
        metadata_requirements.sort();
        metadata_requirements.dedup();
        let mut interface_requirements = self.interface.runtime_abi_requirements.clone();
        interface_requirements.sort();
        interface_requirements.dedup();
        if metadata_requirements != interface_requirements {
            return Err(InterfaceDecodeError::MetadataMismatch {
                field: "runtime_abi_requirements",
                metadata: format!("{metadata_requirements:?}"),
                interface: format!("{interface_requirements:?}"),
            });
        }
        let actual = self.interface.interface_content_hash();
        if self.interface_hash != actual {
            return Err(InterfaceDecodeError::HashMismatch {
                stored: self.interface_hash,
                actual,
            });
        }
        Ok(())
    }

    pub fn check_compatibility(&self, host: &InterfaceHost) -> InterfaceCompatibilityReport {
        let mut report = InterfaceCompatibilityReport {
            compatible: true,
            cross_version: self.producer_version != host.compiler_version,
            producer_version: self.producer_version.clone(),
            host_compiler_version: host.compiler_version.clone(),
            checks: Vec::new(),
            errors: Vec::new(),
        };

        let format_major = self.format_version == host.format_version;
        report.check(
            "interface-format-major",
            format_major,
            format!(
                "artifact {}, host {}",
                self.format_version, host.format_version
            ),
        );
        if !format_major {
            report.fail(InterfaceCompatibilityError::FormatMajor {
                artifact: self.format_version,
                host: host.format_version,
            });
        } else if self.format_minor > host.format_minor {
            report.check(
                "interface-format-minor",
                false,
                format!(
                    "artifact {}.{}, host {}.{}",
                    self.format_version, self.format_minor, host.format_version, host.format_minor
                ),
            );
            report.fail(InterfaceCompatibilityError::FormatMinor {
                artifact: self.format_minor,
                host: host.format_minor,
            });
        } else {
            report.check(
                "interface-format-minor",
                true,
                format!(
                    "artifact {}.{}, host {}.{}",
                    self.format_version, self.format_minor, host.format_version, host.format_minor
                ),
            );
        }

        let abi_major = self.module_abi_version == host.module_abi_version;
        report.check(
            "module-abi-major",
            abi_major,
            format!(
                "artifact {}, host {}",
                self.module_abi_version, host.module_abi_version
            ),
        );
        if !abi_major {
            report.fail(InterfaceCompatibilityError::AbiMajor {
                artifact: self.module_abi_version,
                host: host.module_abi_version,
            });
        } else if self.module_abi_minor > host.module_abi_minor {
            report.check(
                "module-abi-minor",
                false,
                format!(
                    "artifact {}.{}, host {}.{}",
                    self.module_abi_version,
                    self.module_abi_minor,
                    host.module_abi_version,
                    host.module_abi_minor
                ),
            );
            report.fail(InterfaceCompatibilityError::AbiMinor {
                artifact: self.module_abi_minor,
                host: host.module_abi_minor,
            });
        } else {
            report.check(
                "module-abi-minor",
                true,
                format!(
                    "artifact {}.{}, host {}.{}",
                    self.module_abi_version,
                    self.module_abi_minor,
                    host.module_abi_version,
                    host.module_abi_minor
                ),
            );
        }

        let edition_supported = host
            .language_editions
            .iter()
            .any(|edition| edition == &self.language_edition);
        report.check(
            "language-edition",
            edition_supported,
            format!("artifact `{}`", self.language_edition),
        );
        if !edition_supported {
            report.fail(InterfaceCompatibilityError::LanguageEdition {
                artifact: self.language_edition.clone(),
                host: host.language_editions.clone(),
            });
        }

        let mut missing_runtime = Vec::new();
        for requirement in &self.runtime_abi_requirements {
            if !host.runtime_capabilities.contains(requirement) {
                missing_runtime.push(requirement.clone());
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
            report.fail(InterfaceCompatibilityError::MissingRuntime(requirement));
        }

        report
    }
}

impl InterfaceCompatibilityReport {
    fn check(&mut self, rule: impl Into<String>, passed: bool, detail: impl Into<String>) {
        self.checks.push(InterfaceCheck {
            rule: rule.into(),
            passed,
            detail: detail.into(),
        });
        if !passed {
            self.compatible = false;
        }
    }

    fn fail(&mut self, error: InterfaceCompatibilityError) {
        self.compatible = false;
        self.errors.push(error);
    }
}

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
    use saqima_parser::parse_module;

    fn interface(source: &str) -> ModuleInterface {
        let parsed = parse_module(source);
        assert!(parsed.errors.is_empty(), "{:?}", parsed.errors);
        ModuleInterface::from_ast(&parsed.module.expect("module"))
    }

    fn artifact() -> InterfaceArtifact {
        InterfaceArtifact::new(
            interface(
                r#"
                module lib;
                pub struct Point { pub x: i32, pub y: i32 }
                pub fn add(a: i32, b: i32) -> i32 { a + b }
                "#,
            ),
            "0.0.9",
        )
    }

    #[test]
    fn roundtrips_and_validates_metadata_and_hash() {
        let artifact = artifact();
        let encoded = artifact.encode_json().unwrap();
        let decoded = InterfaceArtifact::decode_json(&encoded).unwrap();
        assert_eq!(decoded, artifact);
        assert_eq!(decoded.interface.module, "lib");
        assert_eq!(
            decoded.interface_hash,
            decoded.interface.interface_content_hash()
        );

        let mut tampered = artifact.clone();
        tampered.interface.items.push(crate::InterfaceItem::Const {
            name: "EVIL".to_string(),
            ty: "i32".to_string(),
        });
        assert!(matches!(
            tampered.validate(),
            Err(InterfaceDecodeError::HashMismatch { .. })
        ));

        let mut mismatch = artifact.clone();
        mismatch.format_version += 1;
        assert!(matches!(
            mismatch.validate(),
            Err(InterfaceDecodeError::MetadataMismatch {
                field: "format_version",
                ..
            })
        ));

        let mut schema = artifact;
        schema.schema_version = 99;
        assert!(matches!(
            schema.validate(),
            Err(InterfaceDecodeError::Schema(99))
        ));
    }

    #[test]
    fn versioned_fixtures_decode_and_gate_correctly() {
        let host = InterfaceHost::current();
        let old =
            InterfaceArtifact::decode_json(include_str!("../fixtures/old-lib.smi.json")).unwrap();
        let report = old.check_compatibility(&host);
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report.cross_version);
        assert_eq!(old.interface.module, "lib");
        old.interface.interface_content_hash();

        let future_format = InterfaceArtifact::decode_json(include_str!(
            "../fixtures/future-format-minor.smi.json"
        ))
        .unwrap();
        let report = future_format.check_compatibility(&host);
        assert!(!report.compatible);
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::FormatMinor { .. })));

        let future_abi =
            InterfaceArtifact::decode_json(include_str!("../fixtures/future-abi-minor.smi.json"))
                .unwrap();
        let report = future_abi.check_compatibility(&host);
        assert!(!report.compatible);
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::AbiMinor { .. })));
    }

    #[test]
    fn cross_version_minor_and_older_producer_are_compatible() {
        let artifact = artifact();
        let report = artifact.check_compatibility(&InterfaceHost::current());
        assert!(report.compatible, "{:?}", report.errors);
        assert!(report.cross_version);
        assert!(report
            .checks
            .iter()
            .any(|check| check.rule == "interface-format-minor" && check.passed));

        let mut older = artifact.clone();
        older.format_minor = 0;
        older.module_abi_minor = 0;
        let mut host = InterfaceHost::current();
        host.format_minor = 1;
        host.module_abi_minor = 1;
        assert!(older.check_compatibility(&host).compatible);
    }

    #[test]
    fn future_versions_editions_and_runtime_are_rejected() {
        let mut artifact = artifact();
        artifact.format_minor = 1;
        let host = InterfaceHost::current();
        let report = artifact.check_compatibility(&host);
        assert!(!report.compatible);
        assert!(report
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::FormatMinor { .. })));

        let mut artifact = self::artifact();
        artifact.module_abi_minor = 1;
        assert!(artifact
            .check_compatibility(&host)
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::AbiMinor { .. })));

        let mut artifact = self::artifact();
        artifact.format_version += 1;
        assert!(artifact
            .check_compatibility(&host)
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::FormatMajor { .. })));

        let mut artifact = self::artifact();
        artifact.module_abi_version += 1;
        assert!(artifact
            .check_compatibility(&host)
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::AbiMajor { .. })));

        let mut artifact = self::artifact();
        artifact.language_edition = "2025".to_string();
        assert!(artifact
            .check_compatibility(&host)
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::LanguageEdition { .. })));

        let mut artifact = self::artifact();
        artifact
            .runtime_abi_requirements
            .push("runtime-abi-v99".to_string());
        assert!(artifact
            .check_compatibility(&host)
            .errors
            .iter()
            .any(|error| matches!(error, InterfaceCompatibilityError::MissingRuntime(_))));
    }
}
