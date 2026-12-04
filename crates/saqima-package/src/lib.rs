//! Package manifest, lockfile and registry vocabulary.
//!
//! Resolution is intentionally not implemented in the first slice. The data
//! model is stable enough for the CLI and for the package registry protocol.

mod cache;
mod graph;
mod publisher;
mod resolver;
mod signing;

use std::collections::BTreeMap;
use std::path::Path;

pub use cache::{
    vendor_packages, vendor_packages_with_blobs, vendor_packages_with_blobs_filtered, PackageCache,
    VendorArtifactPolicy, VendorBundle, VendorReport,
};
pub use graph::{PackageGraph, PackageInvalidation, PackageNode};
pub use publisher::{
    key_id, PublisherAccount, PublisherKey, PublisherStore, TransparencyEntry,
    PUBLISHER_STORE_SCHEMA,
};
pub use resolver::{
    path_dependency_roots, resolve_manifest, PackageSignature, RegistryArtifact, RegistryIndex,
    RegistryPackage,
};
use saqima_common::ContentHash;
use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};
pub use signing::{PackageSigner, PackageTrustStore};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PackageError {
    #[error("TOML parse error: {0}")]
    TomlParse(#[from] toml::de::Error),
    #[error("TOML serialize error: {0}")]
    TomlSerialize(#[from] toml::ser::Error),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: String,
        #[source]
        source: std::io::Error,
    },
    #[error("invalid package: {0}")]
    Invalid(String),
    #[error("invalid semantic version `{0}`")]
    InvalidVersion(String),
    #[error("invalid version requirement `{0}`")]
    InvalidRequirement(String),
    #[error("unsatisfiable dependency constraints: {0}")]
    Unsatisfiable(String),
    #[error("signature error: {0}")]
    Signature(String),
    #[error("package cache error: {0}")]
    Cache(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub package: PackageSection,
    #[serde(default)]
    pub dependencies: BTreeMap<String, DependencySpec>,
    #[serde(default)]
    pub build: BuildSection,
    #[serde(default)]
    pub abi: AbiSection,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSection {
    pub name: String,
    pub version: String,
    #[serde(default = "default_edition")]
    pub edition: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub license: Option<String>,
}

fn default_edition() -> String {
    "1".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum DependencySpec {
    Simple(String),
    Detailed(DependencyDetail),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DependencyDetail {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub git: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tag: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary: Option<bool>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub features: Vec<String>,
}

impl DependencySpec {
    pub fn requirement(&self) -> Option<&str> {
        match self {
            DependencySpec::Simple(version) => Some(version),
            DependencySpec::Detailed(detail) => detail.version.as_deref(),
        }
    }

    pub fn is_binary_only(&self) -> bool {
        match self {
            DependencySpec::Simple(_) => false,
            DependencySpec::Detailed(detail) => detail.binary.unwrap_or(false),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildSection {
    #[serde(default = "default_optimization")]
    pub optimization: String,
    #[serde(default = "default_target")]
    pub target: String,
    /// Optional registry base URL used to resolve manifest dependencies when
    /// the project has no lockfile.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registry_url: Option<String>,
}

impl Default for BuildSection {
    fn default() -> Self {
        Self {
            optimization: default_optimization(),
            target: default_target(),
            registry_url: None,
        }
    }
}

fn default_optimization() -> String {
    "debug".to_string()
}

fn default_target() -> String {
    "native".to_string()
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AbiSection {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub minimum: Option<String>,
}

impl Manifest {
    pub fn parse(value: &str) -> Result<Self, PackageError> {
        let manifest: Self = toml::from_str(value)?;
        manifest.validate()?;
        Ok(manifest)
    }

    pub fn load(path: impl AsRef<Path>) -> Result<Self, PackageError> {
        let path = path.as_ref();
        let text = std::fs::read_to_string(path).map_err(|source| PackageError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Self::parse(&text)
    }

    pub fn validate(&self) -> Result<(), PackageError> {
        if self.package.name.trim().is_empty() {
            return Err(PackageError::Invalid("package name is empty".to_string()));
        }
        Version::parse(&self.package.version)
            .map_err(|_| PackageError::InvalidVersion(self.package.version.clone()))?;
        for dependency in self.dependencies.values() {
            if let Some(requirement) = dependency.requirement() {
                VersionReq::parse(requirement)
                    .map_err(|_| PackageError::InvalidRequirement(requirement.to_string()))?;
            }
        }
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String, PackageError> {
        Ok(toml::to_string_pretty(self)?)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Lockfile {
    pub version: u32,
    #[serde(default, rename = "package")]
    pub packages: Vec<LockedPackage>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LockedPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    /// Content identity of the package source, when the lockfile has it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<ContentHash>,
    /// Public-interface identity, when the lockfile has it. Falls back to the
    /// source identity for source-only lockfiles.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_hash: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
    /// Publisher key resolved when the lockfile was created. When present,
    /// offline verification must bind the package signature to this key
    /// instead of trusting whatever key the package embeds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub publisher_public_key: Option<String>,
}

impl Default for Lockfile {
    fn default() -> Self {
        Self {
            version: 1,
            packages: Vec::new(),
        }
    }
}

impl Lockfile {
    pub fn parse(value: &str) -> Result<Self, PackageError> {
        let lockfile: Self = toml::from_str(value)?;
        lockfile.validate()?;
        Ok(lockfile)
    }

    pub fn validate(&self) -> Result<(), PackageError> {
        for package in &self.packages {
            Version::parse(&package.version)
                .map_err(|_| PackageError::InvalidVersion(package.version.clone()))?;
        }
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String, PackageError> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn checksum_for(&self, name: &str, version: &str) -> Option<&str> {
        self.packages
            .iter()
            .find(|package| package.name == name && package.version == version)
            .and_then(|package| package.checksum.as_deref())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PackageKind {
    Source,
    Interface,
    Binary,
    Hybrid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageArtifact {
    pub name: String,
    pub version: String,
    pub kind: PackageKind,
    pub source_hash: ContentHash,
    pub interface_hash: ContentHash,
    pub module_abi_version: u32,
    pub target: String,
    pub artifacts: Vec<ContentHash>,
}

pub fn requirement_matches(requirement: &str, version: &str) -> Result<bool, PackageError> {
    let requirement = VersionReq::parse(requirement)
        .map_err(|_| PackageError::InvalidRequirement(requirement.to_string()))?;
    let version =
        Version::parse(version).map_err(|_| PackageError::InvalidVersion(version.to_string()))?;
    Ok(requirement.matches(&version))
}

#[cfg(test)]
mod tests {
    use super::*;

    const MANIFEST: &str = r#"
        [package]
        name = "example"
        version = "1.0.0"
        edition = "1"

        [dependencies]
        math = "1.2.0"
        network = { version = "2.0.0", features = ["tls"] }
        local = { path = "../local" }

        [build]
        optimization = "release"
        target = "native"

        [abi]
        minimum = "1.0"
    "#;

    #[test]
    fn parses_a_manifest_with_simple_and_detailed_dependencies() {
        let manifest = Manifest::parse(MANIFEST).unwrap();
        assert_eq!(manifest.package.name, "example");
        assert_eq!(manifest.dependencies.len(), 3);
        assert_eq!(manifest.dependencies["math"].requirement(), Some("1.2.0"));
        assert_eq!(
            manifest.dependencies["network"].requirement(),
            Some("2.0.0")
        );
        assert_eq!(manifest.build.optimization, "release");
        assert_eq!(manifest.abi.minimum.as_deref(), Some("1.0"));
    }

    #[test]
    fn rejects_invalid_versions_and_requirements() {
        let bad_version = r#"
            [package]
            name = "example"
            version = "not-semver"
        "#;
        assert!(matches!(
            Manifest::parse(bad_version),
            Err(PackageError::InvalidVersion(_))
        ));

        let bad_requirement = r#"
            [package]
            name = "example"
            version = "1.0.0"
            [dependencies]
            math = "not-a-requirement"
        "#;
        assert!(matches!(
            Manifest::parse(bad_requirement),
            Err(PackageError::InvalidRequirement(_))
        ));
    }

    #[test]
    fn lockfile_roundtrip_preserves_exact_versions() {
        let lockfile = Lockfile {
            version: 1,
            packages: vec![LockedPackage {
                name: "math".to_string(),
                version: "1.2.0".to_string(),
                source: "registry+https://packages.saqima.dev".to_string(),
                checksum: Some("abc123".to_string()),
                source_hash: None,
                interface_hash: None,
                dependencies: BTreeMap::new(),
                publisher_public_key: None,
            }],
        };
        let encoded = lockfile.to_toml().unwrap();
        let decoded = Lockfile::parse(&encoded).unwrap();
        assert_eq!(lockfile, decoded);
        assert_eq!(decoded.checksum_for("math", "1.2.0"), Some("abc123"));
    }

    #[test]
    fn semver_matching_is_standard() {
        assert!(requirement_matches("^1.2", "1.9.0").unwrap());
        assert!(!requirement_matches("^1.2", "2.0.0").unwrap());
        assert!(requirement_matches("=1.2.3", "1.2.3").unwrap());
    }

    #[test]
    fn loads_a_manifest_from_disk() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("saqima.toml");
        std::fs::write(
            &path,
            r#"
            [package]
            name = "hello"
            version = "0.1.0"
            "#,
        )
        .unwrap();
        let manifest = Manifest::load(&path).unwrap();
        assert_eq!(manifest.package.name, "hello");
        assert_eq!(manifest.build.optimization, "debug");
    }
}
