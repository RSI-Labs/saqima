use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use semver::{Version, VersionReq};
use serde::{Deserialize, Serialize};

use saqima_common::{hash_str, ContentHash};

use crate::{DependencySpec, LockedPackage, Lockfile, Manifest, PackageError};

/// A minimal, deterministic registry index used by `saq package resolve`.
///
/// The real registry will expose the same data over HTTP. Keeping the resolver
/// independent from the transport makes it testable and usable offline.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryIndex {
    #[serde(default, rename = "package")]
    pub packages: Vec<RegistryPackage>,
}

/// Publisher signature over canonical package metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageSignature {
    /// Signature algorithm; v0 only accepts `ed25519`.
    #[serde(default = "default_signature_algorithm")]
    pub algorithm: String,
    pub publisher: String,
    /// Lowercase hex Ed25519 public key (32 bytes).
    pub public_key: String,
    /// Lowercase hex Ed25519 signature (64 bytes).
    pub signature: String,
}

fn default_optimization() -> String {
    "default".to_string()
}

fn default_signature_algorithm() -> String {
    "ed25519".to_string()
}

/// One binary/object artifact referenced by signed package metadata.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryArtifact {
    /// `binary`, `object`, `interface`, ...
    pub kind: String,
    /// Target triple or `native`.
    pub target: String,
    /// ABI identity associated with the artifact.
    pub abi: String,
    /// Optimization profile (`debug`, `release`, `o3`, ... or `default`).
    #[serde(default = "default_optimization")]
    pub optimization: String,
    /// Content digest; the registry blob endpoint serves these bytes.
    pub content_hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RegistryPackage {
    pub name: String,
    pub version: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub checksum: Option<String>,
    /// Package source identity, when the registry knows the real source digest.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<ContentHash>,
    /// Public-interface identity, when the registry knows it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_hash: Option<ContentHash>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub dependencies: BTreeMap<String, String>,
    /// Optional source snapshot carried by the signed package metadata.
    /// Relative paths only; vendors materialize these files.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub source_files: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub artifacts: Vec<RegistryArtifact>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub signature: Option<PackageSignature>,
}

pub(crate) fn validate_source_path(path: &str) -> Result<(), PackageError> {
    if path.is_empty()
        || path.starts_with('/')
        || path.contains('\\')
        || path.contains(':')
        || path
            .split('/')
            .any(|part| part.is_empty() || part == "." || part == "..")
        || path.chars().any(|ch| ch.is_control())
    {
        return Err(PackageError::Invalid(format!(
            "source file path `{path}` must be a safe relative path"
        )));
    }
    Ok(())
}

impl RegistryIndex {
    pub fn parse(value: &str) -> Result<Self, PackageError> {
        let index: Self = toml::from_str(value)?;
        index.validate()?;
        Ok(index)
    }

    pub fn validate(&self) -> Result<(), PackageError> {
        for package in &self.packages {
            Version::parse(&package.version)
                .map_err(|_| PackageError::InvalidVersion(package.version.clone()))?;
            for requirement in package.dependencies.values() {
                VersionReq::parse(requirement)
                    .map_err(|_| PackageError::InvalidRequirement(requirement.clone()))?;
            }
            for path in package.source_files.keys() {
                validate_source_path(path)?;
            }
            for artifact in &package.artifacts {
                if artifact.kind.trim().is_empty()
                    || artifact.target.trim().is_empty()
                    || artifact.abi.trim().is_empty()
                    || artifact.optimization.trim().is_empty()
                {
                    return Err(PackageError::Invalid(format!(
                        "package `{} {}` has an artifact with an empty kind/target/abi/optimization",
                        package.name, package.version
                    )));
                }
                if artifact.content_hash == ContentHash::ZERO {
                    return Err(PackageError::Invalid(format!(
                        "package `{} {}` has a zero artifact hash",
                        package.name, package.version
                    )));
                }
            }
        }
        Ok(())
    }

    pub fn to_toml(&self) -> Result<String, PackageError> {
        Ok(toml::to_string_pretty(self)?)
    }

    pub fn candidates(&self, name: &str, requirement: &VersionReq) -> Vec<&RegistryPackage> {
        let mut candidates: Vec<_> = self
            .packages
            .iter()
            .filter(|package| package.name == name)
            .filter(|package| {
                Version::parse(&package.version)
                    .map(|version| requirement.matches(&version))
                    .unwrap_or(false)
            })
            .collect();
        candidates.sort_by(|a, b| {
            let a = Version::parse(&a.version).unwrap_or_else(|_| Version::new(0, 0, 0));
            let b = Version::parse(&b.version).unwrap_or_else(|_| Version::new(0, 0, 0));
            b.cmp(&a)
        });
        candidates
    }

    pub fn package(&self, name: &str, version: &str) -> Option<&RegistryPackage> {
        self.packages
            .iter()
            .find(|package| package.name == name && package.version == version)
    }

    /// Select the best declared artifact for a target and optimization profile.
    ///
    /// Exact target/optimization matches win; `any` and `default` are fallbacks.
    pub fn artifact_for(
        &self,
        name: &str,
        version: &str,
        target: &str,
        optimization: &str,
    ) -> Option<&RegistryArtifact> {
        let package = self.package(name, version)?;
        let mut best: Option<(u8, &RegistryArtifact)> = None;
        for artifact in &package.artifacts {
            let target_score = if artifact.target == target {
                2
            } else if artifact.target == "any" {
                1
            } else {
                continue;
            };
            let optimization_score = if artifact.optimization == optimization {
                2
            } else if artifact.optimization == "default" {
                1
            } else {
                continue;
            };
            let score = target_score + optimization_score;
            if best
                .as_ref()
                .is_none_or(|(best_score, _)| score > *best_score)
            {
                best = Some((score, artifact));
            }
        }
        best.map(|(_, artifact)| artifact)
    }
}

#[derive(Debug, Clone)]
struct Requirement {
    name: String,
    requirement: VersionReq,
}

/// Resolve a manifest against a registry index and return a lockfile.
pub fn resolve_manifest(
    manifest: &Manifest,
    registry: &RegistryIndex,
) -> Result<Lockfile, PackageError> {
    let mut pending = Vec::new();
    for (name, dependency) in &manifest.dependencies {
        pending.push(requirement_from_spec(name, dependency)?);
    }

    let mut selected = BTreeMap::new();
    if !solve(registry, &mut pending, &mut selected)? {
        return Err(PackageError::Unsatisfiable(
            "dependency constraints cannot be satisfied".to_string(),
        ));
    }

    let mut packages = Vec::new();
    for (name, version) in &selected {
        let package = registry.package(name, version).ok_or_else(|| {
            PackageError::Invalid(format!("resolved package `{name} {version}` is missing"))
        })?;
        let dependencies = package
            .dependencies
            .keys()
            .filter_map(|dependency| {
                selected
                    .get(dependency)
                    .map(|version| (dependency.clone(), version.clone()))
            })
            .collect();
        packages.push(LockedPackage {
            name: name.clone(),
            version: version.clone(),
            source: package.source.clone(),
            checksum: package.checksum.clone(),
            source_hash: package.source_hash,
            interface_hash: package.interface_hash,
            dependencies,
            publisher_public_key: package
                .signature
                .as_ref()
                .map(|signature| signature.public_key.clone()),
        });
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));

    Ok(Lockfile {
        version: 1,
        packages,
    })
}

fn requirement_from_spec(
    name: &str,
    dependency: &DependencySpec,
) -> Result<Requirement, PackageError> {
    let requirement = dependency.requirement().ok_or_else(|| {
        PackageError::Invalid(format!(
            "dependency `{name}` has no version requirement; path/git resolution is not implemented"
        ))
    })?;
    Ok(Requirement {
        name: name.to_string(),
        requirement: VersionReq::parse(requirement)
            .map_err(|_| PackageError::InvalidRequirement(requirement.to_string()))?,
    })
}

fn solve(
    registry: &RegistryIndex,
    pending: &mut Vec<Requirement>,
    selected: &mut BTreeMap<String, String>,
) -> Result<bool, PackageError> {
    let Some(requirement) = pending.pop() else {
        return Ok(true);
    };

    if let Some(version) = selected.get(&requirement.name) {
        let parsed =
            Version::parse(version).map_err(|_| PackageError::InvalidVersion(version.clone()))?;
        if requirement.requirement.matches(&parsed) {
            return solve(registry, pending, selected);
        }
        return Ok(false);
    }

    let candidates = registry.candidates(&requirement.name, &requirement.requirement);
    if candidates.is_empty() {
        return Ok(false);
    }

    for candidate in candidates {
        let version = candidate.version.clone();
        selected.insert(requirement.name.clone(), version.clone());

        let checkpoint = pending.len();
        for (name, requirement) in &candidate.dependencies {
            pending.push(Requirement {
                name: name.clone(),
                requirement: VersionReq::parse(requirement)
                    .map_err(|_| PackageError::InvalidRequirement(requirement.clone()))?,
            });
        }

        if solve(registry, pending, selected)? {
            return Ok(true);
        }

        selected.remove(&requirement.name);
        pending.truncate(checkpoint);
    }

    Ok(false)
}

fn clone_git_dependency(
    url: &str,
    tag: Option<&str>,
    rev: Option<&str>,
    destination: &Path,
) -> Result<(), PackageError> {
    if let Some(parent) = destination.parent() {
        std::fs::create_dir_all(parent).map_err(|source| PackageError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let _ = std::fs::remove_dir_all(destination);
    let mut command = Command::new("git");
    command
        .arg("clone")
        .arg("--quiet")
        .env("GIT_TERMINAL_PROMPT", "0");
    if let Some(tag) = tag {
        command.arg("--branch").arg(tag).arg("--depth").arg("1");
    }
    command.arg(url).arg(destination);
    let output = command.output().map_err(|source| PackageError::Io {
        path: format!("git clone {url}"),
        source,
    })?;
    if !output.status.success() {
        return Err(PackageError::Invalid(format!(
            "git clone `{url}` failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    if let Some(rev) = rev {
        let output = Command::new("git")
            .arg("-C")
            .arg(destination)
            .arg("checkout")
            .arg("--quiet")
            .arg(rev)
            .output()
            .map_err(|source| PackageError::Io {
                path: format!("git checkout {rev}"),
                source,
            })?;
        if !output.status.success() {
            return Err(PackageError::Invalid(format!(
                "git checkout `{rev}` failed: {}",
                String::from_utf8_lossy(&output.stderr).trim()
            )));
        }
    }
    Ok(())
}

/// Resolve local `path = "..."` dependencies recursively and return the
/// directories that should be added to a project's module search roots.
pub fn path_dependency_roots(manifest_path: &Path) -> Result<Vec<PathBuf>, PackageError> {
    let mut roots = Vec::new();
    let mut visited = BTreeSet::new();
    collect_path_dependency_roots(manifest_path, &mut roots, &mut visited)?;
    roots.sort();
    roots.dedup();
    Ok(roots)
}

fn collect_path_dependency_roots(
    manifest_path: &Path,
    roots: &mut Vec<PathBuf>,
    visited: &mut BTreeSet<PathBuf>,
) -> Result<(), PackageError> {
    let canonical = manifest_path
        .canonicalize()
        .unwrap_or_else(|_| manifest_path.to_path_buf());
    if !visited.insert(canonical) {
        return Ok(());
    }
    let manifest = Manifest::load(manifest_path)?;
    let base = manifest_path.parent().unwrap_or_else(|| Path::new("."));
    for (name, spec) in &manifest.dependencies {
        let DependencySpec::Detailed(detail) = spec else {
            continue;
        };
        let root = if let Some(url) = detail.git.as_deref() {
            let key = ContentHash::new(hash_str(&format!(
                "git:{}:{:?}:{:?}",
                url, detail.tag, detail.rev
            )))
            .to_hex();
            let checkout = base.join(".saqima").join("git").join(key);
            if !checkout.join("saqima.toml").is_file() {
                clone_git_dependency(url, detail.tag.as_deref(), detail.rev.as_deref(), &checkout)?;
            }
            checkout
        } else {
            let Some(path) = detail.path.as_deref() else {
                continue;
            };
            base.join(path)
        };
        let dependency_manifest = root.join("saqima.toml");
        if !dependency_manifest.is_file() {
            return Err(PackageError::Invalid(format!(
                "path dependency `{name}` has no saqima.toml at {}",
                dependency_manifest.display()
            )));
        }
        let dependency = Manifest::load(&dependency_manifest)?;
        if let Some(requirement) = detail.version.as_deref() {
            let requirement = VersionReq::parse(requirement)
                .map_err(|_| PackageError::InvalidRequirement(requirement.to_string()))?;
            let version = Version::parse(&dependency.package.version)
                .map_err(|_| PackageError::InvalidVersion(dependency.package.version.clone()))?;
            if !requirement.matches(&version) {
                return Err(PackageError::Invalid(format!(
                    "path dependency `{name}` version {} does not satisfy `{requirement}`",
                    dependency.package.version
                )));
            }
        }
        roots.push(root.canonicalize().unwrap_or(root));
        collect_path_dependency_roots(&dependency_manifest, roots, visited)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    const REGISTRY: &str = r#"
        [[package]]
        name = "core"
        version = "1.0.0"
        source = "registry+https://packages.saqima.dev"
        checksum = "core-1"

        [[package]]
        name = "core"
        version = "2.0.0"
        source = "registry+https://packages.saqima.dev"
        checksum = "core-2"

        [[package]]
        name = "math"
        version = "1.2.0"
        source = "registry+https://packages.saqima.dev"
        checksum = "math-1"
        dependencies = { core = "^1.0" }

        [[package]]
        name = "math"
        version = "2.0.0"
        source = "registry+https://packages.saqima.dev"
        checksum = "math-2"
        dependencies = { core = "^2.0" }

        [[package]]
        name = "app"
        version = "0.1.0"
        source = "registry+https://packages.saqima.dev"
        dependencies = { math = "^1.0" }
    "#;

    fn registry() -> RegistryIndex {
        RegistryIndex::parse(REGISTRY).unwrap()
    }

    fn manifest(dependencies: &str) -> Manifest {
        Manifest::parse(&format!(
            r#"
            [package]
            name = "root"
            version = "0.1.0"

            [dependencies]
            {dependencies}
            "#
        ))
        .unwrap()
    }

    #[test]
    fn selects_artifacts_by_target_and_optimization() {
        let hash = |byte: u8| ContentHash::new([byte; 32]);
        let registry = RegistryIndex {
            packages: vec![RegistryPackage {
                name: "math".to_string(),
                version: "1.2.0".to_string(),
                source: "registry+test".to_string(),
                checksum: None,
                source_hash: None,
                interface_hash: None,
                dependencies: BTreeMap::new(),
                source_files: BTreeMap::new(),
                artifacts: vec![
                    RegistryArtifact {
                        kind: "object".to_string(),
                        target: "any".to_string(),
                        abi: "1.0".to_string(),
                        optimization: "default".to_string(),
                        content_hash: hash(1),
                    },
                    RegistryArtifact {
                        kind: "object".to_string(),
                        target: "aarch64-apple-darwin".to_string(),
                        abi: "1.0".to_string(),
                        optimization: "release".to_string(),
                        content_hash: hash(2),
                    },
                    RegistryArtifact {
                        kind: "object".to_string(),
                        target: "aarch64-apple-darwin".to_string(),
                        abi: "1.0".to_string(),
                        optimization: "debug".to_string(),
                        content_hash: hash(3),
                    },
                ],
                signature: None,
            }],
        };
        assert_eq!(
            registry
                .artifact_for("math", "1.2.0", "aarch64-apple-darwin", "release")
                .unwrap()
                .content_hash,
            hash(2)
        );
        assert_eq!(
            registry
                .artifact_for("math", "1.2.0", "aarch64-apple-darwin", "debug")
                .unwrap()
                .content_hash,
            hash(3)
        );
        assert_eq!(
            registry
                .artifact_for("math", "1.2.0", "x86_64-unknown-linux-gnu", "release")
                .unwrap()
                .content_hash,
            hash(1)
        );
        assert_eq!(
            registry
                .artifact_for("math", "1.2.0", "riscv64-unknown-linux-gnu", "o3")
                .unwrap()
                .content_hash,
            hash(1)
        );
        assert!(registry
            .artifact_for("missing", "1.2.0", "aarch64-apple-darwin", "release")
            .is_none());
    }

    #[test]
    fn resolves_a_single_dependency() {
        let lockfile = resolve_manifest(&manifest("core = \"^1.0\""), &registry()).unwrap();
        assert_eq!(lockfile.packages.len(), 1);
        assert_eq!(lockfile.packages[0].name, "core");
        assert_eq!(lockfile.packages[0].version, "1.0.0");
    }

    #[test]
    fn resolves_transitive_dependencies() {
        let lockfile = resolve_manifest(&manifest("math = \"^1.0\""), &registry()).unwrap();
        assert_eq!(lockfile.packages.len(), 2);
        assert_eq!(lockfile.checksum_for("math", "1.2.0"), Some("math-1"));
        assert_eq!(lockfile.checksum_for("core", "1.0.0"), Some("core-1"));
    }

    #[test]
    fn picks_the_highest_compatible_version() {
        let lockfile = resolve_manifest(&manifest("math = \"*\""), &registry()).unwrap();
        let math = lockfile
            .packages
            .iter()
            .find(|package| package.name == "math")
            .unwrap();
        let core = lockfile
            .packages
            .iter()
            .find(|package| package.name == "core")
            .unwrap();
        assert_eq!(math.version, "2.0.0");
        assert_eq!(core.version, "2.0.0");
    }

    #[test]
    fn rejects_unsatisfiable_constraints() {
        let error = resolve_manifest(&manifest("math = \"^1.0\"\ncore = \"^2.0\""), &registry());
        assert!(matches!(error, Err(PackageError::Unsatisfiable(_))));
    }

    #[test]
    fn rejects_path_dependencies_without_versions() {
        let manifest = manifest("local = { path = \"../local\" }");
        assert!(resolve_manifest(&manifest, &registry()).is_err());
    }
}
