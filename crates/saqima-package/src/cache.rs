//! Persistent package metadata cache and vendoring.
//!
//! The cache is deliberately independent of the compiler query database. It
//! stores resolution results, package graphs and signed package metadata under
//! content-addressed keys so a new process can reuse them without touching the
//! registry. Writes are atomic (temp file + rename) and every record embeds its
//! schema version and key, so corruption is detected instead of silently
//! changing a build.
//!
//! Vendoring writes a signed registry index plus the lockfile into a directory.
//! Offline resolution loads that bundle, checks that every locked package is
//! present with the same checksum, and verifies every publisher signature.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Write;
use std::path::{Path, PathBuf};

use saqima_common::{hash_bytes, hash_canonical_json, ContentHash};
use semver::{Version, VersionReq};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::resolver::{RegistryArtifact, RegistryIndex, RegistryPackage};
use crate::{Lockfile, Manifest, PackageError};

const CACHE_SCHEMA: u32 = 1;
const VENDOR_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct CacheRecord<T> {
    schema: u32,
    key: String,
    value: T,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct CacheStats {
    pub lockfiles: usize,
    pub graphs: usize,
    pub packages: usize,
    pub indexes: usize,
}

/// Filesystem-backed package metadata cache.
#[derive(Debug, Clone)]
pub struct PackageCache {
    root: PathBuf,
}

impl PackageCache {
    pub fn open(root: impl AsRef<Path>) -> Result<Self, PackageError> {
        let root = root.as_ref().to_path_buf();
        for directory in ["locks", "graphs", "packages", "indexes", "tmp"] {
            let path = root.join(directory);
            std::fs::create_dir_all(&path).map_err(|source| PackageError::Io {
                path: path.display().to_string(),
                source,
            })?;
        }
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn resolve_key(
        &self,
        manifest: &Manifest,
        registry: &RegistryIndex,
    ) -> Result<ContentHash, PackageError> {
        #[derive(Serialize)]
        struct Key<'a> {
            schema: u32,
            kind: &'static str,
            manifest: &'a Manifest,
            registry: &'a RegistryIndex,
        }
        Ok(ContentHash::new(
            hash_canonical_json(&Key {
                schema: CACHE_SCHEMA,
                kind: "resolve",
                manifest,
                registry,
            })
            .map_err(|error| PackageError::Cache(error.to_string()))?,
        ))
    }

    pub fn graph_key(
        &self,
        manifest: &Manifest,
        lockfile: &Lockfile,
    ) -> Result<ContentHash, PackageError> {
        #[derive(Serialize)]
        struct Key<'a> {
            schema: u32,
            kind: &'static str,
            manifest: &'a Manifest,
            lockfile: &'a Lockfile,
        }
        Ok(ContentHash::new(
            hash_canonical_json(&Key {
                schema: CACHE_SCHEMA,
                kind: "graph",
                manifest,
                lockfile,
            })
            .map_err(|error| PackageError::Cache(error.to_string()))?,
        ))
    }

    pub fn load_lockfile(&self, key: ContentHash) -> Result<Option<Lockfile>, PackageError> {
        self.load_record(&self.root.join("locks").join(format!("{key}.json")), key)
    }

    pub fn store_lockfile(
        &self,
        key: ContentHash,
        lockfile: &Lockfile,
    ) -> Result<PathBuf, PackageError> {
        self.store_record(
            &self.root.join("locks").join(format!("{key}.json")),
            key,
            lockfile,
        )
    }

    pub fn load_graph(
        &self,
        key: ContentHash,
    ) -> Result<Option<crate::PackageGraph>, PackageError> {
        self.load_record(&self.root.join("graphs").join(format!("{key}.json")), key)
    }

    pub fn store_graph(
        &self,
        key: ContentHash,
        graph: &crate::PackageGraph,
    ) -> Result<PathBuf, PackageError> {
        self.store_record(
            &self.root.join("graphs").join(format!("{key}.json")),
            key,
            graph,
        )
    }

    pub fn load_package(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Option<RegistryPackage>, PackageError> {
        let path = self.package_path(name, version)?;
        self.load_record(
            &path,
            ContentHash::new(
                hash_canonical_json(&(name, version))
                    .map_err(|error| PackageError::Cache(error.to_string()))?,
            ),
        )
    }

    pub fn store_package(&self, package: &RegistryPackage) -> Result<PathBuf, PackageError> {
        let path = self.package_path(&package.name, &package.version)?;
        let key = ContentHash::new(
            hash_canonical_json(&(&package.name, &package.version))
                .map_err(|error| PackageError::Cache(error.to_string()))?,
        );
        self.store_record(&path, key, package)
    }

    pub fn load_index(&self, key: ContentHash) -> Result<Option<RegistryIndex>, PackageError> {
        self.load_record(&self.root.join("indexes").join(format!("{key}.json")), key)
    }

    pub fn store_index(&self, index: &RegistryIndex) -> Result<ContentHash, PackageError> {
        let key = ContentHash::new(
            hash_canonical_json(index).map_err(|error| PackageError::Cache(error.to_string()))?,
        );
        self.store_record(
            &self.root.join("indexes").join(format!("{key}.json")),
            key,
            index,
        )?;
        Ok(key)
    }

    pub fn stats(&self) -> Result<CacheStats, PackageError> {
        Ok(CacheStats {
            lockfiles: count_files(&self.root.join("locks"))?,
            graphs: count_files(&self.root.join("graphs"))?,
            packages: count_files(&self.root.join("packages"))?,
            indexes: count_files(&self.root.join("indexes"))?,
        })
    }

    fn package_path(&self, name: &str, version: &str) -> Result<PathBuf, PackageError> {
        validate_path_component(name, "package name")?;
        validate_path_component(version, "package version")?;
        Ok(self
            .root
            .join("packages")
            .join(format!("{name}-{version}.json")))
    }

    fn load_record<T: DeserializeOwned>(
        &self,
        path: &Path,
        key: ContentHash,
    ) -> Result<Option<T>, PackageError> {
        let bytes = match std::fs::read(path) {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
            Err(source) => {
                return Err(PackageError::Io {
                    path: path.display().to_string(),
                    source,
                })
            }
        };
        let record: CacheRecord<T> = serde_json::from_slice(&bytes).map_err(|error| {
            PackageError::Cache(format!("corrupt cache record {}: {error}", path.display()))
        })?;
        if record.schema != CACHE_SCHEMA {
            return Err(PackageError::Cache(format!(
                "cache record {} has schema {}, expected {CACHE_SCHEMA}",
                path.display(),
                record.schema
            )));
        }
        if record.key != key.to_hex() {
            return Err(PackageError::Cache(format!(
                "cache record {} has key {}, expected {key}",
                path.display(),
                record.key
            )));
        }
        Ok(Some(record.value))
    }

    fn store_record<T: Serialize>(
        &self,
        path: &Path,
        key: ContentHash,
        value: &T,
    ) -> Result<PathBuf, PackageError> {
        let record = CacheRecord {
            schema: CACHE_SCHEMA,
            key: key.to_hex(),
            value,
        };
        let bytes = serde_json::to_vec_pretty(&record)
            .map_err(|error| PackageError::Cache(error.to_string()))?;
        write_atomic(path, &bytes)?;
        Ok(path.to_path_buf())
    }
}

/// Which declared artifacts a vendor bundle should download. Source-like
/// artifacts (source/interface/metadata/smi) are always kept when
/// `source_only` is set; otherwise a host/optimization filter narrows the
/// binary/object set.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct VendorArtifactPolicy {
    pub source_only: bool,
    pub target: Option<String>,
    pub optimization: Option<String>,
}

impl VendorArtifactPolicy {
    pub fn includes(&self, artifact: &RegistryArtifact) -> bool {
        if self.source_only {
            return artifact_is_source_like(&artifact.kind);
        }
        if artifact_is_source_like(&artifact.kind) {
            return true;
        }
        if let Some(target) = &self.target {
            let target_matches = artifact.target == *target
                || artifact.target == "native"
                || artifact.target == "host";
            if !target_matches {
                return false;
            }
        }
        if let Some(optimization) = &self.optimization {
            if !optimization.is_empty()
                && artifact.optimization != *optimization
                && artifact.optimization != "default"
            {
                return false;
            }
        }
        true
    }
}

fn artifact_is_source_like(kind: &str) -> bool {
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "source" | "interface" | "metadata" | "smi"
    )
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct VendorReport {
    pub schema: u32,
    pub packages: usize,
    pub signed_packages: usize,
    #[serde(default)]
    pub source_files: usize,
    #[serde(default)]
    pub artifacts: usize,
    pub lockfile_hash: ContentHash,
}

#[derive(Debug, Clone)]
pub struct VendorBundle {
    pub directory: PathBuf,
    pub index: RegistryIndex,
    pub lockfile: Lockfile,
    pub report: VendorReport,
}

impl VendorBundle {
    pub fn load(path: impl AsRef<Path>, require_signatures: bool) -> Result<Self, PackageError> {
        let directory = path.as_ref().to_path_buf();
        let index_path = directory.join("index.toml");
        let lock_path = directory.join("saqima.lock");
        let report_path = directory.join("vendor.json");
        let index = RegistryIndex::parse(&read_text(&index_path)?)?;
        let lockfile = Lockfile::parse(&read_text(&lock_path)?)?;
        let report: VendorReport = serde_json::from_str(&read_text(&report_path)?)
            .map_err(|error| PackageError::Cache(format!("invalid vendor.json: {error}")))?;
        if report.schema != VENDOR_SCHEMA {
            return Err(PackageError::Cache(format!(
                "vendor bundle schema {}, expected {VENDOR_SCHEMA}",
                report.schema
            )));
        }
        if report.packages != lockfile.packages.len() {
            return Err(PackageError::Cache(format!(
                "vendor report claims {} packages, lockfile has {}",
                report.packages,
                lockfile.packages.len()
            )));
        }
        let lock_hash = lockfile_hash(&lockfile)?;
        if report.lockfile_hash != lock_hash {
            return Err(PackageError::Cache(
                "vendor lockfile hash does not match vendor.json".to_string(),
            ));
        }
        verify_vendor_pair(&index, &lockfile, require_signatures)?;
        verify_vendored_sources(&directory, &index)?;
        verify_vendored_artifacts(&directory, &index, &report)?;
        let signed_packages = index.signed_count();
        if report.signed_packages != signed_packages {
            return Err(PackageError::Cache(format!(
                "vendor report claims {} signed packages, index has {signed_packages}",
                report.signed_packages
            )));
        }
        let source_files: usize = index
            .packages
            .iter()
            .map(|package| package.source_files.len())
            .sum();
        if report.source_files != source_files {
            return Err(PackageError::Cache(format!(
                "vendor report claims {} source files, index has {source_files}",
                report.source_files
            )));
        }
        Ok(Self {
            directory,
            index,
            lockfile,
            report,
        })
    }
}

/// Copy the locked (and signed) package metadata into a vendor directory.
pub fn vendor_packages(
    cache: &PackageCache,
    lockfile: &Lockfile,
    registry: &RegistryIndex,
    output: impl AsRef<Path>,
    require_signatures: bool,
) -> Result<VendorReport, PackageError> {
    vendor_packages_inner(
        cache,
        lockfile,
        registry,
        output,
        require_signatures,
        &BTreeMap::new(),
        false,
        &VendorArtifactPolicy::default(),
    )
}

/// Vendor signed metadata plus declared binary/object artifacts. Every selected
/// artifact must be present in `blobs`; bytes are verified before writing.
pub fn vendor_packages_with_blobs(
    cache: &PackageCache,
    lockfile: &Lockfile,
    registry: &RegistryIndex,
    output: impl AsRef<Path>,
    require_signatures: bool,
    blobs: &BTreeMap<ContentHash, Vec<u8>>,
) -> Result<VendorReport, PackageError> {
    vendor_packages_with_blobs_filtered(
        cache,
        lockfile,
        registry,
        output,
        require_signatures,
        blobs,
        &VendorArtifactPolicy::default(),
    )
}

/// Vendor signed metadata plus only the artifacts selected by `policy`.
pub fn vendor_packages_with_blobs_filtered(
    cache: &PackageCache,
    lockfile: &Lockfile,
    registry: &RegistryIndex,
    output: impl AsRef<Path>,
    require_signatures: bool,
    blobs: &BTreeMap<ContentHash, Vec<u8>>,
    policy: &VendorArtifactPolicy,
) -> Result<VendorReport, PackageError> {
    vendor_packages_inner(
        cache,
        lockfile,
        registry,
        output,
        require_signatures,
        blobs,
        true,
        policy,
    )
}

#[allow(clippy::too_many_arguments)]
fn vendor_packages_inner(
    cache: &PackageCache,
    lockfile: &Lockfile,
    registry: &RegistryIndex,
    output: impl AsRef<Path>,
    require_signatures: bool,
    blobs: &BTreeMap<ContentHash, Vec<u8>>,
    require_blobs: bool,
    policy: &VendorArtifactPolicy,
) -> Result<VendorReport, PackageError> {
    lockfile.validate()?;
    registry.validate()?;
    let mut packages = Vec::with_capacity(lockfile.packages.len());
    for locked in &lockfile.packages {
        let package = registry
            .package(&locked.name, &locked.version)
            .ok_or_else(|| {
                PackageError::Invalid(format!(
                    "locked package `{} {}` is missing from the registry index",
                    locked.name, locked.version
                ))
            })?;
        if let (Some(expected), Some(actual)) = (&locked.checksum, &package.checksum) {
            if expected != actual {
                return Err(PackageError::Invalid(format!(
                    "checksum mismatch for `{} {}`: lockfile {expected}, registry {actual}",
                    locked.name, locked.version
                )));
            }
        }
        if let (Some(expected), Some(actual)) = (locked.source_hash, package.source_hash) {
            if expected != actual {
                return Err(PackageError::Invalid(format!(
                    "source hash mismatch for `{} {}`",
                    locked.name, locked.version
                )));
            }
        }
        if require_signatures && locked.publisher_public_key.is_none() {
            return Err(PackageError::Signature(format!(
                "lockfile has no publisher key pin for `{} {}`; regenerate it with signatures enabled",
                locked.name, locked.version
            )));
        }
        package.verify_signature_with_pin(
            require_signatures,
            locked.publisher_public_key.as_deref(),
        )?;
        cache.store_package(package)?;
        packages.push(package.clone());
    }
    packages.sort_by(|a, b| a.name.cmp(&b.name).then(a.version.cmp(&b.version)));
    verify_vendor_pair(
        &RegistryIndex {
            packages: packages.clone(),
        },
        lockfile,
        require_signatures,
    )?;
    let index = RegistryIndex { packages };
    let output = output.as_ref();
    let packages_dir = output.join("packages");
    std::fs::create_dir_all(&packages_dir).map_err(|source| PackageError::Io {
        path: packages_dir.display().to_string(),
        source,
    })?;
    write_atomic(&output.join("index.toml"), index.to_toml()?.as_bytes())?;
    write_atomic(&output.join("saqima.lock"), lockfile.to_toml()?.as_bytes())?;
    let mut source_files = 0;
    let mut artifacts = 0;
    for package in &index.packages {
        validate_path_component(&package.name, "package name")?;
        validate_path_component(&package.version, "package version")?;
        let path = packages_dir.join(format!("{}-{}.json", package.name, package.version));
        let bytes = serde_json::to_vec_pretty(package)
            .map_err(|error| PackageError::Cache(error.to_string()))?;
        write_atomic(&path, &bytes)?;
        source_files += write_package_sources(output, package)?;
        artifacts += write_package_artifacts(output, package, blobs, require_blobs, policy)?;
    }
    let report = VendorReport {
        schema: VENDOR_SCHEMA,
        packages: lockfile.packages.len(),
        signed_packages: index.signed_count(),
        source_files,
        artifacts,
        lockfile_hash: lockfile_hash(lockfile)?,
    };
    let report_bytes = serde_json::to_vec_pretty(&report)
        .map_err(|error| PackageError::Cache(error.to_string()))?;
    write_atomic(&output.join("vendor.json"), &report_bytes)?;
    cache.store_index(&index)?;
    Ok(report)
}

fn write_package_sources(output: &Path, package: &RegistryPackage) -> Result<usize, PackageError> {
    let base = output
        .join("packages")
        .join(format!("{}-{}", package.name, package.version))
        .join("files");
    let mut written = 0;
    for (relative, contents) in &package.source_files {
        crate::resolver::validate_source_path(relative)?;
        write_atomic(&base.join(relative), contents.as_bytes())?;
        written += 1;
    }
    Ok(written)
}

fn verify_vendored_sources(directory: &Path, index: &RegistryIndex) -> Result<(), PackageError> {
    for package in &index.packages {
        let base = directory
            .join("packages")
            .join(format!("{}-{}", package.name, package.version))
            .join("files");
        for (relative, expected) in &package.source_files {
            crate::resolver::validate_source_path(relative)?;
            let path = base.join(relative);
            let actual = std::fs::read_to_string(&path).map_err(|source| PackageError::Io {
                path: path.display().to_string(),
                source,
            })?;
            if &actual != expected {
                return Err(PackageError::Cache(format!(
                    "vendored source file `{}` for `{} {}` does not match the signed metadata",
                    relative, package.name, package.version
                )));
            }
        }
    }
    Ok(())
}

fn write_package_artifacts(
    output: &Path,
    package: &RegistryPackage,
    blobs: &BTreeMap<ContentHash, Vec<u8>>,
    require_blobs: bool,
    policy: &VendorArtifactPolicy,
) -> Result<usize, PackageError> {
    let base = output
        .join("packages")
        .join(format!("{}-{}", package.name, package.version))
        .join("artifacts");
    let mut written = 0;
    for artifact in &package.artifacts {
        if !policy.includes(artifact) {
            continue;
        }
        let Some(bytes) = blobs.get(&artifact.content_hash) else {
            if require_blobs {
                return Err(PackageError::Cache(format!(
                    "missing artifact blob {} for `{} {}`",
                    artifact.content_hash, package.name, package.version
                )));
            }
            continue;
        };
        let actual = ContentHash::new(hash_bytes(bytes));
        if actual != artifact.content_hash {
            return Err(PackageError::Cache(format!(
                "artifact blob {} hashes to {actual}",
                artifact.content_hash
            )));
        }
        write_atomic(&base.join(artifact.content_hash.to_hex()), bytes)?;
        written += 1;
    }
    Ok(written)
}

fn verify_vendored_artifacts(
    directory: &Path,
    index: &RegistryIndex,
    report: &VendorReport,
) -> Result<(), PackageError> {
    let mut found = 0;
    for package in &index.packages {
        let base = directory
            .join("packages")
            .join(format!("{}-{}", package.name, package.version))
            .join("artifacts");
        for artifact in &package.artifacts {
            let path = base.join(artifact.content_hash.to_hex());
            if !path.is_file() {
                continue;
            }
            let bytes = std::fs::read(&path).map_err(|source| PackageError::Io {
                path: path.display().to_string(),
                source,
            })?;
            let actual = ContentHash::new(hash_bytes(&bytes));
            if actual != artifact.content_hash {
                return Err(PackageError::Cache(format!(
                    "vendored artifact {} hashes to {actual}",
                    path.display()
                )));
            }
            found += 1;
        }
    }
    if found != report.artifacts {
        return Err(PackageError::Cache(format!(
            "vendor report claims {} artifacts, found {found}",
            report.artifacts
        )));
    }
    Ok(())
}

fn verify_vendor_pair(
    index: &RegistryIndex,
    lockfile: &Lockfile,
    require_signatures: bool,
) -> Result<(), PackageError> {
    let locked = lockfile
        .packages
        .iter()
        .map(|package| (package.name.as_str(), package.version.as_str()))
        .collect::<BTreeSet<_>>();
    let vendored = index
        .packages
        .iter()
        .map(|package| (package.name.as_str(), package.version.as_str()))
        .collect::<BTreeSet<_>>();
    if locked != vendored {
        return Err(PackageError::Invalid(
            "vendor index and lockfile contain different packages".to_string(),
        ));
    }
    for locked in &lockfile.packages {
        let package = index
            .package(&locked.name, &locked.version)
            .ok_or_else(|| {
                PackageError::Invalid(format!(
                    "locked package `{} {}` is missing from the vendor index",
                    locked.name, locked.version
                ))
            })?;
        if let (Some(expected), Some(actual)) = (&locked.checksum, &package.checksum) {
            if expected != actual {
                return Err(PackageError::Invalid(format!(
                    "vendor checksum mismatch for `{} {}`",
                    locked.name, locked.version
                )));
            }
        }
        // The lockfile's dependency edges must be exactly the edges covered by
        // the signed package metadata.  Otherwise a tampered vendor lockfile
        // can silently change the graph used for incremental invalidation.
        let declared: BTreeSet<&str> = package.dependencies.keys().map(String::as_str).collect();
        let locked_deps: BTreeSet<&str> = locked.dependencies.keys().map(String::as_str).collect();
        if declared != locked_deps {
            return Err(PackageError::Invalid(format!(
                "vendor dependency edges for `{} {}` do not match the signed index",
                locked.name, locked.version
            )));
        }
        for (dependency, requirement) in &package.dependencies {
            let Some(version) = locked.dependencies.get(dependency) else {
                continue;
            };
            let requirement = VersionReq::parse(requirement).map_err(|_| {
                PackageError::Invalid(format!(
                    "vendor index has invalid requirement `{requirement}` for `{dependency}`"
                ))
            })?;
            let version = Version::parse(version).map_err(|_| {
                PackageError::Invalid(format!(
                    "vendor lockfile has invalid version `{version}` for `{dependency}`"
                ))
            })?;
            if !requirement.matches(&version) {
                return Err(PackageError::Invalid(format!(
                    "vendor dependency `{dependency} {version}` does not satisfy `{requirement}`"
                )));
            }
        }
        if require_signatures && locked.publisher_public_key.is_none() {
            return Err(PackageError::Signature(format!(
                "lockfile has no publisher key pin for `{} {}`; regenerate it with signatures enabled",
                locked.name, locked.version
            )));
        }
        package.verify_signature_with_pin(
            require_signatures,
            locked.publisher_public_key.as_deref(),
        )?;
    }
    Ok(())
}

fn lockfile_hash(lockfile: &Lockfile) -> Result<ContentHash, PackageError> {
    Ok(ContentHash::new(
        hash_canonical_json(lockfile).map_err(|error| PackageError::Cache(error.to_string()))?,
    ))
}

fn read_text(path: &Path) -> Result<String, PackageError> {
    std::fs::read_to_string(path).map_err(|source| PackageError::Io {
        path: path.display().to_string(),
        source,
    })
}

fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), PackageError> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|source| PackageError::Io {
            path: parent.display().to_string(),
            source,
        })?;
    }
    let temp = path.with_extension(format!(
        "tmp-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    {
        let mut file = std::fs::File::create(&temp).map_err(|source| PackageError::Io {
            path: temp.display().to_string(),
            source,
        })?;
        file.write_all(bytes).map_err(|source| PackageError::Io {
            path: temp.display().to_string(),
            source,
        })?;
        file.sync_all().map_err(|source| PackageError::Io {
            path: temp.display().to_string(),
            source,
        })?;
    }
    std::fs::rename(&temp, path).map_err(|source| PackageError::Io {
        path: path.display().to_string(),
        source,
    })
}

fn count_files(path: &Path) -> Result<usize, PackageError> {
    let entries = std::fs::read_dir(path).map_err(|source| PackageError::Io {
        path: path.display().to_string(),
        source,
    })?;
    Ok(entries
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.path().is_file())
        .count())
}

fn validate_path_component(value: &str, label: &str) -> Result<(), PackageError> {
    if value.is_empty()
        || value == "."
        || value == ".."
        || value
            .chars()
            .any(|ch| !(ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '+')))
    {
        return Err(PackageError::Invalid(format!(
            "invalid {label} `{value}` for cache path"
        )));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PackageSigner;
    use std::collections::BTreeMap;

    fn manifest() -> Manifest {
        Manifest::parse(
            r#"
            [package]
            name = "root"
            version = "0.1.0"
            [dependencies]
            math = "^1.0"
            "#,
        )
        .unwrap()
    }

    fn signed_registry(signer: &PackageSigner) -> RegistryIndex {
        let mut math = RegistryPackage {
            name: "math".to_string(),
            version: "1.2.0".to_string(),
            source: "registry+https://packages.saqima.dev".to_string(),
            checksum: Some("math-1".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::from([("core".to_string(), "^1.0".to_string())]),
            source_files: BTreeMap::from([(
                "src/math.sqi".to_string(),
                "module math;\npub fn add(a: i32, b: i32) -> i32 { a + b }\n".to_string(),
            )]),
            artifacts: Vec::new(),
            signature: None,
        };
        signer.sign_package(&mut math).unwrap();
        let mut core = RegistryPackage {
            name: "core".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+https://packages.saqima.dev".to_string(),
            checksum: Some("core-1".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::new(),
            source_files: BTreeMap::new(),
            artifacts: Vec::new(),
            signature: None,
        };
        signer.sign_package(&mut core).unwrap();
        RegistryIndex {
            packages: vec![core, math],
        }
    }

    fn signer() -> PackageSigner {
        PackageSigner::from_seed("alice", [9u8; 32]).unwrap()
    }

    #[test]
    fn lockfiles_and_graphs_persist_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let registry = signed_registry(&signer());
        let manifest = manifest();
        let lockfile = crate::resolve_manifest(&manifest, &registry).unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let resolve_key = cache.resolve_key(&manifest, &registry).unwrap();
        assert!(cache.load_lockfile(resolve_key).unwrap().is_none());
        cache.store_lockfile(resolve_key, &lockfile).unwrap();

        let graph = crate::PackageGraph::from_lockfile(&manifest, &lockfile).unwrap();
        let graph_key = cache.graph_key(&manifest, &lockfile).unwrap();
        cache.store_graph(graph_key, &graph).unwrap();

        let reopened = PackageCache::open(dir.path().join("cache")).unwrap();
        assert_eq!(
            reopened.load_lockfile(resolve_key).unwrap(),
            Some(lockfile.clone())
        );
        assert_eq!(reopened.load_graph(graph_key).unwrap(), Some(graph));
        let stats = reopened.stats().unwrap();
        assert_eq!(stats.lockfiles, 1);
        assert_eq!(stats.graphs, 1);
    }

    #[test]
    fn cache_keys_change_with_inputs_and_records_reject_corruption() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path()).unwrap();
        let registry = signed_registry(&signer());
        let manifest = manifest();
        let key = cache.resolve_key(&manifest, &registry).unwrap();
        cache
            .store_lockfile(key, &crate::resolve_manifest(&manifest, &registry).unwrap())
            .unwrap();
        let other_key = cache
            .resolve_key(&manifest, &RegistryIndex::default())
            .unwrap();
        assert_ne!(key, other_key);
        assert!(cache.load_lockfile(other_key).unwrap().is_none());

        let path = dir.path().join("locks").join(format!("{key}.json"));
        std::fs::write(&path, b"{\"schema\":999}").unwrap();
        assert!(cache.load_lockfile(key).is_err());
    }

    #[test]
    fn stores_and_loads_package_metadata() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path()).unwrap();
        let registry = signed_registry(&signer());
        for package in &registry.packages {
            cache.store_package(package).unwrap();
        }
        let reopened = PackageCache::open(dir.path()).unwrap();
        let package = reopened.load_package("math", "1.2.0").unwrap().unwrap();
        assert_eq!(package.checksum.as_deref(), Some("math-1"));
        package.verify_signature(true).unwrap();
        assert!(reopened.load_package("missing", "1.0.0").unwrap().is_none());
        assert!(reopened.load_package("../escape", "1.0.0").is_err());
    }

    #[test]
    fn vendor_writes_and_verifies_binary_artifacts() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let mut registry = signed_registry(&signer());
        let bytes = b"signed object bytes";
        let hash = ContentHash::new(hash_bytes(bytes));
        let math = registry
            .packages
            .iter_mut()
            .find(|package| package.name == "math")
            .unwrap();
        math.artifacts.push(crate::RegistryArtifact {
            kind: "object".to_string(),
            target: "host".to_string(),
            abi: "1.0".to_string(),
            optimization: "release".to_string(),
            content_hash: hash,
        });
        signer().sign_package(math).unwrap();
        let lockfile = crate::resolve_manifest(&manifest(), &registry).unwrap();
        let mut blobs = BTreeMap::new();
        blobs.insert(hash, bytes.to_vec());

        let vendor = dir.path().join("vendor");
        let report =
            vendor_packages_with_blobs(&cache, &lockfile, &registry, &vendor, true, &blobs)
                .unwrap();
        assert_eq!(report.artifacts, 1);
        let artifact = vendor
            .join("packages/math-1.2.0/artifacts")
            .join(hash.to_hex());
        assert_eq!(std::fs::read(&artifact).unwrap(), bytes);
        VendorBundle::load(&vendor, true).unwrap();

        std::fs::write(&artifact, b"tampered").unwrap();
        assert!(VendorBundle::load(&vendor, true).is_err());

        let missing = vendor_packages_with_blobs(
            &cache,
            &lockfile,
            &registry,
            dir.path().join("missing-vendor"),
            true,
            &BTreeMap::new(),
        );
        assert!(missing.is_err());
    }

    #[test]
    fn vendor_policy_filters_artifacts_by_platform_and_kind() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let mut registry = signed_registry(&signer());
        let host_bytes = b"host object";
        let other_bytes = b"other object";
        let interface_bytes = b"interface";
        let host_hash = ContentHash::new(hash_bytes(host_bytes));
        let other_hash = ContentHash::new(hash_bytes(other_bytes));
        let interface_hash = ContentHash::new(hash_bytes(interface_bytes));
        let math = registry
            .packages
            .iter_mut()
            .find(|package| package.name == "math")
            .unwrap();
        math.artifacts.push(crate::RegistryArtifact {
            kind: "object".to_string(),
            target: "host".to_string(),
            abi: "1.0".to_string(),
            optimization: "release".to_string(),
            content_hash: host_hash,
        });
        math.artifacts.push(crate::RegistryArtifact {
            kind: "object".to_string(),
            target: "aarch64-unknown-linux-gnu".to_string(),
            abi: "1.0".to_string(),
            optimization: "release".to_string(),
            content_hash: other_hash,
        });
        math.artifacts.push(crate::RegistryArtifact {
            kind: "interface".to_string(),
            target: "any".to_string(),
            abi: "1.0".to_string(),
            optimization: "default".to_string(),
            content_hash: interface_hash,
        });
        signer().sign_package(math).unwrap();
        let lockfile = crate::resolve_manifest(&manifest(), &registry).unwrap();
        let blobs = BTreeMap::from([
            (host_hash, host_bytes.to_vec()),
            (other_hash, other_bytes.to_vec()),
            (interface_hash, interface_bytes.to_vec()),
        ]);

        let host_output = dir.path().join("host-vendor");
        let host_policy = VendorArtifactPolicy {
            source_only: false,
            target: Some("host".to_string()),
            optimization: None,
        };
        let report = vendor_packages_with_blobs_filtered(
            &cache,
            &lockfile,
            &registry,
            &host_output,
            true,
            &blobs,
            &host_policy,
        )
        .unwrap();
        assert_eq!(report.artifacts, 2);
        let artifacts = host_output.join("packages/math-1.2.0/artifacts");
        assert!(artifacts.join(host_hash.to_hex()).is_file());
        assert!(artifacts.join(interface_hash.to_hex()).is_file());
        assert!(!artifacts.join(other_hash.to_hex()).exists());

        let source_output = dir.path().join("source-vendor");
        let source_policy = VendorArtifactPolicy {
            source_only: true,
            ..VendorArtifactPolicy::default()
        };
        let report = vendor_packages_with_blobs_filtered(
            &cache,
            &lockfile,
            &registry,
            &source_output,
            true,
            &blobs,
            &source_policy,
        )
        .unwrap();
        assert_eq!(report.artifacts, 1);
        let artifacts = source_output.join("packages/math-1.2.0/artifacts");
        assert!(artifacts.join(interface_hash.to_hex()).is_file());
        assert!(!artifacts.join(host_hash.to_hex()).exists());
    }

    #[test]
    fn vendor_bundle_supports_offline_verified_resolution() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let registry = signed_registry(&signer());
        let manifest = manifest();
        let lockfile = crate::resolve_manifest(&manifest, &registry).unwrap();
        let report = vendor_packages(
            &cache,
            &lockfile,
            &registry,
            dir.path().join("vendor"),
            true,
        )
        .unwrap();
        assert_eq!(report.packages, 2);
        assert_eq!(report.signed_packages, 2);
        assert_eq!(report.source_files, 1);
        assert!(dir.path().join("vendor/index.toml").is_file());
        assert!(dir.path().join("vendor/saqima.lock").is_file());
        assert!(dir.path().join("vendor/vendor.json").is_file());
        assert!(cache.stats().unwrap().packages >= 2);

        let bundle = VendorBundle::load(dir.path().join("vendor"), true).unwrap();
        assert_eq!(bundle.lockfile, lockfile);
        assert_eq!(bundle.report.signed_packages, 2);
        let graph = crate::PackageGraph::from_lockfile(&manifest, &bundle.lockfile).unwrap();
        assert_eq!(graph.nodes.len(), 3);
        let source = std::fs::read_to_string(
            dir.path()
                .join("vendor/packages/math-1.2.0/files/src/math.sqi"),
        )
        .unwrap();
        assert!(source.contains("fn add"));
    }

    #[test]
    fn vendor_detects_tampered_source_files_and_rejects_path_traversal() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let registry = signed_registry(&signer());
        let lockfile = crate::resolve_manifest(&manifest(), &registry).unwrap();
        let vendor = dir.path().join("vendor");
        vendor_packages(&cache, &lockfile, &registry, &vendor, true).unwrap();
        let source = vendor.join("packages/math-1.2.0/files/src/math.sqi");
        std::fs::write(&source, "module math; fn evil() -> i32 { 666 }").unwrap();
        assert!(VendorBundle::load(&vendor, true).is_err());

        let mut evil = signed_registry(&signer());
        let math = evil
            .packages
            .iter_mut()
            .find(|package| package.name == "math")
            .unwrap();
        math.source_files
            .insert("../escape.sqi".to_string(), "module evil;".to_string());
        signer().sign_package(math).unwrap();
        let lockfile = crate::resolve_manifest(&manifest(), &evil).unwrap();
        assert!(vendor_packages(
            &cache,
            &lockfile,
            &evil,
            dir.path().join("evil-vendor"),
            true
        )
        .is_err());
    }

    #[test]
    fn vendor_rejects_unsigned_missing_or_tampered_packages() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let manifest = manifest();
        let unsigned = RegistryIndex {
            packages: vec![RegistryPackage {
                name: "math".to_string(),
                version: "1.2.0".to_string(),
                source: "registry+https://packages.saqima.dev".to_string(),
                checksum: Some("math-1".to_string()),
                source_hash: None,
                interface_hash: None,
                dependencies: BTreeMap::new(),
                source_files: BTreeMap::new(),
                artifacts: Vec::new(),
                signature: None,
            }],
        };
        let lockfile = crate::resolve_manifest(&manifest, &unsigned).unwrap();
        assert!(vendor_packages(
            &cache,
            &lockfile,
            &unsigned,
            dir.path().join("unsigned-vendor"),
            true
        )
        .is_err());
        assert!(vendor_packages(
            &cache,
            &lockfile,
            &RegistryIndex::default(),
            dir.path().join("missing-vendor"),
            true
        )
        .is_err());

        let registry = signed_registry(&signer());
        let lockfile = crate::resolve_manifest(&manifest, &registry).unwrap();
        let mut tampered = registry.clone();
        tampered.packages[0].checksum = Some("core-evil".to_string());
        assert!(vendor_packages(
            &cache,
            &lockfile,
            &tampered,
            dir.path().join("tampered-vendor"),
            true
        )
        .is_err());
    }

    #[test]
    fn vendor_rejects_lockfile_dependency_edges_that_disagree_with_the_index() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let registry = signed_registry(&signer());
        let lockfile = crate::resolve_manifest(&manifest(), &registry).unwrap();

        let mut tampered = lockfile.clone();
        tampered.packages[0]
            .dependencies
            .insert("ghost".to_string(), "^1.0.0".to_string());
        assert!(vendor_packages(
            &cache,
            &tampered,
            &registry,
            dir.path().join("extra-edge-vendor"),
            true
        )
        .is_err());

        let mut tampered = lockfile;
        tampered
            .packages
            .iter_mut()
            .find(|package| package.name == "math")
            .unwrap()
            .dependencies
            .clear();
        assert!(vendor_packages(
            &cache,
            &tampered,
            &registry,
            dir.path().join("missing-edge-vendor"),
            true
        )
        .is_err());
    }

    #[test]
    fn vendor_rejects_a_lockfile_publisher_key_swap() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let registry = signed_registry(&signer());
        let lockfile = crate::resolve_manifest(&manifest(), &registry).unwrap();
        let pinned = lockfile
            .packages
            .iter()
            .find(|package| package.name == "math")
            .and_then(|package| package.publisher_public_key.clone())
            .expect("resolver records the signed publisher key");
        assert_eq!(
            pinned,
            registry
                .package("math", "1.2.0")
                .unwrap()
                .signature
                .as_ref()
                .unwrap()
                .public_key
        );

        let mut unpinned = lockfile.clone();
        for package in &mut unpinned.packages {
            package.publisher_public_key = None;
        }
        assert!(vendor_packages(
            &cache,
            &unpinned,
            &registry,
            dir.path().join("unpinned-vendor"),
            true
        )
        .is_err());

        let mut tampered = lockfile;
        tampered
            .packages
            .iter_mut()
            .find(|package| package.name == "math")
            .unwrap()
            .publisher_public_key = Some("00".repeat(32));
        assert!(vendor_packages(
            &cache,
            &tampered,
            &registry,
            dir.path().join("swapped-key-vendor"),
            true
        )
        .is_err());
    }

    #[test]
    fn vendor_bundle_detects_tampered_files() {
        let dir = tempfile::tempdir().unwrap();
        let cache = PackageCache::open(dir.path().join("cache")).unwrap();
        let registry = signed_registry(&signer());
        let lockfile = crate::resolve_manifest(&manifest(), &registry).unwrap();
        let vendor = dir.path().join("vendor");
        vendor_packages(&cache, &lockfile, &registry, &vendor, true).unwrap();

        let index_path = vendor.join("index.toml");
        let text = std::fs::read_to_string(&index_path).unwrap();
        std::fs::write(&index_path, text.replace("math-1", "math-evil")).unwrap();
        assert!(VendorBundle::load(&vendor, true).is_err());
    }
}
