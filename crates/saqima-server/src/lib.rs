//! Saqima Global Manager server (v0 walking skeleton).
//!
//! The server owns the reference graph and the CAS index. It is intentionally
//! small: clients register, renew leases, publish content-addressed artifacts,
//! create roots, and run reconciliation-based GC.

use std::path::{Path as FsPath, PathBuf};
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::response::{Html, IntoResponse, Response};
use axum::middleware::{self, Next};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use saqima_cas::ContentAddressedStore;
use saqima_common::{
    hash_bytes, ActionPriority, ActionRequirements, ContentHash, WorkerPressure, WorkerResources,
};
use saqima_db::{
    now_unix, ActionRecord, ArtifactRecord, ClaimReport, ClientKind, ClientModuleRecord,
    ClientPackageRecord, ClientRecord, Database, GcReport, ModuleReference, PackageReference,
    QueueOutcome, RootKind, Stats, WorkerRecord,
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::info;

#[derive(Debug, Clone)]
pub struct ServerConfig {
    pub bind: String,
    pub db_path: PathBuf,
    pub cas_root: PathBuf,
    pub lease_ttl_secs: i64,
    pub gc_grace_secs: i64,
    pub default_root_ttl_secs: i64,
    pub worker_lease_ttl_secs: i64,
    pub action_lease_ttl_secs: i64,
    /// Optional bearer token required by worker control-plane endpoints.
    /// `None` keeps the development open mode.
    pub worker_token: Option<String>,
    /// Maximum running actions per worker host. `None` means unlimited.
    pub max_actions_per_host: Option<u32>,
    /// Whether live load/memory pressure blocks claims.
    pub enforce_pressure: bool,
    /// Whether pin roots are accepted. Disabling lets GC reclaim everything
    /// that is not otherwise referenced.
    pub pins_enabled: bool,
    /// Whether GC keeps a trash window before purging. Disabling purges
    /// unreferenced artifacts immediately.
    pub trash_enabled: bool,
    /// Grace after a client becomes suspect before its references are released.
    pub suspect_grace_secs: i64,
    /// Maximum CAS bytes; GC purges trash until the limit holds.
    pub max_cache_bytes: Option<u64>,
    /// Optional manager log file.
    pub log_file: Option<PathBuf>,
    /// Rotate the log when it exceeds this many bytes.
    pub max_log_bytes: Option<u64>,
}

/// Optional values loaded from a TOML server configuration file.
#[derive(Debug, Clone, Default, serde::Deserialize)]
pub struct ServerConfigFile {
    pub bind: Option<String>,
    pub db: Option<PathBuf>,
    pub cas: Option<PathBuf>,
    pub lease_ttl_secs: Option<i64>,
    pub gc_grace_secs: Option<i64>,
    pub default_root_ttl_secs: Option<i64>,
    pub worker_lease_ttl_secs: Option<i64>,
    pub action_lease_ttl_secs: Option<i64>,
    pub worker_token: Option<String>,
    pub max_actions_per_host: Option<u32>,
    pub enforce_pressure: Option<bool>,
    pub pins_enabled: Option<bool>,
    pub trash_enabled: Option<bool>,
    pub suspect_grace_secs: Option<i64>,
    pub max_cache_bytes: Option<u64>,
    pub log_file: Option<PathBuf>,
    pub max_log_bytes: Option<u64>,
}

impl ServerConfig {
    /// Load a TOML config file and apply it over the defaults.
    pub fn from_file(path: impl AsRef<std::path::Path>) -> anyhow::Result<Self> {
        let text = std::fs::read_to_string(path.as_ref())?;
        let file: ServerConfigFile = toml::from_str(&text)?;
        Ok(Self::default().with_file(&file))
    }

    pub fn with_file(mut self, file: &ServerConfigFile) -> Self {
        if let Some(value) = &file.bind {
            self.bind = value.clone();
        }
        if let Some(value) = &file.db {
            self.db_path = value.clone();
        }
        if let Some(value) = &file.cas {
            self.cas_root = value.clone();
        }
        if let Some(value) = file.lease_ttl_secs {
            self.lease_ttl_secs = value;
        }
        if let Some(value) = file.gc_grace_secs {
            self.gc_grace_secs = value;
        }
        if let Some(value) = file.default_root_ttl_secs {
            self.default_root_ttl_secs = value;
        }
        if let Some(value) = file.worker_lease_ttl_secs {
            self.worker_lease_ttl_secs = value;
        }
        if let Some(value) = file.action_lease_ttl_secs {
            self.action_lease_ttl_secs = value;
        }
        if let Some(value) = &file.worker_token {
            self.worker_token = Some(value.clone());
        }
        if let Some(value) = file.max_actions_per_host {
            self.max_actions_per_host = Some(value);
        }
        if let Some(value) = file.enforce_pressure {
            self.enforce_pressure = value;
        }
        if let Some(value) = file.pins_enabled {
            self.pins_enabled = value;
        }
        if let Some(value) = file.trash_enabled {
            self.trash_enabled = value;
        }
        if let Some(value) = file.suspect_grace_secs {
            self.suspect_grace_secs = value;
        }
        if let Some(value) = file.max_cache_bytes {
            self.max_cache_bytes = Some(value);
        }
        if let Some(value) = &file.log_file {
            self.log_file = Some(value.clone());
        }
        if let Some(value) = file.max_log_bytes {
            self.max_log_bytes = Some(value);
        }
        self
    }
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind: "127.0.0.1:7878".to_string(),
            db_path: PathBuf::from(".saqima/manager.db"),
            cas_root: PathBuf::from(".saqima/cas"),
            lease_ttl_secs: 3_600,
            gc_grace_secs: 86_400,
            default_root_ttl_secs: 3_600,
            worker_lease_ttl_secs: 60,
            action_lease_ttl_secs: 60,
            worker_token: None,
            max_actions_per_host: None,
            enforce_pressure: false,
            pins_enabled: true,
            trash_enabled: true,
            suspect_grace_secs: 300,
            max_cache_bytes: None,
            log_file: None,
            max_log_bytes: None,
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<Database>>,
    pub cas: Arc<ContentAddressedStore>,
    pub config: Arc<ServerConfig>,
}

impl AppState {
    pub fn new(config: ServerConfig) -> anyhow::Result<Self> {
        let db = Database::open(&config.db_path)?;
        let cas = ContentAddressedStore::new(&config.cas_root)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            cas: Arc::new(cas),
            config: Arc::new(config),
        })
    }

    pub fn with_database(config: ServerConfig, db: Database) -> anyhow::Result<Self> {
        let cas = ContentAddressedStore::new(&config.cas_root)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            cas: Arc::new(cas),
            config: Arc::new(config),
        })
    }
}

pub fn router(state: AppState) -> Router {
    Router::new()
        .route("/", get(dashboard))
        .route("/metrics", get(metrics))
        .route("/health", get(health))
        .route("/v1/stats", get(stats))
        .route("/v1/clients", get(list_clients).post(register_client))
        .route("/v1/clients/{id}/heartbeat", post(heartbeat))
        .route(
            "/v1/clients/{id}/packages",
            get(list_client_packages).post(add_client_package),
        )
        .route(
            "/v1/clients/{id}/packages/{name}/{version}",
            delete(remove_client_package),
        )
        .route("/v1/package-references", get(package_references))
        .route(
            "/v1/clients/{id}/modules",
            get(list_client_modules).post(add_client_module),
        )
        .route(
            "/v1/clients/{id}/modules/{module}",
            delete(remove_client_module),
        )
        .route("/v1/module-references", get(module_references))
        .route("/v1/clients/{id}", delete(remove_client))
        .route("/v1/artifacts/by-action/{key}", get(artifact_by_action))
        .route("/v1/artifacts/{hash}", put(put_artifact).get(get_artifact))
        .route("/v1/artifacts/{hash}/meta", get(artifact_meta))
        .route("/v1/roots", post(add_root))
        .route("/v1/roots/{id}", delete(remove_root))
        .route("/v1/actions", get(list_actions).post(queue_action))
        .route("/v1/actions/{key}", get(get_action))
        .route("/v1/actions/{key}/start", post(start_action))
        .route("/v1/actions/{key}/heartbeat", post(heartbeat_action))
        .route("/v1/actions/{key}/complete", post(complete_action))
        .route("/v1/workers", get(list_workers).post(register_worker))
        .route("/v1/workers/{id}/heartbeat", post(heartbeat_worker))
        .route("/v1/workers/{id}/claim", post(claim_action))
        .route("/v1/workers/{id}/claim-report", post(claim_action_report))
        .route("/v1/reconcile", post(reconcile))
        .route("/v1/gc", post(run_gc))
        .layer(middleware::from_fn(log_request))
        .with_state(state)
}

async fn log_request(request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    info!(%method, %path, status = response.status().as_u16(), elapsed_ms = started.elapsed().as_millis() as u64, "request");
    response
}

pub async fn run(config: ServerConfig) -> anyhow::Result<()> {
    let state = AppState::new(config.clone())?;
    let dispatch_state = state.clone();
    let app = router(state);
    tokio::spawn(async move {
        loop {
            let state = dispatch_state.clone();
            let _ = tokio::task::spawn_blocking(move || dispatch_callbacks_once(&state)).await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
    let listener = tokio::net::TcpListener::bind(&config.bind).await?;
    info!(bind = %config.bind, "saqima global manager listening");
    axum::serve(listener, app).await?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Errors
// ---------------------------------------------------------------------------

#[derive(Debug)]
pub struct ApiError {
    status: StatusCode,
    code: &'static str,
    message: String,
}

impl ApiError {
    fn bad_request(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::BAD_REQUEST,
            code,
            message: message.into(),
        }
    }

    fn not_found(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::NOT_FOUND,
            code,
            message: message.into(),
        }
    }

    fn unauthorized(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::UNAUTHORIZED,
            code: "unauthorized",
            message: message.into(),
        }
    }

    fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
        }
    }

    fn internal(message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "internal",
            message: message.into(),
        }
    }
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (
            self.status,
            Json(json!({
                "error": {
                    "code": self.code,
                    "message": self.message,
                }
            })),
        )
            .into_response()
    }
}

impl From<saqima_db::DbError> for ApiError {
    fn from(error: saqima_db::DbError) -> Self {
        match error {
            saqima_db::DbError::ClientNotFound(id) => {
                ApiError::not_found("client_not_found", format!("client `{id}` not found"))
            }
            saqima_db::DbError::Invalid(message) => {
                ApiError::conflict("invalid_action_state", message)
            }
            other => ApiError::internal(other.to_string()),
        }
    }
}

impl From<saqima_cas::CasError> for ApiError {
    fn from(error: saqima_cas::CasError) -> Self {
        match error {
            saqima_cas::CasError::NotFound(hash) => {
                ApiError::not_found("artifact_not_found", format!("artifact `{hash}` not found"))
            }
            saqima_cas::CasError::HashMismatch { expected, actual } => ApiError::bad_request(
                "hash_mismatch",
                format!("expected {expected}, computed {actual}"),
            ),
            other => ApiError::internal(other.to_string()),
        }
    }
}

fn lock_db(state: &AppState) -> Result<std::sync::MutexGuard<'_, Database>, ApiError> {
    state
        .db
        .lock()
        .map_err(|_| ApiError::internal("database mutex poisoned"))
}

// ---------------------------------------------------------------------------
// Payloads
// ---------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
pub struct RegisterClientRequest {
    pub kind: ClientKind,
    pub endpoint: Option<String>,
    pub root_path: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterClientResponse {
    pub client_id: String,
    pub lease_expires_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct HeartbeatResponse {
    pub lease_expires_at: i64,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RemoveClientResponse {
    pub roots_released: usize,
}

#[derive(Debug, Deserialize)]
pub struct PutArtifactQuery {
    pub kind: Option<String>,
    pub recompute_cost_ms: Option<u64>,
    pub action_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PutArtifactResponse {
    pub content_hash: String,
    pub size: u64,
}

#[derive(Debug, Deserialize)]
pub struct AddRootRequest {
    pub kind: RootKind,
    pub owner_id: String,
    pub artifact_id: String,
    pub ttl_secs: Option<i64>,
}

#[derive(Debug, Serialize)]
pub struct AddRootResponse {
    pub root_id: String,
    pub expires_at: i64,
}

#[derive(Debug, Deserialize)]
pub struct GcRequest {
    #[serde(default)]
    pub apply: bool,
    #[serde(default)]
    pub purge_trash: bool,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct GcResponse {
    #[serde(flatten)]
    pub report: GcReport,
    pub purged_objects: usize,
}

#[derive(Debug, Deserialize)]
pub struct ListQuery {
    pub limit: Option<u32>,
}

#[derive(Debug, Deserialize)]
pub struct QueueActionRequest {
    pub action_key: String,
    #[serde(default)]
    pub payload: Option<String>,
    /// CPU/memory/capability/sandbox admission requirements.
    #[serde(default)]
    pub requirements: ActionRequirements,
    /// `background`, `foreground` or `interactive`.
    #[serde(default)]
    pub priority: Option<String>,
    /// Optional HTTP(S) URL notified on completion/failure.
    #[serde(default)]
    pub callback_url: Option<String>,
    /// Bearer token sent with the callback.
    #[serde(default)]
    pub callback_token: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct QueueActionResponse {
    pub action_key: String,
    pub outcome: String,
}

#[derive(Debug, Deserialize)]
pub struct AddClientPackageRequest {
    pub name: String,
    pub version: String,
    #[serde(default)]
    pub source: String,
    #[serde(default)]
    pub source_hash: Option<String>,
    #[serde(default)]
    pub interface_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AddClientModuleRequest {
    pub module: String,
    pub content_hash: String,
    #[serde(default)]
    pub interface_hash: Option<String>,
    #[serde(default)]
    pub binary_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct StartActionRequest {
    pub worker_id: String,
}

#[derive(Debug, Deserialize)]
pub struct RegisterWorkerRequest {
    pub kind: String,
    pub endpoint: String,
    #[serde(default)]
    pub capabilities: Vec<String>,
    /// Declared CPU capacity. Defaults to 1 when omitted.
    #[serde(default)]
    pub cpus: Option<u32>,
    /// Declared memory in MiB. Defaults to 1024 when omitted.
    #[serde(default)]
    pub memory_mb: Option<u64>,
    /// Whether this worker executes claimed actions in an isolated sandbox.
    #[serde(default)]
    pub sandbox: bool,
    /// Host identity used for per-host quotas. Defaults to `unknown`.
    #[serde(default)]
    pub host: Option<String>,
    /// System load average scaled by 100 at registration.
    #[serde(default)]
    pub load_percent: Option<u32>,
    /// Available host memory at registration.
    #[serde(default)]
    pub available_memory_mb: Option<u64>,
}

#[derive(Debug, Default, Deserialize)]
pub struct WorkerHeartbeatRequest {
    #[serde(default)]
    pub load_percent: Option<u32>,
    #[serde(default)]
    pub available_memory_mb: Option<u64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct RegisterWorkerResponse {
    pub worker_id: String,
    pub state: String,
    pub lease_expires_at: Option<i64>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct WorkerHeartbeatResponse {
    pub lease_expires_at: Option<i64>,
    pub state: String,
}

#[derive(Debug, Deserialize)]
pub struct ActionHeartbeatRequest {
    pub worker_id: String,
}

#[derive(Debug, Deserialize)]
pub struct CompleteActionRequest {
    #[serde(default)]
    pub worker_id: Option<String>,
    #[serde(default = "default_success")]
    pub success: bool,
    #[serde(default)]
    pub content_hash: Option<String>,
    #[serde(default)]
    pub kind: Option<String>,
    #[serde(default)]
    pub error: Option<String>,
}

fn default_success() -> bool {
    true
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReconcileResponse {
    pub suspect_clients: usize,
    pub released_clients: usize,
    pub expired_leases: usize,
    pub requeued_actions: usize,
}

// ---------------------------------------------------------------------------
// Handlers
// ---------------------------------------------------------------------------

async fn health() -> Json<serde_json::Value> {
    Json(json!({
        "status": "ok",
        "service": "saqima-global-manager",
        "version": env!("CARGO_PKG_VERSION"),
        "module_abi_version": saqima_common::MODULE_ABI_VERSION,
        "runtime_abi_version": saqima_common::RUNTIME_ABI_VERSION,
    }))
}

async fn stats(State(state): State<AppState>) -> Result<Json<Stats>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.stats()?))
}

async fn list_clients(State(state): State<AppState>) -> Result<Json<Vec<ClientRecord>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.list_clients()?))
}

async fn dashboard(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    let (stats, clients, artifacts, actions, workers) = {
        let db = lock_db(&state)?;
        (
            db.stats()?,
            db.list_clients()?,
            db.list_artifacts(20)?,
            db.list_actions(20)?,
            db.list_workers()?,
        )
    };

    let clients_html = clients
        .iter()
        .map(|client| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&client.id),
                html_escape(client.kind.as_str()),
                html_escape(&client.state),
                html_escape(&client.root_path),
                client.lease_expires_at.unwrap_or(0)
            )
        })
        .collect::<String>();

    let artifacts_html = artifacts
        .iter()
        .map(|artifact| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&artifact.kind),
                html_escape(&artifact.content_hash[..artifact.content_hash.len().min(16)]),
                artifact.size,
                html_escape(&artifact.state),
                artifact.recompute_cost_ms
            )
        })
        .collect::<String>();

    let actions_html = actions
        .iter()
        .map(|action| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&action.action_key[..action.action_key.len().min(16)]),
                html_escape(&action.state),
                html_escape(action.worker_id.as_deref().unwrap_or("-")),
                action.waiters
            )
        })
        .collect::<String>();

    let workers_html = workers
        .iter()
        .map(|worker| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&worker.id),
                html_escape(&worker.kind),
                html_escape(&worker.endpoint),
                html_escape(&worker.state),
                html_escape(&worker.capabilities.join(", "))
            )
        })
        .collect::<String>();

    Ok(Html(format!(
        r#"<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<title>Saqima Global Manager</title>
<style>
body {{ font-family: -apple-system, BlinkMacSystemFont, sans-serif; margin: 2rem; color: #1d1d1f; }}
h1 {{ margin-bottom: 0.25rem; }}
.muted {{ color: #6e6e73; }}
.cards {{ display: flex; gap: 1rem; flex-wrap: wrap; margin: 1.5rem 0; }}
.card {{ border: 1px solid #d2d2d7; border-radius: 10px; padding: 1rem 1.25rem; min-width: 120px; }}
.card .value {{ font-size: 1.5rem; font-weight: 600; }}
table {{ border-collapse: collapse; width: 100%; margin-bottom: 2rem; }}
th, td {{ text-align: left; border-bottom: 1px solid #e5e5ea; padding: 0.4rem 0.5rem; font-size: 0.9rem; }}
th {{ color: #6e6e73; font-weight: 500; }}
</style>
</head>
<body>
<h1>Saqima Global Manager</h1>
<p class="muted">version {version} · module ABI {abi} · runtime ABI {runtime}</p>
<div class="cards">
<div class="card"><div class="muted">Clients</div><div class="value">{clients}</div></div>
<div class="card"><div class="muted">Artifacts</div><div class="value">{artifacts}</div></div>
<div class="card"><div class="muted">Roots</div><div class="value">{roots}</div></div>
<div class="card"><div class="muted">Pending actions</div><div class="value">{actions_pending}</div></div>
<div class="card"><div class="muted">Total bytes</div><div class="value">{bytes}</div></div>
</div>

<h2>Clients</h2>
<table><thead><tr><th>ID</th><th>Kind</th><th>State</th><th>Root path</th><th>Lease expires</th></tr></thead>
<tbody>{clients_html}</tbody></table>

<h2>Artifacts</h2>
<table><thead><tr><th>Kind</th><th>Hash</th><th>Bytes</th><th>State</th><th>Recompute ms</th></tr></thead>
<tbody>{artifacts_html}</tbody></table>

<h2>Actions</h2>
<table><thead><tr><th>Key</th><th>State</th><th>Worker</th><th>Waiters</th></tr></thead>
<tbody>{actions_html}</tbody></table>

<h2>Workers</h2>
<table><thead><tr><th>ID</th><th>Kind</th><th>Endpoint</th><th>State</th><th>Capabilities</th></tr></thead>
<tbody>{workers_html}</tbody></table>
</body>
</html>"#,
        version = env!("CARGO_PKG_VERSION"),
        abi = saqima_common::MODULE_ABI_VERSION,
        runtime = saqima_common::RUNTIME_ABI_VERSION,
        clients = stats.clients,
        artifacts = stats.artifacts,
        roots = stats.roots,
        actions_pending = stats.pending_actions,
        bytes = stats.total_bytes,
    )))
}

async fn metrics(State(state): State<AppState>) -> Result<Response, ApiError> {
    let stats = {
        let db = lock_db(&state)?;
        db.stats()?
    };
    let body = format!(
        "# HELP saqima_clients Registered clients\n\
         # TYPE saqima_clients gauge\n\
         saqima_clients {}\n\
         # HELP saqima_active_leases Active leases\n\
         # TYPE saqima_active_leases gauge\n\
         saqima_active_leases {}\n\
         # HELP saqima_artifacts Artifacts by state\n\
         # TYPE saqima_artifacts gauge\n\
         saqima_artifacts {}\n\
         saqima_trash_artifacts {}\n\
         # HELP saqima_roots Reference roots\n\
         # TYPE saqima_roots gauge\n\
         saqima_roots {}\n\
         # HELP saqima_pending_actions Queued or running build actions\n\
         # TYPE saqima_pending_actions gauge\n\
         saqima_pending_actions {}\n\
         # HELP saqima_total_bytes Total artifact bytes\n\
         # TYPE saqima_total_bytes gauge\n\
         saqima_total_bytes {}\n",
        stats.clients,
        stats.active_leases,
        stats.artifacts,
        stats.trash_artifacts,
        stats.roots,
        stats.pending_actions,
        stats.total_bytes,
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain; version=0.0.4")
        .body(Body::from(body))
        .map_err(|error| ApiError::internal(error.to_string()))
}

async fn register_client(
    State(state): State<AppState>,
    Json(request): Json<RegisterClientRequest>,
) -> Result<(StatusCode, Json<RegisterClientResponse>), ApiError> {
    if request.root_path.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_root_path",
            "root_path must not be empty",
        ));
    }
    if request.kind == ClientKind::Remote
        && request
            .endpoint
            .as_deref()
            .map(str::trim)
            .filter(|endpoint| !endpoint.is_empty())
            .is_none()
    {
        return Err(ApiError::bad_request(
            "missing_remote_endpoint",
            "remote clients must provide an endpoint",
        ));
    }
    let now = now_unix();
    let mut db = lock_db(&state)?;
    let client = db.register_client(
        request.kind,
        request.endpoint,
        request.root_path,
        now,
        state.config.lease_ttl_secs,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(RegisterClientResponse {
            client_id: client.id,
            lease_expires_at: client.lease_expires_at.unwrap_or(now),
        }),
    ))
}

async fn heartbeat(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<HeartbeatResponse>, ApiError> {
    let mut db = lock_db(&state)?;
    let expires_at = db.heartbeat(&id, now_unix(), state.config.lease_ttl_secs)?;
    Ok(Json(HeartbeatResponse {
        lease_expires_at: expires_at,
    }))
}

async fn remove_client(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<RemoveClientResponse>, ApiError> {
    let mut db = lock_db(&state)?;
    let roots_released = db.release_client(&id)?;
    Ok(Json(RemoveClientResponse { roots_released }))
}

async fn put_artifact(
    State(state): State<AppState>,
    Path(hash): Path<String>,
    Query(query): Query<PutArtifactQuery>,
    body: Bytes,
) -> Result<(StatusCode, Json<PutArtifactResponse>), ApiError> {
    let expected = ContentHash::from_hex(&hash)
        .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    let actual = ContentHash::new(hash_bytes(&body));
    if actual != expected {
        return Err(ApiError::bad_request(
            "hash_mismatch",
            format!("path hash {expected} does not match body hash {actual}"),
        ));
    }

    state.cas.put_verified(expected, &body)?;

    let now = now_unix();
    let kind = query.kind.unwrap_or_else(|| "object".to_string());
    let mut artifact = ArtifactRecord::new(expected, kind, body.len() as u64, now);
    if let Some(cost) = query.recompute_cost_ms {
        artifact = artifact.with_recompute_cost(cost);
    }
    if let Some(action_key) = query.action_key {
        artifact = artifact.with_action_key(action_key);
    }
    let mut db = lock_db(&state)?;
    db.upsert_artifact(&artifact)?;

    Ok((
        StatusCode::CREATED,
        Json(PutArtifactResponse {
            content_hash: expected.to_hex(),
            size: body.len() as u64,
        }),
    ))
}

async fn get_artifact(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Response, ApiError> {
    let hash = ContentHash::from_hex(&hash)
        .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    let bytes = state.cas.get(&hash)?;
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "application/octet-stream")
        .body(Body::from(bytes))
        .map_err(|error| ApiError::internal(error.to_string()))
}

async fn artifact_meta(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Json<ArtifactRecord>, ApiError> {
    let db = lock_db(&state)?;
    let artifact = db
        .get_artifact_by_hash(&hash)?
        .ok_or_else(|| ApiError::not_found("artifact_not_found", format!("artifact `{hash}`")))?;
    Ok(Json(artifact))
}

async fn artifact_by_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Query(query): Query<PutArtifactQuery>,
) -> Result<Json<ArtifactRecord>, ApiError> {
    let db = lock_db(&state)?;
    let artifact = db
        .find_artifact_by_action_key(&key, query.kind.as_deref())?
        .ok_or_else(|| {
            ApiError::not_found(
                "artifact_not_found",
                format!("action `{key}` has no artifact"),
            )
        })?;
    Ok(Json(artifact))
}

async fn add_root(
    State(state): State<AppState>,
    Json(request): Json<AddRootRequest>,
) -> Result<(StatusCode, Json<AddRootResponse>), ApiError> {
    let now = now_unix();
    let expires_at = match request.kind {
        RootKind::Pin => 0,
        _ => {
            now + request
                .ttl_secs
                .unwrap_or(state.config.default_root_ttl_secs)
        }
    };
    if request.kind == RootKind::Pin && !state.config.pins_enabled {
        return Err(ApiError::bad_request(
            "pins_disabled",
            "pin roots are disabled by server configuration",
        ));
    }
    let mut db = lock_db(&state)?;
    if db.artifact(&request.artifact_id)?.is_none() {
        return Err(ApiError::not_found(
            "artifact_not_found",
            format!("artifact `{}`", request.artifact_id),
        ));
    }
    db.restore_artifact(&request.artifact_id)?;
    let root_id = db.add_root(
        request.kind,
        &request.owner_id,
        &request.artifact_id,
        now,
        expires_at,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(AddRootResponse {
            root_id,
            expires_at,
        }),
    ))
}

async fn remove_root(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut db = lock_db(&state)?;
    let removed = db.remove_root(&id)?;
    Ok(Json(json!({ "removed": removed })))
}

async fn queue_action(
    State(state): State<AppState>,
    Json(request): Json<QueueActionRequest>,
) -> Result<(StatusCode, Json<QueueActionResponse>), ApiError> {
    if request.action_key.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_action_key",
            "action_key must not be empty",
        ));
    }
    let mut requirements = request.requirements.clone();
    requirements.normalize();
    requirements
        .validate()
        .map_err(|message| ApiError::bad_request("invalid_requirements", message))?;
    let callback_url = request.callback_url.as_deref().map(str::trim);
    if let Some(url) = callback_url {
        if url.len() > 2048 || !(url.starts_with("http://") || url.starts_with("https://")) {
            return Err(ApiError::bad_request(
                "invalid_callback_url",
                "callback_url must be an HTTP(S) URL up to 2048 characters",
            ));
        }
    }
    if request
        .callback_token
        .as_deref()
        .is_some_and(|token| token.len() > 512)
    {
        return Err(ApiError::bad_request(
            "invalid_callback_token",
            "callback_token must be at most 512 characters",
        ));
    }
    let priority = match request.priority.as_deref() {
        Some(value) => ActionPriority::parse(value).ok_or_else(|| {
            ApiError::bad_request(
                "invalid_priority",
                format!("unknown action priority `{value}`"),
            )
        })?,
        None => ActionPriority::Foreground,
    };
    let outcome = {
        let mut db = lock_db(&state)?;
        db.queue_action_with_options(
            &request.action_key,
            now_unix(),
            request.payload.as_deref(),
            &requirements,
            priority,
            callback_url,
            request.callback_token.as_deref(),
        )?
    };
    let outcome = match outcome {
        QueueOutcome::New => "new",
        QueueOutcome::Deduplicated => "deduplicated",
    };
    Ok((
        StatusCode::CREATED,
        Json(QueueActionResponse {
            action_key: request.action_key,
            outcome: outcome.to_string(),
        }),
    ))
}

async fn get_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
) -> Result<Json<ActionRecord>, ApiError> {
    let db = lock_db(&state)?;
    let action = db
        .action(&key)?
        .ok_or_else(|| ApiError::not_found("action_not_found", format!("action `{key}`")))?;
    Ok(Json(action))
}

async fn list_actions(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<ActionRecord>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.list_actions(query.limit.unwrap_or(50).min(500))?))
}

async fn start_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Json(request): Json<StartActionRequest>,
) -> Result<Json<ActionRecord>, ApiError> {
    authorize_worker(&state, &headers)?;
    let now = now_unix();
    let mut db = lock_db(&state)?;
    db.start_action(&key, &request.worker_id, now)?;
    let action = db
        .action(&key)?
        .ok_or_else(|| ApiError::not_found("action_not_found", format!("action `{key}`")))?;
    Ok(Json(action))
}

async fn heartbeat_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Json(request): Json<ActionHeartbeatRequest>,
) -> Result<Json<ActionRecord>, ApiError> {
    authorize_worker(&state, &headers)?;
    let mut db = lock_db(&state)?;
    let action = db.heartbeat_action(
        &key,
        &request.worker_id,
        now_unix(),
        state.config.action_lease_ttl_secs,
    )?;
    Ok(Json(action))
}

async fn complete_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    request: Option<Json<CompleteActionRequest>>,
) -> Result<Json<ActionRecord>, ApiError> {
    authorize_worker(&state, &headers)?;
    let now = now_unix();
    let mut db = lock_db(&state)?;
    let Some(Json(request)) = request else {
        // Legacy completion path without a worker lease or artifact proof.
        db.complete_action(&key, now)?;
        let action = db
            .action(&key)?
            .ok_or_else(|| ApiError::not_found("action_not_found", format!("action `{key}`")))?;
        drop(db);
        schedule_callback(&state, &action);
        return Ok(Json(action));
    };
    let Some(worker_id) = request.worker_id else {
        return Err(ApiError::bad_request(
            "missing_worker_id",
            "worker_id is required for leased completion",
        ));
    };
    if request.success {
        let content_hash = request.content_hash.as_deref().ok_or_else(|| {
            ApiError::bad_request(
                "missing_artifact",
                "successful completion requires content_hash",
            )
        })?;
        let kind = request.kind.as_deref().unwrap_or("binary");
        let artifact = db
            .find_artifact_by_action_key(&key, Some(kind))?
            .ok_or_else(|| {
                ApiError::conflict(
                    "artifact_missing",
                    format!("action `{key}` has no published `{kind}` artifact"),
                )
            })?;
        if artifact.content_hash != content_hash {
            return Err(ApiError::conflict(
                "artifact_mismatch",
                format!(
                    "action `{key}` published {}, not {content_hash}",
                    artifact.content_hash
                ),
            ));
        }
    }
    let action = db.complete_action_by(
        &key,
        &worker_id,
        now,
        request.success,
        request.error.as_deref(),
    )?;
    drop(db);
    schedule_callback(&state, &action);
    Ok(Json(action))
}

async fn add_client_module(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<AddClientModuleRequest>,
) -> Result<(StatusCode, Json<ClientModuleRecord>), ApiError> {
    if request.module.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_module",
            "module name must not be empty",
        ));
    }
    for hash in [
        Some(request.content_hash.as_str()),
        request.interface_hash.as_deref(),
        request.binary_hash.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        ContentHash::from_hex(hash)
            .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    }
    let mut db = lock_db(&state)?;
    let record = db.add_client_module(
        &id,
        &request.module,
        &request.content_hash,
        request.interface_hash.as_deref(),
        request.binary_hash.as_deref(),
        now_unix(),
    )?;
    Ok((StatusCode::CREATED, Json(record)))
}

async fn list_client_modules(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<ClientModuleRecord>>, ApiError> {
    let db = lock_db(&state)?;
    if db.client(&id)?.is_none() {
        return Err(ApiError::not_found(
            "client_not_found",
            format!("client `{id}`"),
        ));
    }
    Ok(Json(db.client_modules(&id)?))
}

async fn remove_client_module(
    State(state): State<AppState>,
    Path((id, module)): Path<(String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut db = lock_db(&state)?;
    let removed = db.remove_client_module(&id, &module)?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}

async fn module_references(
    State(state): State<AppState>,
) -> Result<Json<Vec<ModuleReference>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.module_references()?))
}

async fn add_client_package(
    State(state): State<AppState>,
    Path(id): Path<String>,
    Json(request): Json<AddClientPackageRequest>,
) -> Result<(StatusCode, Json<ClientPackageRecord>), ApiError> {
    if request.name.trim().is_empty() || request.version.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_package",
            "package name and version must not be empty",
        ));
    }
    for hash in [&request.source_hash, &request.interface_hash]
        .into_iter()
        .flatten()
    {
        ContentHash::from_hex(hash)
            .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    }
    let mut db = lock_db(&state)?;
    let record = db.add_client_package(
        &id,
        &request.name,
        &request.version,
        &request.source,
        request.source_hash.as_deref(),
        request.interface_hash.as_deref(),
        now_unix(),
    )?;
    Ok((StatusCode::CREATED, Json(record)))
}

async fn list_client_packages(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<Vec<ClientPackageRecord>>, ApiError> {
    let db = lock_db(&state)?;
    if db.client(&id)?.is_none() {
        return Err(ApiError::not_found(
            "client_not_found",
            format!("client `{id}`"),
        ));
    }
    Ok(Json(db.client_packages(&id)?))
}

async fn remove_client_package(
    State(state): State<AppState>,
    Path((id, name, version)): Path<(String, String, String)>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let mut db = lock_db(&state)?;
    let removed = db.remove_client_package(&id, &name, &version)?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}

async fn package_references(
    State(state): State<AppState>,
) -> Result<Json<Vec<PackageReference>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.package_references()?))
}

fn schedule_callback(state: &AppState, action: &ActionRecord) {
    let Some(url) = action.callback_url.clone() else {
        return;
    };
    let payload = serde_json::json!({
        "action_key": action.action_key,
        "state": action.state,
        "worker_id": action.worker_id,
        "attempts": action.attempts,
        "error": action.error,
        "finished_at": action.finished_at,
        "priority": action.priority.as_str(),
    })
    .to_string();
    if let Ok(mut db) = state.db.lock() {
        let _ = db.enqueue_callback(
            &action.action_key,
            &url,
            action.callback_token.as_deref(),
            &payload,
            now_unix(),
        );
    }
    let state = state.clone();
    tokio::spawn(async move {
        let _ = tokio::task::spawn_blocking(move || dispatch_callbacks_once(&state)).await;
    });
}

fn dispatch_callbacks_once(state: &AppState) {
    let due = take_due_callbacks(state);
    let mut reschedule = false;
    for delivery in due {
        let url = delivery.url.clone();
        let token = delivery.token.clone();
        let payload = delivery.payload.clone();
        let result = deliver_callback_once(&url, token.as_deref(), &payload);
        if finish_callback(state, &delivery, result) {
            reschedule = true;
        }
    }
    if reschedule {
        let state = state.clone();
        std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(1100));
            dispatch_callbacks_once(&state);
        });
    }
}

fn take_due_callbacks(state: &AppState) -> Vec<saqima_db::CallbackDelivery> {
    let Ok(db) = state.db.lock() else {
        return Vec::new();
    };
    db.due_callbacks(now_unix(), 16).unwrap_or_default()
}

fn finish_callback(
    state: &AppState,
    delivery: &saqima_db::CallbackDelivery,
    result: Result<(), String>,
) -> bool {
    let Ok(mut db) = state.db.lock() else {
        return false;
    };
    let now = now_unix();
    match result {
        Ok(()) => {
            let _ = db.complete_callback(delivery.id, now);
            false
        }
        Err(error) => {
            let attempts = delivery.attempts + 1;
            if attempts >= 5 {
                let _ = db.fail_callback(delivery.id, &error);
                false
            } else {
                let backoff = i64::from(attempts.min(4));
                let _ = db.retry_callback(delivery.id, now + backoff, &error);
                true
            }
        }
    }
}

fn deliver_callback_once(url: &str, token: Option<&str>, payload: &str) -> Result<(), String> {
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(2))
        .build();
    let mut request = agent.post(url).set("content-type", "application/json");
    if let Some(token) = token {
        request = request.set("authorization", &format!("Bearer {token}"));
    }
    request
        .send_string(payload)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn authorize_worker(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected) = state
        .config
        .worker_token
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
    if constant_time_eq(provided.as_bytes(), expected.as_bytes()) {
        Ok(())
    } else {
        Err(ApiError::unauthorized("worker token is missing or invalid"))
    }
}

fn constant_time_eq(left: &[u8], right: &[u8]) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let mut difference = 0u8;
    for (left, right) in left.iter().zip(right) {
        difference |= left ^ right;
    }
    difference == 0
}

async fn register_worker(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<RegisterWorkerRequest>,
) -> Result<(StatusCode, Json<RegisterWorkerResponse>), ApiError> {
    authorize_worker(&state, &headers)?;
    if request.endpoint.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_endpoint",
            "endpoint must not be empty",
        ));
    }
    if request.kind.trim().is_empty() {
        return Err(ApiError::bad_request(
            "invalid_kind",
            "worker kind must not be empty",
        ));
    }
    let resources = WorkerResources::new(
        request.cpus.unwrap_or(1),
        request.memory_mb.unwrap_or(1024),
        request.sandbox,
    );
    resources
        .validate()
        .map_err(|message| ApiError::bad_request("invalid_resources", message))?;
    let capabilities = saqima_common::normalize_capabilities(&request.capabilities)
        .map_err(|message| ApiError::bad_request("invalid_capability", message))?;
    let host = request.host.as_deref().unwrap_or("unknown").trim();
    if host.is_empty() || host.len() > 255 {
        return Err(ApiError::bad_request(
            "invalid_host",
            "worker host must be 1..=255 characters",
        ));
    }
    let pressure = WorkerPressure::new(
        request.load_percent.unwrap_or(0),
        request.available_memory_mb.unwrap_or(0),
    );
    let mut db = lock_db(&state)?;
    let worker = db.register_worker_with_host(
        &request.kind,
        &request.endpoint,
        host,
        &capabilities,
        &resources,
        &pressure,
        now_unix(),
        state.config.worker_lease_ttl_secs,
    )?;
    Ok((
        StatusCode::CREATED,
        Json(RegisterWorkerResponse {
            worker_id: worker.id,
            state: worker.state,
            lease_expires_at: worker.lease_expires_at,
        }),
    ))
}

async fn heartbeat_worker(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
    request: Option<Json<WorkerHeartbeatRequest>>,
) -> Result<Json<WorkerHeartbeatResponse>, ApiError> {
    authorize_worker(&state, &headers)?;
    let mut db = lock_db(&state)?;
    if let Some(Json(request)) = request {
        let pressure = WorkerPressure::new(
            request.load_percent.unwrap_or(0),
            request.available_memory_mb.unwrap_or(0),
        );
        db.heartbeat_worker_pressure(
            &id,
            now_unix(),
            state.config.worker_lease_ttl_secs,
            &pressure,
        )?;
    } else {
        db.heartbeat_worker_with_lease(&id, now_unix(), state.config.worker_lease_ttl_secs)?;
    }
    let worker = db
        .worker(&id)?
        .ok_or_else(|| ApiError::not_found("worker_not_found", format!("worker `{id}`")))?;
    Ok(Json(WorkerHeartbeatResponse {
        lease_expires_at: worker.lease_expires_at,
        state: worker.state,
    }))
}

async fn claim_action(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<Option<ActionRecord>>, ApiError> {
    authorize_worker(&state, &headers)?;
    let mut db = lock_db(&state)?;
    let report = db.claim_action_report_limited(
        &id,
        now_unix(),
        state.config.action_lease_ttl_secs,
        state.config.max_actions_per_host,
        state.config.enforce_pressure,
    )?;
    Ok(Json(report.action))
}

/// Claim with admission diagnostics. Non-matching actions stay queued and are
/// returned with the requirement that rejected them.
async fn claim_action_report(
    State(state): State<AppState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Json<ClaimReport>, ApiError> {
    authorize_worker(&state, &headers)?;
    let mut db = lock_db(&state)?;
    let report = db.claim_action_report_limited(
        &id,
        now_unix(),
        state.config.action_lease_ttl_secs,
        state.config.max_actions_per_host,
        state.config.enforce_pressure,
    )?;
    Ok(Json(report))
}

async fn list_workers(
    State(state): State<AppState>,
    headers: HeaderMap,
) -> Result<Json<Vec<WorkerRecord>>, ApiError> {
    authorize_worker(&state, &headers)?;
    let db = lock_db(&state)?;
    Ok(Json(db.list_workers()?))
}

async fn reconcile(State(state): State<AppState>) -> Result<Json<ReconcileResponse>, ApiError> {
    let now = now_unix();
    let mut db = lock_db(&state)?;
    refresh_client_reports(&mut db, now)?;
    let suspect_clients = db.mark_suspect_clients(now, state.config.lease_ttl_secs)?;
    let released_clients = db.release_suspect_clients(now, state.config.suspect_grace_secs)?;
    let expired_leases = db.expire_leases(now)?;
    let requeued_actions = db.requeue_expired_actions(now)?;
    Ok(Json(ReconcileResponse {
        suspect_clients,
        released_clients,
        expired_leases,
        requeued_actions,
    }))
}

async fn run_gc(
    State(state): State<AppState>,
    Json(request): Json<GcRequest>,
) -> Result<Json<GcResponse>, ApiError> {
    let now = now_unix();
    let (report, purged_objects) = {
        let mut db = lock_db(&state)?;
        db.expire_leases(now)?;
        let max_cache_bytes = state.config.max_cache_bytes.filter(|max| *max > 0);
        let quota_pressure = request.apply && max_cache_bytes.is_some();
        let mut report = match max_cache_bytes {
            Some(max) if request.apply => db.run_gc_to_limit(now, max, true)?,
            _ => db.run_gc(now, request.apply)?,
        };
        let mut purged_objects = 0;
        let immediate = quota_pressure || !state.config.trash_enabled;
        if request.purge_trash || immediate {
            let grace = if immediate {
                0
            } else {
                state.config.gc_grace_secs
            };
            let trash = db.trash_artifacts(now, grace)?;
            for artifact in &trash {
                if let Ok(hash) = ContentHash::from_hex(&artifact.content_hash) {
                    if state.cas.remove(&hash).unwrap_or(false) {
                        purged_objects += 1;
                    }
                }
            }
            let purge = db.purge_trash(now, grace)?;
            report.purged = purge.purged;
            report.reclaimed_bytes = purge.reclaimed_bytes;
        }
        (report, purged_objects)
    };

    Ok(Json(GcResponse {
        report,
        purged_objects,
    }))
}

fn refresh_client_reports(db: &mut saqima_db::Database, now: i64) -> Result<(), ApiError> {
    for client in db.list_clients()? {
        if client.state != "active" {
            continue;
        }
        match client.kind {
            saqima_db::ClientKind::Native | saqima_db::ClientKind::LocalDocker => {
                let root = FsPath::new(&client.root_path);
                if root.is_dir() {
                    for (module, hash) in scan_repository(root) {
                        let _ = db.add_client_module(&client.id, &module, &hash, None, None, now);
                    }
                }
            }
            saqima_db::ClientKind::Remote => {
                let Some(endpoint) = client.endpoint.as_deref() else {
                    continue;
                };
                let agent = ureq::AgentBuilder::new()
                    .timeout(std::time::Duration::from_millis(500))
                    .build();
                let reachable = match agent.get(endpoint).call() {
                    Ok(_) | Err(ureq::Error::Status(_, _)) => true,
                    Err(_) => false,
                };
                if reachable {
                    let _ = db.heartbeat(&client.id, now, 3_600);
                }
            }
        }
    }
    Ok(())
}

fn scan_repository(root: &FsPath) -> Vec<(String, String)> {
    fn walk(dir: &FsPath, found: &mut Vec<(String, String)>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                walk(&path, found);
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("sqi") {
                let Ok(bytes) = std::fs::read(&path) else {
                    continue;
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
                        line.strip_prefix("module ")
                            .map(|rest| rest.trim_end_matches(';').trim().to_string())
                    })
                    .filter(|name| !name.is_empty())
                    .unwrap_or_else(|| fallback.to_string());
                found.push((module, ContentHash::new(hash_bytes(&bytes)).to_hex()));
            }
        }
    }
    let mut found = Vec::new();
    walk(root, &mut found);
    found
}

fn html_escape(value: &str) -> String {
    value
        .replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

// Silence unused-import warnings for types that appear in public payloads.
#[allow(dead_code)]
fn _type_anchor(_client: &ClientRecord) {}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tower::ServiceExt;

    fn test_state() -> (tempfile::TempDir, AppState) {
        let dir = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            bind: "127.0.0.1:0".to_string(),
            db_path: dir.path().join("manager.db"),
            cas_root: dir.path().join("cas"),
            lease_ttl_secs: 60,
            gc_grace_secs: 0,
            default_root_ttl_secs: 60,
            worker_lease_ttl_secs: 60,
            action_lease_ttl_secs: 60,
            worker_token: None,
            max_actions_per_host: None,
            enforce_pressure: false,
            pins_enabled: true,
            trash_enabled: true,
            suspect_grace_secs: 300,
            max_cache_bytes: None,
            log_file: None,
            max_log_bytes: None,
        };
        let state = AppState::new(config).unwrap();
        (dir, state)
    }

    fn test_state_with_limits(max_actions_per_host: Option<u32>) -> (tempfile::TempDir, AppState) {
        let (dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.max_actions_per_host = max_actions_per_host;
        config.enforce_pressure = true;
        state.config = Arc::new(config);
        (dir, state)
    }

    fn test_state_with_token(token: &str) -> (tempfile::TempDir, AppState) {
        let (dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.worker_token = Some(token.to_string());
        state.config = Arc::new(config);
        (dir, state)
    }

    async fn body_json<T: for<'de> Deserialize<'de>>(response: Response) -> T {
        let bytes = response.into_body().collect().await.unwrap().to_bytes();
        serde_json::from_slice(&bytes).unwrap()
    }

    #[test]
    fn config_file_applies_values_and_cli_can_override() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("server.toml");
        std::fs::write(
            &path,
            r#"
            bind = "127.0.0.1:9999"
            db = "/tmp/from-file.db"
            cas = "/tmp/from-file-cas"
            lease_ttl_secs = 11
            max_cache_bytes = 4096
            max_log_bytes = 2048
            log_file = "/tmp/saqima.log"
            suspect_grace_secs = 42
            "#,
        )
        .unwrap();
        let config = ServerConfig::from_file(&path).unwrap();
        assert_eq!(config.bind, "127.0.0.1:9999");
        assert_eq!(config.gc_grace_secs, 86_400);
        assert_eq!(config.lease_ttl_secs, 11);
        assert_eq!(config.max_cache_bytes, Some(4096));
        assert_eq!(config.max_log_bytes, Some(2048));
        assert_eq!(config.suspect_grace_secs, 42);

        let overridden = config.with_file(&ServerConfigFile {
            bind: Some("127.0.0.1:7777".to_string()),
            ..ServerConfigFile::default()
        });
        assert_eq!(overridden.bind, "127.0.0.1:7777");
        assert_eq!(overridden.lease_ttl_secs, 11);
        let file: ServerConfigFile = toml::from_str("unknown = 1").unwrap_or_default();
        assert!(file.bind.is_none());
        assert!(ServerConfig::from_file(directory.path().join("missing.toml")).is_err());
    }

    #[tokio::test]
    async fn gc_enforces_max_cache_bytes() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            gc_grace_secs: 0,
            ..ServerConfig::default()
        };
        config.max_cache_bytes = Some(10);
        let state = AppState::new(config).unwrap();
        let app = router(state.clone());
        for bytes in [b"12345678".as_slice(), b"abcdefgh".as_slice()] {
            let hash = ContentHash::new(hash_bytes(bytes));
            let response = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("PUT")
                        .uri(format!("/v1/artifacts/{hash}?kind=object"))
                        .body(Body::from(bytes))
                        .unwrap(),
                )
                .await
                .unwrap();
            assert_eq!(response.status(), StatusCode::CREATED);
        }
        assert!(state.cas.total_size().unwrap() > 10);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/gc")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"apply":true,"purge_trash":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(state.cas.total_size().unwrap() <= 10);
    }

    #[tokio::test]
    async fn health_is_public() {
        let (_dir, state) = test_state();
        let response = router(state)
            .oneshot(
                Request::builder()
                    .uri("/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let value: serde_json::Value = body_json(response).await;
        assert_eq!(value["status"], "ok");
    }

    #[tokio::test]
    async fn client_lifecycle() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"kind":"native","root_path":"/tmp/repo"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let registered: RegisterClientResponse = body_json(response).await;
        assert!(!registered.client_id.is_empty());

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/heartbeat", registered.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn artifact_roundtrip_and_root_protection() {
        let (_dir, state) = test_state();
        let app = router(state);
        let bytes = b"hello saqima";
        let hash = ContentHash::new(hash_bytes(bytes));
        let hex = hash.to_hex();

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!(
                        "/v1/artifacts/{hex}?kind=object&recompute_cost_ms=42"
                    ))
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
                    .uri(format!("/v1/artifacts/{hex}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&body[..], bytes);

        let artifact: ArtifactRecord = body_json(
            app.clone()
                .oneshot(
                    Request::builder()
                        .uri(format!("/v1/artifacts/{hex}/meta"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap(),
        )
        .await;
        assert_eq!(artifact.recompute_cost_ms, 42);

        // Without a root, GC can trash the artifact.
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/gc")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"apply":true,"purge_trash":false}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let gc: GcResponse = body_json(response).await;
        assert_eq!(gc.report.candidates, 1);
        assert_eq!(gc.report.trashed, 1);
    }

    #[tokio::test]
    async fn artifact_can_be_found_by_action_key() {
        let (_dir, state) = test_state();
        let app = router(state);
        let bytes = b"compiled-binary";
        let hash = ContentHash::new(hash_bytes(bytes));
        let hex = hash.to_hex();

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!(
                        "/v1/artifacts/{hex}?kind=binary&action_key=action-1"
                    ))
                    .body(Body::from(bytes.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/artifacts/by-action/action-1?kind=binary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let artifact: ArtifactRecord = body_json(response).await;
        assert_eq!(artifact.content_hash, hex);
        assert_eq!(artifact.action_key.as_deref(), Some("action-1"));
    }

    #[tokio::test]
    async fn dashboard_and_metrics_are_available() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("Saqima Global Manager"));

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("saqima_artifacts"));
    }

    #[tokio::test]
    async fn actions_are_single_flighted_over_http() {
        let (_dir, state) = test_state();
        let app = router(state);
        let body = r#"{"action_key":"aabbcc"}"#;
        let first = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(first.status(), StatusCode::CREATED);
        let first: QueueActionResponse = body_json(first).await;
        assert_eq!(first.outcome, "new");

        let second = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        let second: QueueActionResponse = body_json(second).await;
        assert_eq!(second.outcome, "deduplicated");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/actions/aabbcc")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.waiters, 2);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/aabbcc/start")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"worker_id":"w1"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.state, "running");

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/aabbcc/complete")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.state, "done");
    }

    #[tokio::test]
    async fn workers_claim_lease_and_complete_actions_end_to_end() {
        let (_dir, state) = test_state();
        let app = router(state);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker","capabilities":["arm64"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let worker: RegisterWorkerResponse = body_json(response).await;
        assert!(worker.lease_expires_at.is_some());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"remote-1","payload":"{\"module\":\"demo\"}"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let claimed: Option<ActionRecord> = body_json(response).await;
        let claimed = claimed.expect("claim");
        assert_eq!(claimed.state, "running");
        assert_eq!(claimed.attempts, 1);
        assert_eq!(claimed.payload.as_deref(), Some("{\"module\":\"demo\"}"));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/remote-1/heartbeat")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"worker_id":"{}"}}"#,
                        worker.worker_id
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let renewed: ActionRecord = body_json(response).await;
        assert_eq!(renewed.state, "running");

        let bytes = b"remote-binary";
        let hash = ContentHash::new(hash_bytes(bytes));
        let hex = hash.to_hex();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!(
                        "/v1/artifacts/{hex}?kind=binary&action_key=remote-1"
                    ))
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
                    .method("POST")
                    .uri("/v1/actions/remote-1/complete")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"worker_id":"{}","success":true,"content_hash":"{hex}","kind":"binary"}}"#,
                        worker.worker_id
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let completed: ActionRecord = body_json(response).await;
        assert_eq!(completed.state, "done");

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/artifacts/by-action/remote-1?kind=binary")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let artifact: ArtifactRecord = body_json(response).await;
        assert_eq!(artifact.content_hash, hex);
    }

    #[tokio::test]
    async fn completing_without_a_published_artifact_is_rejected() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker","capabilities":[]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let worker: RegisterWorkerResponse = body_json(response).await;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"action_key":"remote-2"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let claimed: Option<ActionRecord> = body_json(response).await;
        assert!(claimed.is_some());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/remote-2/complete")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"worker_id":"{}","success":true,"content_hash":"{}","kind":"binary"}}"#,
                        worker.worker_id,
                        "00".repeat(32)
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CONFLICT);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/actions/remote-2")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.state, "running");
    }

    #[tokio::test]
    async fn reconcile_requeues_expired_action_leases() {
        let dir = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            db_path: dir.path().join("manager.db"),
            cas_root: dir.path().join("cas"),
            action_lease_ttl_secs: 0,
            ..ServerConfig::default()
        };
        let app = router(AppState::new(config).unwrap());
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker","capabilities":[]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let worker: RegisterWorkerResponse = body_json(response).await;
        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"action_key":"expiring"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let claimed: Option<ActionRecord> = body_json(response).await;
        assert_eq!(claimed.unwrap().state, "running");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/reconcile")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let report: ReconcileResponse = body_json(response).await;
        assert_eq!(report.requeued_actions, 1);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/actions/expiring")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.state, "queued");
        assert_eq!(action.worker_id, None);
    }

    #[tokio::test]
    async fn workers_register_and_heartbeat() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"local","endpoint":"unix:///tmp/worker","capabilities":["arm64"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let worker: RegisterWorkerResponse = body_json(response).await;
        assert_eq!(worker.state, "idle");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/heartbeat", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/workers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let workers: Vec<WorkerRecord> = body_json(response).await;
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].capabilities, vec!["arm64".to_string()]);
    }

    #[tokio::test]
    async fn ping_reconcile() {
        let (_dir, state) = test_state();
        let response = router(state)
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/reconcile")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let report: ReconcileResponse = body_json(response).await;
        assert_eq!(report.suspect_clients, 0);
    }

    #[tokio::test]
    async fn pin_prevents_gc_and_unpin_releases_it() {
        let (_dir, state) = test_state();
        let app = router(state);
        let bytes = b"pinned";
        let hash = ContentHash::new(hash_bytes(bytes));
        let hex = hash.to_hex();
        let artifact_id = format!("object:{hex}");

        app.clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/artifacts/{hex}?kind=object"))
                    .body(Body::from(bytes.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/roots")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"pin","owner_id":"user","artifact_id":"{artifact_id}"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let root: serde_json::Value = body_json(response).await;
        let root_id = root["root_id"].as_str().unwrap().to_string();

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/gc")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"apply":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let gc: GcResponse = body_json(response).await;
        assert_eq!(gc.report.candidates, 0);

        app.clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/v1/roots/{root_id}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/gc")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"apply":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let gc: GcResponse = body_json(response).await;
        assert_eq!(gc.report.candidates, 1);
    }
    #[tokio::test]
    async fn worker_resources_gate_action_admission_and_report_blocked_actions() {
        let (_dir, state) = test_state();
        let app = router(state);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://small","capabilities":["x86_64"],"cpus":2,"memory_mb":1024,"sandbox":false}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let small: RegisterWorkerResponse = body_json(response).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://big","capabilities":["ARM64","GPU"],"cpus":8,"memory_mb":8192,"sandbox":true}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let big: RegisterWorkerResponse = body_json(response).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/workers")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let workers: Vec<WorkerRecord> = body_json(response).await;
        assert_eq!(workers.len(), 2);
        let big_record = workers
            .iter()
            .find(|worker| worker.id == big.worker_id)
            .unwrap();
        assert_eq!(big_record.capabilities, vec!["arm64", "gpu"]);
        assert_eq!(big_record.cpus, 8);
        assert_eq!(big_record.memory_mb, 8192);
        assert!(big_record.sandbox);
        let small_record = workers
            .iter()
            .find(|worker| worker.id == small.worker_id)
            .unwrap();
        assert_eq!(small_record.cpus, 2);
        assert!(!small_record.sandbox);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"gpu-build","payload":"{}","requirements":{"capabilities":["arm64","gpu"],"min_cpus":4,"min_memory_mb":4096,"sandbox":true}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim-report", small.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let report: ClaimReport = body_json(response).await;
        assert!(report.action.is_none());
        assert_eq!(report.blocked.len(), 1);
        assert_eq!(report.blocked[0].action_key, "gpu-build");
        assert!(report.blocked[0].reason.contains("arm64"));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/actions/gpu-build")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let queued: ActionRecord = body_json(response).await;
        assert_eq!(queued.state, "queued");
        assert_eq!(queued.requirements.min_cpus, 4);
        assert!(queued.requirements.sandbox);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim-report", big.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let report: ClaimReport = body_json(response).await;
        let claimed = report.action.expect("matching worker claims the action");
        assert_eq!(claimed.action_key, "gpu-build");
        assert_eq!(claimed.state, "running");
    }

    #[tokio::test]
    async fn client_package_references_are_reported_and_released() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"kind":"native","root_path":"/repo"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let registered: RegisterClientResponse = body_json(response).await;

        let package_body = r#"{"name":"math","version":"1.2.0","source":"registry+test","source_hash":"1111111111111111111111111111111111111111111111111111111111111111"}"#;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", registered.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(package_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let record: ClientPackageRecord = body_json(response).await;
        assert_eq!(record.name, "math");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clients/{}/packages", registered.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let packages: Vec<ClientPackageRecord> = body_json(response).await;
        assert_eq!(packages.len(), 1);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/package-references")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let references: Vec<PackageReference> = body_json(response).await;
        assert_eq!(references[0].clients, 1);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", registered.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"bad","version":"1.0.0","source_hash":"not-hex"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!(
                        "/v1/clients/{}/packages/math/1.2.0",
                        registered.client_id
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let removed: serde_json::Value = body_json(response).await;
        assert_eq!(removed["removed"], true);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", registered.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(package_body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/v1/clients/{}", registered.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/package-references")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let references: Vec<PackageReference> = body_json(response).await;
        assert!(references.is_empty());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn completion_callbacks_are_delivered_with_retry() {
        let hits = Arc::new(AtomicUsize::new(0));
        let callback_hits = Arc::clone(&hits);
        let callback_app = Router::new().route(
            "/hook",
            post(move || {
                let hits = Arc::clone(&callback_hits);
                async move {
                    let attempt = hits.fetch_add(1, Ordering::SeqCst);
                    if attempt == 0 {
                        (StatusCode::INTERNAL_SERVER_ERROR, "retry")
                    } else {
                        (StatusCode::OK, "ok")
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let callback_server = tokio::spawn(async move {
            axum::serve(listener, callback_app).await.unwrap();
        });

        let (_dir, state) = test_state();
        let app = router(state);
        let callback_url = format!("http://{address}/hook");
        let body = serde_json::json!({
            "action_key": "callback-action",
            "payload": "{}",
            "callback_url": callback_url,
        });
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/callback-action/complete")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let mut delivered = false;
        for _ in 0..100 {
            if hits.load(Ordering::SeqCst) >= 2 {
                delivered = true;
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        callback_server.abort();
        assert!(delivered, "callback was not retried/delivered");
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn callbacks_send_the_bearer_token_and_survive_a_manager_reopen() {
        let captured = Arc::new(Mutex::new(None::<String>));
        let handler_captured = Arc::clone(&captured);
        let callback_app = Router::new().route(
            "/hook",
            post(move |headers: HeaderMap| {
                let captured = Arc::clone(&handler_captured);
                async move {
                    *captured.lock().unwrap() = headers
                        .get(header::AUTHORIZATION)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_string);
                    "ok"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let callback_server = tokio::spawn(async move {
            axum::serve(listener, callback_app).await.unwrap();
        });

        let directory = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            ..ServerConfig::default()
        };
        let state = AppState::new(config.clone()).unwrap();
        let app = router(state.clone());
        let body = serde_json::json!({
            "action_key": "authenticated-callback",
            "callback_url": format!("http://{address}/hook"),
            "callback_token": "callback-secret",
        });
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/authenticated-callback/complete")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        for _ in 0..100 {
            if captured.lock().unwrap().is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        callback_server.abort();
        assert_eq!(
            captured.lock().unwrap().as_deref(),
            Some("Bearer callback-secret")
        );

        let failing_body = serde_json::json!({
            "action_key": "durable-callback",
            "callback_url": "http://127.0.0.1:1/hook",
        });
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&failing_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/durable-callback/complete")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let reopened = AppState::new(config).unwrap();
        assert!(
            reopened
                .db
                .lock()
                .unwrap()
                .pending_callback_count()
                .unwrap()
                >= 1,
            "failed callback should persist for retry"
        );
    }

    #[tokio::test]
    async fn callback_urls_must_be_http_and_completion_survives_an_unreachable_callback() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"bad-callback","callback_url":"file:///tmp/hook"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"unreachable","callback_url":"http://127.0.0.1:1/hook"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/unreachable/complete")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn client_module_references_are_reported_and_released() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"kind":"native","root_path":"/repo"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let registered: RegisterClientResponse = body_json(response).await;
        let body = r#"{"module":"lib.math","content_hash":"2222222222222222222222222222222222222222222222222222222222222222","interface_hash":"3333333333333333333333333333333333333333333333333333333333333333"}"#;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/modules", registered.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let record: ClientModuleRecord = body_json(response).await;
        assert_eq!(record.module, "lib.math");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/module-references")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let references: Vec<ModuleReference> = body_json(response).await;
        assert_eq!(references[0].clients, 1);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!(
                        "/v1/clients/{}/modules/lib.math",
                        registered.client_id
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let removed: serde_json::Value = body_json(response).await;
        assert_eq!(removed["removed"], true);
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/module-references")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let references: Vec<ModuleReference> = body_json(response).await;
        assert!(references.is_empty());
    }

    #[tokio::test]
    async fn per_host_quota_and_live_pressure_block_claims() {
        let (_dir, state) = test_state_with_limits(Some(1));
        let app = router(state);
        let register = |endpoint: &str, host: &str| {
            Request::builder()
                .method("POST")
                .uri("/v1/workers")
                .header("content-type", "application/json")
                .body(Body::from(format!(
                    r#"{{"kind":"remote","endpoint":"{endpoint}","host":"{host}","cpus":4,"memory_mb":4096}}"#
                )))
                .unwrap()
        };
        let response = app
            .clone()
            .oneshot(register("http://one", "host-a"))
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let one: RegisterWorkerResponse = body_json(response).await;
        let response = app
            .clone()
            .oneshot(register("http://two", "host-a"))
            .await
            .unwrap();
        let two: RegisterWorkerResponse = body_json(response).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"action_key":"quota-one"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim-report", one.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let report: ClaimReport = body_json(response).await;
        assert_eq!(report.action.unwrap().action_key, "quota-one");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim-report", two.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let report: ClaimReport = body_json(response).await;
        assert!(report.action.is_none());
        assert!(report.blocked[0].reason.contains("quota 1"));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"pressure","requirements":{"min_memory_mb":1024}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let pressure_worker = {
            let response = app
                .clone()
                .oneshot(register("http://three", "host-b"))
                .await
                .unwrap();
            let worker: RegisterWorkerResponse = body_json(response).await;
            worker
        };
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1/workers/{}/heartbeat",
                        pressure_worker.worker_id
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"load_percent":500,"available_memory_mb":128}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1/workers/{}/claim-report",
                        pressure_worker.worker_id
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let report: ClaimReport = body_json(response).await;
        assert!(report.action.is_none());
        assert!(report.blocked[0].reason.contains("500%"));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1/workers/{}/heartbeat",
                        pressure_worker.worker_id
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"load_percent":10,"available_memory_mb":8192}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1/workers/{}/claim-report",
                        pressure_worker.worker_id
                    ))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let report: ClaimReport = body_json(response).await;
        assert_eq!(report.action.unwrap().action_key, "pressure");
    }

    #[tokio::test]
    async fn worker_control_plane_requires_the_configured_bearer_token() {
        let (_dir, state) = test_state_with_token("secret-token");
        let app = router(state);
        let body = r#"{"kind":"remote","endpoint":"http://worker","cpus":1,"memory_mb":1024}"#;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(body))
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
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer wrong-token")
                    .body(Body::from(body))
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
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .header("authorization", "Bearer secret-token")
                    .body(Body::from(body))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let worker: RegisterWorkerResponse = body_json(response).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/workers")
                    .body(Body::empty())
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
                    .uri(format!("/v1/workers/{}/claim-report", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::UNAUTHORIZED);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim-report", worker.worker_id))
                    .header("authorization", "Bearer secret-token")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
    }

    #[tokio::test]
    async fn invalid_worker_resources_and_requirements_are_rejected() {
        let (_dir, state) = test_state();
        let app = router(state);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker","cpus":0,"memory_mb":1024}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker","capabilities":["bad tag"]}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"bad","requirements":{"min_cpus":4,"sandbox":true}}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }
}
