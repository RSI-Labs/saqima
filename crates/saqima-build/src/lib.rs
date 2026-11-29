//! Build actions, complete cache keys and in-flight deduplication.
//!
//! A cache key must include *every* semantically relevant input. A missing
//! input silently returns a wrong artifact, which is the most expensive class
//! of bug in a shared cache. The `ActionKey` type therefore makes the input
//! surface explicit and canonicalizes it before hashing.

mod action_cache;

use std::collections::BTreeMap;

pub use action_cache::{ActionCache, ActionCacheError};
use saqima_common::{
    hash_bytes, hash_canonical_json, ActionRequirements, ContentHash, Hash,
    INTERFACE_FORMAT_VERSION, MODULE_ABI_VERSION, RUNTIME_ABI_VERSION,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ActionKind {
    Parse,
    Check,
    Interface,
    Codegen,
    Link,
    Test,
    Custom(String),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ArtifactKind {
    Source,
    Interface,
    Object,
    Bitcode,
    Binary,
    DebugInfo,
    TestResult,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Priority {
    Background,
    Foreground,
    Interactive,
}

/// Complete, canonical build identity.
/// Serializable payload queued for remote action execution.
///
/// The server treats this as an opaque string; a worker validates the compiler
/// fingerprint and target, then compiles the source and publishes the resulting
/// artifact under the action key.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionSpec {
    pub schema_version: u16,
    pub module: String,
    pub source_name: String,
    pub source: String,
    pub optimization: String,
    pub target: String,
    pub output_kind: String,
    pub compiler_fingerprint: String,
    /// Scheduler admission requirements. These affect placement only, not the
    /// artifact content or action key.
    #[serde(default)]
    pub requirements: ActionRequirements,
}

impl ActionSpec {
    pub fn binary(
        module: impl Into<String>,
        source_name: impl Into<String>,
        source: impl Into<String>,
        optimization: impl Into<String>,
        target: impl Into<String>,
        compiler_fingerprint: impl Into<String>,
    ) -> Self {
        Self {
            schema_version: 2,
            module: module.into(),
            source_name: source_name.into(),
            source: source.into(),
            optimization: optimization.into(),
            target: target.into(),
            output_kind: "binary".to_string(),
            compiler_fingerprint: compiler_fingerprint.into(),
            requirements: ActionRequirements::default(),
        }
    }

    pub fn with_requirements(mut self, requirements: ActionRequirements) -> Self {
        self.requirements = requirements;
        self
    }

    pub fn encode(&self) -> String {
        serde_json::to_string(self).expect("action spec must serialize")
    }

    pub fn decode(payload: &str) -> Result<Self, serde_json::Error> {
        serde_json::from_str(payload)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionKey {
    pub schema_version: u16,
    pub action: ActionKind,
    pub module: String,
    pub source_hash: String,
    pub compiler_fingerprint: String,
    pub target_triple: String,
    pub cpu_features: Vec<String>,
    pub sdk: Option<String>,
    pub deployment_target: Option<String>,
    pub optimization: String,
    pub codegen_flags: Vec<String>,
    pub feature_flags: Vec<String>,
    pub env_hash: String,
    pub abi_version: u32,
    pub interface_format_version: u32,
    pub runtime_abi_version: u32,
    /// Sorted interface hashes of dependencies. These affect type checking and
    /// interface-level invalidation.
    pub dependency_interface_hashes: Vec<String>,
    /// Sorted implementation hashes of dependencies. These affect code
    /// generation (generics, inline bodies, LTO).
    pub dependency_implementation_hashes: Vec<String>,
}

impl ActionKey {
    pub fn v0(action: ActionKind, module: impl Into<String>) -> Self {
        Self {
            schema_version: 1,
            action,
            module: module.into(),
            source_hash: String::new(),
            compiler_fingerprint: String::new(),
            target_triple: String::new(),
            cpu_features: Vec::new(),
            sdk: None,
            deployment_target: None,
            optimization: "debug".to_string(),
            codegen_flags: Vec::new(),
            feature_flags: Vec::new(),
            env_hash: String::new(),
            abi_version: MODULE_ABI_VERSION,
            interface_format_version: INTERFACE_FORMAT_VERSION,
            runtime_abi_version: RUNTIME_ABI_VERSION,
            dependency_interface_hashes: Vec::new(),
            dependency_implementation_hashes: Vec::new(),
        }
    }

    pub fn canonicalized(&self) -> Self {
        let mut key = self.clone();
        key.cpu_features.sort();
        key.cpu_features.dedup();
        key.codegen_flags.sort();
        key.codegen_flags.dedup();
        key.feature_flags.sort();
        key.feature_flags.dedup();
        key.dependency_interface_hashes.sort();
        key.dependency_interface_hashes.dedup();
        key.dependency_implementation_hashes.sort();
        key.dependency_implementation_hashes.dedup();
        key
    }

    pub fn digest(&self) -> Hash {
        hash_canonical_json(&self.canonicalized()).expect("action key must serialize")
    }

    pub fn content_hash(&self) -> ContentHash {
        ContentHash::new(self.digest())
    }
}

#[derive(Debug, Clone)]
pub struct ActionKeyBuilder {
    key: ActionKey,
}

impl ActionKeyBuilder {
    pub fn new(action: ActionKind, module: impl Into<String>) -> Self {
        Self {
            key: ActionKey::v0(action, module),
        }
    }

    pub fn source_hash(mut self, hash: impl ToString) -> Self {
        self.key.source_hash = hash.to_string();
        self
    }

    pub fn compiler_fingerprint(mut self, fingerprint: impl Into<String>) -> Self {
        self.key.compiler_fingerprint = fingerprint.into();
        self
    }

    pub fn target(mut self, triple: impl Into<String>) -> Self {
        self.key.target_triple = triple.into();
        self
    }

    pub fn optimization(mut self, profile: impl Into<String>) -> Self {
        self.key.optimization = profile.into();
        self
    }

    pub fn sdk(mut self, sdk: impl Into<String>) -> Self {
        self.key.sdk = Some(sdk.into());
        self
    }

    pub fn deployment_target(mut self, target: impl Into<String>) -> Self {
        self.key.deployment_target = Some(target.into());
        self
    }

    pub fn cpu_feature(mut self, feature: impl Into<String>) -> Self {
        self.key.cpu_features.push(feature.into());
        self
    }

    pub fn codegen_flag(mut self, flag: impl Into<String>) -> Self {
        self.key.codegen_flags.push(flag.into());
        self
    }

    pub fn feature_flag(mut self, flag: impl Into<String>) -> Self {
        self.key.feature_flags.push(flag.into());
        self
    }

    pub fn dependency_interface(mut self, hash: impl ToString) -> Self {
        self.key.dependency_interface_hashes.push(hash.to_string());
        self
    }

    pub fn dependency_implementation(mut self, hash: impl ToString) -> Self {
        self.key
            .dependency_implementation_hashes
            .push(hash.to_string());
        self
    }

    pub fn env(mut self, env: &[(&str, &str)]) -> Self {
        self.key.env_hash = hash_environment(env).to_hex();
        self
    }

    pub fn build(self) -> ActionKey {
        self.key
    }
}

/// Hash an allow-listed environment. Callers must never pass the entire
/// process environment: it is nondeterministic and leaks secrets into keys.
pub fn hash_environment(env: &[(&str, &str)]) -> ContentHash {
    let mut pairs: Vec<(String, String)> = env
        .iter()
        .map(|(key, value)| ((*key).to_string(), (*value).to_string()))
        .collect();
    pairs.sort();
    let mut bytes = Vec::new();
    for (key, value) in pairs {
        bytes.extend_from_slice(key.as_bytes());
        bytes.push(b'=');
        bytes.extend_from_slice(value.as_bytes());
        bytes.push(b'\0');
    }
    ContentHash::new(hash_bytes(&bytes))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionInput {
    pub name: String,
    pub content_hash: ContentHash,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionOutput {
    pub name: String,
    pub kind: ArtifactKind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BuildAction {
    pub key: ActionKey,
    pub inputs: Vec<ActionInput>,
    pub outputs: Vec<ActionOutput>,
    pub priority: Priority,
    pub timeout_ms: u64,
}

impl BuildAction {
    pub fn new(key: ActionKey) -> Self {
        Self {
            key,
            inputs: Vec::new(),
            outputs: Vec::new(),
            priority: Priority::Foreground,
            timeout_ms: 300_000,
        }
    }

    pub fn with_input(mut self, name: impl Into<String>, hash: ContentHash) -> Self {
        self.inputs.push(ActionInput {
            name: name.into(),
            content_hash: hash,
        });
        self
    }

    pub fn with_output(mut self, name: impl Into<String>, kind: ArtifactKind) -> Self {
        self.outputs.push(ActionOutput {
            name: name.into(),
            kind,
        });
        self
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubmitOutcome {
    New,
    Deduplicated,
}

#[derive(Debug, Clone, Default)]
pub struct BuildQueue {
    actions: BTreeMap<Hash, BuildAction>,
    waiters: BTreeMap<Hash, u32>,
}

impl BuildQueue {
    pub fn new() -> Self {
        Self::default()
    }

    /// Submit an action. Identical action keys are single-flighted: the first
    /// caller creates the build, every later caller becomes a waiter.
    pub fn submit(&mut self, action: BuildAction) -> SubmitOutcome {
        let digest = action.key.digest();
        match self.actions.entry(digest) {
            std::collections::btree_map::Entry::Occupied(_) => {
                *self.waiters.entry(digest).or_insert(1) += 1;
                SubmitOutcome::Deduplicated
            }
            std::collections::btree_map::Entry::Vacant(entry) => {
                entry.insert(action);
                self.waiters.insert(digest, 1);
                SubmitOutcome::New
            }
        }
    }

    pub fn waiters(&self, key: &ActionKey) -> u32 {
        self.waiters.get(&key.digest()).copied().unwrap_or(0)
    }

    pub fn pending_len(&self) -> usize {
        self.actions.len()
    }

    pub fn complete(&mut self, key: &ActionKey) -> Option<BuildAction> {
        let digest = key.digest();
        self.waiters.remove(&digest);
        self.actions.remove(&digest)
    }

    pub fn pending(&self) -> impl Iterator<Item = (&Hash, &BuildAction)> {
        self.actions.iter()
    }
}

#[derive(Debug, Error)]
pub enum BuildError {
    #[error("cache key is missing required input `{0}`")]
    MissingInput(String),
    #[error("cache key contains a non-canonical value for `{0}`")]
    NonCanonical(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base_key() -> ActionKey {
        ActionKeyBuilder::new(ActionKind::Codegen, "demo.main")
            .source_hash("source-1")
            .compiler_fingerprint("saqc 0.1.0")
            .target("aarch64-apple-darwin")
            .optimization("release")
            .cpu_feature("neon")
            .codegen_flag("-Cpanic=abort")
            .feature_flag("std")
            .dependency_interface("iface-a")
            .dependency_implementation("impl-a")
            .env(&[("SOURCE_DATE_EPOCH", "0")])
            .build()
    }

    #[test]
    fn action_spec_roundtrips_scheduler_requirements() {
        let requirements = ActionRequirements::default()
            .with_capability("arm64")
            .with_cpus(4)
            .with_memory_mb(4096)
            .with_sandbox(true);
        let spec = ActionSpec::binary(
            "demo",
            "demo.sqi",
            "module demo; fn main() -> i32 { 0 }",
            "release",
            "aarch64-apple-darwin",
            "saqc 0.1.0",
        )
        .with_requirements(requirements.clone());
        assert_eq!(spec.schema_version, 2);
        let decoded = ActionSpec::decode(&spec.encode()).unwrap();
        assert_eq!(decoded, spec);
        assert_eq!(decoded.requirements, requirements);

        let legacy = r#"{"schema_version":1,"module":"demo","source_name":"demo.sqi","source":"module demo;","optimization":"debug","target":"host","output_kind":"binary","compiler_fingerprint":"saqc"}"#;
        let decoded = ActionSpec::decode(legacy).unwrap();
        assert!(decoded.requirements.is_empty());
    }

    #[test]
    fn identical_inputs_produce_identical_digests() {
        assert_eq!(base_key().digest(), base_key().digest());
    }

    #[test]
    fn every_semantic_input_changes_the_digest() {
        let base = base_key();

        let mut variants = Vec::new();

        let mut changed = base.clone();
        changed.source_hash = "source-2".to_string();
        variants.push(changed);

        let mut changed = base.clone();
        changed.compiler_fingerprint = "saqc 0.1.1".to_string();
        variants.push(changed);

        let mut changed = base.clone();
        changed.target_triple = "x86_64-apple-darwin".to_string();
        variants.push(changed);

        let mut changed = base.clone();
        changed.optimization = "debug".to_string();
        variants.push(changed);

        let mut changed = base.clone();
        changed.cpu_features.push("sve".to_string());
        variants.push(changed);

        let mut changed = base.clone();
        changed.codegen_flags.push("-Cdebuginfo=2".to_string());
        variants.push(changed);

        let mut changed = base.clone();
        changed.feature_flags.push("experimental".to_string());
        variants.push(changed);

        let mut changed = base.clone();
        changed.env_hash = hash_environment(&[("SOURCE_DATE_EPOCH", "1")]).to_hex();
        variants.push(changed);

        let mut changed = base.clone();
        changed
            .dependency_interface_hashes
            .push("iface-b".to_string());
        variants.push(changed);

        let mut changed = base.clone();
        changed.abi_version += 1;
        variants.push(changed);

        for variant in variants {
            assert_ne!(base.digest(), variant.digest());
        }
    }

    #[test]
    fn dependency_and_flag_order_is_irrelevant() {
        let a = ActionKeyBuilder::new(ActionKind::Check, "demo")
            .dependency_interface("b")
            .dependency_interface("a")
            .feature_flag("z")
            .feature_flag("a")
            .build();
        let b = ActionKeyBuilder::new(ActionKind::Check, "demo")
            .dependency_interface("a")
            .dependency_interface("b")
            .feature_flag("a")
            .feature_flag("z")
            .build();
        assert_eq!(a.digest(), b.digest());
    }

    #[test]
    fn queue_single_flights_identical_actions() {
        let mut queue = BuildQueue::new();
        let action = BuildAction::new(base_key());
        assert_eq!(queue.submit(action.clone()), SubmitOutcome::New);
        assert_eq!(queue.submit(action.clone()), SubmitOutcome::Deduplicated);
        assert_eq!(queue.waiters(&base_key()), 2);
        assert_eq!(queue.pending_len(), 1);
        assert!(queue.complete(&base_key()).is_some());
        assert_eq!(queue.pending_len(), 0);
    }

    #[test]
    fn different_actions_are_not_deduplicated() {
        let mut queue = BuildQueue::new();
        let first = BuildAction::new(base_key());
        let mut changed = base_key();
        changed.optimization = "debug".to_string();
        let second = BuildAction::new(changed);
        assert_eq!(queue.submit(first), SubmitOutcome::New);
        assert_eq!(queue.submit(second), SubmitOutcome::New);
        assert_eq!(queue.pending_len(), 2);
    }

    #[test]
    fn environment_allowlist_is_order_independent() {
        let a = hash_environment(&[("A", "1"), ("B", "2")]);
        let b = hash_environment(&[("B", "2"), ("A", "1")]);
        assert_eq!(a, b);
    }
}
