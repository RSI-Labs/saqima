//! Client-side access to the Saqima Global Manager.
//!
//! The client is deliberately split into a trait (`GlobalManager`) and an HTTP
//! implementation. The trait is what the CLI and tests use; it also makes it
//! possible to run the same logic against an in-process manager later.

use std::io::Read;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use saqima_cas::{CasError, ContentAddressedStore};
use saqima_common::{
    ActionPriority, ActionRequirements, ContentHash, WorkerPressure, WorkerResources,
};
use saqima_db::{
    ActionRecord, ClaimReport, ClientKind, ClientModuleRecord, ClientPackageRecord,
    ModuleReference, PackageReference,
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
}

impl ClientConfig {
    pub fn new(server_url: impl Into<String>, root_path: impl Into<PathBuf>) -> Self {
        Self {
            server_url: server_url.into(),
            kind: ClientKind::Native,
            root_path: root_path.into(),
            endpoint: None,
        }
    }

    pub fn with_kind(mut self, kind: ClientKind) -> Self {
        self.kind = kind;
        self
    }

    pub fn with_endpoint(mut self, endpoint: impl Into<String>) -> Self {
        self.endpoint = Some(endpoint.into());
        self
    }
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
#[derive(Debug, Clone)]
pub struct HttpGlobalManager {
    base_url: String,
    token: Option<String>,
}

impl HttpGlobalManager {
    pub fn new(server_url: impl Into<String>) -> Self {
        Self {
            base_url: server_url.into().trim_end_matches('/').to_string(),
            token: None,
        }
    }

    /// Attach a bearer token used by worker control-plane endpoints.
    pub fn with_token(server_url: impl Into<String>, token: impl Into<String>) -> Self {
        Self {
            base_url: server_url.into().trim_end_matches('/').to_string(),
            token: Some(token.into()),
        }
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
        let response = ureq::post(&self.url(&format!("/v1/clients/{client_id}/packages")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    pub fn remove_client_package(
        &self,
        client_id: &str,
        name: &str,
        version: &str,
    ) -> Result<bool, ClientError> {
        let response = ureq::delete(&self.url(&format!(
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
        let response = ureq::get(&self.url(&format!("/v1/clients/{client_id}/packages"))).call()?;
        Ok(response.into_json()?)
    }

    pub fn package_references(&self) -> Result<Vec<PackageReference>, ClientError> {
        let response = ureq::get(&self.url("/v1/package-references")).call()?;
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
        let response = ureq::post(&self.url(&format!("/v1/clients/{client_id}/modules")))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    pub fn remove_client_module(&self, client_id: &str, module: &str) -> Result<bool, ClientError> {
        let response =
            ureq::delete(&self.url(&format!("/v1/clients/{client_id}/modules/{module}"))).call()?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["removed"].as_bool().unwrap_or(false))
    }

    pub fn client_modules(&self, client_id: &str) -> Result<Vec<ClientModuleRecord>, ClientError> {
        let response = ureq::get(&self.url(&format!("/v1/clients/{client_id}/modules"))).call()?;
        Ok(response.into_json()?)
    }

    pub fn module_references(&self) -> Result<Vec<ModuleReference>, ClientError> {
        let response = ureq::get(&self.url("/v1/module-references")).call()?;
        Ok(response.into_json()?)
    }
}

impl GlobalManager for HttpGlobalManager {
    fn register(&self, config: &ClientConfig) -> Result<Registration, ClientError> {
        let payload = serde_json::json!({
            "kind": config.kind,
            "endpoint": config.endpoint,
            "root_path": config.root_path.to_string_lossy(),
        });
        let response = ureq::post(&self.url("/v1/clients")).send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn heartbeat(&self, client_id: &str) -> Result<Heartbeat, ClientError> {
        let response =
            ureq::post(&self.url(&format!("/v1/clients/{client_id}/heartbeat"))).send_string("")?;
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
        ureq::put(&url)
            .query("kind", kind)
            .query("recompute_cost_ms", &recompute_cost_ms.to_string())
            .send_bytes(bytes)?;
        Ok(())
    }

    fn get_artifact(&self, hash: &ContentHash) -> Result<Vec<u8>, ClientError> {
        let response = ureq::get(&self.url(&format!("/v1/artifacts/{}", hash.to_hex()))).call()?;
        let mut bytes = Vec::new();
        response.into_reader().read_to_end(&mut bytes)?;
        Ok(bytes)
    }

    fn pin(&self, owner_id: &str, artifact_id: &str) -> Result<String, ClientError> {
        let payload = serde_json::json!({
            "kind": "pin",
            "owner_id": owner_id,
            "artifact_id": artifact_id,
        });
        let response = ureq::post(&self.url("/v1/roots")).send_json(payload)?;
        let value: serde_json::Value = response.into_json()?;
        Ok(value["root_id"].as_str().unwrap_or_default().to_string())
    }

    fn unpin(&self, root_id: &str) -> Result<bool, ClientError> {
        let response = ureq::delete(&self.url(&format!("/v1/roots/{root_id}"))).call()?;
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
        let mut request = ureq::put(&url)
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
        match ureq::get(&url).query("kind", kind).call() {
            Ok(response) => Ok(Some(response.into_json()?)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(error.into()),
        }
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
        let response = ureq::post(&self.url("/v1/roots")).send_json(payload)?;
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
            .authorize(ureq::post(&self.url("/v1/workers")))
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
            .authorize(ureq::post(&self.url("/v1/workers")))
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
            .authorize(ureq::post(&self.url("/v1/workers")))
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
            .authorize(ureq::post(
                &self.url(&format!("/v1/workers/{worker_id}/heartbeat")),
            ))
            .send_json(payload)?;
        Ok(response.into_json()?)
    }

    fn heartbeat_worker(&self, worker_id: &str) -> Result<WorkerHeartbeat, ClientError> {
        let response = self
            .authorize(ureq::post(
                &self.url(&format!("/v1/workers/{worker_id}/heartbeat")),
            ))
            .send_string("")?;
        Ok(response.into_json()?)
    }

    fn queue_action(&self, action_key: &str, payload: Option<&str>) -> Result<(), ClientError> {
        let payload = serde_json::json!({
            "action_key": action_key,
            "payload": payload,
        });
        ureq::post(&self.url("/v1/actions")).send_json(payload)?;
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
        ureq::post(&self.url("/v1/actions")).send_json(payload)?;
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
        ureq::post(&self.url("/v1/actions")).send_json(payload)?;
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
        ureq::post(&self.url("/v1/actions")).send_json(payload)?;
        Ok(())
    }

    fn get_action(&self, action_key: &str) -> Result<Option<ActionRecord>, ClientError> {
        match ureq::get(&self.url(&format!("/v1/actions/{action_key}"))).call() {
            Ok(response) => Ok(Some(response.into_json()?)),
            Err(ureq::Error::Status(404, _)) => Ok(None),
            Err(error) => Err(error.into()),
        }
    }

    fn claim_action(&self, worker_id: &str) -> Result<Option<ActionRecord>, ClientError> {
        let response = self
            .authorize(ureq::post(
                &self.url(&format!("/v1/workers/{worker_id}/claim")),
            ))
            .send_string("")?;
        Ok(response.into_json()?)
    }

    fn claim_action_report(&self, worker_id: &str) -> Result<ClaimReport, ClientError> {
        let response = self
            .authorize(ureq::post(
                &self.url(&format!("/v1/workers/{worker_id}/claim-report")),
            ))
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
            .authorize(ureq::post(
                &self.url(&format!("/v1/actions/{action_key}/heartbeat")),
            ))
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
            .authorize(ureq::post(
                &self.url(&format!("/v1/actions/{action_key}/complete")),
            ))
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
        Ok(self.store.get(hash)?)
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
}
