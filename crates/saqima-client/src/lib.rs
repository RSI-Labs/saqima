//! Client-side access to the Saqima Global Manager.
//!
//! The client is deliberately split into a trait (`GlobalManager`) and an HTTP
//! implementation. The trait is what the CLI and tests use; it also makes it
//! possible to run the same logic against an in-process manager later.

use std::io::Read;
use std::path::PathBuf;

use saqima_cas::{CasError, ContentAddressedStore};
use saqima_common::ContentHash;
use saqima_db::ClientKind;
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
}

/// HTTP implementation backed by the global manager REST API.
#[derive(Debug, Clone)]
pub struct HttpGlobalManager {
    base_url: String,
}

impl HttpGlobalManager {
    pub fn new(server_url: impl Into<String>) -> Self {
        Self {
            base_url: server_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    fn url(&self, path: &str) -> String {
        format!("{}{}", self.base_url, path)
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
