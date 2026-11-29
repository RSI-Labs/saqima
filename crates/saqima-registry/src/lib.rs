//! Minimal package registry service and client.
//!
//! The registry is deliberately small and self-hostable: it serves a
//! `RegistryIndex` and accepts immutable package metadata. Artifact blobs live
//! in the Global Manager CAS; the registry records their checksums.

use std::sync::{Arc, RwLock};

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use saqima_package::{RegistryIndex, RegistryPackage};
use serde_json::json;
use tracing::info;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegistryPolicy {
    /// Reject publishes without a valid Ed25519 publisher signature.
    pub require_signatures: bool,
}

impl Default for RegistryPolicy {
    fn default() -> Self {
        Self {
            require_signatures: true,
        }
    }
}

#[derive(Clone)]
pub struct RegistryState {
    index: Arc<RwLock<RegistryIndex>>,
    policy: RegistryPolicy,
}

pub fn router(index: RegistryIndex) -> Router {
    router_with_policy(index, RegistryPolicy::default())
}

pub fn router_with_policy(index: RegistryIndex, policy: RegistryPolicy) -> Router {
    let state = RegistryState {
        index: Arc::new(RwLock::new(index)),
        policy,
    };
    Router::new()
        .route("/health", get(health))
        .route("/v1/index", get(get_index))
        .route("/v1/packages", get(get_index).post(publish))
        .route("/v1/packages/{name}/{version}", get(get_package))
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
}

#[cfg(test)]
mod tests {
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use tower::ServiceExt;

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
}
