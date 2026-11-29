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

#[derive(Clone)]
pub struct RegistryState {
    index: Arc<RwLock<RegistryIndex>>,
}

pub fn router(index: RegistryIndex) -> Router {
    let state = RegistryState {
        index: Arc::new(RwLock::new(index)),
    };
    Router::new()
        .route("/health", get(health))
        .route("/v1/index", get(get_index))
        .route("/v1/packages", get(get_index).post(publish))
        .route("/v1/packages/{name}/{version}", get(get_package))
        .with_state(state)
}

pub async fn run(bind: &str, index: RegistryIndex) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(bind).await?;
    info!(bind, "saqima registry listening");
    axum::serve(listener, router(index)).await?;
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

    pub fn package(&self, name: &str, version: &str) -> Result<RegistryPackage, String> {
        let response = ureq::get(&format!("{}/v1/packages/{name}/{version}", self.base_url))
            .call()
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

    use super::*;

    fn index() -> RegistryIndex {
        RegistryIndex {
            packages: vec![RegistryPackage {
                name: "math".to_string(),
                version: "1.2.0".to_string(),
                source: "registry+https://packages.saqima.dev".to_string(),
                checksum: Some("math-1.2.0".to_string()),
                dependencies: Default::default(),
            }],
        }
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
    async fn publishes_new_packages_and_rejects_duplicates() {
        let app = router(index());
        let package = serde_json::json!({
            "name": "network",
            "version": "2.0.0",
            "source": "registry+https://packages.saqima.dev",
            "checksum": "network-2.0.0",
            "dependencies": { "core": "^1.0" }
        });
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
}
