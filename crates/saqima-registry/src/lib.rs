//! Minimal package registry service and client.
//!
//! The registry is deliberately small and self-hostable: it serves a
//! `RegistryIndex` and accepts immutable package metadata. Artifact blobs live
//! in the Global Manager CAS; the registry records their checksums.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use saqima_common::{hash_bytes, ContentHash};
use saqima_package::{PublisherStore, RegistryIndex, RegistryPackage};
use serde_json::json;
use tracing::info;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryPolicy {
    /// Reject publishes without a valid Ed25519 publisher signature.
    pub require_signatures: bool,
    /// Pin the first key seen for a publisher and reject later key changes.
    pub pin_first_use: bool,
    /// Preconfigured publisher -> public key pins.
    pub pinned: BTreeMap<String, String>,
    /// Publishers whose packages must never be accepted.
    pub revoked_publishers: BTreeSet<String>,
    /// Public keys that must never be accepted.
    pub revoked_keys: BTreeSet<String>,
    /// Optional bearer token required by pin/revoke admin endpoints.
    pub admin_token: Option<String>,
}

impl Default for RegistryPolicy {
    fn default() -> Self {
        Self {
            require_signatures: true,
            pin_first_use: true,
            pinned: BTreeMap::new(),
            revoked_publishers: BTreeSet::new(),
            revoked_keys: BTreeSet::new(),
            admin_token: None,
        }
    }
}

/// Resource bounds for the in-memory artifact blob store.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RegistryLimits {
    /// Maximum size of one uploaded blob.
    pub max_blob_bytes: usize,
    /// Maximum total size of all retained blobs.
    pub max_total_blob_bytes: usize,
}

impl Default for RegistryLimits {
    fn default() -> Self {
        Self {
            max_blob_bytes: 512 * 1024 * 1024,
            max_total_blob_bytes: 4 * 1024 * 1024 * 1024,
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PublisherPolicy {
    pub pinned: BTreeMap<String, String>,
    pub revoked_publishers: BTreeSet<String>,
    pub revoked_keys: BTreeSet<String>,
}

#[derive(Clone)]
pub struct RegistryState {
    index: Arc<RwLock<RegistryIndex>>,
    policy: RegistryPolicy,
    publishers: Arc<RwLock<PublisherPolicy>>,
    /// Durable accounts, pinned keys and the transparency log.
    publisher_store: Option<Arc<Mutex<PublisherStore>>>,
    blobs: Arc<RwLock<BTreeMap<String, Vec<u8>>>>,
    blob_bytes: Arc<AtomicU64>,
    limits: RegistryLimits,
}

pub fn router(index: RegistryIndex) -> Router {
    router_with_policy(index, RegistryPolicy::default())
}

pub fn router_with_policy(index: RegistryIndex, policy: RegistryPolicy) -> Router {
    router_with_publisher_store(index, policy, None).expect("registry router without a store")
}

pub fn router_with_limits(index: RegistryIndex, limits: RegistryLimits) -> Router {
    router_with_publisher_store_and_limits(index, RegistryPolicy::default(), None, limits)
        .expect("registry router without a store")
}

/// Build a registry with an optional durable publisher store. The store path is
/// opened at startup, seeded from preconfigured pins/revocations, and saved on
/// every account/key change.
pub fn router_with_publisher_store(
    index: RegistryIndex,
    policy: RegistryPolicy,
    publisher_store: Option<PathBuf>,
) -> anyhow::Result<Router> {
    router_with_publisher_store_and_limits(
        index,
        policy,
        publisher_store,
        RegistryLimits::default(),
    )
}

pub fn router_with_publisher_store_and_limits(
    index: RegistryIndex,
    policy: RegistryPolicy,
    publisher_store: Option<PathBuf>,
    limits: RegistryLimits,
) -> anyhow::Result<Router> {
    let publishers = PublisherPolicy {
        pinned: policy.pinned.clone(),
        revoked_publishers: policy.revoked_publishers.clone(),
        revoked_keys: policy.revoked_keys.clone(),
    };
    let publisher_store = match publisher_store {
        Some(path) => {
            let mut store = PublisherStore::open(&path)?;
            let now = now_unix();
            for (name, key) in &policy.pinned {
                if store.account(name).is_none() {
                    store.create_account(name, None, now)?;
                }
                let already = store
                    .account(name)
                    .is_some_and(|account| account.keys.iter().any(|k| &k.public_key == key));
                if !already {
                    store.add_key(name, key, now)?;
                }
            }
            for name in &policy.revoked_publishers {
                if !store.revoked_publishers.contains(name) {
                    store.revoke_publisher(name, Some("registry policy"), now)?;
                }
            }
            for key in &policy.revoked_keys {
                store.revoke_public_key(key, Some("registry policy"), now)?;
            }
            store.save_to(&path)?;
            Some(Arc::new(Mutex::new(store)))
        }
        None => None,
    };
    let state = RegistryState {
        index: Arc::new(RwLock::new(index)),
        policy,
        publishers: Arc::new(RwLock::new(publishers)),
        publisher_store,
        blobs: Arc::new(RwLock::new(BTreeMap::new())),
        blob_bytes: Arc::new(AtomicU64::new(0)),
        limits,
    };
    Ok(Router::new()
        .route("/health", get(health))
        .route("/v1/index", get(get_index))
        .route("/v1/packages", get(get_index).post(publish))
        .route("/v1/packages/{name}/{version}", get(get_package))
        .route("/v1/publishers", get(list_publishers))
        .route("/v1/publishers/{name}/pin", post(pin_publisher))
        .route("/v1/publishers/{name}/revoke", post(revoke_publisher))
        .route("/v1/publishers/{name}/rotate", post(rotate_publisher))
        .route("/v1/blobs/{hash}", put(put_blob).get(get_blob))
        .route("/v1/publisher-accounts", get(list_publisher_accounts))
        .route("/v1/publishers/transparency", get(transparency_log))
        .layer(DefaultBodyLimit::max(limits.max_blob_bytes.max(1)))
        .with_state(state))
}

fn now_unix() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0)
}

pub async fn run(bind: &str, index: RegistryIndex) -> anyhow::Result<()> {
    run_with_policy(bind, index, RegistryPolicy::default()).await
}

pub async fn run_with_policy(
    bind: &str,
    index: RegistryIndex,
    policy: RegistryPolicy,
) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind).await?;
    info!(
        bind,
        require_signatures = policy.require_signatures,
        "saqima registry listening"
    );
    axum::serve(listener, router_with_policy(index, policy)).await?;
    Ok(())
}

/// Run the registry with a durable publisher store.
pub async fn run_with_publisher_store(
    bind: &str,
    index: RegistryIndex,
    policy: RegistryPolicy,
    publisher_store: PathBuf,
) -> anyhow::Result<()> {
    let app = router_with_publisher_store(index, policy, Some(publisher_store))?;
    let listener = tokio::net::TcpListener::bind(bind).await?;
    info!(bind, "saqima registry listening");
    axum::serve(listener, app).await?;
    Ok(())
}

#[derive(Debug)]
pub struct RegistryError {
    status: StatusCode,
    message: String,
}

impl IntoResponse for RegistryError {
    fn into_response(self) -> Response {
        (self.status, Json(json!({ "error": self.message }))).into_response()
    }
}

async fn health() -> Json<serde_json::Value> {
    Json(json!({ "status": "ok", "service": "saqima-registry" }))
}

async fn get_index(
    State(state): State<RegistryState>,
) -> Result<Json<RegistryIndex>, RegistryError> {
    let index = state.index.read().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "registry lock poisoned".to_string(),
    })?;
    Ok(Json(index.clone()))
}

async fn get_package(
    State(state): State<RegistryState>,
    Path((name, version)): Path<(String, String)>,
) -> Result<Json<RegistryPackage>, RegistryError> {
    let index = state.index.read().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "registry lock poisoned".to_string(),
    })?;
    index
        .package(&name, &version)
        .cloned()
        .map(Json)
        .ok_or_else(|| RegistryError {
            status: StatusCode::NOT_FOUND,
            message: format!("package `{name} {version}` not found"),
        })
}

async fn publish(
    State(state): State<RegistryState>,
    Json(package): Json<RegistryPackage>,
) -> Result<(StatusCode, Json<RegistryPackage>), RegistryError> {
    let validation = RegistryIndex {
        packages: vec![package.clone()],
    };
    validation.validate().map_err(|error| RegistryError {
        status: StatusCode::BAD_REQUEST,
        message: error.to_string(),
    })?;
    package
        .verify_signature(state.policy.require_signatures)
        .map_err(|error| RegistryError {
            status: StatusCode::BAD_REQUEST,
            message: error.to_string(),
        })?;
    if let (Some(store), Some(signature)) = (&state.publisher_store, &package.signature) {
        let mut store = store.lock().map_err(|_| RegistryError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "publisher store lock poisoned".to_string(),
        })?;
        let now = now_unix();
        if state.policy.pin_first_use {
            if store.account(&signature.publisher).is_none() {
                store
                    .create_account(&signature.publisher, None, now)
                    .map_err(store_error)?;
            }
            let needs_key = store
                .account(&signature.publisher)
                .is_some_and(|account| account.keys.is_empty());
            if needs_key {
                store
                    .add_key(&signature.publisher, &signature.public_key, now)
                    .map_err(store_error)?;
            }
        }
        store
            .verify_package(&package, state.policy.require_signatures)
            .map_err(store_error)?;
        store.save().map_err(store_error)?;
    }
    if let Some(signature) = &package.signature {
        let mut publishers = state.publishers.write().map_err(|_| RegistryError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "publisher lock poisoned".to_string(),
        })?;
        if publishers.revoked_publishers.contains(&signature.publisher) {
            return Err(RegistryError {
                status: StatusCode::BAD_REQUEST,
                message: format!("publisher `{}` is revoked", signature.publisher),
            });
        }
        if publishers.revoked_keys.contains(&signature.public_key) {
            return Err(RegistryError {
                status: StatusCode::BAD_REQUEST,
                message: "publisher key is revoked".to_string(),
            });
        }
        match publishers.pinned.get(&signature.publisher) {
            Some(pinned) if pinned != &signature.public_key => {
                return Err(RegistryError {
                    status: StatusCode::BAD_REQUEST,
                    message: format!(
                        "publisher `{}` is pinned to a different public key",
                        signature.publisher
                    ),
                });
            }
            Some(_) => {}
            None if state.policy.pin_first_use => {
                publishers
                    .pinned
                    .insert(signature.publisher.clone(), signature.public_key.clone());
            }
            None => {}
        }
    }

    if !package.artifacts.is_empty() {
        let blobs = state.blobs.read().map_err(|_| RegistryError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "blob lock poisoned".to_string(),
        })?;
        for artifact in &package.artifacts {
            let key = artifact.content_hash.to_hex();
            if !blobs.contains_key(&key) {
                return Err(RegistryError {
                    status: StatusCode::BAD_REQUEST,
                    message: format!("missing artifact blob {} for `{}`", key, artifact.kind),
                });
            }
        }
    }
    let mut index = state.index.write().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "registry lock poisoned".to_string(),
    })?;
    if index.package(&package.name, &package.version).is_some() {
        return Err(RegistryError {
            status: StatusCode::CONFLICT,
            message: format!(
                "package `{} {}` already exists and is immutable",
                package.name, package.version
            ),
        });
    }
    index.packages.push(package.clone());
    drop(index);
    if let (Some(store), Some(_)) = (&state.publisher_store, &package.signature) {
        let mut store = store.lock().map_err(|_| RegistryError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "publisher store lock poisoned".to_string(),
        })?;
        store
            .record_package(&package, now_unix())
            .map_err(store_error)?;
        store.save().map_err(store_error)?;
    }
    Ok((StatusCode::CREATED, Json(package)))
}

#[derive(Debug, serde::Deserialize)]
pub struct PinPublisherRequest {
    pub public_key: String,
}

#[derive(Debug, Default, serde::Deserialize)]
pub struct RevokePublisherRequest {
    #[serde(default)]
    pub public_key: Option<String>,
}

fn authorize_admin(state: &RegistryState, headers: &HeaderMap) -> Result<(), RegistryError> {
    let Some(expected) = state
        .policy
        .admin_token
        .as_deref()
        .filter(|token| !token.is_empty())
    else {
        // Failing closed prevents an unauthenticated deployment from letting
        // anyone rewrite publisher pins, rotate keys or revoke publishers.
        return Err(RegistryError {
            status: StatusCode::FORBIDDEN,
            message: "registry admin token is not configured".to_string(),
        });
    };
    let provided = headers
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .map(str::trim)
        .unwrap_or_default();
    let matches = provided.len() == expected.len()
        && provided
            .bytes()
            .zip(expected.bytes())
            .fold(0u8, |difference, (left, right)| difference | (left ^ right))
            == 0;
    if matches {
        Ok(())
    } else {
        Err(RegistryError {
            status: StatusCode::UNAUTHORIZED,
            message: "registry admin token is missing or invalid".to_string(),
        })
    }
}

async fn list_publishers(
    State(state): State<RegistryState>,
) -> Result<Json<PublisherPolicy>, RegistryError> {
    let publishers = state.publishers.read().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher lock poisoned".to_string(),
    })?;
    Ok(Json(publishers.clone()))
}

async fn pin_publisher(
    State(state): State<RegistryState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(request): Json<PinPublisherRequest>,
) -> Result<Json<PublisherPolicy>, RegistryError> {
    authorize_admin(&state, &headers)?;
    let key = request.public_key.trim().to_ascii_lowercase();
    if key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(RegistryError {
            status: StatusCode::BAD_REQUEST,
            message: "public_key must be 32 bytes of lowercase/uppercase hex".to_string(),
        });
    }
    let mut publishers = state.publishers.write().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher lock poisoned".to_string(),
    })?;
    if publishers.revoked_publishers.contains(&name) {
        return Err(RegistryError {
            status: StatusCode::BAD_REQUEST,
            message: format!("publisher `{name}` is revoked"),
        });
    }
    if let Some(store) = &state.publisher_store {
        let mut store = store.lock().map_err(|_| RegistryError {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            message: "publisher store lock poisoned".to_string(),
        })?;
        if store.revoked_publishers.contains(&name) {
            return Err(RegistryError {
                status: StatusCode::BAD_REQUEST,
                message: format!("publisher `{name}` is revoked"),
            });
        }
        let now = now_unix();
        if store.account(&name).is_none() {
            store
                .create_account(&name, None, now)
                .map_err(store_error)?;
        }
        let already = store
            .account(&name)
            .is_some_and(|account| account.keys.iter().any(|k| k.public_key == key));
        if !already {
            store.add_key(&name, &key, now).map_err(store_error)?;
        }
        store.save().map_err(store_error)?;
    }
    publishers.pinned.insert(name, key);
    Ok(Json(publishers.clone()))
}

async fn rotate_publisher(
    State(state): State<RegistryState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    Json(request): Json<PinPublisherRequest>,
) -> Result<Json<PublisherPolicy>, RegistryError> {
    authorize_admin(&state, &headers)?;
    let key = request.public_key.trim().to_ascii_lowercase();
    if key.len() != 64 || !key.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(RegistryError {
            status: StatusCode::BAD_REQUEST,
            message: "public_key must be 32 bytes of lowercase/uppercase hex".to_string(),
        });
    }
    let Some(store) = &state.publisher_store else {
        return Err(RegistryError {
            status: StatusCode::BAD_REQUEST,
            message: "durable publisher store is not configured".to_string(),
        });
    };
    let mut store = store.lock().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher store lock poisoned".to_string(),
    })?;
    if store.account(&name).is_none() {
        return Err(RegistryError {
            status: StatusCode::NOT_FOUND,
            message: format!("publisher `{name}` has no account"),
        });
    }
    store
        .rotate_key(&name, &key, now_unix())
        .map_err(store_error)?;
    store.save().map_err(store_error)?;
    let mut publishers = state.publishers.write().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher lock poisoned".to_string(),
    })?;
    publishers.pinned.insert(name, key);
    Ok(Json(publishers.clone()))
}

async fn revoke_publisher(
    State(state): State<RegistryState>,
    Path(name): Path<String>,
    headers: HeaderMap,
    request: Option<Json<RevokePublisherRequest>>,
) -> Result<Json<PublisherPolicy>, RegistryError> {
    authorize_admin(&state, &headers)?;
    let mut publishers = state.publishers.write().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher lock poisoned".to_string(),
    })?;
    match request.and_then(|Json(request)| request.public_key) {
        Some(key) => {
            let key = key.trim().to_ascii_lowercase();
            if let Some(store) = &state.publisher_store {
                let mut store = store.lock().map_err(|_| RegistryError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    message: "publisher store lock poisoned".to_string(),
                })?;
                store
                    .revoke_public_key(&key, Some("registry revocation"), now_unix())
                    .map_err(store_error)?;
                store.save().map_err(store_error)?;
            }
            publishers.revoked_keys.insert(key);
        }
        None => {
            if let Some(store) = &state.publisher_store {
                let mut store = store.lock().map_err(|_| RegistryError {
                    status: StatusCode::INTERNAL_SERVER_ERROR,
                    message: "publisher store lock poisoned".to_string(),
                })?;
                if !store.revoked_publishers.contains(&name) {
                    store
                        .revoke_publisher(&name, Some("registry revocation"), now_unix())
                        .map_err(store_error)?;
                    store.save().map_err(store_error)?;
                }
            }
            publishers.revoked_publishers.insert(name);
        }
    }
    Ok(Json(publishers.clone()))
}

fn store_error(error: saqima_package::PackageError) -> RegistryError {
    RegistryError {
        status: StatusCode::BAD_REQUEST,
        message: error.to_string(),
    }
}

async fn list_publisher_accounts(
    State(state): State<RegistryState>,
) -> Result<Json<serde_json::Value>, RegistryError> {
    let Some(store) = &state.publisher_store else {
        return Ok(Json(json!({ "accounts": {} })));
    };
    let store = store.lock().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher store lock poisoned".to_string(),
    })?;
    Ok(Json(json!({
        "schema_version": store.schema_version,
        "accounts": store.accounts,
    })))
}

async fn transparency_log(
    State(state): State<RegistryState>,
) -> Result<Json<serde_json::Value>, RegistryError> {
    let Some(store) = &state.publisher_store else {
        return Ok(Json(json!({ "entries": [] })));
    };
    let store = store.lock().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "publisher store lock poisoned".to_string(),
    })?;
    store.verify_log().map_err(store_error)?;
    Ok(Json(json!({
        "schema_version": store.schema_version,
        "entries": store.log,
    })))
}

async fn put_blob(
    State(state): State<RegistryState>,
    Path(hash): Path<String>,
    body: Bytes,
) -> Result<StatusCode, RegistryError> {
    let expected = ContentHash::from_hex(&hash).map_err(|error| RegistryError {
        status: StatusCode::BAD_REQUEST,
        message: format!("invalid blob hash: {error}"),
    })?;
    let actual = ContentHash::new(hash_bytes(&body));
    if actual != expected {
        return Err(RegistryError {
            status: StatusCode::BAD_REQUEST,
            message: format!("blob hash mismatch: path {expected}, body {actual}"),
        });
    }
    if body.len() > state.limits.max_blob_bytes {
        return Err(RegistryError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: format!(
                "blob is {} bytes, limit is {}",
                body.len(),
                state.limits.max_blob_bytes
            ),
        });
    }
    let key = expected.to_hex();
    let mut blobs = state.blobs.write().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "blob lock poisoned".to_string(),
    })?;
    let existing = blobs.get(&key).map_or(0, Vec::len) as u64;
    let retained = state.blob_bytes.load(Ordering::Relaxed);
    let next = retained
        .saturating_sub(existing)
        .saturating_add(body.len() as u64);
    if next > state.limits.max_total_blob_bytes as u64 {
        return Err(RegistryError {
            status: StatusCode::PAYLOAD_TOO_LARGE,
            message: format!(
                "blob store would retain {next} bytes, limit is {}",
                state.limits.max_total_blob_bytes
            ),
        });
    }
    blobs.insert(key, body.to_vec());
    state.blob_bytes.store(next, Ordering::Relaxed);
    Ok(StatusCode::CREATED)
}

async fn get_blob(
    State(state): State<RegistryState>,
    Path(hash): Path<String>,
) -> Result<Response, RegistryError> {
    let blobs = state.blobs.read().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "blob lock poisoned".to_string(),
    })?;
    let bytes = blobs
        .get(&hash.to_ascii_lowercase())
        .cloned()
        .ok_or_else(|| RegistryError {
            status: StatusCode::NOT_FOUND,
            message: format!("artifact blob `{hash}` not found"),
        })?;
    let mut response = Response::new(Body::from(bytes));
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        header::HeaderValue::from_static("application/octet-stream"),
    );
    Ok(response)
}

/// Blocking HTTP client for the registry.
#[derive(Debug, Clone)]
pub struct RegistryClient {
    base_url: String,
}

impl RegistryClient {
    pub fn new(base_url: impl Into<String>) -> Self {
        Self {
            base_url: base_url.into().trim_end_matches('/').to_string(),
        }
    }

    pub fn fetch_index(&self) -> Result<RegistryIndex, String> {
        let response = ureq::get(&format!("{}/v1/index", self.base_url))
            .call()
            .map_err(|error| error.to_string())?;
        response.into_json().map_err(|error| error.to_string())
    }

    pub fn fetch_verified_index(&self, require_signatures: bool) -> Result<RegistryIndex, String> {
        let index = self.fetch_index()?;
        index
            .verify_signatures(require_signatures)
            .map_err(|error| error.to_string())?;
        Ok(index)
    }

    pub fn package(&self, name: &str, version: &str) -> Result<RegistryPackage, String> {
        let response = ureq::get(&format!("{}/v1/packages/{name}/{version}", self.base_url))
            .call()
            .map_err(|error| error.to_string())?;
        let package: RegistryPackage = response.into_json().map_err(|error| error.to_string())?;
        package
            .verify_signature(false)
            .map_err(|error| error.to_string())?;
        Ok(package)
    }

    pub fn publish(&self, package: &RegistryPackage) -> Result<RegistryPackage, String> {
        package
            .verify_signature(true)
            .map_err(|error| error.to_string())?;
        let response = ureq::post(&format!("{}/v1/packages", self.base_url))
            .send_json(package)
            .map_err(|error| error.to_string())?;
        response.into_json().map_err(|error| error.to_string())
    }

    pub fn publishers(&self) -> Result<PublisherPolicy, String> {
        let response = ureq::get(&format!("{}/v1/publishers", self.base_url))
            .call()
            .map_err(|error| error.to_string())?;
        response.into_json().map_err(|error| error.to_string())
    }

    pub fn pin_publisher(
        &self,
        publisher: &str,
        public_key: &str,
        admin_token: Option<&str>,
    ) -> Result<PublisherPolicy, String> {
        let mut request = ureq::post(&format!("{}/v1/publishers/{publisher}/pin", self.base_url));
        if let Some(token) = admin_token {
            request = request.set("authorization", &format!("Bearer {token}"));
        }
        let response = request
            .send_json(serde_json::json!({ "public_key": public_key }))
            .map_err(|error| error.to_string())?;
        response.into_json().map_err(|error| error.to_string())
    }

    pub fn revoke_publisher(
        &self,
        publisher: &str,
        public_key: Option<&str>,
        admin_token: Option<&str>,
    ) -> Result<PublisherPolicy, String> {
        let mut request = ureq::post(&format!(
            "{}/v1/publishers/{publisher}/revoke",
            self.base_url
        ));
        if let Some(token) = admin_token {
            request = request.set("authorization", &format!("Bearer {token}"));
        }
        let response = request
            .send_json(serde_json::json!({ "public_key": public_key }))
            .map_err(|error| error.to_string())?;
        response.into_json().map_err(|error| error.to_string())
    }
    /// Upload bytes under their BLAKE3 digest and return the digest.
    pub fn put_blob(&self, bytes: &[u8]) -> Result<ContentHash, String> {
        let hash = ContentHash::new(hash_bytes(bytes));
        self.put_blob_with_hash(&hash, bytes)?;
        Ok(hash)
    }

    pub fn put_blob_with_hash(&self, hash: &ContentHash, bytes: &[u8]) -> Result<(), String> {
        let actual = ContentHash::new(hash_bytes(bytes));
        if actual != *hash {
            return Err(format!("blob bytes hash to {actual}, expected {hash}"));
        }
        ureq::put(&format!("{}/v1/blobs/{hash}", self.base_url))
            .send_bytes(bytes)
            .map_err(|error| error.to_string())?;
        Ok(())
    }

    pub fn get_blob(&self, hash: &ContentHash) -> Result<Vec<u8>, String> {
        let response = ureq::get(&format!("{}/v1/blobs/{hash}", self.base_url))
            .call()
            .map_err(|error| error.to_string())?;
        let mut bytes = Vec::new();
        response
            .into_reader()
            .read_to_end(&mut bytes)
            .map_err(|error| error.to_string())?;
        let actual = ContentHash::new(hash_bytes(&bytes));
        if actual != *hash {
            return Err(format!(
                "downloaded blob hash {actual} does not match {hash}"
            ));
        }
        Ok(bytes)
    }
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use axum::response::Response;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

    async fn body_json<T: for<'de> serde::Deserialize<'de>>(response: Response) -> T {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    use saqima_package::PackageSigner;

    use super::*;

    fn package(name: &str, version: &str, checksum: &str) -> RegistryPackage {
        RegistryPackage {
            name: name.to_string(),
            version: version.to_string(),
            source: "registry+https://packages.saqima.dev".to_string(),
            checksum: Some(checksum.to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: Default::default(),
            source_files: Default::default(),
            artifacts: Vec::new(),
            signature: None,
        }
    }

    fn signer() -> PackageSigner {
        PackageSigner::from_seed("alice", [3u8; 32]).unwrap()
    }

    fn signed_package(name: &str, version: &str, checksum: &str) -> RegistryPackage {
        let mut package = package(name, version, checksum);
        signer().sign_package(&mut package).unwrap();
        package
    }

    fn index() -> RegistryIndex {
        RegistryIndex {
            packages: vec![package("math", "1.2.0", "math-1.2.0")],
        }
    }

    fn signed_index() -> RegistryIndex {
        let mut index = index();
        for package in &mut index.packages {
            signer().sign_package(package).unwrap();
        }
        index
    }

    #[tokio::test]
    async fn serves_index_and_metadata() {
        let app = router(index());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/index")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/packages/math/1.2.0")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let package: RegistryPackage =
            serde_json::from_slice(&response.into_body().collect().await.unwrap().to_bytes())
                .unwrap();
        assert_eq!(package.name, "math");
    }

    #[tokio::test]
    async fn publishes_signed_packages_and_rejects_duplicates() {
        let app = router(index());
        let package = signed_package("network", "2.0.0", "network-2.0.0");
        let body = serde_json::to_vec(&package).unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/packages")
                    .header("content-type", "application/json")
                    .body(Body::from(body.clone()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/packages")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
    }

    #[tokio::test]
    async fn rejects_unsigned_and_tampered_publishes() {
        let app = router(index());
        let unsigned = package("unsigned", "1.0.0", "unsigned-1");
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/packages")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&unsigned).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let mut tampered = signed_package("tampered", "1.0.0", "tampered-1");
        tampered.checksum = Some("tampered-evil".to_string());
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/packages")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&tampered).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn dev_policy_can_allow_unsigned_publishes() {
        let app = router_with_policy(
            index(),
            RegistryPolicy {
                require_signatures: false,
                ..RegistryPolicy::default()
            },
        );
        let unsigned = package("unsigned", "1.0.0", "unsigned-1");
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/packages")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&unsigned).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
    }
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn client_publishes_signed_package_and_fetches_verified_index() {
        let app = router(signed_index());
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let server = tokio::spawn(async move {
            let listener = tokio::net::TcpListener::from_std(listener).unwrap();
            axum::serve(listener, app).await.unwrap();
        });
        let result = tokio::task::spawn_blocking(move || {
            let client = RegistryClient::new(format!("http://{address}"));
            let package = signed_package("network", "2.0.0", "network-2.0.0");
            let published = client.publish(&package).expect("publish signed package");
            assert_eq!(published.name, "network");
            let index = client.fetch_verified_index(true).expect("verified index");
            assert!(index.package("network", "2.0.0").is_some());
            assert_eq!(index.signed_count(), 2);

            let mut unsigned = package;
            unsigned.signature = None;
            assert!(client.publish(&unsigned).is_err());
        })
        .await;
        server.abort();
        result.unwrap();
    }
    fn publish_request(package: &RegistryPackage) -> Request<Body> {
        Request::builder()
            .method("POST")
            .uri("/v1/packages")
            .header("content-type", "application/json")
            .body(Body::from(serde_json::to_vec(package).unwrap()))
            .unwrap()
    }

    #[tokio::test]
    async fn publish_pins_the_first_key_and_rejects_key_changes() {
        let app = router(index());
        let mut first = package("alpha", "1.0.0", "alpha-1");
        signer().sign_package(&mut first).unwrap();
        let response = app.clone().oneshot(publish_request(&first)).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let mut second = package("alpha", "1.1.0", "alpha-2");
        PackageSigner::from_seed("alice", [4u8; 32])
            .unwrap()
            .sign_package(&mut second)
            .unwrap();
        let response = app.clone().oneshot(publish_request(&second)).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&body).contains("pinned"));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/publishers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let publishers: PublisherPolicy = body_json(response).await;
        assert_eq!(
            publishers.pinned.get("alice"),
            Some(&signer().public_key_hex())
        );
    }

    #[tokio::test]
    async fn revoked_publishers_and_keys_are_rejected() {
        let revoked_key = signer().public_key_hex();
        let policy = RegistryPolicy {
            revoked_publishers: std::collections::BTreeSet::from(["mallory".to_string()]),
            revoked_keys: std::collections::BTreeSet::from([revoked_key]),
            ..RegistryPolicy::default()
        };
        let app = router_with_policy(index(), policy);

        let mut mallory = package("mallory-pkg", "1.0.0", "mallory-1");
        PackageSigner::from_seed("mallory", [5u8; 32])
            .unwrap()
            .sign_package(&mut mallory)
            .unwrap();
        let response = app
            .clone()
            .oneshot(publish_request(&mallory))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let mut revoked = package("alpha", "1.0.0", "alpha-1");
        signer().sign_package(&mut revoked).unwrap();
        let response = app.oneshot(publish_request(&revoked)).await.unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn admin_endpoints_fail_closed_without_a_configured_token() {
        let app = router(index());
        let pin_body = serde_json::json!({ "public_key": signer().public_key_hex() });
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/publishers/alice/pin")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&pin_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::FORBIDDEN);
    }

    #[tokio::test]
    async fn admin_pin_and_revoke_require_a_token() {
        let policy = RegistryPolicy {
            admin_token: Some("admin-secret".to_string()),
            pin_first_use: false,
            ..RegistryPolicy::default()
        };
        let app = router_with_policy(index(), policy);
        let pin_body = serde_json::json!({ "public_key": signer().public_key_hex() });

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/publishers/alice/pin")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&pin_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/publishers/alice/pin")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer admin-secret")
                    .body(Body::from(serde_json::to_vec(&pin_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let mut other_key = package("alpha", "1.0.0", "alpha-1");
        PackageSigner::from_seed("alice", [6u8; 32])
            .unwrap()
            .sign_package(&mut other_key)
            .unwrap();
        let response = app
            .clone()
            .oneshot(publish_request(&other_key))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/publishers/mallory/revoke")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer admin-secret")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let publishers: PublisherPolicy = body_json(response).await;
        assert!(publishers.revoked_publishers.contains("mallory"));
    }
    #[tokio::test]
    async fn blob_store_roundtrips_and_rejects_tampering() {
        let app = router(index());
        let bytes = b"signed binary payload";
        let hash = ContentHash::new(hash_bytes(bytes));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/blobs/{hash}"))
                    .body(Body::from(bytes.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/blobs/{hash}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let downloaded = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&downloaded[..], bytes);

        let wrong = ContentHash::new([9u8; 32]);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/blobs/{wrong}"))
                    .body(Body::from(bytes.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/blobs/{wrong}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn blob_store_enforces_per_blob_and_total_limits() {
        let app = router_with_limits(
            index(),
            RegistryLimits {
                max_blob_bytes: 4,
                max_total_blob_bytes: 6,
            },
        );
        let put = |bytes: &'static [u8]| {
            let app = app.clone();
            async move {
                let hash = ContentHash::new(hash_bytes(bytes));
                app.oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri(format!("/v1/blobs/{hash}"))
                        .body(Body::from(bytes))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
            }
        };

        let first = b"1234";
        assert_eq!(put(first).await, StatusCode::CREATED);
        // Re-uploading the same immutable blob must not consume quota twice.
        assert_eq!(put(first).await, StatusCode::CREATED);
        assert_eq!(put(b"12345").await, StatusCode::PAYLOAD_TOO_LARGE);
        assert_eq!(put(b"56").await, StatusCode::CREATED);
        assert_eq!(put(b"7").await, StatusCode::PAYLOAD_TOO_LARGE);
    }

    #[tokio::test]
    async fn publish_requires_declared_artifact_blobs() {
        let app = router(index());
        let bytes = b"object bytes";
        let hash = ContentHash::new(hash_bytes(bytes));
        let mut package = package("binary-pkg", "1.0.0", "binary-1");
        package.artifacts.push(saqima_package::RegistryArtifact {
            kind: "object".to_string(),
            target: "host".to_string(),
            abi: "1.0".to_string(),
            optimization: "release".to_string(),
            content_hash: hash,
        });
        signer().sign_package(&mut package).unwrap();

        let response = app
            .clone()
            .oneshot(publish_request(&package))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert!(String::from_utf8_lossy(&body).contains("missing artifact blob"));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/blobs/{hash}"))
                    .body(Body::from(bytes.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app.oneshot(publish_request(&package)).await.unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    async fn publish_package(app: Router, package: &RegistryPackage) -> StatusCode {
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/packages")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(package).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        response.status()
    }

    #[tokio::test]
    async fn durable_publisher_store_pins_keys_and_survives_restart() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publishers.json");
        let app =
            router_with_publisher_store(index(), RegistryPolicy::default(), Some(path.clone()))
                .unwrap();
        assert_eq!(
            publish_package(
                app.clone(),
                &signed_package("network", "2.0.0", "network-2")
            )
            .await,
            StatusCode::CREATED
        );
        assert_eq!(
            publish_package(
                app.clone(),
                &signed_package("network", "2.1.0", "network-3")
            )
            .await,
            StatusCode::CREATED
        );

        let mut other = package("evil", "1.0.0", "evil-1");
        PackageSigner::from_seed("alice", [4u8; 32])
            .unwrap()
            .sign_package(&mut other)
            .unwrap();
        assert_eq!(publish_package(app, &other).await, StatusCode::BAD_REQUEST);

        let persisted = PublisherStore::open(&path).unwrap();
        persisted.verify_log().unwrap();
        let account = persisted.account("alice").expect("durable account");
        assert_eq!(account.keys.len(), 1);
        assert_eq!(
            persisted
                .log
                .iter()
                .filter(|entry| entry.action == "package-published")
                .count(),
            2
        );

        let restarted =
            router_with_publisher_store(index(), RegistryPolicy::default(), Some(path)).unwrap();
        let response = restarted
            .oneshot(
                Request::builder()
                    .uri("/v1/publisher-accounts")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let accounts: serde_json::Value = body_json(response).await;
        assert_eq!(
            accounts["accounts"]["alice"]["keys"]
                .as_array()
                .unwrap()
                .len(),
            1
        );

        let restarted = router_with_publisher_store(
            index(),
            RegistryPolicy::default(),
            Some(directory.path().join("publishers.json")),
        )
        .unwrap();
        let response = restarted
            .oneshot(
                Request::builder()
                    .uri("/v1/publishers/transparency")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let log: serde_json::Value = body_json(response).await;
        assert!(log["entries"].as_array().unwrap().len() >= 4);
    }

    #[tokio::test]
    async fn durable_revocation_blocks_later_publishes_and_is_logged() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publishers.json");
        let policy = RegistryPolicy {
            admin_token: Some("admin-secret".to_string()),
            ..RegistryPolicy::default()
        };
        let app = router_with_publisher_store(index(), policy, Some(path.clone())).unwrap();
        assert_eq!(
            publish_package(
                app.clone(),
                &signed_package("network", "2.0.0", "network-2")
            )
            .await,
            StatusCode::CREATED
        );
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/publishers/alice/revoke")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer admin-secret")
                    .body(Body::from("{}"))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert_eq!(
            publish_package(app, &signed_package("network", "2.1.0", "network-3")).await,
            StatusCode::BAD_REQUEST
        );

        let store = PublisherStore::open(&path).unwrap();
        assert!(store.revoked_publishers.contains("alice"));
        assert!(store
            .account("alice")
            .unwrap()
            .keys
            .iter()
            .all(|key| !key.is_active()));
        assert_eq!(store.log.last().unwrap().action, "publisher-revoked");
        store.verify_log().unwrap();
    }

    #[tokio::test]
    async fn durable_store_rejects_unknown_publishers_when_first_use_is_disabled() {
        let directory = tempfile::tempdir().unwrap();
        let policy = RegistryPolicy {
            pin_first_use: false,
            ..RegistryPolicy::default()
        };
        let app = router_with_publisher_store(
            index(),
            policy,
            Some(directory.path().join("publishers.json")),
        )
        .unwrap();
        assert_eq!(
            publish_package(app, &signed_package("network", "2.0.0", "network-2")).await,
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn durable_rotation_retires_the_old_key() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publishers.json");
        let policy = RegistryPolicy {
            admin_token: Some("admin-secret".to_string()),
            ..RegistryPolicy::default()
        };
        let app = router_with_publisher_store(index(), policy, Some(path.clone())).unwrap();
        assert_eq!(
            publish_package(
                app.clone(),
                &signed_package("network", "2.0.0", "network-2")
            )
            .await,
            StatusCode::CREATED
        );
        let next = PackageSigner::from_seed("alice", [11u8; 32]).unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/publishers/alice/rotate")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer admin-secret")
                    .body(Body::from(
                        serde_json::json!({ "public_key": next.public_key_hex() }).to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let mut new_package = package("network", "2.1.0", "network-3");
        next.sign_package(&mut new_package).unwrap();
        assert_eq!(
            publish_package(app.clone(), &new_package).await,
            StatusCode::CREATED
        );
        assert_eq!(
            publish_package(app, &signed_package("network", "2.2.0", "network-4")).await,
            StatusCode::BAD_REQUEST
        );

        let store = PublisherStore::open(&path).unwrap();
        let account = store.account("alice").unwrap();
        assert_eq!(account.keys.len(), 2);
        assert!(!account.keys[0].is_active());
        assert!(account.keys[1].is_active());
        assert_eq!(account.keys[1].rotation, 1);
        store.verify_log().unwrap();
    }

    #[test]
    fn malformed_publisher_store_is_reported_at_startup() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publishers.json");
        std::fs::write(&path, b"not-json").unwrap();
        assert!(
            router_with_publisher_store(index(), RegistryPolicy::default(), Some(path)).is_err()
        );
    }
}
