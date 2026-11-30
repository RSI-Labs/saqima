//! Minimal package registry service and client.
//!
//! The registry is deliberately small and self-hostable: it serves a
//! `RegistryIndex` and accepts immutable package metadata. Artifact blobs live
//! in the Global Manager CAS; the registry records their checksums.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::sync::{Arc, RwLock};

use axum::body::{Body, Bytes};
use axum::extract::{Path, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post, put};
use axum::{Json, Router};
use saqima_common::{hash_bytes, ContentHash};
use saqima_package::{RegistryIndex, RegistryPackage};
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
    blobs: Arc<RwLock<BTreeMap<String, Vec<u8>>>>,
}

pub fn router(index: RegistryIndex) -> Router {
    router_with_policy(index, RegistryPolicy::default())
}

pub fn router_with_policy(index: RegistryIndex, policy: RegistryPolicy) -> Router {
    let publishers = PublisherPolicy {
        pinned: policy.pinned.clone(),
        revoked_publishers: policy.revoked_publishers.clone(),
        revoked_keys: policy.revoked_keys.clone(),
    };
    let state = RegistryState {
        index: Arc::new(RwLock::new(index)),
        policy,
        publishers: Arc::new(RwLock::new(publishers)),
        blobs: Arc::new(RwLock::new(BTreeMap::new())),
    };
    Router::new()
        .route("/health", get(health))
        .route("/v1/index", get(get_index))
        .route("/v1/packages", get(get_index).post(publish))
        .route("/v1/packages/{name}/{version}", get(get_package))
        .route("/v1/publishers", get(list_publishers))
        .route("/v1/publishers/{name}/pin", post(pin_publisher))
        .route("/v1/publishers/{name}/revoke", post(revoke_publisher))
        .route("/v1/blobs/{hash}", put(put_blob).get(get_blob))
        .with_state(state)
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
        return Ok(());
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
            publishers
                .revoked_keys
                .insert(key.trim().to_ascii_lowercase());
        }
        None => {
            publishers.revoked_publishers.insert(name);
        }
    }
    Ok(Json(publishers.clone()))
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
    let mut blobs = state.blobs.write().map_err(|_| RegistryError {
        status: StatusCode::INTERNAL_SERVER_ERROR,
        message: "blob lock poisoned".to_string(),
    })?;
    blobs.insert(expected.to_hex(), body.to_vec());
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
}
