//! Persisted ThinLTO index and distributed bitcode link path.
//!
//! The LLVM backend stores ThinLTO summaries inside cached bitcode objects.
//! This module persists an index over those objects (module identity, object
//! digest, interface identity, exports and dependencies) and can link the
//! index from objects fetched by digest. The index is a plain canonical JSON
//! artifact; it does not duplicate LLVM bitcode bytes.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use saqima_codegen_llvm::{link_object_files, CodegenError, CodegenOptions};
use saqima_common::{hash_canonical_json, ContentHash};
use serde::{Deserialize, Serialize};

use crate::ProjectError;

pub const THIN_LTO_INDEX_SCHEMA: u32 = 1;

fn zero_hash() -> ContentHash {
    ContentHash::ZERO
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinLtoModule {
    pub module: String,
    /// Content digest used by the CAS/distributed importer.
    pub object_hash: ContentHash,
    /// Local project-object-cache key (usually differs from the content digest).
    #[serde(default = "zero_hash")]
    pub cache_key: ContentHash,
    pub interface_hash: ContentHash,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub exports: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ThinLtoIndex {
    pub schema_version: u32,
    pub target: String,
    pub optimization: String,
    pub compiler_fingerprint: String,
    pub compiler_version: String,
    pub modules: Vec<ThinLtoModule>,
    pub digest: ContentHash,
}

#[derive(Serialize)]
struct IndexBody<'a> {
    schema_version: u32,
    target: &'a str,
    optimization: &'a str,
    compiler_fingerprint: &'a str,
    compiler_version: &'a str,
    modules: &'a [ThinLtoModule],
}

impl ThinLtoIndex {
    pub fn new(
        mut modules: Vec<ThinLtoModule>,
        options: &CodegenOptions,
        compiler_fingerprint: impl Into<String>,
    ) -> Result<Self, ProjectError> {
        modules.sort_by(|a, b| a.module.cmp(&b.module));
        let mut index = Self {
            schema_version: THIN_LTO_INDEX_SCHEMA,
            target: options.target.clone(),
            optimization: options.opt_level.as_str().to_string(),
            compiler_fingerprint: compiler_fingerprint.into(),
            compiler_version: env!("CARGO_PKG_VERSION").to_string(),
            modules,
            digest: ContentHash::ZERO,
        };
        index.digest = index.compute_digest()?;
        index.validate()?;
        Ok(index)
    }

    pub fn compute_digest(&self) -> Result<ContentHash, ProjectError> {
        Ok(ContentHash::new(
            hash_canonical_json(&IndexBody {
                schema_version: self.schema_version,
                target: &self.target,
                optimization: &self.optimization,
                compiler_fingerprint: &self.compiler_fingerprint,
                compiler_version: &self.compiler_version,
                modules: &self.modules,
            })
            .map_err(|error| ProjectError::ThinLto(format!("index JSON: {error}")))?,
        ))
    }

    pub fn validate(&self) -> Result<(), ProjectError> {
        if self.schema_version != THIN_LTO_INDEX_SCHEMA {
            return Err(ProjectError::ThinLto(format!(
                "unsupported ThinLTO index schema {}",
                self.schema_version
            )));
        }
        if self.modules.is_empty() {
            return Err(ProjectError::ThinLto(
                "ThinLTO index contains no modules".to_string(),
            ));
        }
        let mut seen = BTreeSet::new();
        let mut previous = None;
        for module in &self.modules {
            if !seen.insert(module.module.clone()) {
                return Err(ProjectError::ThinLto(format!(
                    "duplicate module `{}` in ThinLTO index",
                    module.module
                )));
            }
            if previous.is_some_and(|name: &str| name > module.module.as_str()) {
                return Err(ProjectError::ThinLto(
                    "ThinLTO index modules are not sorted".to_string(),
                ));
            }
            previous = Some(module.module.as_str());
            if module.object_hash == ContentHash::ZERO {
                return Err(ProjectError::ThinLto(format!(
                    "module `{}` has a zero object hash",
                    module.module
                )));
            }
        }
        let digest = self.compute_digest()?;
        if digest != self.digest {
            return Err(ProjectError::ThinLto(format!(
                "ThinLTO index digest {} does not match {}",
                self.digest, digest
            )));
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String, ProjectError> {
        serde_json::to_string_pretty(self)
            .map_err(|error| ProjectError::ThinLto(format!("index encode: {error}")))
    }

    pub fn decode_json(value: &str) -> Result<Self, ProjectError> {
        let index: Self = serde_json::from_str(value)
            .map_err(|error| ProjectError::ThinLto(format!("index decode: {error}")))?;
        index.validate()?;
        Ok(index)
    }

    pub fn store(&self, path: &Path) -> Result<PathBuf, ProjectError> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent).map_err(|source| ProjectError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let temp = path.with_extension(format!("tmp-{}", std::process::id()));
        std::fs::write(&temp, self.to_json()?).map_err(|source| ProjectError::Io {
            path: temp.clone(),
            source,
        })?;
        std::fs::rename(&temp, path).map_err(|source| ProjectError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Ok(path.to_path_buf())
    }

    pub fn load(path: &Path) -> Result<Self, ProjectError> {
        let text = std::fs::read_to_string(path).map_err(|source| ProjectError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::decode_json(&text)
    }

    pub fn object_hashes(&self) -> BTreeSet<ContentHash> {
        self.modules
            .iter()
            .map(|module| module.object_hash)
            .collect()
    }

    /// Verify that `bytes` are exactly the bitcode object recorded for
    /// `module`. Distributed importers and uploaders must call this before
    /// trusting or writing the object.
    pub fn verify_object_bytes(
        &self,
        module: &ThinLtoModule,
        bytes: &[u8],
    ) -> Result<(), ProjectError> {
        let actual = ContentHash::new(saqima_common::hash_bytes(bytes));
        if actual != module.object_hash {
            return Err(ProjectError::ThinLto(format!(
                "ThinLTO object digest mismatch for module `{}`: index {}, bytes {}",
                module.module, module.object_hash, actual
            )));
        }
        Ok(())
    }

    /// Look up the index entry for a module name.
    pub fn module(&self, name: &str) -> Option<&ThinLtoModule> {
        self.modules.iter().find(|module| module.module == name)
    }

    /// Link this index using object paths keyed by content digest.
    ///
    /// Every object must be present. The compiler fingerprint, target and
    /// optimization are checked before invoking clang, so a distributed index
    /// cannot silently mix incompatible artifacts.
    pub fn link_with_objects(
        &self,
        objects: &BTreeMap<ContentHash, PathBuf>,
        output: &Path,
        options: &CodegenOptions,
        compiler_fingerprint: &str,
    ) -> Result<(), ProjectError> {
        self.validate()?;
        if !options.thin_lto {
            return Err(ProjectError::ThinLto(
                "ThinLTO link requires CodegenOptions.thin_lto".to_string(),
            ));
        }
        if self.target != options.target {
            return Err(ProjectError::ThinLto(format!(
                "index target `{}` does not match link target `{}`",
                self.target, options.target
            )));
        }
        if self.optimization != options.opt_level.as_str() {
            return Err(ProjectError::ThinLto(format!(
                "index optimization `{}` does not match link optimization `{}`",
                self.optimization,
                options.opt_level.as_str()
            )));
        }
        if self.compiler_fingerprint != compiler_fingerprint {
            return Err(ProjectError::ThinLto(format!(
                "index compiler `{}` does not match `{compiler_fingerprint}`",
                self.compiler_fingerprint
            )));
        }
        let mut inputs = Vec::with_capacity(self.modules.len());
        for module in &self.modules {
            let path = objects.get(&module.object_hash).ok_or_else(|| {
                ProjectError::ThinLto(format!(
                    "missing ThinLTO object {} for module `{}`",
                    module.object_hash, module.module
                ))
            })?;
            if !path.is_file() {
                return Err(ProjectError::ThinLto(format!(
                    "ThinLTO object {} for module `{}` is missing at {}",
                    module.object_hash,
                    module.module,
                    path.display()
                )));
            }
            inputs.push(path.clone());
        }
        link_object_files(&inputs, output, options)
            .map_err(|error| ProjectError::ThinLto(error.to_string()))
    }
}

impl From<CodegenError> for ProjectError {
    fn from(error: CodegenError) -> Self {
        ProjectError::ThinLto(error.to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saqima_codegen_llvm::OptLevel;

    fn options() -> CodegenOptions {
        CodegenOptions {
            opt_level: OptLevel::O2,
            thin_lto: true,
            target: "host".to_string(),
            ..CodegenOptions::default()
        }
    }

    fn module(name: &str, hash: u8) -> ThinLtoModule {
        ThinLtoModule {
            module: name.to_string(),
            object_hash: ContentHash::new([hash; 32]),
            cache_key: ContentHash::new([hash + 2; 32]),
            interface_hash: ContentHash::new([hash + 1; 32]),
            exports: vec![format!("{name}_export")],
            dependencies: Vec::new(),
        }
    }

    #[test]
    fn index_roundtrip_detects_tampering_and_duplicates() {
        let index = ThinLtoIndex::new(
            vec![module("app", 3), module("lib", 1)],
            &options(),
            "saqc test",
        )
        .unwrap();
        assert_eq!(index.modules[0].module, "app");
        let encoded = index.to_json().unwrap();
        assert_eq!(ThinLtoIndex::decode_json(&encoded).unwrap(), index);

        let mut duplicate = index.clone();
        duplicate.modules.push(module("lib", 7));
        assert!(duplicate.validate().is_err());

        let mut tampered = index;
        tampered.modules[0].object_hash = ContentHash::new([9; 32]);
        assert!(tampered.validate().is_err());
    }

    #[test]
    fn persisted_index_roundtrips_and_rejects_corruption() {
        let index = ThinLtoIndex::new(vec![module("app", 5)], &options(), "saqc test").unwrap();
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("thinlto/index.json");
        index.store(&path).unwrap();
        assert_eq!(ThinLtoIndex::load(&path).unwrap(), index);

        let mut corrupt: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        corrupt["digest"] = serde_json::json!(ContentHash::new([9; 32]));
        std::fs::write(&path, serde_json::to_vec_pretty(&corrupt).unwrap()).unwrap();
        assert!(ThinLtoIndex::load(&path).is_err());

        std::fs::write(&path, "{\"schema_version\":1}").unwrap();
        assert!(ThinLtoIndex::load(&path).is_err());

        let mut schema =
            ThinLtoIndex::new(vec![module("app", 6)], &options(), "saqc test").unwrap();
        schema.schema_version += 1;
        let encoded = serde_json::to_string_pretty(&schema).unwrap();
        assert!(ThinLtoIndex::decode_json(&encoded).is_err());
    }

    #[test]
    fn distributed_object_import_requires_the_recorded_digest() {
        let index = ThinLtoIndex::new(vec![module("app", 1)], &options(), "saqc test").unwrap();
        let module = index.module("app").unwrap();
        let bytes = b"not the recorded object";
        assert!(index.verify_object_bytes(module, bytes).is_err());
        assert!(index.module("missing").is_none());

        let object = b"bitcode";
        let mut matching = module.clone();
        matching.object_hash = ContentHash::new(saqima_common::hash_bytes(object));
        index.verify_object_bytes(&matching, object).unwrap();
    }

    #[test]
    fn link_rejects_mismatched_compiler_target_and_missing_objects() {
        let index = ThinLtoIndex::new(vec![module("app", 1)], &options(), "saqc old").unwrap();
        let objects = BTreeMap::new();
        let dir = tempfile::tempdir().unwrap();
        let output = dir.path().join("app");
        assert!(index
            .link_with_objects(&objects, &output, &options(), "saqc old")
            .is_err());
        assert!(index
            .link_with_objects(&objects, &output, &options(), "saqc new")
            .is_err());
        let mut wrong = options();
        wrong.target = "other".to_string();
        assert!(index
            .link_with_objects(&objects, &output, &wrong, "saqc old")
            .is_err());
    }
}
