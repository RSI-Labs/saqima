//! Client-side access to the Saqima Global Manager.
//!
//! The client is deliberately split into a trait (`GlobalManager`) and an HTTP
//! implementation. The trait is what the CLI and tests use; it also makes it
//! possible to run the same logic against an in-process manager later.

use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use saqima_cas::{CasError, ContentAddressedStore};
use saqima_common::{
    hash_bytes, ActionPriority, ActionRequirements, ClientInventory, ContentHash, InventoryModule,
    InventoryPackage, WorkerPressure, WorkerResources,
};
use saqima_db::{
    ActionRecord, ArtifactRecord, ArtifactVariantRecord, ClaimReport, ClientKind,
    ClientModuleRecord, ClientPackageRecord, ModuleReference, PackageReference,
};
use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ClientError {
    #[error("HTTP status {status}: {body}")]
    Status { status: u16, body: String },
    #[error("transport error: {0}")]
    Transport(String),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("cache error: {0}")]
    Cache(#[from] CasError),
    #[error("remote action failed: {0}")]
    RemoteFailed(String),
    #[error("timed out waiting for remote action `{0}`")]
    Timeout(String),
    #[error("remote action `{0}` finished without an artifact")]
    RemoteArtifactMissing(String),
    #[error("artifact digest mismatch: expected {expected}, computed {actual}")]
    DigestMismatch { expected: String, actual: String },
}

impl From<ureq::Error> for ClientError {
    fn from(error: ureq::Error) -> Self {
        match error {
            ureq::Error::Status(status, response) => Self::Status {
                status,
                body: response.into_string().unwrap_or_default(),
            },
            ureq::Error::Transport(transport) => Self::Transport(transport.to_string()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientConfig {
    pub server_url: String,
    pub kind: ClientKind,
    pub root_path: PathBuf,
    pub endpoint: Option<String>,
    pub same_host: bool,
    pub outbound_only: bool,
    pub sandbox: String,
    pub mounted_paths: Vec<saqima_db::ClientPathMapping>,
}

impl ClientConfig {
    pub fn new(server_url: impl Into<String>, root_path: impl Into<PathBuf>) -> Self {
        Self {
            server_url: server_url.into(),
            kind: ClientKind::Native,
            root_path: root_path.into(),
            endpoint: None,
            same_host: true,
            outbound_only: false,
            sandbox: "none".to_string(),
            mounted_paths: Vec::new(),
        }
    }

    pub fn with_kind(mut self, kind: ClientKind) -> Self {
        self.kind = kind;
        self.same_host = kind != ClientKind::Remote;
        self
    }

    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }

    pub fn with_same_host(mut self, same_host: bool) -> Self {
        self.same_host = same_host;
        self
    }

    pub fn with_outbound_only(mut self, outbound_only: bool) -> Self {
        self.outbound_only = outbound_only;
        self
    }

    pub fn with_sandbox(mut self, sandbox: impl Into<String>) -> Self {
        self.sandbox = sandbox.into();
        self
    }

    pub fn with_mount(
        mut self,
        host_path: impl Into<String>,
        client_path: impl Into<String>,
    ) -> Self {
        self.mounted_paths.push(saqima_db::ClientPathMapping {
            host_path: host_path.into(),
            client_path: client_path.into(),
        });
        self
    }
}

/// Scan a repository into the payload served by `/v1/inventory`.
///
/// Module hashes include the repo-relative filename and source bytes, matching
/// the manager's native scan. Package dependencies come from `saqima.lock`
/// when present; the manifest build section supplies target/optimization.
pub fn scan_inventory(
    root: impl AsRef<Path>,
    generated_at: i64,
    default_target: &str,
    default_optimization: &str,
    compiler_version: &str,
    abi_version: u32,
) -> Result<ClientInventory, ClientError> {
    let root = root.as_ref();
    if !root.is_dir() {
        return Err(ClientError::Transport(format!(
            "inventory root `{}` is not a directory",
            root.display()
        )));
    }
    let manifest = match std::fs::read_to_string(root.join("saqima.toml")) {
        Ok(text) => Some(
            saqima_package::Manifest::parse(&text)
                .map_err(|error| ClientError::Transport(format!("invalid saqima.toml: {error}")))?,
        ),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => None,
        Err(error) => return Err(ClientError::Io(error)),
    };
    let target = manifest
        .as_ref()
        .map(|manifest| manifest.build.target.trim())
        .filter(|target| !target.is_empty() && *target != "native")
        .unwrap_or(default_target)
        .to_string();
    let optimization = manifest
        .as_ref()
        .map(|manifest| manifest.build.optimization.trim())
        .filter(|optimization| !optimization.is_empty())
        .unwrap_or(default_optimization)
        .to_string();

    fn ignored_directory(name: &str) -> bool {
        matches!(
            name,
            ".git" | ".hg" | ".svn" | ".saqima" | "target" | "node_modules"
        )
    }

    fn walk(
        root: &Path,
        directory: &Path,
        depth: usize,
        found: &mut std::collections::BTreeMap<String, String>,
    ) -> Result<bool, ClientError> {
        if depth > 64 || found.len() > 10_000 {
            return Ok(false);
        }
        let entries = match std::fs::read_dir(directory) {
            Ok(entries) => entries,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            Err(error) => return Err(ClientError::Io(error)),
        };
        for entry in entries {
            let entry = entry.map_err(ClientError::Io)?;
            let path = entry.path();
            if path.is_dir() {
                if !ignored_directory(
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default(),
                ) && !walk(root, &path, depth + 1, found)?
                {
                    return Ok(false);
                }
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("sqi") {
                let bytes = match std::fs::read(&path) {
                    Ok(bytes) => bytes,
                    Err(error) if error.kind() == std::io::ErrorKind::NotFound => continue,
                    Err(error) => return Err(ClientError::Io(error)),
                };
                let text = String::from_utf8_lossy(&bytes);
                let fallback = path
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .unwrap_or("module");
                let module = text
                    .lines()
                    .find_map(|line| {
                        let line = line.trim();
                        if line.starts_with("//") {
                            return None;
                        }
                        line.strip_prefix("module ")
                            .map(|rest| rest.trim_end_matches(';').trim().to_string())
                    })
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| fallback.to_string());
                let relative = path.strip_prefix(root).unwrap_or(&path);
                let mut material = relative.to_string_lossy().as_bytes().to_vec();
                material.push(0);
                material.extend_from_slice(&bytes);
                found.insert(module, ContentHash::new(hash_bytes(&material)).to_hex());
            }
        }
        Ok(true)
    }

    let mut modules = std::collections::BTreeMap::new();
    if !walk(root, root, 0, &mut modules)? {
        return Err(ClientError::Transport(format!(
            "inventory scan of `{}` was truncated",
            root.display()
        )));
    }
    let modules = modules
        .into_iter()
        .map(|(module, content_hash)| InventoryModule {
            module,
            content_hash,
        })
        .collect();

    let packages = match std::fs::read_to_string(root.join("saqima.lock")) {
        Ok(text) => {
            let lockfile = saqima_package::Lockfile::parse(&text)
                .map_err(|error| ClientError::Transport(format!("invalid saqima.lock: {error}")))?;
            lockfile
                .packages
                .into_iter()
                .map(|package| InventoryPackage {
                    name: package.name,
                    version: package.version,
                    source: package.source,
                    source_hash: package.source_hash.map(|hash| hash.to_hex()),
                    interface_hash: package.interface_hash.map(|hash| hash.to_hex()),
                    binary_hash: None,
                    target: target.clone(),
                    optimization: optimization.clone(),
                    compiler_version: compiler_version.to_string(),
                    abi_version,
                })
                .collect()
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
        Err(error) => return Err(ClientError::Io(error)),
    };

    Ok(ClientInventory::new(
        root.to_string_lossy(),
        generated_at,
        modules,
        packages,
    ))
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Registration {
    pub client_id: String,
    pub lease_expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Heartbeat {
    pub lease_expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactMetadata {
    pub id: String,
    pub content_hash: String,
    pub kind: String,
    pub size: u64,
    pub action_key: Option<String>,
    pub state: String,
    pub created_at: i64,
    pub last_used: i64,
    pub recompute_cost_ms: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactAvailability {
    pub content_hash: String,
    pub available: bool,
    #[serde(default)]
    pub artifact: Option<ArtifactRecord>,
    #[serde(default)]
    pub variants: Vec<ArtifactVariantRecord>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageAvailability {
    pub name: String,
    pub version: String,
    pub clients: u64,
    pub ready: bool,
    #[serde(default)]
    pub missing: Vec<String>,
    #[serde(default)]
    pub source: Option<ArtifactAvailability>,
    #[serde(default)]
    pub interface: Option<ArtifactAvailability>,
    #[serde(default)]
    pub binary: Option<ArtifactAvailability>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct PackagePrepareOptions {
    #[serde(default)]
    pub registry_url: Option<String>,
    #[serde(default)]
    pub download_strategy: Option<String>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub optimization: Option<String>,
    #[serde(default)]
    pub compiler_version: Option<String>,
    #[serde(default)]
    pub abi_version: Option<u32>,
    #[serde(default)]
    pub action_key: Option<String>,
    /// Worker `ActionSpec` JSON. Required when the binary is missing.
    #[serde(default)]
    pub payload: Option<String>,
    #[serde(default)]
    pub requirements: ActionRequirements,
    #[serde(default)]
    pub priority: Option<String>,
    #[serde(default)]
    pub callback_url: Option<String>,
    #[serde(default)]
    pub callback_token: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackagePrepareResult {
    pub state: String,
    #[serde(default)]
    pub action_key: Option<String>,
    #[serde(default)]
    pub outcome: Option<String>,
    #[serde(default)]
    pub availability: Option<PackageAvailability>,
    #[serde(default)]
    pub downloaded: usize,
    #[serde(default)]
    pub selected: usize,
    #[serde(default)]
    pub fetch_error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerRegistration {
    pub worker_id: String,
    pub state: String,
    #[serde(default)]
    pub lease_expires_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerHeartbeat {
    pub lease_expires_at: Option<i64>,
    pub state: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RootResponse {
    pub root_id: String,
    pub expires_at: i64,
}

/// The operations a build agent needs from the global manager.
pub trait GlobalManager {
    fn register(&self, config: &ClientConfig) -> Result<Registration, ClientError>;
    fn heartbeat(&self, client_id: &str) -> Result<Heartbeat, ClientError>;
    fn put_artifact(
        &self,
        hash: &ContentHash,
        bytes: &[u8],
        kind: &str,
        recompute_cost_ms: u64,
    ) -> Result<(), ClientError>;
    fn get_artifact(&self, hash: &ContentHash) -> Result<Vec<u8>, ClientError>;
    fn pin(&self, owner_id: &str, artifact_id: &str) -> Result<String, ClientError>;
    fn unpin(&self, root_id: &str) -> Result<bool, ClientError>;

    /// Publish an artifact with its producing action key. The default keeps
    /// older clients working by ignoring the action key.
    fn put_artifact_with_key(
        &self,
        hash: &ContentHash,
        bytes: &[u8],
        kind: &str,
        recompute_cost_ms: u64,
        _action_key: Option<&str>,
    ) -> Result<(), ClientError> {
        self.put_artifact(hash, bytes, kind, recompute_cost_ms)
    }

    /// Look up a ready artifact by the action that produced it.
    fn find_artifact_by_action_key(
        &self,
        _action_key: &str,
        _kind: &str,
    ) -> Result<Option<ArtifactMetadata>, ClientError> {
        Ok(None)
    }

    /// Publish an artifact with target/optimization/compiler metadata.
    fn put_artifact_with_variant(
        &self,
        hash: &ContentHash,
        bytes: &[u8],
        kind: &str,
        recompute_cost_ms: u64,
        action_key: Option<&str>,
        _variant: &ArtifactVariantRecord,
    ) -> Result<(), ClientError> {
        self.put_artifact_with_key(hash, bytes, kind, recompute_cost_ms, action_key)
    }

    /// Select a variant by action key and platform/profile metadata.
    fn find_artifact_variant_by_action_key(
        &self,
        _action_key: &str,
        _kind: &str,
        _target: Option<&str>,
        _optimization: Option<&str>,
        _compiler_version: Option<&str>,
        _abi_version: Option<u32>,
    ) -> Result<Option<ArtifactVariantRecord>, ClientError> {
        Ok(None)
    }

    /// Metadata variants recorded for an object digest.
    fn artifact_variants(
        &self,
        _content_hash: &str,
    ) -> Result<Vec<ArtifactVariantRecord>, ClientError> {
        Ok(Vec::new())
    }

    /// Record that `from_artifact` was built from `to_artifact`.
    fn add_artifact_dependency(
        &self,
        _from_artifact: &str,
        _to_artifact: &str,
    ) -> Result<(), ClientError> {
        Err(ClientError::Transport(
            "artifact dependencies are not supported by this manager".to_string(),
        ))
    }

    fn artifact_dependencies(&self, _artifact_id: &str) -> Result<Vec<String>, ClientError> {
        Ok(Vec::new())
    }

    fn artifact_dependents(&self, _artifact_id: &str) -> Result<Vec<String>, ClientError> {
        Ok(Vec::new())
    }

    fn list_artifacts(&self, _limit: u32) -> Result<Vec<ArtifactRecord>, ClientError> {
        Ok(Vec::new())
    }

    /// Explicitly release a client registration and all of its roots.
    fn remove_client(&self, _client_id: &str) -> Result<bool, ClientError> {
        Err(ClientError::Transport(
            "client removal is not supported by this manager".to_string(),
        ))
    }

    /// Add a lease root for an artifact.
    fn add_lease(
        &self,
        _owner_id: &str,
        _artifact_id: &str,
        _ttl_secs: i64,
    ) -> Result<RootResponse, ClientError> {
        Err(ClientError::Transport(
            "lease roots are not supported by this manager".to_string(),
        ))
    }

    /// Register a remote compiling worker.
    fn register_worker(
        &self,
        _kind: &str,
        _endpoint: &str,
        _capabilities: &[String],
    ) -> Result<WorkerRegistration, ClientError> {
        Err(ClientError::Transport(
            "worker registration is not supported by this manager".to_string(),
        ))
    }

    /// Register a remote worker together with its CPU/memory/sandbox capacity.
    fn register_worker_with_resources(
        &self,
        kind: &str,
        endpoint: &str,
        capabilities: &[String],
        resources: &WorkerResources,
    ) -> Result<WorkerRegistration, ClientError> {
        let _ = resources;
        self.register_worker(kind, endpoint, capabilities)
    }

    /// Register a worker with a host identity and initial pressure report.
    fn register_worker_with_identity(
        &self,
        kind: &str,
        endpoint: &str,
        _host: &str,
        capabilities: &[String],
        resources: &WorkerResources,
        _pressure: &WorkerPressure,
    ) -> Result<WorkerRegistration, ClientError> {
        self.register_worker_with_resources(kind, endpoint, capabilities, resources)
    }

    /// Heartbeat with live host pressure.
    fn heartbeat_worker_pressure(
        &self,
        worker_id: &str,
        _pressure: &WorkerPressure,
    ) -> Result<WorkerHeartbeat, ClientError> {
        self.heartbeat_worker(worker_id)
    }

    /// Queue an action with explicit scheduler admission requirements.
    fn queue_action_with_requirements(
        &self,
        action_key: &str,
        payload: Option<&str>,
        requirements: &ActionRequirements,
    ) -> Result<(), ClientError> {
        let _ = requirements;
        self.queue_action(action_key, payload)
    }

    /// Queue an action with an explicit scheduler priority.
    fn queue_action_with_priority(
        &self,
        action_key: &str,
        payload: Option<&str>,
        requirements: &ActionRequirements,
        _priority: ActionPriority,
    ) -> Result<(), ClientError> {
        self.queue_action_with_requirements(action_key, payload, requirements)
    }

    /// Queue an action with priority and an optional completion callback.
    fn queue_action_with_options(
        &self,
        action_key: &str,
        payload: Option<&str>,
        requirements: &ActionRequirements,
        priority: ActionPriority,
        _callback_url: Option<&str>,
    ) -> Result<(), ClientError> {
        self.queue_action_with_priority(action_key, payload, requirements, priority)
    }

    /// Claim with admission diagnostics. Managers that do not implement the
    /// report endpoint fall back to the plain claim result.
    fn claim_action_report(&self, worker_id: &str) -> Result<ClaimReport, ClientError> {
        Ok(ClaimReport {
            action: self.claim_action(worker_id)?,
            blocked: Vec::new(),
        })
    }

    fn heartbeat_worker(&self, _worker_id: &str) -> Result<WorkerHeartbeat, ClientError> {
        Err(ClientError::Transport(
            "worker heartbeat is not supported by this manager".to_string(),
        ))
    }

    /// Queue an action, optionally with an opaque execution payload.
    fn queue_action(&self, _action_key: &str, _payload: Option<&str>) -> Result<(), ClientError> {
        Err(ClientError::Transport(
            "remote action queueing is not supported by this manager".to_string(),
        ))
    }

    fn get_action(&self, _action_key: &str) -> Result<Option<ActionRecord>, ClientError> {
        Ok(None)
    }

    fn claim_action(&self, _worker_id: &str) -> Result<Option<ActionRecord>, ClientError> {
        Err(ClientError::Transport(
            "action claiming is not supported by this manager".to_string(),
        ))
    }

    fn heartbeat_action(
        &self,
        _action_key: &str,
        _worker_id: &str,
    ) -> Result<ActionRecord, ClientError> {
        Err(ClientError::Transport(
            "action heartbeat is not supported by this manager".to_string(),
        ))
    }

    fn preempt_action(
        &self,
        _action_key: &str,
        _worker_id: &str,
    ) -> Result<ActionRecord, ClientError> {
        Err(ClientError::Transport(
            "action preemption is not supported by this manager".to_string(),
        ))
    }

    fn complete_action(
        &self,
        _action_key: &str,
        _worker_id: &str,
        _success: bool,
        _content_hash: Option<&str>,
        _kind: Option<&str>,
        _error: Option<&str>,
    ) -> Result<ActionRecord, ClientError> {
        Err(ClientError::Transport(
            "action completion is not supported by this manager".to_string(),
        ))
    }
}

/// HTTP implementation backed by the global manager REST API.
#[derive(Clone)]
pub struct HttpGlobalManager {
    base_url: String,
    token: Option<String>,
    agent: ureq::Agent,
    timeout: Duration,
}

impl std::fmt::Debug for HttpGlobalManager {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("HttpGlobalManager")
            .field("base_url", &self.base_url)
            .field("token", &self.token.as_ref().map(|_| "<redacted>"))
            .field("timeout", &self.timeout)
            .finish()
    }
}

impl HttpGlobalManager {
    pub fn new(server_url: impl Into<String>) -> Self {
        Self::with_timeout(server_url, Duration::from_secs(30))
    }

    /// Override the connect/read/write timeout for all manager requests.
    pub fn with_timeout(server_url: impl Into<String>, timeout: Duration) -> Self {
        let agent = ureq::AgentBuilder::new()
            .timeout_connect(timeout)
            .timeout_read(timeout)
            .timeout_write(timeout)
            .build();
        Self {
            base_url: server_url.into().trim_end_matches('/').to_string(),
            token: None,
            agent,
            timeout,
        }
    }

    /// Attach a bearer token used by worker control-plane endpoints.
    pub fn with_token(server_url: impl Into<String>, token: impl Into<String>) -> Self {
        let mut manager = Self::new(server_url);
        manager.token = Some(token.into());
        manager
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
    }

    fn authorize(&self, request: ureq::Request) -> ureq::Request {
        match &self.token {
            Some(token) => request.set("authorization", &format!("Bearer {token}")),
            None => request,
        }
    }

    pub fn add_client_package(
        &self,
        client_id: &str,
        name: &str,
        version: &str,
        source: &str,
        source_hash: Option<&str>,
        interface_hash: Option<&str>,
    ) -> Result<ClientPackageRecord, ClientError> {
        let payload = serde_json::json!({
            "name": name,
            "version": version,
            "source": source,
            "source_hash": source_hash,
            "interface_hash": interface_hash,
        });
        let response = self
            .agent
            .post(&self.url(&format!("/v1/clients/{client_id}/packages")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    /// Report a package reference including the exact binary variant requested
    /// by the client.
    #[allow(clippy::too_many_arguments)]
    pub fn add_client_package_with_artifacts(
        &self,
        client_id: &str,
        name: &str,
        version: &str,
        source: &str,
        source_hash: Option<&str>,
        interface_hash: Option<&str>,
        binary_hash: Option<&str>,
        target: &str,
        optimization: &str,
        compiler_version: &str,
        abi_version: u32,
        action_key: Option<&str>,
    ) -> Result<ClientPackageRecord, ClientError> {
        let payload = serde_json::json!({
            "name": name,
            "version": version,
            "source": source,
            "source_hash": source_hash,
            "interface_hash": interface_hash,
            "binary_hash": binary_hash,
            "target": target,
            "optimization": optimization,
            "compiler_version": compiler_version,
            "abi_version": abi_version,
            "action_key": action_key,
        });
        let response = self
            .agent
            .post(&self.url(&format!("/v1/clients/{client_id}/packages")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    pub fn package_artifacts(
        &self,
        name: &str,
        version: &str,
    ) -> Result<PackageAvailability, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/packages/{name}/{version}/artifacts")))
            .call()?;
        Ok(response.into_json()?)
    }

    pub fn prepare_package(
        &self,
        client_id: &str,
        name: &str,
        version: &str,
        options: &PackagePrepareOptions,
    ) -> Result<PackagePrepareResult, ClientError> {
        let response = self
            .agent
            .post(&self.url(&format!(
                "/v1/clients/{client_id}/packages/{name}/{version}/prepare"
            )))
            .send_json(options)?;
        Ok(response.into_json()?)
    }

    pub fn remove_client_package(
        &self,
        client_id: &str,
        name: &str,
        version: &str,
    ) -> Result<bool, ClientError> {
        let response = self
            .agent
            .delete(&self.url(&format!(
                "/v1/clients/{client_id}/packages/{name}/{version}"
            )))
            .call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["removed"].as_bool().unwrap_or(false))
    }

    pub fn client_packages(
        &self,
        client_id: &str,
    ) -> Result<Vec<ClientPackageRecord>, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/clients/{client_id}/packages")))
            .call()?;
        Ok(response.into_json()?)
    }

    pub fn package_references(&self) -> Result<Vec<PackageReference>, ClientError> {
        let response = self.agent.get(&self.url("/v1/package-references")).call()?;
        Ok(response.into_json()?)
    }

    pub fn add_client_module(
        &self,
        client_id: &str,
        module: &str,
        content_hash: &str,
        interface_hash: Option<&str>,
        binary_hash: Option<&str>,
    ) -> Result<ClientModuleRecord, ClientError> {
        let payload = serde_json::json!({
            "module": module,
            "content_hash": content_hash,
            "interface_hash": interface_hash,
            "binary_hash": binary_hash,
        });
        let response = self
            .agent
            .post(&self.url(&format!("/v1/clients/{client_id}/modules")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    pub fn remove_client_module(&self, client_id: &str, module: &str) -> Result<bool, ClientError> {
        let response = self
            .agent
            .delete(&self.url(&format!("/v1/clients/{client_id}/modules/{module}")))
            .call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["removed"].as_bool().unwrap_or(false))
    }

    pub fn client_modules(&self, client_id: &str) -> Result<Vec<ClientModuleRecord>, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/clients/{client_id}/modules")))
            .call()?;
        Ok(response.into_json()?)
    }

    pub fn module_references(&self) -> Result<Vec<ModuleReference>, ClientError> {
        let response = self.agent.get(&self.url("/v1/module-references")).call()?;
        Ok(response.into_json()?)
    }
}

impl GlobalManager for HttpGlobalManager {
    fn register(&self, config: &ClientConfig) -> Result<Registration, ClientError> {
        let payload = serde_json::json!({
            "kind": config.kind,
            "endpoint": config.endpoint,
            "root_path": config.root_path.to_string_lossy(),
            "same_host": config.same_host,
            "outbound_only": config.outbound_only,
            "sandbox": config.sandbox,
            "mounted_paths": config.mounted_paths,
        });
        let response = self
            .agent
            .post(&self.url("/v1/clients"))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn heartbeat(&self, client_id: &str) -> Result<Heartbeat, ClientError> {
        let response = self
            .agent
            .post(&self.url(&format!("/v1/clients/{client_id}/heartbeat")))
            .send_string("")?;
        Ok(response.into_json()?)
    }

    fn put_artifact(
        &self,
        hash: &ContentHash,
        bytes: &[u8],
        kind: &str,
        recompute_cost_ms: u64,
    ) -> Result<(), ClientError> {
        let url = self.url(&format!("/v1/artifacts/{}", hash.to_hex()));
        self.agent
            .put(&url)
            .query("kind", kind)
            .query("recompute_cost_ms", &recompute_cost_ms.to_string())
            .send_bytes(bytes)?;
        Ok(())
    }

    fn get_artifact(&self, hash: &ContentHash) -> Result<Vec<u8>, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/artifacts/{}", hash.to_hex())))
            .call()?;
        let mut bytes = Vec::new();
        response.into_reader().read_to_end(&mut bytes)?;
        let actual = ContentHash::new(hash_bytes(&bytes));
        if actual != *hash {
            return Err(ClientError::DigestMismatch {
                expected: hash.to_hex(),
                actual: actual.to_hex(),
            });
        }
        Ok(bytes)
    }

    fn pin(&self, owner_id: &str, artifact_id: &str) -> Result<String, ClientError> {
        let payload = serde_json::json!({
            "kind": "pin",
            "owner_id": owner_id,
            "artifact_id": artifact_id,
        });
        let response = self.agent.post(&self.url("/v1/roots")).send_json(payload)?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["root_id"].as_str().unwrap_or_default().to_string())
    }

    fn unpin(&self, root_id: &str) -> Result<bool, ClientError> {
        let response = self
            .agent
            .delete(&self.url(&format!("/v1/roots/{root_id}")))
            .call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["removed"].as_bool().unwrap_or(false))
    }

    fn put_artifact_with_key(
        &self,
        hash: &ContentHash,
        bytes: &[u8],
        kind: &str,
        recompute_cost_ms: u64,
        action_key: Option<&str>,
    ) -> Result<(), ClientError> {
        let url = self.url(&format!("/v1/artifacts/{}", hash.to_hex()));
        let mut request = self
            .agent
            .put(&url)
            .query("kind", kind)
            .query("recompute_cost_ms", &recompute_cost_ms.to_string());
        if let Some(action_key) = action_key {
            request = request.query("action_key", action_key);
        }
        request.send_bytes(bytes)?;
        Ok(())
    }

    fn find_artifact_by_action_key(
        &self,
        action_key: &str,
        kind: &str,
    ) -> Result<Option<ArtifactMetadata>, ClientError> {
        let url = self.url(&format!("/v1/artifacts/by-action/{action_key}"));
        match self.agent.get(&url).query("kind", kind).call() {
            Ok(response) => Ok(Some(response.into_json()?)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn put_artifact_with_variant(
        &self,
        hash: &ContentHash,
        bytes: &[u8],
        kind: &str,
        recompute_cost_ms: u64,
        action_key: Option<&str>,
        variant: &ArtifactVariantRecord,
    ) -> Result<(), ClientError> {
        let url = self.url(&format!("/v1/artifacts/{}", hash.to_hex()));
        let mut request = self
            .agent
            .put(&url)
            .query("kind", kind)
            .query("recompute_cost_ms", &recompute_cost_ms.to_string());
        if let Some(action_key) = action_key {
            request = request.query("action_key", action_key);
        }
        if !variant.target.is_empty() {
            request = request.query("target", &variant.target);
        }
        if !variant.optimization.is_empty() {
            request = request.query("optimization", &variant.optimization);
        }
        if !variant.compiler_version.is_empty() {
            request = request.query("compiler_version", &variant.compiler_version);
        }
        if variant.abi_version != 0 {
            request = request.query("abi_version", &variant.abi_version.to_string());
        }
        if let Some(interface_hash) = &variant.interface_hash {
            request = request.query("interface_hash", interface_hash);
        }
        if let Some(source_hash) = &variant.source_hash {
            request = request.query("source_hash", source_hash);
        }
        request.send_bytes(bytes)?;
        Ok(())
    }

    fn find_artifact_variant_by_action_key(
        &self,
        action_key: &str,
        kind: &str,
        target: Option<&str>,
        optimization: Option<&str>,
        compiler_version: Option<&str>,
        abi_version: Option<u32>,
    ) -> Result<Option<ArtifactVariantRecord>, ClientError> {
        let mut request = self
            .agent
            .get(&self.url(&format!("/v1/artifact-variants/by-action/{action_key}")))
            .query("kind", kind);
        if let Some(target) = target {
            request = request.query("target", target);
        }
        if let Some(optimization) = optimization {
            request = request.query("optimization", optimization);
        }
        if let Some(compiler_version) = compiler_version {
            request = request.query("compiler_version", compiler_version);
        }
        if let Some(abi_version) = abi_version {
            request = request.query("abi_version", &abi_version.to_string());
        }
        match request.call() {
            Ok(response) => Ok(Some(response.into_json()?)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn artifact_variants(
        &self,
        content_hash: &str,
    ) -> Result<Vec<ArtifactVariantRecord>, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/artifacts/{content_hash}/variants")))
            .call()?;
        Ok(response.into_json()?)
    }

    fn add_artifact_dependency(
        &self,
        from_artifact: &str,
        to_artifact: &str,
    ) -> Result<(), ClientError> {
        let payload = serde_json::json!({
            "from_artifact": from_artifact,
            "to_artifact": to_artifact,
        });
        self.agent
            .post(&self.url("/v1/artifact-deps"))
            .send_json(payload)?;
        Ok(())
    }

    fn artifact_dependencies(&self, artifact_id: &str) -> Result<Vec<String>, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/artifact-deps/{artifact_id}/deps")))
            .call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["deps"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }

    fn artifact_dependents(&self, artifact_id: &str) -> Result<Vec<String>, ClientError> {
        let response = self
            .agent
            .get(&self.url(&format!("/v1/artifact-deps/{artifact_id}/dependents")))
            .call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["dependents"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default())
    }

    fn list_artifacts(&self, limit: u32) -> Result<Vec<ArtifactRecord>, ClientError> {
        let response = self
            .agent
            .get(&self.url("/v1/artifacts"))
            .query("limit", &limit.to_string())
            .call()?;
        Ok(response.into_json()?)
    }

    fn remove_client(&self, client_id: &str) -> Result<bool, ClientError> {
        let response = self
            .agent
            .delete(&self.url(&format!("/v1/clients/{client_id}")))
            .call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["roots_released"].is_number())
    }

    fn add_lease(
        &self,
        owner_id: &str,
        artifact_id: &str,
        ttl_secs: i64,
    ) -> Result<RootResponse, ClientError> {
        let payload = serde_json::json!({
            "kind": "lease",
            "owner_id": owner_id,
            "artifact_id": artifact_id,
            "ttl_secs": ttl_secs,
        });
        let response = self.agent.post(&self.url("/v1/roots")).send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn register_worker(
        &self,
        kind: &str,
        endpoint: &str,
        capabilities: &[String],
    ) -> Result<WorkerRegistration, ClientError> {
        let payload = serde_json::json!({
            "kind": kind,
            "endpoint": endpoint,
            "capabilities": capabilities,
        });
        let response = self
            .authorize(self.agent.post(&self.url("/v1/workers")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn register_worker_with_resources(
        &self,
        kind: &str,
        endpoint: &str,
        capabilities: &[String],
        resources: &WorkerResources,
    ) -> Result<WorkerRegistration, ClientError> {
        let payload = serde_json::json!({
            "kind": kind,
            "endpoint": endpoint,
            "capabilities": capabilities,
            "cpus": resources.cpus,
            "memory_mb": resources.memory_mb,
            "sandbox": resources.sandbox,
        });
        let response = self
            .authorize(self.agent.post(&self.url("/v1/workers")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn register_worker_with_identity(
        &self,
        kind: &str,
        endpoint: &str,
        host: &str,
        capabilities: &[String],
        resources: &WorkerResources,
        pressure: &WorkerPressure,
    ) -> Result<WorkerRegistration, ClientError> {
        let payload = serde_json::json!({
            "kind": kind,
            "endpoint": endpoint,
            "host": host,
            "capabilities": capabilities,
            "cpus": resources.cpus,
            "memory_mb": resources.memory_mb,
            "sandbox": resources.sandbox,
            "load_percent": pressure.load_percent,
            "available_memory_mb": pressure.available_memory_mb,
        });
        let response = self
            .authorize(self.agent.post(&self.url("/v1/workers")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn heartbeat_worker_pressure(
        &self,
        worker_id: &str,
        pressure: &WorkerPressure,
    ) -> Result<WorkerHeartbeat, ClientError> {
        let payload = serde_json::json!({
            "load_percent": pressure.load_percent,
            "available_memory_mb": pressure.available_memory_mb,
        });
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/workers/{worker_id}/heartbeat"))),
            )
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn heartbeat_worker(&self, worker_id: &str) -> Result<WorkerHeartbeat, ClientError> {
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/workers/{worker_id}/heartbeat"))),
            )
            .send_string("")?;
        Ok(response.into_json()?)
    }

    fn queue_action(&self, action_key: &str, payload: Option<&str>) -> Result<(), ClientError> {
        let payload = serde_json::json!({
            "action_key": action_key,
            "payload": payload,
        });
        self.agent
            .post(&self.url("/v1/actions"))
            .send_json(payload)?;
        Ok(())
    }

    fn queue_action_with_requirements(
        &self,
        action_key: &str,
        payload: Option<&str>,
        requirements: &ActionRequirements,
    ) -> Result<(), ClientError> {
        let payload = serde_json::json!({
            "action_key": action_key,
            "payload": payload,
            "requirements": requirements,
        });
        self.agent
            .post(&self.url("/v1/actions"))
            .send_json(payload)?;
        Ok(())
    }

    fn queue_action_with_priority(
        &self,
        action_key: &str,
        payload: Option<&str>,
        requirements: &ActionRequirements,
        priority: ActionPriority,
    ) -> Result<(), ClientError> {
        let payload = serde_json::json!({
            "action_key": action_key,
            "payload": payload,
            "requirements": requirements,
            "priority": priority.as_str(),
        });
        self.agent
            .post(&self.url("/v1/actions"))
            .send_json(payload)?;
        Ok(())
    }

    fn queue_action_with_options(
        &self,
        action_key: &str,
        payload: Option<&str>,
        requirements: &ActionRequirements,
        priority: ActionPriority,
        callback_url: Option<&str>,
    ) -> Result<(), ClientError> {
        let payload = serde_json::json!({
            "action_key": action_key,
            "payload": payload,
            "requirements": requirements,
            "priority": priority.as_str(),
            "callback_url": callback_url,
        });
        self.agent
            .post(&self.url("/v1/actions"))
            .send_json(payload)?;
        Ok(())
    }

    fn get_action(&self, action_key: &str) -> Result<Option<ActionRecord>, ClientError> {
        match self
            .agent
            .get(&self.url(&format!("/v1/actions/{action_key}")))
            .call()
        {
            Ok(response) => Ok(Some(response.into_json()?)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn claim_action(&self, worker_id: &str) -> Result<Option<ActionRecord>, ClientError> {
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/workers/{worker_id}/claim"))),
            )
            .send_string("")?;
        Ok(response.into_json()?)
    }

    fn claim_action_report(&self, worker_id: &str) -> Result<ClaimReport, ClientError> {
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/workers/{worker_id}/claim-report"))),
            )
            .send_string("")?;
        Ok(response.into_json()?)
    }

    fn heartbeat_action(
        &self,
        action_key: &str,
        worker_id: &str,
    ) -> Result<ActionRecord, ClientError> {
        let payload = serde_json::json!({ "worker_id": worker_id });
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/actions/{action_key}/heartbeat"))),
            )
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn preempt_action(
        &self,
        action_key: &str,
        worker_id: &str,
    ) -> Result<ActionRecord, ClientError> {
        let payload = serde_json::json!({ "worker_id": worker_id });
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/actions/{action_key}/preempt"))),
            )
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn complete_action(
        &self,
        action_key: &str,
        worker_id: &str,
        success: bool,
        content_hash: Option<&str>,
        kind: Option<&str>,
        error: Option<&str>,
    ) -> Result<ActionRecord, ClientError> {
        let payload = serde_json::json!({
            "worker_id": worker_id,
            "success": success,
            "content_hash": content_hash,
            "kind": kind,
            "error": error,
        });
        let response = self
            .authorize(
                self.agent
                    .post(&self.url(&format!("/v1/actions/{action_key}/complete"))),
            )
            .send_json(payload)?;
        Ok(response.into_json()?)
    }
}

/// Poll until the action's artifact is published or the action fails.
pub fn wait_for_action_artifact<M: GlobalManager + ?Sized>(
    manager: &M,
    action_key: &str,
    kind: &str,
    timeout: Duration,
) -> Result<ArtifactMetadata, ClientError> {
    let deadline = Instant::now() + timeout;
    loop {
        let metadata = manager.find_artifact_by_action_key(action_key, kind)?;
        if let Some(metadata) = metadata {
            match manager.get_action(action_key)? {
                Some(action) if action.state == "done" => return Ok(metadata),
                Some(action) if action.state == "failed" => {
                    return Err(ClientError::RemoteFailed(
                        action
                            .error
                            .unwrap_or_else(|| "action failed without a message".to_string()),
                    ));
                }
                // The artifact is published but completion has not been
                // recorded yet; keep polling.
                Some(_) => {}
                None => return Ok(metadata),
            }
        } else if let Some(action) = manager.get_action(action_key)? {
            if action.state == "failed" {
                return Err(ClientError::RemoteFailed(
                    action
                        .error
                        .unwrap_or_else(|| "action failed without a message".to_string()),
                ));
            }
        }
        if Instant::now() >= deadline {
            return Err(ClientError::Timeout(action_key.to_string()));
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// A local, offline-capable CAS used to avoid re-downloading artifacts.
pub struct LocalCache {
    store: ContentAddressedStore,
}

impl LocalCache {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self, ClientError> {
        Ok(Self {
            store: ContentAddressedStore::new(root)?,
        })
    }

    pub fn put(&self, bytes: &[u8]) -> Result<ContentHash, ClientError> {
        Ok(self.store.put(bytes)?)
    }

    pub fn get(&self, hash: &ContentHash) -> Result<Vec<u8>, ClientError> {
        Ok(self.store.get_verified(hash)?)
    }

    pub fn contains(&self, hash: &ContentHash) -> bool {
        self.store.contains(hash)
    }

    pub fn store(&self) -> &ContentAddressedStore {
        &self.store
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    struct MockManager {
        registered: RefCell<u32>,
        pinned: RefCell<Vec<String>>,
    }

    impl GlobalManager for MockManager {
        fn register(&self, _config: &ClientConfig) -> Result<Registration, ClientError> {
            *self.registered.borrow_mut() += 1;
            Ok(Registration {
                client_id: "client-1".to_string(),
                lease_expires_at: 100,
            })
        }

        fn heartbeat(&self, _client_id: &str) -> Result<Heartbeat, ClientError> {
            Ok(Heartbeat {
                lease_expires_at: 200,
            })
        }

        fn put_artifact(
            &self,
            _hash: &ContentHash,
            _bytes: &[u8],
            _kind: &str,
            _recompute_cost_ms: u64,
        ) -> Result<(), ClientError> {
            Ok(())
        }

        fn get_artifact(&self, _hash: &ContentHash) -> Result<Vec<u8>, ClientError> {
            Ok(b"artifact".to_vec())
        }

        fn pin(&self, _owner_id: &str, artifact_id: &str) -> Result<String, ClientError> {
            self.pinned.borrow_mut().push(artifact_id.to_string());
            Ok("root-1".to_string())
        }

        fn unpin(&self, _root_id: &str) -> Result<bool, ClientError> {
            Ok(true)
        }
    }

    #[test]
    fn mock_manager_satisfies_the_protocol() {
        let manager = MockManager {
            registered: RefCell::new(0),
            pinned: RefCell::new(Vec::new()),
        };
        let config = ClientConfig::new("http://localhost:7878", "/tmp/repo");
        let registration = manager.register(&config).unwrap();
        assert_eq!(registration.client_id, "client-1");
        assert_eq!(manager.heartbeat("client-1").unwrap().lease_expires_at, 200);
        assert_eq!(manager.pin("user", "object:abc").unwrap(), "root-1");
        assert!(manager.unpin("root-1").unwrap());
        assert_eq!(*manager.registered.borrow(), 1);
    }

    #[test]
    fn inventory_scan_reports_modules_and_locked_packages() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("main.sqi"), "module demo.app;\n").unwrap();
        std::fs::write(
            directory.path().join("saqima.toml"),
            "[package]\nname = \"demo\"\nversion = \"0.1.0\"\n\
             [build]\noptimization = \"release\"\ntarget = \"native\"\n",
        )
        .unwrap();
        std::fs::write(
            directory.path().join("saqima.lock"),
            "version = 1\n\
             [[package]]\nname = \"math\"\nversion = \"1.0.0\"\n\
             source = \"registry+test\"\nchecksum = \"math-1\"\n\
             source_hash = \"2222222222222222222222222222222222222222222222222222222222222222\"\n",
        )
        .unwrap();
        let inventory = scan_inventory(
            directory.path(),
            123,
            "aarch64-apple-darwin",
            "debug",
            "saqc test (aarch64-apple-darwin)",
            1,
        )
        .unwrap();
        assert_eq!(inventory.schema, saqima_common::CLIENT_INVENTORY_SCHEMA);
        assert_eq!(inventory.generated_at, 123);
        assert_eq!(inventory.modules.len(), 1);
        assert_eq!(inventory.modules[0].module, "demo.app");
        assert_eq!(inventory.modules[0].content_hash.len(), 64);
        assert_eq!(inventory.packages.len(), 1);
        assert_eq!(inventory.packages[0].name, "math");
        assert_eq!(inventory.packages[0].target, "aarch64-apple-darwin");
        assert_eq!(inventory.packages[0].optimization, "release");
        assert_eq!(
            inventory.packages[0].compiler_version,
            "saqc test (aarch64-apple-darwin)"
        );
        assert_eq!(inventory.packages[0].abi_version, 1);
    }

    #[test]
    fn local_cache_roundtrip() {
        let dir = tempfile::tempdir().unwrap();
        let cache = LocalCache::new(dir.path()).unwrap();
        let hash = cache.put(b"offline artifact").unwrap();
        assert!(cache.contains(&hash));
        assert_eq!(cache.get(&hash).unwrap(), b"offline artifact");
    }

    #[test]
    fn url_joining_is_stable() {
        let manager = HttpGlobalManager::new("http://localhost:7878/");
        assert_eq!(manager.url("/v1/stats"), "http://localhost:7878/v1/stats");
    }

    #[test]
    fn debug_output_redacts_the_bearer_token() {
        let manager = HttpGlobalManager::with_token("http://localhost:7878", "secret");
        let debug = format!("{manager:?}");
        assert!(!debug.contains("secret"), "{debug}");
        assert!(debug.contains("<redacted>"), "{debug}");
    }

    #[test]
    fn http_manager_times_out_a_stalled_server() {
        use std::net::TcpListener;
        use std::time::Instant;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            std::thread::sleep(Duration::from_millis(500));
        });
        let manager = HttpGlobalManager::with_timeout(
            format!("http://{address}"),
            Duration::from_millis(100),
        );
        let start = Instant::now();
        let error = manager.heartbeat("client-1").unwrap_err();
        assert!(
            matches!(error, ClientError::Transport(_)),
            "unexpected error: {error}"
        );
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "request did not time out: {:?}",
            start.elapsed()
        );
        server.join().unwrap();
    }

    #[test]
    fn downloaded_artifacts_are_verified_against_their_digest() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        let expected = ContentHash::new(hash_bytes(b"good bytes"));
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut request = [0u8; 2048];
            let _ = stream.read(&mut request);
            stream
                .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 3\r\nConnection: close\r\n\r\nbad")
                .unwrap();
        });
        let manager = HttpGlobalManager::new(format!("http://{address}"));
        let error = manager.get_artifact(&expected).unwrap_err();
        server.join().unwrap();
        assert!(
            matches!(error, ClientError::DigestMismatch { .. }),
            "{error}"
        );
    }
}
