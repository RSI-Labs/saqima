//! Versioned `.smi` artifact envelope and compatibility gate.
//!
//! The bare `ModuleInterface` model is the semantic interface. An artifact
//! envelope adds decoder metadata that is *not* part of the interface hash:
//! producer version, format minor, module-ABI minor and a content checksum.
//! Decoding verifies that the envelope and the embedded interface agree, and
//! the gate rejects incompatible format/ABI/edition/runtime metadata before a
//! consumer ever typechecks against the interface.

use ring::signature::KeyPair;
use saqima_common::{
    ContentHash, INTERFACE_FORMAT_VERSION, LANGUAGE_EDITION, MODULE_ABI_VERSION,
    RUNTIME_ABI_VERSION,
};
use serde::{Deserialize, Serialize};

use crate::binary::{decode_body, encode_body};
use crate::ModuleInterface;

pub const INTERFACE_ARTIFACT_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceSignature {
    pub algorithm: String,
    pub publisher: String,
    pub public_key: String,
    pub signature: String,
}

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<InterfaceSignature>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InterfaceDecodeError {
    #[error("invalid interface artifact JSON: {0}")]
    Json(String),
    #[error("invalid binary interface artifact: {0}")]
    Binary(String),
    #[error("interface signature error: {0}")]
    Signature(String),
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

pub struct InterfaceSigner {
    publisher: String,
    key_pair: ring::signature::Ed25519KeyPair,
}

impl std::fmt::Debug for InterfaceSigner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("InterfaceSigner")
            .field("publisher", &self.publisher)
            .field("public_key", &self.public_key_hex())
            .finish_non_exhaustive()
    }
}

impl InterfaceSigner {
    pub fn generate(publisher: impl Into<String>) -> Result<Self, InterfaceDecodeError> {
        let publisher = publisher.into();
        if publisher.trim().is_empty() {
            return Err(InterfaceDecodeError::Signature(
                "publisher must not be empty".to_string(),
            ));
        }
        let document =
            ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        let bytes = document.as_ref().to_vec();
        let key_pair = ring::signature::Ed25519KeyPair::from_pkcs8(&bytes)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        Ok(Self {
            publisher,
            key_pair,
        })
    }

    pub fn from_private_key_hex(
        publisher: impl Into<String>,
        value: &str,
    ) -> Result<Self, InterfaceDecodeError> {
        let publisher = publisher.into();
        if publisher.trim().is_empty() {
            return Err(InterfaceDecodeError::Signature(
                "publisher must not be empty".to_string(),
            ));
        }
        let value = value.trim();
        let value = value
            .strip_prefix("saqima-ed25519-private-v1")
            .unwrap_or(value)
            .trim();
        let bytes = decode_hex(value)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        let key_pair = ring::signature::Ed25519KeyPair::from_pkcs8(&bytes)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        Ok(Self {
            publisher,
            key_pair,
        })
    }

    pub fn from_seed(
        publisher: impl Into<String>,
        seed: [u8; 32],
    ) -> Result<Self, InterfaceDecodeError> {
        let publisher = publisher.into();
        if publisher.trim().is_empty() {
            return Err(InterfaceDecodeError::Signature(
                "publisher must not be empty".to_string(),
            ));
        }
        let key_pair = ring::signature::Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        Ok(Self {
            publisher,
            key_pair,
        })
    }

    pub fn publisher(&self) -> &str {
        &self.publisher
    }

    pub fn public_key_hex(&self) -> String {
        encode_hex(self.key_pair.public_key().as_ref())
    }
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_hex(value: &str) -> Result<Vec<u8>, InterfaceDecodeError> {
    let value = value.trim();
    if !value.len().is_multiple_of(2) {
        return Err(InterfaceDecodeError::Signature(
            "hex string has an odd length".to_string(),
        ));
    }
    let raw = value.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len() / 2);
    for index in (0..raw.len()).step_by(2) {
        let pair = std::str::from_utf8(&raw[index..index + 2])
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        let byte = u8::from_str_radix(pair, 16)
            .map_err(|_| InterfaceDecodeError::Signature(format!("invalid hex byte `{pair}`")))?;
        bytes.push(byte);
    }
    Ok(bytes)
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
            format_minor: 2,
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
            format_minor: 2,
            module_abi_version: interface.module_abi_version,
            module_abi_minor: 0,
            language_edition: interface.language_edition.clone(),
            producer_version: producer_version.into(),
            runtime_abi_requirements: interface.runtime_abi_requirements.clone(),
            interface_hash: interface.interface_content_hash(),
            interface,
            signature: None,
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

    /// Deterministic binary artifact bytes, including an optional signature.
    pub fn encode_binary(&self) -> Result<Vec<u8>, InterfaceDecodeError> {
        let mut bytes = encode_body(self).map_err(InterfaceDecodeError::Binary)?;
        match &self.signature {
            Some(signature) => {
                bytes.push(1);
                for value in [
                    &signature.algorithm,
                    &signature.publisher,
                    &signature.public_key,
                    &signature.signature,
                ] {
                    bytes.extend_from_slice(&(value.len() as u32).to_le_bytes());
                    bytes.extend_from_slice(value.as_bytes());
                }
            }
            None => bytes.push(0),
        }
        Ok(bytes)
    }

    pub fn decode_binary(bytes: &[u8]) -> Result<Self, InterfaceDecodeError> {
        let (mut artifact, offset) = decode_body(bytes).map_err(InterfaceDecodeError::Binary)?;
        if offset >= bytes.len() {
            return Err(InterfaceDecodeError::Binary(
                "binary .smi is missing the signature flag".to_string(),
            ));
        }
        let flag = bytes[offset];
        let mut cursor = offset + 1;
        match flag {
            0 => {
                if cursor != bytes.len() {
                    return Err(InterfaceDecodeError::Binary(
                        "trailing bytes after unsigned binary .smi".to_string(),
                    ));
                }
            }
            1 => {
                let mut values = Vec::new();
                for _ in 0..4 {
                    let end = cursor.checked_add(4).ok_or_else(|| {
                        InterfaceDecodeError::Binary("signature length overflow".to_string())
                    })?;
                    if end > bytes.len() {
                        return Err(InterfaceDecodeError::Binary(
                            "truncated signature block".to_string(),
                        ));
                    }
                    let len = u32::from_le_bytes([
                        bytes[cursor],
                        bytes[cursor + 1],
                        bytes[cursor + 2],
                        bytes[cursor + 3],
                    ]) as usize;
                    cursor = end;
                    let end = cursor.checked_add(len).ok_or_else(|| {
                        InterfaceDecodeError::Binary("signature field overflow".to_string())
                    })?;
                    if end > bytes.len() {
                        return Err(InterfaceDecodeError::Binary(
                            "truncated signature field".to_string(),
                        ));
                    }
                    values.push(String::from_utf8(bytes[cursor..end].to_vec()).map_err(
                        |error| {
                            InterfaceDecodeError::Binary(format!(
                                "signature field is not UTF-8: {error}"
                            ))
                        },
                    )?);
                    cursor = end;
                }
                if cursor != bytes.len() {
                    return Err(InterfaceDecodeError::Binary(
                        "trailing bytes after signed binary .smi".to_string(),
                    ));
                }
                artifact.signature = Some(InterfaceSignature {
                    algorithm: values.remove(0),
                    publisher: values.remove(0),
                    public_key: values.remove(0),
                    signature: values.remove(0),
                });
            }
            other => {
                return Err(InterfaceDecodeError::Binary(format!(
                    "invalid signature flag {other}"
                )))
            }
        }
        artifact.validate()?;
        Ok(artifact)
    }

    /// Sign the canonical binary body with Ed25519. The signature is not part of
    /// the signed payload.
    pub fn sign(&mut self, signer: &InterfaceSigner) -> Result<(), InterfaceDecodeError> {
        let body = encode_body(self).map_err(InterfaceDecodeError::Binary)?;
        let signature = signer.key_pair.sign(&body);
        self.signature = Some(InterfaceSignature {
            algorithm: "ed25519".to_string(),
            publisher: signer.publisher.clone(),
            public_key: signer.public_key_hex(),
            signature: encode_hex(signature.as_ref()),
        });
        Ok(())
    }

    pub fn verify_signature(&self, require: bool) -> Result<(), InterfaceDecodeError> {
        let Some(signature) = &self.signature else {
            return if require {
                Err(InterfaceDecodeError::Signature(
                    "interface artifact is unsigned".to_string(),
                ))
            } else {
                Ok(())
            };
        };
        if signature.algorithm != "ed25519" {
            return Err(InterfaceDecodeError::Signature(format!(
                "unsupported interface signature algorithm `{}`",
                signature.algorithm
            )));
        }
        let public_key = decode_hex(&signature.public_key)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        let signature_bytes = decode_hex(&signature.signature)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
        let body = encode_body(self).map_err(InterfaceDecodeError::Binary)?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, &public_key)
            .verify(&body, &signature_bytes)
            .map_err(|_| {
                InterfaceDecodeError::Signature(format!(
                    "interface signature verification failed (publisher `{}`)",
                    signature.publisher
                ))
            })
    }

    /// Verify the signature against a durable publisher account. The embedded
    /// key is only a hint: the account must pin it and it must not be revoked.
    pub fn verify_signature_with_store(
        &self,
        store: &saqima_package::PublisherStore,
        require: bool,
    ) -> Result<(), InterfaceDecodeError> {
        self.verify_signature(require)?;
        let Some(signature) = &self.signature else {
            return Ok(());
        };
        store
            .authorize(&signature.publisher, &signature.public_key)
            .map_err(|error| InterfaceDecodeError::Signature(error.to_string()))?;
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
            value: None,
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
    fn binary_artifact_roundtrips_and_rejects_corruption() {
        let artifact = artifact();
        let bytes = artifact.encode_binary().unwrap();
        assert_eq!(&bytes[..4], b"SMI1");
        let decoded = InterfaceArtifact::decode_binary(&bytes).unwrap();
        assert_eq!(decoded, artifact);

        let mut tampered = bytes.clone();
        let index = tampered.len() / 2;
        tampered[index] ^= 0x01;
        assert!(InterfaceArtifact::decode_binary(&tampered).is_err());
        assert!(InterfaceArtifact::decode_binary(b"NOPE").is_err());
        assert!(InterfaceArtifact::decode_binary(&bytes[..bytes.len() - 1]).is_err());
    }

    #[test]
    fn binary_roundtrips_associated_type_metadata() {
        use crate::InterfaceItem;
        let artifact = InterfaceArtifact::new(
            interface(
                r#"
                module lib;
                pub trait Container { type Item; fn get(&self) -> Self::Item; }
                pub struct Number { pub value: i32 }
                impl Container for Number {
                    type Item = i32;
                    fn get(&self) -> Self::Item { self.value }
                }
                "#,
            ),
            "assoc-test",
        );
        assert_eq!(artifact.format_minor, 2);
        let decoded = InterfaceArtifact::decode_binary(&artifact.encode_binary().unwrap()).unwrap();
        assert_eq!(decoded, artifact);
        let trait_item = decoded.interface.items.iter().find_map(|item| match item {
            InterfaceItem::Trait {
                name, assoc_types, ..
            } if name == "Container" => Some(assoc_types),
            _ => None,
        });
        assert_eq!(trait_item, Some(&vec!["Item".to_string()]));
        let impl_item = decoded.interface.items.iter().find_map(|item| match item {
            InterfaceItem::Impl { assoc_types, .. } => Some(assoc_types),
            _ => None,
        });
        assert_eq!(impl_item, Some(&vec!["Item = i32".to_string()]));
    }

    #[test]
    fn binary_signed_artifact_verifies_and_rejects_tampering() {
        let signer = InterfaceSigner::from_seed("alice", [9u8; 32]).unwrap();
        let mut artifact = artifact();
        artifact.sign(&signer).unwrap();
        artifact.verify_signature(true).unwrap();
        let bytes = artifact.encode_binary().unwrap();
        let decoded = InterfaceArtifact::decode_binary(&bytes).unwrap();
        decoded.verify_signature(true).unwrap();

        let mut tampered = decoded.clone();
        tampered.format_minor = decoded.format_minor + 1;
        assert!(tampered.verify_signature(true).is_err());

        let unsigned = self::artifact();
        assert!(unsigned.verify_signature(true).is_err());
        unsigned.verify_signature(false).unwrap();
    }

    #[test]
    fn interface_signatures_require_a_trusted_active_publisher_key() {
        use saqima_package::{PackageSigner, PublisherStore};

        let signer = InterfaceSigner::from_seed("alice", [13u8; 32]).unwrap();
        let mut artifact = artifact();
        artifact.sign(&signer).unwrap();

        let mut store = PublisherStore::default();
        assert!(artifact.verify_signature_with_store(&store, true).is_err());
        store.create_account("alice", None, 100).unwrap();
        assert!(artifact.verify_signature_with_store(&store, true).is_err());
        store
            .add_key("alice", &signer.public_key_hex(), 101)
            .unwrap();
        artifact.verify_signature_with_store(&store, true).unwrap();

        let next = PackageSigner::from_seed("alice", [14u8; 32]).unwrap();
        store
            .rotate_key("alice", &next.public_key_hex(), 200)
            .unwrap();
        assert!(artifact.verify_signature_with_store(&store, true).is_err());

        let unsigned = self::artifact();
        assert!(unsigned.verify_signature_with_store(&store, true).is_err());
        unsigned.verify_signature_with_store(&store, false).unwrap();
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
        host.format_minor = 2;
        host.module_abi_minor = 1;
        assert!(older.check_compatibility(&host).compatible);
    }

    #[test]
    fn future_versions_editions_and_runtime_are_rejected() {
        let mut artifact = artifact();
        artifact.format_minor = 3;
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
