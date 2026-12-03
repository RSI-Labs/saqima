//! Saqima Global Manager server (v0 walking skeleton).
//!
//! The server owns the reference graph and the CAS index. It is intentionally
//! small: clients register, renew leases, publish content-addressed artifacts,
//! create roots, and run reconciliation-based GC.

use std::path::{Path as FsPath, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use axum::body::{Body, Bytes};
use axum::extract::{DefaultBodyLimit, Path, Query, Request, State};
use axum::http::{header, HeaderMap, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{Html, IntoResponse, Response};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use saqima_cas::ContentAddressedStore;
use saqima_common::{
    hash_bytes, ActionPriority, ActionRequirements, ClientInventory, ContentHash, InventoryPackage,
    WorkerPressure, WorkerResources,
};
use saqima_db::{
    now_unix, ActionRecord, ArtifactRecord, ArtifactVariantRecord, ClaimReport, ClientCapabilities,
    ClientKind, ClientModuleRecord, ClientPackageRecord, ClientPathMapping, ClientRecord, Database,
    GcReport, ModuleReference, PackageReference, QueueOutcome, RootKind, Stats, WorkerRecord,
};
use saqima_package::{RegistryArtifact, RegistryPackage};
use serde::{Deserialize, Serialize};
use serde_json::json;
use tracing::{info, warn};

/// How eagerly the manager mirrors package artifacts from a registry.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DownloadStrategy {
    /// Fetch only source/interface objects; compile binaries locally.
    SourceOnly,
    /// Fetch host-platform binaries/objects plus source/interface.
    #[default]
    HostPlatform,
    /// Fetch every declared artifact for every target/platform.
    All,
}

impl DownloadStrategy {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::SourceOnly => "source_only",
            Self::HostPlatform => "host_platform",
            Self::All => "all",
        }
    }

    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "source_only" | "source-only" => Some(Self::SourceOnly),
            "host_platform" | "host-platform" => Some(Self::HostPlatform),
            "all" => Some(Self::All),
            _ => None,
        }
    }
}

/// Process-wide rotating-log byte limit used by the CLI writer. `u64::MAX`
/// means unlimited.
static LOG_LIMIT_BYTES: AtomicU64 = AtomicU64::new(u64::MAX);

/// Update the rotating-log limit at runtime. `None` (or zero from the API)
/// disables rotation.
pub fn set_log_limit_bytes(max: Option<u64>) {
    LOG_LIMIT_BYTES.store(max.unwrap_or(u64::MAX), Ordering::Relaxed);
}

/// Current rotating-log limit, or `None` when unlimited.
pub fn log_limit_bytes() -> Option<u64> {
    match LOG_LIMIT_BYTES.load(Ordering::Relaxed) {
        u64::MAX => None,
        value => Some(value),
    }
}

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
    /// Optimization profile used when a client omits one.
    pub default_optimization: String,
    /// Compiler fingerprint used when a package/artifact omits one. `None`
    /// resolves to the manager's current compiler fingerprint.
    pub default_compiler_version: Option<String>,
    /// Bearer token the manager sends to authenticated client inventory
    /// endpoints. `None` keeps development open mode.
    pub client_inventory_token: Option<String>,
    /// Maximum CAS bytes; GC purges trash until the limit holds.
    pub max_cache_bytes: Option<u64>,
    /// Start background GC at this percentage of `max_cache_bytes`.
    pub cache_soft_watermark_percent: u8,
    /// Aggressive GC at this percentage of `max_cache_bytes`.
    pub cache_high_watermark_percent: u8,
    /// Emergency GC target at this percentage of `max_cache_bytes`.
    pub cache_hard_watermark_percent: u8,
    /// Per-client reachable byte quota.
    pub per_client_byte_quota: Option<u64>,
    /// Per-client reachable artifact-count quota.
    pub per_client_artifact_quota: Option<u64>,
    /// Maximum accepted artifact body size in bytes.
    pub max_artifact_bytes: Option<u64>,
    /// Package artifact download strategy used when the manager fetches from a
    /// registry.
    pub download_strategy: DownloadStrategy,
    /// Optional webhook notified when monitor warnings appear or clear.
    pub alert_webhook: Option<String>,
    /// Periodic reconciliation/GC interval. Zero disables the background loop.
    pub maintenance_interval_secs: i64,
    /// Optional manager log file.
    pub log_file: Option<PathBuf>,
    /// Rotate the log when it exceeds this many bytes.
    pub max_log_bytes: Option<u64>,
}

/// Optional values loaded from a TOML server configuration file.
#[derive(Debug, Clone, Default, serde::Deserialize)]
#[serde(deny_unknown_fields)]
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
    pub default_optimization: Option<String>,
    pub default_compiler_version: Option<String>,
    pub client_inventory_token: Option<String>,
    pub max_cache_bytes: Option<u64>,
    pub cache_soft_watermark_percent: Option<u8>,
    pub cache_high_watermark_percent: Option<u8>,
    pub cache_hard_watermark_percent: Option<u8>,
    pub per_client_byte_quota: Option<u64>,
    pub per_client_artifact_quota: Option<u64>,
    pub max_artifact_bytes: Option<u64>,
    pub download_strategy: Option<DownloadStrategy>,
    pub alert_webhook: Option<String>,
    pub maintenance_interval_secs: Option<i64>,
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
        if let Some(value) = &file.default_optimization {
            self.default_optimization = value.clone();
        }
        if let Some(value) = &file.default_compiler_version {
            self.default_compiler_version = Some(value.clone());
        }
        if let Some(value) = &file.client_inventory_token {
            self.client_inventory_token = Some(value.clone());
        }
        if let Some(value) = file.max_cache_bytes {
            self.max_cache_bytes = Some(value);
        }
        if let Some(value) = file.cache_soft_watermark_percent {
            self.cache_soft_watermark_percent = value;
        }
        if let Some(value) = file.cache_high_watermark_percent {
            self.cache_high_watermark_percent = value;
        }
        if let Some(value) = file.cache_hard_watermark_percent {
            self.cache_hard_watermark_percent = value;
        }
        if let Some(value) = file.per_client_byte_quota {
            self.per_client_byte_quota = Some(value);
        }
        if let Some(value) = file.per_client_artifact_quota {
            self.per_client_artifact_quota = Some(value);
        }
        if let Some(value) = file.max_artifact_bytes {
            self.max_artifact_bytes = Some(value);
        }
        if let Some(value) = file.download_strategy {
            self.download_strategy = value;
        }
        if let Some(value) = &file.alert_webhook {
            self.alert_webhook = Some(value.clone());
        }
        if let Some(value) = file.maintenance_interval_secs {
            self.maintenance_interval_secs = value;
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

impl ServerConfig {
    /// Concrete compiler fingerprint used when a client omits one.
    pub fn default_compiler_version(&self) -> String {
        self.default_compiler_version.clone().unwrap_or_else(|| {
            format!(
                "saqc {} ({})",
                env!("CARGO_PKG_VERSION"),
                host_target_triple()
            )
        })
    }

    /// Reject values that would make leases, GC or request limits nonsensical.
    pub fn validate(&self) -> anyhow::Result<()> {
        if self.bind.trim().is_empty() {
            anyhow::bail!("server bind must not be empty");
        }
        if self.lease_ttl_secs <= 0
            || self.default_root_ttl_secs <= 0
            || self.worker_lease_ttl_secs <= 0
            || self.action_lease_ttl_secs <= 0
        {
            anyhow::bail!("lease TTLs must be positive");
        }
        if self.gc_grace_secs < 0 || self.suspect_grace_secs < 0 {
            anyhow::bail!("GC and suspect grace periods must not be negative");
        }
        if self.maintenance_interval_secs < 0 {
            anyhow::bail!("maintenance interval must not be negative");
        }
        if self.default_optimization.trim().is_empty() || self.default_optimization.len() > 64 {
            anyhow::bail!("default_optimization must be 1..=64 characters");
        }
        if self
            .default_compiler_version
            .as_deref()
            .is_some_and(|value| value.trim().is_empty() || value.len() > 255)
        {
            anyhow::bail!("default_compiler_version must be 1..=255 characters");
        }
        if self
            .client_inventory_token
            .as_deref()
            .is_some_and(|value| value.is_empty() || value.len() > 512)
        {
            anyhow::bail!("client_inventory_token must be 1..=512 characters");
        }
        if self.max_cache_bytes == Some(0) || self.max_artifact_bytes == Some(0) {
            anyhow::bail!("cache and artifact limits must be positive when set");
        }
        if self.cache_soft_watermark_percent == 0
            || self.cache_soft_watermark_percent > 100
            || self.cache_high_watermark_percent == 0
            || self.cache_high_watermark_percent > 100
            || self.cache_hard_watermark_percent == 0
            || self.cache_hard_watermark_percent > 100
            || self.cache_soft_watermark_percent > self.cache_high_watermark_percent
            || self.cache_high_watermark_percent > self.cache_hard_watermark_percent
        {
            anyhow::bail!("cache watermarks must satisfy 0 < soft <= high <= hard <= 100");
        }
        if self.per_client_byte_quota == Some(0) || self.per_client_artifact_quota == Some(0) {
            anyhow::bail!("per-client quotas must be positive when set");
        }
        if let Some(webhook) = self
            .alert_webhook
            .as_deref()
            .map(str::trim)
            .filter(|webhook| !webhook.is_empty())
        {
            if webhook.len() > 2048
                || !(webhook.starts_with("http://") || webhook.starts_with("https://"))
            {
                anyhow::bail!("alert_webhook must be an HTTP(S) URL up to 2048 characters");
            }
        }
        Ok(())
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
            default_optimization: "release".to_string(),
            default_compiler_version: None,
            client_inventory_token: None,
            max_cache_bytes: None,
            cache_soft_watermark_percent: 70,
            cache_high_watermark_percent: 85,
            cache_hard_watermark_percent: 95,
            per_client_byte_quota: None,
            per_client_artifact_quota: None,
            max_artifact_bytes: Some(512 * 1024 * 1024),
            download_strategy: DownloadStrategy::HostPlatform,
            alert_webhook: None,
            maintenance_interval_secs: 60,
            log_file: None,
            max_log_bytes: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: i64,
    pub level: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub method: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<u16>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub elapsed_ms: Option<u64>,
}

#[derive(Debug, Clone, Default)]
struct AlertState {
    last_warnings: Vec<String>,
}

/// Limits that an operator may change while the manager is running. They are
/// initialized from `ServerConfig` and can be updated through `/v1/config` or
/// the dashboard without restarting the process.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct RuntimeLimits {
    pub max_cache_bytes: Option<u64>,
    pub max_log_bytes: Option<u64>,
}

impl RuntimeLimits {
    fn from_config(config: &ServerConfig) -> Self {
        Self {
            max_cache_bytes: config.max_cache_bytes.filter(|max| *max > 0),
            max_log_bytes: config.max_log_bytes.filter(|max| *max > 0),
        }
    }
}

#[derive(Clone)]
pub struct AppState {
    pub db: Arc<Mutex<Database>>,
    pub cas: Arc<ContentAddressedStore>,
    pub config: Arc<ServerConfig>,
    pub runtime: Arc<Mutex<RuntimeLimits>>,
    pub logs: Arc<Mutex<std::collections::VecDeque<LogEntry>>>,
    alert_state: Arc<Mutex<AlertState>>,
}

const MAX_LOG_ENTRIES: usize = 2_000;

impl AppState {
    pub fn new(config: ServerConfig) -> anyhow::Result<Self> {
        config.validate()?;
        let db = Database::open(&config.db_path)?;
        let cas = ContentAddressedStore::new(&config.cas_root)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            cas: Arc::new(cas),
            runtime: Arc::new(Mutex::new(RuntimeLimits::from_config(&config))),
            config: Arc::new(config),
            logs: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            alert_state: Arc::new(Mutex::new(AlertState::default())),
        })
    }

    pub fn with_database(config: ServerConfig, db: Database) -> anyhow::Result<Self> {
        config.validate()?;
        let cas = ContentAddressedStore::new(&config.cas_root)?;
        Ok(Self {
            db: Arc::new(Mutex::new(db)),
            cas: Arc::new(cas),
            runtime: Arc::new(Mutex::new(RuntimeLimits::from_config(&config))),
            config: Arc::new(config),
            logs: Arc::new(Mutex::new(std::collections::VecDeque::new())),
            alert_state: Arc::new(Mutex::new(AlertState::default())),
        })
    }
}

fn runtime_limits(state: &AppState) -> Result<RuntimeLimits, ApiError> {
    state
        .runtime
        .lock()
        .map(|limits| *limits)
        .map_err(|_| ApiError::internal("runtime limits mutex poisoned"))
}

pub fn router(state: AppState) -> Router {
    let body_limit = state
        .config
        .max_artifact_bytes
        .unwrap_or(512 * 1024 * 1024)
        .clamp(1024 * 1024, usize::MAX as u64) as usize;
    let middleware_state = state.clone();
    Router::new()
        .route("/", get(dashboard))
        .route("/metrics", get(metrics))
        .route("/health", get(health))
        .route("/v1/stats", get(stats))
        .route("/v1/monitor", get(monitor))
        .route("/v1/config", get(get_config).put(update_config))
        .route("/v1/logs", get(list_logs))
        .route("/v1/clients", get(list_clients).post(register_client))
        .route("/v1/clients/{id}/heartbeat", post(heartbeat))
        .route("/v1/clients/{id}/usage", get(client_usage))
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
            "/v1/packages/{name}/{version}/artifacts",
            get(package_artifacts),
        )
        .route(
            "/v1/clients/{id}/packages/{name}/{version}/prepare",
            post(prepare_package),
        )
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
        .route("/v1/artifacts", get(list_artifacts))
        .route("/v1/artifacts/by-action/{key}", get(artifact_by_action))
        .route(
            "/v1/artifact-variants/by-action/{key}",
            get(artifact_variant_by_action),
        )
        .route("/v1/artifacts/{hash}", put(put_artifact).get(get_artifact))
        .route("/v1/artifacts/{hash}/meta", get(artifact_meta))
        .route("/v1/artifacts/{hash}/variants", get(artifact_variants))
        .route("/v1/artifact-deps", post(add_artifact_dep))
        .route("/v1/artifact-deps/{id}/deps", get(artifact_deps))
        .route(
            "/v1/artifact-deps/{id}/dependents",
            get(artifact_dependents),
        )
        .route("/v1/roots", post(add_root))
        .route("/v1/roots/{id}", delete(remove_root))
        .route("/v1/actions", get(list_actions).post(queue_action))
        .route("/v1/actions/{key}", get(get_action))
        .route("/v1/actions/{key}/start", post(start_action))
        .route("/v1/actions/{key}/heartbeat", post(heartbeat_action))
        .route("/v1/actions/{key}/preempt", post(preempt_action))
        .route("/v1/actions/{key}/complete", post(complete_action))
        .route("/v1/workers", get(list_workers).post(register_worker))
        .route("/v1/workers/{id}/heartbeat", post(heartbeat_worker))
        .route("/v1/workers/{id}/claim", post(claim_action))
        .route("/v1/workers/{id}/claim-report", post(claim_action_report))
        .route("/v1/reconcile", post(reconcile))
        .route("/v1/gc", post(run_gc))
        .layer(DefaultBodyLimit::max(body_limit))
        .layer(middleware::from_fn_with_state(
            middleware_state,
            log_request,
        ))
        .with_state(state)
}

fn push_log(state: &AppState, entry: LogEntry) {
    if let Ok(mut logs) = state.logs.lock() {
        logs.push_back(entry);
        while logs.len() > MAX_LOG_ENTRIES {
            logs.pop_front();
        }
    }
}

fn record_event(state: &AppState, level: &str, message: impl Into<String>) {
    let entry = LogEntry {
        timestamp: now_unix(),
        level: level.to_string(),
        message: message.into(),
        method: None,
        path: None,
        status: None,
        elapsed_ms: None,
    };
    if level == "warn" {
        warn!(message = %entry.message, "event");
    } else {
        info!(message = %entry.message, "event");
    }
    push_log(state, entry);
}

async fn log_request(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().to_string();
    let started = std::time::Instant::now();
    let response = next.run(request).await;
    let elapsed_ms = started.elapsed().as_millis() as u64;
    info!(%method, %path, status = response.status().as_u16(), elapsed_ms, "request");
    // Avoid recursively logging the log query itself filling the ring with
    // self-referential noise.
    if path != "/v1/logs" {
        push_log(
            &state,
            LogEntry {
                timestamp: now_unix(),
                level: if response.status().is_server_error() {
                    "error".to_string()
                } else if response.status().is_client_error() {
                    "warn".to_string()
                } else {
                    "info".to_string()
                },
                message: format!("{method} {path}"),
                method: Some(method.to_string()),
                path: Some(path),
                status: Some(response.status().as_u16()),
                elapsed_ms: Some(elapsed_ms),
            },
        );
    }
    response
}

pub async fn run(config: ServerConfig) -> anyhow::Result<()> {
    let state = AppState::new(config.clone())?;
    let dispatch_state = state.clone();
    let maintenance_state = state.clone();
    let app = router(state);
    tokio::spawn(async move {
        loop {
            let state = dispatch_state.clone();
            let _ = tokio::task::spawn_blocking(move || dispatch_callbacks_once(&state)).await;
            tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        }
    });
    if config.maintenance_interval_secs > 0 {
        let interval = std::time::Duration::from_secs(config.maintenance_interval_secs as u64);
        tokio::spawn(async move {
            let mut ticker = tokio::time::interval(interval);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            loop {
                ticker.tick().await;
                let state = maintenance_state.clone();
                let result = tokio::task::spawn_blocking(move || maintenance_once(&state)).await;
                match result {
                    Ok(Ok(())) => {}
                    Ok(Err(error)) => warn!(?error, "maintenance pass failed"),
                    Err(error) => warn!(?error, "maintenance task failed"),
                }
            }
        });
    }
    let listener = tokio::net::TcpListener::bind(&config.bind).await?;
    info!(
        bind = %config.bind,
        db = %config.db_path.display(),
        cas = %config.cas_root.display(),
        pins_enabled = config.pins_enabled,
        trash_enabled = config.trash_enabled,
        maintenance_interval_secs = config.maintenance_interval_secs,
        "saqima global manager listening"
    );
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let _ = tokio::signal::ctrl_c().await;
    info!("shutdown signal received");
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

    fn insufficient_storage(code: &'static str, message: impl Into<String>) -> Self {
        Self {
            status: StatusCode::INSUFFICIENT_STORAGE,
            code,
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
            saqima_db::DbError::Invalid(message) => ApiError::conflict("invalid_state", message),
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
    /// The client runs on the manager host and can share absolute paths.
    #[serde(default)]
    pub same_host: Option<bool>,
    /// Remote clients that never expose an inbound endpoint.
    #[serde(default)]
    pub outbound_only: bool,
    /// `none`, `docker`, `nsjail` or `seatbelt`.
    #[serde(default)]
    pub sandbox: Option<String>,
    /// Explicit host/client path mappings for local Docker clients.
    #[serde(default)]
    pub mounted_paths: Vec<ClientPathMapping>,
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

#[derive(Debug, Default, Deserialize)]
pub struct PutArtifactQuery {
    pub kind: Option<String>,
    pub recompute_cost_ms: Option<u64>,
    pub action_key: Option<String>,
    /// Target triple the bytes are valid for (`aarch64-apple-darwin`, ...).
    pub target: Option<String>,
    /// Optimization profile (`debug`, `release`, `default`, ...).
    pub optimization: Option<String>,
    /// Compiler version/fingerprint that produced the bytes.
    pub compiler_version: Option<String>,
    /// Module ABI version used to produce the bytes.
    pub abi_version: Option<u32>,
    /// Interface digest this artifact implements, when applicable.
    pub interface_hash: Option<String>,
    /// Source digest this artifact was built from, when applicable.
    pub source_hash: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
pub struct ArtifactVariantQuery {
    pub kind: Option<String>,
    pub target: Option<String>,
    pub optimization: Option<String>,
    pub compiler_version: Option<String>,
    pub abi_version: Option<u32>,
    pub action_key: Option<String>,
    pub interface_hash: Option<String>,
    pub source_hash: Option<String>,
}

#[derive(Debug, Deserialize)]
pub struct AddArtifactDepRequest {
    pub from_artifact: String,
    pub to_artifact: String,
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

#[derive(Debug, Serialize, Deserialize)]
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

/// Runtime limits accepted by `PUT /v1/config`. Omitted fields are unchanged;
/// zero clears a limit (unlimited).
#[derive(Debug, Default, Deserialize)]
pub struct UpdateConfigRequest {
    #[serde(default)]
    pub max_cache_bytes: Option<u64>,
    #[serde(default)]
    pub max_log_bytes: Option<u64>,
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
    #[serde(default)]
    pub binary_hash: Option<String>,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub optimization: String,
    #[serde(default)]
    pub compiler_version: String,
    #[serde(default)]
    pub abi_version: u32,
    #[serde(default)]
    pub action_key: Option<String>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ArtifactAvailability {
    pub content_hash: String,
    pub available: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub artifact: Option<ArtifactRecord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub variants: Vec<ArtifactVariantRecord>,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct PackageAvailability {
    pub name: String,
    pub version: String,
    pub clients: u64,
    pub ready: bool,
    pub missing: Vec<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<ArtifactAvailability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub interface: Option<ArtifactAvailability>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub binary: Option<ArtifactAvailability>,
}

#[derive(Debug, Default, Deserialize)]
pub struct PreparePackageRequest {
    /// Optional registry HTTP endpoint override. By default a
    /// `registry+https://...` package source is used.
    #[serde(default)]
    pub registry_url: Option<String>,
    /// Per-request override of the manager's configured download strategy.
    #[serde(default)]
    pub download_strategy: Option<DownloadStrategy>,
    #[serde(default)]
    pub target: Option<String>,
    #[serde(default)]
    pub optimization: Option<String>,
    #[serde(default)]
    pub compiler_version: Option<String>,
    #[serde(default)]
    pub abi_version: Option<u32>,
    /// Stable build-action key. Derived from the requested binary when omitted.
    #[serde(default)]
    pub action_key: Option<String>,
    /// Remote `ActionSpec` JSON understood by a worker.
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

#[derive(Debug, Serialize, Deserialize)]
pub struct PreparePackageResponse {
    pub state: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_key: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub outcome: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub availability: Option<PackageAvailability>,
    #[serde(default)]
    pub downloaded: usize,
    #[serde(default)]
    pub selected: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fetch_error: Option<String>,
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

#[derive(Debug, Deserialize)]
pub struct PreemptActionRequest {
    pub worker_id: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct ReconcileResponse {
    pub suspect_clients: usize,
    pub released_clients: usize,
    pub expired_leases: usize,
    pub requeued_actions: usize,
    #[serde(default)]
    pub expired_workers: usize,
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

#[derive(Debug, Deserialize)]
pub struct LogQuery {
    pub limit: Option<u32>,
    pub q: Option<String>,
    pub level: Option<String>,
}

async fn list_logs(
    State(state): State<AppState>,
    Query(query): Query<LogQuery>,
) -> Result<Json<Vec<LogEntry>>, ApiError> {
    let limit = query.limit.unwrap_or(100).min(MAX_LOG_ENTRIES as u32) as usize;
    let needle = query.q.map(|q| q.to_ascii_lowercase());
    let level = query.level.map(|level| level.to_ascii_lowercase());
    let logs = state
        .logs
        .lock()
        .map_err(|_| ApiError::internal("log ring mutex poisoned"))?;
    let entries = logs
        .iter()
        .rev()
        .filter(|entry| {
            level.as_deref().is_none_or(|level| entry.level == level)
                && needle.as_deref().is_none_or(|needle| {
                    entry.message.to_ascii_lowercase().contains(needle)
                        || entry
                            .path
                            .as_deref()
                            .is_some_and(|path| path.to_ascii_lowercase().contains(needle))
                })
        })
        .take(limit)
        .cloned()
        .collect::<Vec<_>>();
    Ok(Json(entries))
}

fn monitor_warnings(
    state: &AppState,
    stats: &Stats,
    cas_bytes: u64,
    max_cache_bytes: Option<u64>,
) -> Vec<String> {
    let mut warnings = Vec::new();
    if let Some(max) = max_cache_bytes.filter(|max| *max > 0) {
        if cas_bytes > max {
            warnings.push(format!(
                "cache is over its configured limit ({cas_bytes} > {max} bytes)"
            ));
        }
    }
    if stats.pending_callbacks > 0 {
        warnings.push(format!(
            "{} completion callback(s) are pending delivery",
            stats.pending_callbacks
        ));
    }
    if !state.config.pins_enabled && stats.pin_roots > 0 {
        warnings.push("pins are disabled; pin roots are not protecting artifacts".to_string());
    }
    warnings
}

fn config_json(state: &AppState, limits: RuntimeLimits) -> serde_json::Value {
    json!({
        "bind": state.config.bind.clone(),
        "lease_ttl_secs": state.config.lease_ttl_secs,
        "suspect_grace_secs": state.config.suspect_grace_secs,
        "gc_grace_secs": state.config.gc_grace_secs,
        "default_optimization": state.config.default_optimization,
        "default_compiler_version": state.config.default_compiler_version(),
        "client_inventory_token_configured": state.config.client_inventory_token.is_some(),
        "pins_enabled": state.config.pins_enabled,
        "trash_enabled": state.config.trash_enabled,
        "max_cache_bytes": limits.max_cache_bytes,
        "max_log_bytes": limits.max_log_bytes,
        "cache_watermarks_percent": [
            state.config.cache_soft_watermark_percent,
            state.config.cache_high_watermark_percent,
            state.config.cache_hard_watermark_percent
        ],
        "per_client_byte_quota": state.config.per_client_byte_quota,
        "per_client_artifact_quota": state.config.per_client_artifact_quota,
        "max_artifact_bytes": state.config.max_artifact_bytes,
        "download_strategy": state.config.download_strategy.as_str(),
        "alert_webhook_configured": state.config.alert_webhook.is_some(),
        "maintenance_interval_secs": state.config.maintenance_interval_secs,
    })
}

async fn get_config(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    let limits = runtime_limits(&state)?;
    Ok(Json(config_json(&state, limits)))
}

async fn update_config(
    State(state): State<AppState>,
    Json(request): Json<UpdateConfigRequest>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let limits = {
        let mut limits = state
            .runtime
            .lock()
            .map_err(|_| ApiError::internal("runtime limits mutex poisoned"))?;
        if let Some(value) = request.max_cache_bytes {
            limits.max_cache_bytes = (value > 0).then_some(value);
        }
        if let Some(value) = request.max_log_bytes {
            limits.max_log_bytes = (value > 0).then_some(value);
        }
        *limits
    };
    set_log_limit_bytes(limits.max_log_bytes);
    record_event(
        &state,
        "info",
        format!(
            "runtime limits updated: max_cache_bytes={:?} max_log_bytes={:?}",
            limits.max_cache_bytes, limits.max_log_bytes
        ),
    );
    Ok(Json(config_json(&state, limits)))
}

async fn monitor(State(state): State<AppState>) -> Result<Json<serde_json::Value>, ApiError> {
    let stats = {
        let db = lock_db(&state)?;
        db.stats()?
    };
    let cas_bytes = state.cas.total_size().unwrap_or(0);
    let limits = runtime_limits(&state)?;
    let warnings = monitor_warnings(&state, &stats, cas_bytes, limits.max_cache_bytes);
    Ok(Json(json!({
        "status": if warnings.is_empty() { "ok" } else { "warning" },
        "stats": stats,
        "cas_bytes": cas_bytes,
        "warnings": warnings,
        "config": config_json(&state, limits),
    })))
}

async fn list_clients(State(state): State<AppState>) -> Result<Json<Vec<ClientRecord>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.list_clients()?))
}

async fn dashboard(State(state): State<AppState>) -> Result<Html<String>, ApiError> {
    let (stats, clients, artifacts, actions, workers, packages, modules) = {
        let db = lock_db(&state)?;
        (
            db.stats()?,
            db.list_clients()?,
            db.list_artifacts(20)?,
            db.list_actions(20)?,
            db.list_workers()?,
            db.package_references()?,
            db.module_references()?,
        )
    };
    let limits = runtime_limits(&state)?;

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
                html_escape(&action.action_key.chars().take(16).collect::<String>(),),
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

    let packages_html = packages
        .iter()
        .map(|package| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                html_escape(&package.name),
                html_escape(&package.version),
                package.clients
            )
        })
        .collect::<String>();

    let modules_html = modules
        .iter()
        .map(|module| {
            format!(
                "<tr><td>{}</td><td>{}</td></tr>",
                html_escape(&module.module),
                module.clients
            )
        })
        .collect::<String>();

    let logs = state
        .logs
        .lock()
        .map(|logs| logs.iter().rev().take(20).cloned().collect::<Vec<_>>())
        .unwrap_or_default();
    let logs_html = logs
        .iter()
        .map(|entry| {
            format!(
                "<tr><td>{}</td><td>{}</td><td>{}</td></tr>",
                entry.timestamp,
                html_escape(&entry.level),
                html_escape(&entry.message)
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
<div class="card"><div class="muted">Trash</div><div class="value">{trash}</div></div>
<div class="card"><div class="muted">Pending actions</div><div class="value">{actions_pending}</div></div>
<div class="card"><div class="muted">Total bytes</div><div class="value">{bytes}</div></div>
<div class="card"><div class="muted">Workers</div><div class="value">{workers}</div></div>
<div class="card"><div class="muted">Package refs</div><div class="value">{package_refs}</div></div>
<div class="card"><div class="muted">Module refs</div><div class="value">{module_refs}</div></div>
<div class="card"><div class="muted">Pending callbacks</div><div class="value">{callbacks}</div></div>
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

<h2>Package references</h2>
<table><thead><tr><th>Name</th><th>Version</th><th>Clients</th></tr></thead>
<tbody>{packages_html}</tbody></table>

<h2>Module references</h2>
<table><thead><tr><th>Module</th><th>Clients</th></tr></thead>
<tbody>{modules_html}</tbody></table>

<h2>Runtime limits</h2>
<p class="muted">Cache and rotating-log limits apply immediately. Enter 0 for unlimited.</p>
<p>
<input id="max-cache-bytes" type="number" min="0" placeholder="max cache bytes" value="{max_cache_bytes}">
<input id="max-log-bytes" type="number" min="0" placeholder="max log bytes" value="{max_log_bytes}">
<button onclick="updateRuntimeLimits()">Apply limits</button>
</p>

<h2>Operations</h2>
<p class="muted">These controls call the same JSON API that clients use.</p>
<div>
<button onclick="postJson('/v1/gc', {{apply:true, purge_trash:true}})">Run GC</button>
<button onclick="postJson('/v1/reconcile', {{}})">Reconcile</button>
</div>
<p>
<input id="client-id" placeholder="client id" size="42">
<button onclick="removeClient()">Delete client</button>
</p>
<p>
<input id="package-name" placeholder="package" size="14">
<input id="package-version" placeholder="version" size="10">
<input id="package-source" placeholder="registry+https://..." size="32">
<button onclick="addPackage()">Add package</button>
<button onclick="removePackage()">Remove package</button>
</p>
<p>
<input id="artifact-hash" placeholder="artifact blake3 hash" size="64">
<button onclick="fetchArtifact()">Fetch artifact</button>
</p>
<p>
<input id="pin-owner" placeholder="pin owner" size="18">
<input id="pin-artifact" placeholder="artifact id" size="42">
<button onclick="pinArtifact()">Pin artifact</button>
<input id="root-id" placeholder="root id" size="42">
<button onclick="unpinRoot()">Remove root</button>
</p>
<pre id="op-result"></pre>

<h2>Recent runtime logs</h2>
<table><thead><tr><th>Timestamp</th><th>Level</th><th>Message</th></tr></thead>
<tbody>{logs_html}</tbody></table>

<script>
async function call(method, url, body) {{
  const response = await fetch(url, {{
    method,
    headers: body === undefined ? {{}} : {{"content-type": "application/json"}},
    body: body === undefined ? undefined : JSON.stringify(body),
  }});
  const text = await response.text();
  document.getElementById("op-result").textContent = response.status + " " + text;
  return response;
}}
function postJson(url, body) {{ return call("POST", url, body); }}
async function updateRuntimeLimits() {{
  const cache = document.getElementById("max-cache-bytes").value.trim();
  const log = document.getElementById("max-log-bytes").value.trim();
  const body = {{}};
  if (cache !== "") body.max_cache_bytes = Number(cache);
  if (log !== "") body.max_log_bytes = Number(log);
  await call("PUT", "/v1/config", body);
}}
async function removeClient() {{
  const id = document.getElementById("client-id").value.trim();
  if (!id) return;
  await call("DELETE", "/v1/clients/" + encodeURIComponent(id));
}}
function clientID() {{
  const id = document.getElementById("client-id").value.trim();
  if (!id) document.getElementById("op-result").textContent = "client id required";
  return id;
}}
async function addPackage() {{
  const id = clientID();
  const name = document.getElementById("package-name").value.trim();
  const version = document.getElementById("package-version").value.trim();
  if (!id || !name || !version) return;
  await postJson("/v1/clients/" + encodeURIComponent(id) + "/packages", {{
    name, version,
    source: document.getElementById("package-source").value.trim(),
  }});
}}
async function removePackage() {{
  const id = clientID();
  const name = document.getElementById("package-name").value.trim();
  const version = document.getElementById("package-version").value.trim();
  if (!id || !name || !version) return;
  await call("DELETE", "/v1/clients/" + encodeURIComponent(id) +
    "/packages/" + encodeURIComponent(name) + "/" + encodeURIComponent(version));
}}
async function fetchArtifact() {{
  const hash = document.getElementById("artifact-hash").value.trim();
  if (!hash) return;
  const response = await fetch("/v1/artifacts/" + encodeURIComponent(hash));
  const bytes = await response.blob();
  document.getElementById("op-result").textContent =
    response.status + " " + bytes.size + " bytes (" + hash + ")";
}}
async function pinArtifact() {{
  const owner = document.getElementById("pin-owner").value.trim();
  const artifact = document.getElementById("pin-artifact").value.trim();
  if (!owner || !artifact) return;
  await postJson("/v1/roots", {{kind:"pin", owner_id:owner, artifact_id:artifact}});
}}
async function unpinRoot() {{
  const id = document.getElementById("root-id").value.trim();
  if (!id) return;
  await call("DELETE", "/v1/roots/" + encodeURIComponent(id));
}}
</script>
</body>
</html>"#,
        version = env!("CARGO_PKG_VERSION"),
        abi = saqima_common::MODULE_ABI_VERSION,
        runtime = saqima_common::RUNTIME_ABI_VERSION,
        max_cache_bytes = limits
            .max_cache_bytes
            .map(|value| value.to_string())
            .unwrap_or_default(),
        max_log_bytes = limits
            .max_log_bytes
            .map(|value| value.to_string())
            .unwrap_or_default(),
        clients = stats.clients,
        artifacts = stats.artifacts,
        roots = stats.roots,
        trash = stats.trash_artifacts,
        actions_pending = stats.pending_actions,
        bytes = stats.total_bytes,
        workers = stats.workers,
        package_refs = stats.package_references,
        module_refs = stats.module_references,
        callbacks = stats.pending_callbacks,
        packages_html = packages_html,
        modules_html = modules_html,
        logs_html = logs_html,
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
         # HELP saqima_pin_roots Active pin roots\n\
         # TYPE saqima_pin_roots gauge\n\
         saqima_pin_roots {}\n\
         # HELP saqima_pending_actions Queued or running build actions\n\
         # TYPE saqima_pending_actions gauge\n\
         saqima_pending_actions {}\n\
         # HELP saqima_total_bytes Total artifact bytes\n\
         # TYPE saqima_total_bytes gauge\n\
         saqima_total_bytes {}\n\
         # HELP saqima_workers Registered workers\n\
         # TYPE saqima_workers gauge\n\
         saqima_workers {}\n\
         # HELP saqima_package_references Client package references\n\
         # TYPE saqima_package_references gauge\n\
         saqima_package_references {}\n\
         # HELP saqima_module_references Client module references\n\
         # TYPE saqima_module_references gauge\n\
         saqima_module_references {}\n\
         # HELP saqima_pending_callbacks Pending callback deliveries\n\
         # TYPE saqima_pending_callbacks gauge\n\
         saqima_pending_callbacks {}\n",
        stats.clients,
        stats.active_leases,
        stats.artifacts,
        stats.trash_artifacts,
        stats.roots,
        stats.pin_roots,
        stats.pending_actions,
        stats.total_bytes,
        stats.workers,
        stats.package_references,
        stats.module_references,
        stats.pending_callbacks,
    );
    Response::builder()
        .status(StatusCode::OK)
        .header(header::CONTENT_TYPE, "text/plain; version=0.0.4")
        .body(Body::from(body))
        .map_err(|error| ApiError::internal(error.to_string()))
}

async fn register_client(
    State(state): State<AppState>,
    headers: HeaderMap,
    Json(request): Json<RegisterClientRequest>,
) -> Result<(StatusCode, Json<RegisterClientResponse>), ApiError> {
    let root_path = request.root_path.trim();
    if root_path.is_empty() || root_path.len() > 4096 {
        return Err(ApiError::bad_request(
            "invalid_root_path",
            "root_path must be 1..=4096 characters",
        ));
    }
    // Remote clients are outbound-only by default in the planned protocol, so
    // an endpoint is optional. When supplied it must be a real HTTP(S)
    // endpoint the manager can probe during reconciliation.
    let endpoint = request
        .endpoint
        .as_deref()
        .map(str::trim)
        .filter(|endpoint| !endpoint.is_empty());
    if let Some(endpoint) = endpoint {
        let supported = endpoint.starts_with("http://")
            || endpoint.starts_with("https://")
            || endpoint.starts_with("unix://");
        if endpoint.len() > 2048 || !supported {
            return Err(ApiError::bad_request(
                "invalid_endpoint",
                "endpoint must be an HTTP(S) or unix:// URL up to 2048 characters",
            ));
        }
    }
    if request.outbound_only && endpoint.is_some() {
        return Err(ApiError::bad_request(
            "invalid_capability",
            "outbound_only clients must not advertise an inbound endpoint",
        ));
    }
    if let Some(endpoint) = endpoint {
        // A remote endpoint makes the manager perform a server-side request,
        // so a non-loopback endpoint must prove it holds the inventory token.
        // Loopback inventory is the supported local-client path and still gets
        // the bearer token during reconcile.
        if !endpoint_is_loopback(endpoint) {
            authorize_client_inventory(&state, &headers)?;
        }
    }
    if request.mounted_paths.len() > 64 {
        return Err(ApiError::bad_request(
            "invalid_mounts",
            "at most 64 mounted paths are supported",
        ));
    }
    let sandbox = request
        .sandbox
        .as_deref()
        .map(str::trim)
        .filter(|sandbox| !sandbox.is_empty())
        .unwrap_or("none")
        .to_ascii_lowercase();
    if !matches!(sandbox.as_str(), "none" | "docker" | "nsjail" | "seatbelt") {
        return Err(ApiError::bad_request(
            "invalid_sandbox",
            "sandbox must be one of none, docker, nsjail or seatbelt",
        ));
    }
    let mut mounted_paths = Vec::with_capacity(request.mounted_paths.len());
    for mapping in &request.mounted_paths {
        let host_path = mapping.host_path.trim();
        let client_path = mapping.client_path.trim();
        if host_path.is_empty()
            || client_path.is_empty()
            || host_path.len() > 4096
            || client_path.len() > 4096
            || host_path.chars().any(char::is_control)
            || client_path.chars().any(char::is_control)
        {
            return Err(ApiError::bad_request(
                "invalid_mounts",
                "mounted paths must be non-empty, control-free and at most 4096 characters",
            ));
        }
        let host_path = FsPath::new(host_path)
            .canonicalize()
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| host_path.to_string());
        mounted_paths.push(ClientPathMapping {
            host_path,
            client_path: client_path.to_string(),
        });
    }
    let root_path = FsPath::new(root_path)
        .canonicalize()
        .map(|path| path.to_string_lossy().into_owned())
        .unwrap_or_else(|_| root_path.to_string());
    let same_host = request
        .same_host
        .unwrap_or(request.kind == ClientKind::Native);
    let capabilities = ClientCapabilities {
        same_host,
        outbound_only: request.outbound_only,
        sandbox,
        mounted_paths,
    };
    let now = now_unix();
    let mut db = lock_db(&state)?;
    let client = db.register_client_with_capabilities(
        request.kind,
        endpoint.map(str::to_string),
        root_path,
        &capabilities,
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

async fn client_usage(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = lock_db(&state)?;
    if db.client(&id)?.is_none() {
        return Err(ApiError::not_found(
            "client_not_found",
            format!("client `{id}`"),
        ));
    }
    let usage = db.client_usage(&id, None, now_unix())?;
    Ok(Json(json!({
        "client_id": id,
        "usage": usage,
        "quotas": {
            "bytes": state.config.per_client_byte_quota,
            "artifacts": state.config.per_client_artifact_quota,
        },
    })))
}

async fn remove_client(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<RemoveClientResponse>, ApiError> {
    let mut db = lock_db(&state)?;
    if db.client(&id)?.is_none() {
        return Err(ApiError::not_found(
            "client_not_found",
            format!("client `{id}`"),
        ));
    }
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
    if let Some(max) = state.config.max_artifact_bytes {
        if body.len() as u64 > max {
            return Err(ApiError::insufficient_storage(
                "artifact_too_large",
                format!(
                    "artifact is {} bytes; the configured maximum is {max}",
                    body.len()
                ),
            ));
        }
    }
    let now = now_unix();
    let kind = query
        .kind
        .as_deref()
        .map(str::trim)
        .filter(|kind| !kind.is_empty())
        .unwrap_or("object")
        .to_string();
    if kind.len() > 64 {
        return Err(ApiError::bad_request(
            "invalid_kind",
            "artifact kind must be at most 64 characters",
        ));
    }
    let mut artifact = ArtifactRecord::new(expected, kind, body.len() as u64, now);
    if let Some(cost) = query.recompute_cost_ms {
        artifact = artifact.with_recompute_cost(cost);
    }
    let mut action_key = query.action_key.as_deref().map(str::trim);
    if let Some(key) = action_key {
        if key.is_empty() {
            action_key = None;
        } else {
            if key.len() > 1024 {
                return Err(ApiError::bad_request(
                    "invalid_action_key",
                    "action_key must be at most 1024 characters",
                ));
            }
            artifact = artifact.with_action_key(key.to_string());
        }
    }
    for hash in [&query.interface_hash, &query.source_hash]
        .into_iter()
        .flatten()
    {
        ContentHash::from_hex(hash)
            .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    }
    if let Some(target) = query.target.as_deref() {
        if target.len() > 255 {
            return Err(ApiError::bad_request(
                "invalid_target",
                "artifact target must be at most 255 characters",
            ));
        }
    }
    if let Some(optimization) = query.optimization.as_deref() {
        if optimization.len() > 64 {
            return Err(ApiError::bad_request(
                "invalid_optimization",
                "artifact optimization must be at most 64 characters",
            ));
        }
    }
    if let Some(compiler_version) = query.compiler_version.as_deref() {
        if compiler_version.len() > 255 {
            return Err(ApiError::bad_request(
                "invalid_compiler_version",
                "artifact compiler_version must be at most 255 characters",
            ));
        }
    }
    // An artifact carrying an action key is a worker-published build result.
    // Validate it before touching the CAS so a malformed request cannot leave
    // an orphan object that GC can never discover.  Keep the database guard in
    // its own block: it is not Send and must not be alive across an await.
    {
        let db = lock_db(&state)?;
        if let Some(key) = action_key {
            // Local clients may publish a binary named by a project action key
            // without a queued remote action.  There is no waiter to poison in
            // that case.
            if let Some(action) = db.action(key)? {
                if action.state == "done" {
                    let already = db
                        .find_artifact_by_action_key(key, Some(&artifact.kind))?
                        .is_some_and(|existing| existing.content_hash == expected.to_hex());
                    if !already {
                        return Err(ApiError::conflict(
                            "action_already_completed",
                            format!(
                                "action `{key}` is already complete; its artifact is immutable"
                            ),
                        ));
                    }
                }
                if let Some(payload) = action.payload.as_deref() {
                    if let Ok(spec) = serde_json::from_str::<serde_json::Value>(payload) {
                        if let Some(source) = spec.get("source").and_then(|value| value.as_str()) {
                            let expected_source = ContentHash::new(hash_bytes(source.as_bytes()));
                            if query.source_hash.as_deref()
                                != Some(expected_source.to_hex().as_str())
                            {
                                return Err(ApiError::conflict(
                                    "artifact_source_mismatch",
                                    format!(
                                        "artifact source_hash does not match the queued action source ({expected_source})"
                                    ),
                                ));
                            }
                        }
                    }
                }
            }
        }
    }
    let cas = state.cas.clone();
    let bytes = body.clone();
    tokio::task::spawn_blocking(move || cas.put_verified(expected, &bytes))
        .await
        .map_err(|error| ApiError::internal(format!("artifact write failed: {error}")))??;
    let mut db = lock_db(&state)?;
    db.upsert_artifact(&artifact)?;
    let qualified = query.target.is_some()
        || query.optimization.is_some()
        || query.compiler_version.is_some()
        || query.abi_version.is_some()
        || query.interface_hash.is_some()
        || query.source_hash.is_some();
    if qualified {
        let mut variant = ArtifactVariantRecord::new(expected.to_hex(), artifact.kind.clone(), now);
        variant.target = query.target.clone().unwrap_or_default();
        variant.optimization = query.optimization.clone().unwrap_or_default();
        variant.compiler_version = query
            .compiler_version
            .clone()
            .filter(|version| !version.trim().is_empty())
            .unwrap_or_else(|| state.config.default_compiler_version());
        variant.abi_version = query.abi_version.unwrap_or(0);
        variant.interface_hash = query.interface_hash.clone();
        variant.source_hash = query.source_hash.clone();
        variant.action_key = artifact.action_key.clone();
        db.add_artifact_variant(&variant)?;
    }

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
    {
        let mut db = lock_db(&state)?;
        db.touch_artifact_hash(&hash.to_hex(), now_unix())?;
    }
    let cas = state.cas.clone();
    let bytes = tokio::task::spawn_blocking(move || cas.get_verified(&hash))
        .await
        .map_err(|error| ApiError::internal(format!("artifact read failed: {error}")))??;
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
    let mut db = lock_db(&state)?;
    let artifact = db
        .find_artifact_by_action_key(&key, query.kind.as_deref())?
        .ok_or_else(|| {
            ApiError::not_found(
                "artifact_not_found",
                format!("action `{key}` has no artifact"),
            )
        })?;
    db.touch_artifact(&artifact.id, now_unix())?;
    Ok(Json(artifact))
}

async fn list_artifacts(
    State(state): State<AppState>,
    Query(query): Query<ListQuery>,
) -> Result<Json<Vec<ArtifactRecord>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.list_artifacts(query.limit.unwrap_or(50).min(500))?))
}

async fn artifact_variants(
    State(state): State<AppState>,
    Path(hash): Path<String>,
) -> Result<Json<Vec<ArtifactVariantRecord>>, ApiError> {
    ContentHash::from_hex(&hash)
        .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    let db = lock_db(&state)?;
    Ok(Json(db.artifact_variants(&hash)?))
}

async fn artifact_variant_by_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
    Query(query): Query<ArtifactVariantQuery>,
) -> Result<Json<ArtifactVariantRecord>, ApiError> {
    let kind = query.kind.as_deref().unwrap_or("binary");
    let mut db = lock_db(&state)?;
    let Some(variant) = db.find_variant_by_action_key(
        &key,
        kind,
        query.target.as_deref(),
        query.optimization.as_deref(),
        query.compiler_version.as_deref(),
        query.abi_version,
    )?
    else {
        return Err(ApiError::not_found(
            "artifact_variant_not_found",
            format!("action `{key}` has no matching `{kind}` variant"),
        ));
    };
    let now = now_unix();
    db.touch_variant(&variant, now)?;
    db.touch_artifact_hash(&variant.content_hash, now)?;
    Ok(Json(variant))
}

async fn add_artifact_dep(
    State(state): State<AppState>,
    Json(request): Json<AddArtifactDepRequest>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiError> {
    let mut db = lock_db(&state)?;
    db.add_artifact_dep(&request.from_artifact, &request.to_artifact)
        .map_err(|error| match error {
            saqima_db::DbError::Invalid(message) => {
                ApiError::bad_request("invalid_artifact_dep", message)
            }
            other => other.into(),
        })?;
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "from_artifact": request.from_artifact,
            "to_artifact": request.to_artifact,
        })),
    ))
}

async fn artifact_deps(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(json!({
        "artifact": id,
        "deps": db.artifact_deps(&id)?,
    })))
}

async fn artifact_dependents(
    State(state): State<AppState>,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(json!({
        "artifact": id,
        "dependents": db.artifact_dependents(&id)?,
    })))
}

async fn add_root(
    State(state): State<AppState>,
    Json(request): Json<AddRootRequest>,
) -> Result<(StatusCode, Json<AddRootResponse>), ApiError> {
    let now = now_unix();
    // Pins and repository roots are durable: they are released explicitly (or
    // when their owning client is deleted), never by lease expiry.
    let expires_at = match request.kind {
        RootKind::Pin | RootKind::Repo => 0,
        RootKind::Lease => {
            let ttl = request
                .ttl_secs
                .unwrap_or(state.config.default_root_ttl_secs);
            if ttl <= 0 {
                return Err(ApiError::bad_request(
                    "invalid_root_ttl",
                    "lease root ttl_secs must be positive",
                ));
            }
            now.saturating_add(ttl)
        }
    };
    if request.kind == RootKind::Pin && !state.config.pins_enabled {
        return Err(ApiError::bad_request(
            "pins_disabled",
            "pin roots are disabled by server configuration",
        ));
    }
    let mut db = lock_db(&state)?;
    if request.kind == RootKind::Repo && db.client(&request.owner_id)?.is_none() {
        return Err(ApiError::bad_request(
            "invalid_root_owner",
            "repository roots require a registered client owner",
        ));
    }
    if db.artifact(&request.artifact_id)?.is_none() {
        return Err(ApiError::not_found(
            "artifact_not_found",
            format!("artifact `{}`", request.artifact_id),
        ));
    }
    db.restore_artifact(&request.artifact_id)?;
    if db.client(&request.owner_id)?.is_some()
        && (state.config.per_client_byte_quota.is_some()
            || state.config.per_client_artifact_quota.is_some())
    {
        let usage = db.client_usage(&request.owner_id, Some(&request.artifact_id), now)?;
        let over_bytes = state
            .config
            .per_client_byte_quota
            .is_some_and(|quota| usage.bytes > quota);
        let over_artifacts = state
            .config
            .per_client_artifact_quota
            .is_some_and(|quota| usage.artifacts > quota);
        if over_bytes || over_artifacts {
            return Err(ApiError::insufficient_storage(
                "client_quota_exceeded",
                format!(
                    "client `{}` would use {} bytes / {} artifacts (quotas: {:?} bytes, {:?} artifacts)",
                    request.owner_id,
                    usage.bytes,
                    usage.artifacts,
                    state.config.per_client_byte_quota,
                    state.config.per_client_artifact_quota
                ),
            ));
        }
    }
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
    if request.action_key.trim().is_empty() || request.action_key.len() > 1024 {
        return Err(ApiError::bad_request(
            "invalid_action_key",
            "action_key must be 1..=1024 characters",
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
    let (outcome, preempted) = {
        let mut db = lock_db(&state)?;
        let outcome = db.queue_action_with_options(
            &request.action_key,
            now_unix(),
            request.payload.as_deref(),
            &requirements,
            priority,
            callback_url,
            request.callback_token.as_deref(),
        )?;
        let preempted = db.request_preemption(now_unix()).unwrap_or_default();
        (outcome, preempted)
    };
    for action_key in preempted {
        info!(action_key, "requested preemption of lower-priority action");
    }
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

async fn preempt_action(
    State(state): State<AppState>,
    Path(key): Path<String>,
    headers: HeaderMap,
    Json(request): Json<PreemptActionRequest>,
) -> Result<Json<ActionRecord>, ApiError> {
    authorize_worker(&state, &headers)?;
    if request.worker_id.trim().is_empty() {
        return Err(ApiError::bad_request(
            "missing_worker_id",
            "worker_id is required for preemption",
        ));
    }
    let mut db = lock_db(&state)?;
    let action = db.preempt_action_by(&key, &request.worker_id, now_unix())?;
    info!(action_key = %key, worker_id = %request.worker_id, "action preempted");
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
        // Completion used to have an unauthenticated body-less legacy path
        // that could mark any queued/running action done.  Require the leased
        // worker protocol and an artifact proof instead.
        return Err(ApiError::bad_request(
            "worker_id_required",
            "completion requires the worker completion body",
        ));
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
    let now = now_unix();
    enforce_client_reference_quota(
        &db,
        &state.config,
        &id,
        &[
            Some(request.content_hash.as_str()),
            request.interface_hash.as_deref(),
            request.binary_hash.as_deref(),
        ],
        now,
    )?;
    let record = db.add_client_module(
        &id,
        &request.module,
        &request.content_hash,
        request.interface_hash.as_deref(),
        request.binary_hash.as_deref(),
        now,
    )?;
    for hash in [
        Some(record.content_hash.as_str()),
        record.interface_hash.as_deref(),
        record.binary_hash.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        db.restore_artifact_hash(hash)?;
        db.touch_artifact_hash(hash, now)?;
    }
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
    if db.client(&id)?.is_none() {
        return Err(ApiError::not_found(
            "client_not_found",
            format!("client `{id}`"),
        ));
    }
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
    for hash in [
        &request.source_hash,
        &request.interface_hash,
        &request.binary_hash,
    ]
    .into_iter()
    .flatten()
    {
        ContentHash::from_hex(hash)
            .map_err(|error| ApiError::bad_request("invalid_hash", error.to_string()))?;
    }
    let target = if request.target.trim().is_empty() {
        host_target_triple()
    } else {
        request.target.clone()
    };
    let optimization = if request.optimization.trim().is_empty() {
        state.config.default_optimization.clone()
    } else {
        request.optimization.clone()
    };
    let compiler_version = if request.compiler_version.trim().is_empty() {
        state.config.default_compiler_version()
    } else {
        request.compiler_version.clone()
    };
    let mut db = lock_db(&state)?;
    let now = now_unix();
    enforce_client_reference_quota(
        &db,
        &state.config,
        &id,
        &[
            request.source_hash.as_deref(),
            request.interface_hash.as_deref(),
            request.binary_hash.as_deref(),
        ],
        now,
    )?;
    let record = db.add_client_package_with_artifacts(
        &id,
        &request.name,
        &request.version,
        &request.source,
        request.source_hash.as_deref(),
        request.interface_hash.as_deref(),
        request.binary_hash.as_deref(),
        &target,
        &optimization,
        &compiler_version,
        request.abi_version,
        request.action_key.as_deref(),
        now,
    )?;
    for hash in [
        record.source_hash.as_deref(),
        record.interface_hash.as_deref(),
        record.binary_hash.as_deref(),
    ]
    .into_iter()
    .flatten()
    {
        db.restore_artifact_hash(hash)?;
        db.touch_artifact_hash(hash, now)?;
    }
    if let Some(binary_hash) = record.binary_hash.as_deref() {
        if db.get_artifact_by_hash(binary_hash)?.is_some() {
            let mut variant = ArtifactVariantRecord::new(binary_hash, "binary", now);
            variant.target = record.target.clone();
            variant.optimization = record.optimization.clone();
            variant.compiler_version = record.compiler_version.clone();
            variant.abi_version = record.abi_version;
            variant.interface_hash = record.interface_hash.clone();
            variant.source_hash = record.source_hash.clone();
            variant.action_key = record.action_key.clone();
            db.add_artifact_variant(&variant)?;
        }
    }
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
    if db.client(&id)?.is_none() {
        return Err(ApiError::not_found(
            "client_not_found",
            format!("client `{id}`"),
        ));
    }
    let removed = db.remove_client_package(&id, &name, &version)?;
    Ok(Json(serde_json::json!({ "removed": removed })))
}

async fn package_references(
    State(state): State<AppState>,
) -> Result<Json<Vec<PackageReference>>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(db.package_references()?))
}

fn enforce_client_reference_quota(
    db: &saqima_db::Database,
    config: &ServerConfig,
    client_id: &str,
    hashes: &[Option<&str>],
    now: i64,
) -> Result<(), ApiError> {
    if config.per_client_byte_quota.is_none() && config.per_client_artifact_quota.is_none() {
        return Ok(());
    }
    let usage = db.client_usage(client_id, None, now)?;
    let mut extra_bytes = 0u64;
    let mut extra_artifacts = 0u64;
    let mut seen = std::collections::HashSet::new();
    for hash in hashes.iter().flatten() {
        if !seen.insert(*hash) || db.client_references_hash(client_id, hash)? {
            continue;
        }
        if let Some(artifact) = db.get_artifact_by_hash(hash)? {
            extra_bytes = extra_bytes.saturating_add(artifact.size);
            extra_artifacts = extra_artifacts.saturating_add(1);
        }
    }
    let projected_bytes = usage.bytes.saturating_add(extra_bytes);
    let projected_artifacts = usage.artifacts.saturating_add(extra_artifacts);
    if config
        .per_client_byte_quota
        .is_some_and(|quota| projected_bytes > quota)
        || config
            .per_client_artifact_quota
            .is_some_and(|quota| projected_artifacts > quota)
    {
        return Err(ApiError::insufficient_storage(
            "client_quota_exceeded",
            format!(
                "client `{client_id}` would use {projected_bytes} bytes / {projected_artifacts} artifacts (quotas: {:?} bytes, {:?} artifacts)",
                config.per_client_byte_quota, config.per_client_artifact_quota
            ),
        ));
    }
    Ok(())
}

fn artifact_availability(
    db: &saqima_db::Database,
    hash: Option<&str>,
) -> Result<Option<ArtifactAvailability>, ApiError> {
    let Some(hash) = hash else {
        return Ok(None);
    };
    let artifact = db.get_artifact_by_hash(hash)?;
    let available = artifact
        .as_ref()
        .is_some_and(|artifact| artifact.state == "ready");
    let variants = if available {
        db.artifact_variants(hash)?
    } else {
        Vec::new()
    };
    Ok(Some(ArtifactAvailability {
        content_hash: hash.to_string(),
        available,
        artifact,
        variants,
    }))
}

/// Report whether the manager already holds every declared source, interface
/// and binary object for a package. This is the read side of dependency
/// preparation: a client can inspect it before asking for a build, and the
/// dashboard shows exactly which object is missing.
fn package_availability(
    db: &saqima_db::Database,
    name: &str,
    version: &str,
    query: &ArtifactVariantQuery,
) -> Result<PackageAvailability, ApiError> {
    let records = db.package_reference_records(name, version)?;
    let records = records
        .into_iter()
        .filter(|record| {
            query
                .target
                .as_deref()
                .is_none_or(|target| record.target == target)
                && query
                    .optimization
                    .as_deref()
                    .is_none_or(|optimization| record.optimization == optimization)
                && query
                    .compiler_version
                    .as_deref()
                    .is_none_or(|compiler| record.compiler_version == compiler)
                && query
                    .abi_version
                    .is_none_or(|abi| record.abi_version == abi)
        })
        .collect::<Vec<_>>();
    let source_hash = records
        .iter()
        .find_map(|record| record.source_hash.as_deref());
    let interface_hash = records
        .iter()
        .find_map(|record| record.interface_hash.as_deref());
    let binary_hash = records
        .iter()
        .find_map(|record| record.binary_hash.as_deref());
    let source = artifact_availability(db, source_hash)?;
    let interface = artifact_availability(db, interface_hash)?;
    let binary = artifact_availability(db, binary_hash)?;
    let mut missing = Vec::new();
    for (label, availability) in [
        ("source", source.as_ref()),
        ("interface", interface.as_ref()),
        ("binary", binary.as_ref()),
    ] {
        if let Some(availability) = availability {
            if !availability.available {
                missing.push(label.to_string());
            }
        }
    }
    Ok(PackageAvailability {
        name: name.to_string(),
        version: version.to_string(),
        clients: records.len() as u64,
        ready: missing.is_empty(),
        missing,
        source,
        interface,
        binary,
    })
}

async fn package_artifacts(
    State(state): State<AppState>,
    Path((name, version)): Path<(String, String)>,
    Query(query): Query<ArtifactVariantQuery>,
) -> Result<Json<PackageAvailability>, ApiError> {
    let db = lock_db(&state)?;
    Ok(Json(package_availability(&db, &name, &version, &query)?))
}

pub fn host_target_triple() -> String {
    let arch = std::env::consts::ARCH;
    let os = std::env::consts::OS;
    match os {
        "macos" => format!("{arch}-apple-darwin"),
        "linux" => format!("{arch}-unknown-linux-gnu"),
        "windows" => format!("{arch}-pc-windows-msvc"),
        other => format!("{arch}-unknown-{other}"),
    }
}

fn registry_url_from_source(source: &str) -> Option<String> {
    source
        .strip_prefix("registry+")
        .filter(|url| url.starts_with("http://") || url.starts_with("https://"))
        .map(|url| url.trim_end_matches('/').to_string())
}

fn artifact_abi_version(abi: &str) -> u32 {
    abi.split(|ch: char| !ch.is_ascii_digit())
        .find(|part| !part.is_empty())
        .and_then(|part| part.parse().ok())
        .unwrap_or(0)
}

fn artifact_is_source_like(kind: &str) -> bool {
    matches!(
        kind.to_ascii_lowercase().as_str(),
        "source" | "interface" | "metadata" | "smi"
    )
}

fn should_download_artifact(
    strategy: DownloadStrategy,
    artifact: &RegistryArtifact,
    host_target: &str,
    optimization: Option<&str>,
    abi_version: Option<u32>,
) -> bool {
    let source_like = artifact_is_source_like(&artifact.kind);
    match strategy {
        DownloadStrategy::SourceOnly => source_like,
        DownloadStrategy::All => true,
        DownloadStrategy::HostPlatform => {
            if source_like {
                return true;
            }
            let target_matches = artifact.target == host_target
                || artifact.target == "native"
                || artifact.target == "host";
            if !target_matches {
                return false;
            }
            let optimization_matches = optimization.is_none_or(|requested| {
                requested.is_empty()
                    || artifact.optimization == requested
                    || artifact.optimization == "default"
            });
            let abi_matches = abi_version.is_none_or(|requested| {
                requested == 0
                    || artifact_abi_version(&artifact.abi) == 0
                    || artifact_abi_version(&artifact.abi) == requested
            });
            optimization_matches && abi_matches
        }
    }
}

#[derive(Debug, Default)]
struct RegistryFetchReport {
    downloaded: usize,
    selected: usize,
}

/// Fetch package artifacts from a registry into the manager CAS according to
/// the configured download strategy. Network calls happen while the database
/// mutex is released; each object is inserted with its target/profile variant.
#[allow(clippy::too_many_arguments)]
fn fetch_registry_package(
    state: &AppState,
    name: &str,
    version: &str,
    registry_url: &str,
    strategy: DownloadStrategy,
    target: Option<&str>,
    optimization: Option<&str>,
    abi_version: Option<u32>,
    now: i64,
) -> Result<RegistryFetchReport, String> {
    if !(registry_url.starts_with("http://") || registry_url.starts_with("https://")) {
        return Err("registry_url must be HTTP(S)".to_string());
    }
    let base = registry_url.trim_end_matches('/');
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(10))
        .build();
    let response = agent
        .get(&format!("{base}/v1/packages/{name}/{version}"))
        .call()
        .map_err(|error| format!("fetching package metadata: {error}"))?;
    let package: RegistryPackage = response
        .into_json()
        .map_err(|error| format!("decoding package metadata: {error}"))?;
    package
        .verify_signature(false)
        .map_err(|error| format!("package signature: {error}"))?;
    let host_target = target
        .filter(|target| !target.is_empty() && *target != "host" && *target != "native")
        .map(str::to_string)
        .unwrap_or_else(host_target_triple);
    let selected = package
        .artifacts
        .iter()
        .filter(|artifact| {
            should_download_artifact(strategy, artifact, &host_target, optimization, abi_version)
        })
        .collect::<Vec<_>>();
    let mut report = RegistryFetchReport {
        selected: selected.len(),
        downloaded: 0,
    };
    let mut stored: Vec<(String, String)> = Vec::new();
    for artifact in &selected {
        let present = state.cas.contains(&artifact.content_hash);
        if !present {
            let response = agent
                .get(&format!("{base}/v1/blobs/{}", artifact.content_hash))
                .call()
                .map_err(|error| format!("fetching blob {}: {error}", artifact.content_hash))?;
            let mut bytes = Vec::new();
            use std::io::Read;
            response
                .into_reader()
                .read_to_end(&mut bytes)
                .map_err(|error| format!("reading blob {}: {error}", artifact.content_hash))?;
            if let Some(max) = state.config.max_artifact_bytes {
                if bytes.len() as u64 > max {
                    return Err(format!(
                        "registry blob {} is {} bytes; limit is {max}",
                        artifact.content_hash,
                        bytes.len()
                    ));
                }
            }
            state
                .cas
                .put_verified(artifact.content_hash, &bytes)
                .map_err(|error| format!("storing blob {}: {error}", artifact.content_hash))?;
            report.downloaded += 1;
        }
        let kind = if artifact.kind.trim().is_empty() {
            "object"
        } else {
            artifact.kind.trim()
        };
        let size = state.cas.size(&artifact.content_hash).unwrap_or(0);
        let mut record = ArtifactRecord::new(artifact.content_hash, kind, size, now);
        record.state = "ready".to_string();
        if !present {
            record.network_fetch_cost_ms = 500_u64.saturating_add((size / (1024 * 1024)) * 100);
        }
        {
            let mut db = lock_db(state).map_err(|error| format!("{error:?}"))?;
            db.upsert_artifact(&record)
                .map_err(|error| format!("recording artifact: {error}"))?;
            let mut variant = ArtifactVariantRecord::new(artifact.content_hash.to_hex(), kind, now);
            variant.target = artifact.target.clone();
            variant.optimization = artifact.optimization.clone();
            variant.abi_version = artifact_abi_version(&artifact.abi);
            db.add_artifact_variant(&variant)
                .map_err(|error| format!("recording artifact variant: {error}"))?;
        }
        stored.push((record.id, kind.to_string()));
    }
    // Link binaries/objects to the source/interface objects from the same
    // package so reference-aware GC follows the package as a unit.
    {
        let mut db = lock_db(state).map_err(|error| format!("{error:?}"))?;
        let sources = stored
            .iter()
            .filter(|(_, kind)| artifact_is_source_like(kind))
            .map(|(id, _)| id.clone())
            .collect::<Vec<_>>();
        for (id, kind) in &stored {
            if artifact_is_source_like(kind) {
                continue;
            }
            for source in &sources {
                let _ = db.add_artifact_dep(id, source);
            }
        }
    }
    Ok(report)
}

async fn prepare_package(
    State(state): State<AppState>,
    Path((client_id, name, version)): Path<(String, String, String)>,
    Json(request): Json<PreparePackageRequest>,
) -> Result<(StatusCode, Json<PreparePackageResponse>), ApiError> {
    let (target, optimization, compiler_version, abi_version, source) = {
        let db = lock_db(&state)?;
        if db.client(&client_id)?.is_none() {
            return Err(ApiError::not_found(
                "client_not_found",
                format!("client `{client_id}`"),
            ));
        }
        let Some(record) = db.client_package(&client_id, &name, &version)? else {
            return Err(ApiError::not_found(
                "package_not_found",
                format!("client `{client_id}` does not reference `{name} {version}`"),
            ));
        };
        // The client may omit target/profile fields; fall back to the variant
        // it reported with the package reference, then to the manager defaults.
        let target = request
            .target
            .clone()
            .or((!record.target.is_empty()).then(|| record.target.clone()))
            .or_else(|| Some(host_target_triple()));
        let optimization = request
            .optimization
            .clone()
            .or((!record.optimization.is_empty()).then(|| record.optimization.clone()))
            .or_else(|| Some(state.config.default_optimization.clone()));
        let compiler_version = request
            .compiler_version
            .clone()
            .or((!record.compiler_version.is_empty()).then(|| record.compiler_version.clone()))
            .or_else(|| Some(state.config.default_compiler_version()));
        let abi_version = request
            .abi_version
            .or((record.abi_version != 0).then_some(record.abi_version));
        (
            target,
            optimization,
            compiler_version,
            abi_version,
            record.source,
        )
    };
    let query = ArtifactVariantQuery {
        target: target.clone(),
        optimization: optimization.clone(),
        compiler_version: compiler_version.clone(),
        abi_version,
        ..ArtifactVariantQuery::default()
    };
    let mut availability = {
        let db = lock_db(&state)?;
        package_availability(&db, &name, &version, &query)?
    };
    if availability.clients == 0 {
        return Err(ApiError::not_found(
            "package_not_found",
            format!("no client references `{name} {version}` with the requested variant"),
        ));
    }
    let mut downloaded = 0;
    let mut selected = 0;
    let mut fetch_error = None;
    let binary_ready = availability
        .binary
        .as_ref()
        .is_some_and(|binary| binary.available);
    if !availability.ready && !binary_ready {
        let registry_url = request
            .registry_url
            .as_deref()
            .map(str::trim)
            .filter(|url| !url.is_empty())
            .map(str::to_string)
            .or_else(|| registry_url_from_source(&source));
        if let Some(registry_url) = registry_url {
            let strategy = request
                .download_strategy
                .unwrap_or(state.config.download_strategy);
            let fetch_state = state.clone();
            let fetch_name = name.clone();
            let fetch_version = version.clone();
            let fetch_target = target.clone();
            let fetch_optimization = optimization.clone();
            let now = now_unix();
            match tokio::task::spawn_blocking(move || {
                fetch_registry_package(
                    &fetch_state,
                    &fetch_name,
                    &fetch_version,
                    &registry_url,
                    strategy,
                    fetch_target.as_deref(),
                    fetch_optimization.as_deref(),
                    abi_version,
                    now,
                )
            })
            .await
            {
                Ok(Ok(report)) => {
                    downloaded = report.downloaded;
                    selected = report.selected;
                }
                Ok(Err(error)) => fetch_error = Some(error),
                Err(error) => fetch_error = Some(format!("registry fetch task failed: {error}")),
            }
            availability = {
                let db = lock_db(&state)?;
                package_availability(&db, &name, &version, &query)?
            };
        }
    }
    let binary_ready = availability
        .binary
        .as_ref()
        .is_some_and(|binary| binary.available);
    if availability.ready || binary_ready {
        return Ok((
            StatusCode::OK,
            Json(PreparePackageResponse {
                state: "ready".to_string(),
                action_key: None,
                outcome: None,
                availability: Some(availability),
                downloaded,
                selected,
                fetch_error,
            }),
        ));
    }
    let mut db = lock_db(&state)?;
    let Some(binary) = availability
        .binary
        .as_ref()
        .filter(|binary| !binary.available)
    else {
        return Err(ApiError::conflict(
            "binary_missing",
            format!("package `{name} {version}` has no binary hash to build"),
        ));
    };
    let Some(payload) = request
        .payload
        .as_deref()
        .filter(|payload| !payload.is_empty())
    else {
        return Err(ApiError::conflict(
            "missing_build_payload",
            format!(
                "binary `{}` is missing; provide an ActionSpec payload to queue a build",
                binary.content_hash
            ),
        ));
    };
    let mut requirements = request.requirements.clone();
    requirements.normalize();
    requirements
        .validate()
        .map_err(|message| ApiError::bad_request("invalid_requirements", message))?;
    let priority = match request.priority.as_deref() {
        Some(value) => ActionPriority::parse(value).ok_or_else(|| {
            ApiError::bad_request(
                "invalid_priority",
                format!("unknown action priority `{value}`"),
            )
        })?,
        None => ActionPriority::Foreground,
    };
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
    let action_key = request.action_key.clone().unwrap_or_else(|| {
        format!(
            "package:{name}:{version}:{}:{}:{}",
            target.as_deref().unwrap_or_default(),
            optimization.as_deref().unwrap_or_default(),
            binary.content_hash
        )
    });
    if action_key.trim().is_empty() || action_key.len() > 1024 {
        return Err(ApiError::bad_request(
            "invalid_action_key",
            "action_key must be 1..=1024 characters",
        ));
    }
    let outcome = db.queue_action_with_options(
        &action_key,
        now_unix(),
        Some(payload),
        &requirements,
        priority,
        callback_url,
        request.callback_token.as_deref(),
    )?;
    let preempted = db.request_preemption(now_unix()).unwrap_or_default();
    for action_key in preempted {
        info!(action_key, "requested preemption of lower-priority action");
    }
    let outcome = match outcome {
        QueueOutcome::New => "new",
        QueueOutcome::Deduplicated => "deduplicated",
    };
    Ok((
        StatusCode::ACCEPTED,
        Json(PreparePackageResponse {
            state: "queued".to_string(),
            action_key: Some(action_key),
            outcome: Some(outcome.to_string()),
            availability: Some(availability),
            downloaded,
            selected,
            fetch_error,
        }),
    ))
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

fn endpoint_is_loopback(url: &str) -> bool {
    let host = url
        .strip_prefix("http://")
        .or_else(|| url.strip_prefix("https://"))
        .unwrap_or(url)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default();
    let host = host.rsplit_once(':').map(|(host, _)| host).unwrap_or(host);
    matches!(host, "localhost" | "127.0.0.1" | "[::1]" | "::1")
}

fn authorize_client_inventory(state: &AppState, headers: &HeaderMap) -> Result<(), ApiError> {
    let Some(expected) = state
        .config
        .client_inventory_token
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
        Err(ApiError::unauthorized(
            "client inventory token is missing or invalid",
        ))
    }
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
    let report = tokio::task::spawn_blocking(move || reconcile_once(&state, now))
        .await
        .map_err(|error| ApiError::internal(format!("reconcile task failed: {error}")))??;
    Ok(Json(report))
}

fn reconcile_once(state: &AppState, now: i64) -> Result<ReconcileResponse, ApiError> {
    refresh_client_reports(state, now, &state.config)?;
    let mut db = lock_db(state)?;
    let suspect_clients = db.mark_suspect_clients(now, state.config.lease_ttl_secs)?;
    let released_clients = db.release_suspect_clients(now, state.config.suspect_grace_secs)?;
    let expired_leases = db.expire_leases(now)?;
    let requeued_actions = db.requeue_expired_actions(now)?;
    let expired_workers = db.expire_workers(now)?;
    Ok(ReconcileResponse {
        suspect_clients,
        released_clients,
        expired_leases,
        requeued_actions,
        expired_workers,
    })
}

async fn run_gc(
    State(state): State<AppState>,
    Json(request): Json<GcRequest>,
) -> Result<Json<GcResponse>, ApiError> {
    let now = now_unix();
    let report = tokio::task::spawn_blocking(move || {
        run_gc_once(&state, now, request.apply, request.purge_trash, None)
    })
    .await
    .map_err(|error| ApiError::internal(format!("GC task failed: {error}")))??;
    Ok(Json(report))
}

fn run_gc_once(
    state: &AppState,
    now: i64,
    apply: bool,
    purge_trash: bool,
    target_bytes: Option<u64>,
) -> Result<GcResponse, ApiError> {
    let (report, purged_objects) = {
        let mut db = lock_db(state)?;
        // `apply: false` is a preview.  It must not expire leases, trash
        // artifacts or purge CAS objects.
        if apply {
            db.expire_leases(now)?;
        }
        let max_cache_bytes = target_bytes.or(runtime_limits(state)?.max_cache_bytes);
        let cache_bytes = if max_cache_bytes.is_some() {
            state.cas.total_size().unwrap_or(0)
        } else {
            0
        };
        let over_limit = max_cache_bytes.is_some_and(|max| cache_bytes > max);
        let quota_pressure = apply && over_limit;
        let pins_protect = state.config.pins_enabled;
        let mut report = match max_cache_bytes {
            Some(max) if apply && (over_limit || purge_trash) => {
                db.run_gc_to_limit_with_policy(now, max, true, pins_protect)?
            }
            _ => db.run_gc_with_policy(now, apply, pins_protect)?,
        };
        let mut purged_objects = 0;
        let immediate = quota_pressure || !state.config.trash_enabled;
        if apply && (purge_trash || immediate || max_cache_bytes.is_some()) {
            let grace = if immediate {
                0
            } else {
                state.config.gc_grace_secs
            };
            let trash = db.trash_artifacts_with_policy(now, grace, pins_protect)?;
            let purge = db.purge_trash_with_policy(now, grace, pins_protect)?;
            // Only remove the CAS object after the DB rows are gone, and only
            // when no other artifact kind still references the same bytes.
            for artifact in &trash {
                if let Ok(hash) = ContentHash::from_hex(&artifact.content_hash) {
                    if !db.artifact_hash_exists(&artifact.content_hash)?
                        && state.cas.remove(&hash).unwrap_or(false)
                    {
                        purged_objects += 1;
                    }
                }
            }
            report.purged = purge.purged;
            report.reclaimed_bytes = purge.reclaimed_bytes;
        }
        (report, purged_objects)
    };

    Ok(GcResponse {
        report,
        purged_objects,
    })
}

fn dispatch_alert_if_changed(state: &AppState) -> Result<(), ApiError> {
    let Some(url) = state
        .config
        .alert_webhook
        .as_deref()
        .map(str::trim)
        .filter(|url| !url.is_empty())
    else {
        return Ok(());
    };
    let stats = {
        let db = lock_db(state)?;
        db.stats()?
    };
    let cas_bytes = state.cas.total_size().unwrap_or(0);
    let limits = runtime_limits(state)?;
    let warnings = monitor_warnings(state, &stats, cas_bytes, limits.max_cache_bytes);
    let changed = state
        .alert_state
        .lock()
        .map_err(|_| ApiError::internal("alert state mutex poisoned"))?
        .last_warnings
        != warnings;
    if !changed {
        return Ok(());
    }
    let status = if warnings.is_empty() { "ok" } else { "warning" };
    let payload = json!({
        "service": "saqima-global-manager",
        "status": status,
        "warnings": warnings,
        "stats": stats,
        "cas_bytes": cas_bytes,
        "timestamp": now_unix(),
    });
    let agent = ureq::AgentBuilder::new()
        .timeout(std::time::Duration::from_secs(2))
        .build();
    match agent
        .post(url)
        .set("content-type", "application/json")
        .send_string(&payload.to_string())
    {
        Ok(_) => {
            if let Ok(mut alert) = state.alert_state.lock() {
                alert.last_warnings = warnings.clone();
            }
            record_event(
                state,
                "info",
                if warnings.is_empty() {
                    "alert webhook: recovered".to_string()
                } else {
                    format!("alert webhook: {}", warnings.join("; "))
                },
            );
        }
        Err(error) => {
            record_event(
                state,
                "warn",
                format!("alert webhook delivery failed: {error}"),
            );
        }
    }
    Ok(())
}

fn watermark_target(
    config: &ServerConfig,
    max_cache_bytes: Option<u64>,
    cas_bytes: u64,
) -> Option<u64> {
    let max = max_cache_bytes.filter(|max| *max > 0)?;
    let percent = if cas_bytes.saturating_mul(100)
        >= max.saturating_mul(config.cache_hard_watermark_percent as u64)
    {
        config.cache_hard_watermark_percent
    } else if cas_bytes.saturating_mul(100)
        >= max.saturating_mul(config.cache_high_watermark_percent as u64)
    {
        config.cache_high_watermark_percent
    } else if cas_bytes.saturating_mul(100)
        >= max.saturating_mul(config.cache_soft_watermark_percent as u64)
    {
        config.cache_soft_watermark_percent
    } else {
        return None;
    };
    Some(max.saturating_mul(percent as u64) / 100)
}

/// One periodic maintenance pass: reconcile leases/references and reclaim
/// storage. The HTTP endpoints remain available for operators who want an
/// immediate pass.
fn maintenance_once(state: &AppState) -> Result<(), ApiError> {
    let now = now_unix();
    let reconcile = reconcile_once(state, now)?;
    let cas_bytes = state.cas.total_size().unwrap_or(0);
    let limits = runtime_limits(state)?;
    let target = watermark_target(&state.config, limits.max_cache_bytes, cas_bytes);
    let gc = run_gc_once(state, now, true, true, target)?;
    {
        let mut db = lock_db(state)?;
        let _ = db.prune_callbacks(now.saturating_sub(7 * 86_400))?;
    }
    if reconcile.suspect_clients > 0
        || reconcile.released_clients > 0
        || reconcile.requeued_actions > 0
        || gc.report.trashed > 0
        || gc.report.purged > 0
    {
        info!(
            suspect_clients = reconcile.suspect_clients,
            released_clients = reconcile.released_clients,
            expired_leases = reconcile.expired_leases,
            requeued_actions = reconcile.requeued_actions,
            expired_workers = reconcile.expired_workers,
            trashed = gc.report.trashed,
            purged = gc.report.purged,
            reclaimed_bytes = gc.report.reclaimed_bytes,
            "maintenance pass"
        );
        record_event(
            state,
            "info",
            format!(
                "maintenance: suspect={} released={} requeued={} expired_workers={} trashed={} purged={} reclaimed_bytes={}",
                reconcile.suspect_clients,
                reconcile.released_clients,
                reconcile.requeued_actions,
                reconcile.expired_workers,
                gc.report.trashed,
                gc.report.purged,
                gc.report.reclaimed_bytes
            ),
        );
    }
    dispatch_alert_if_changed(state)?;
    Ok(())
}

fn refresh_client_reports(
    state: &AppState,
    now: i64,
    config: &ServerConfig,
) -> Result<(), ApiError> {
    // Do filesystem scans and network probes without holding the database
    // mutex. A slow remote client must not stall every API request.
    let clients = {
        let db = lock_db(state)?;
        db.list_clients()?
    };
    let mut module_updates = Vec::new();
    let mut package_updates: Vec<(String, Vec<InventoryPackage>)> = Vec::new();
    let mut heartbeats = Vec::new();
    for client in clients {
        if client.state != "active" {
            continue;
        }
        match client.kind {
            saqima_db::ClientKind::Native => {
                let root = FsPath::new(&client.root_path);
                if root.is_dir() {
                    // The scan is authoritative for the module set: modules
                    // removed from the repository disappear from the reference
                    // graph instead of lingering until the client is deleted.
                    if let Some(modules) = scan_repository(root) {
                        module_updates.push((client.id.clone(), modules));
                    }
                }
            }
            saqima_db::ClientKind::LocalDocker => {
                // Prefer explicit host/client mount mappings. A container path
                // is not meaningful to the manager, so the host side is what
                // gets scanned and reconciled.
                let mut merged = std::collections::BTreeMap::new();
                let mut scanned = false;
                if client.mounted_paths.is_empty() {
                    let root = FsPath::new(&client.root_path);
                    if root.is_dir() {
                        if let Some(modules) = scan_repository(root) {
                            merged.extend(modules);
                            scanned = true;
                        }
                    }
                } else {
                    let mut complete = true;
                    for mapping in &client.mounted_paths {
                        let root = FsPath::new(&mapping.host_path);
                        if !root.is_dir() {
                            // A temporarily unmounted path must not look like
                            // a repository whose modules were all deleted.
                            complete = false;
                            continue;
                        }
                        if let Some(modules) = scan_repository(root) {
                            merged.extend(modules);
                            scanned = true;
                        } else {
                            complete = false;
                        }
                    }
                    if !complete {
                        continue;
                    }
                }
                if scanned {
                    module_updates.push((client.id.clone(), merged.into_iter().collect()));
                }
            }
            saqima_db::ClientKind::Remote => {
                let Some(endpoint) = client.endpoint.as_deref() else {
                    continue;
                };
                let base = endpoint.trim_end_matches('/');
                let inventory_url = if base.ends_with("/v1/inventory") {
                    base.to_string()
                } else {
                    format!("{base}/v1/inventory")
                };
                let agent = ureq::AgentBuilder::new()
                    .timeout(std::time::Duration::from_secs(2))
                    .build();
                let mut request = agent.get(&inventory_url);
                // Never send the manager's inventory bearer token to an
                // arbitrary remote endpoint: client registration is currently
                // unauthenticated, so a malicious client could exfiltrate it.
                // Local inventory endpoints can still authenticate.
                if let Some(token) = config.client_inventory_token.as_deref() {
                    if endpoint_is_loopback(base) {
                        request = request.set("authorization", &format!("Bearer {token}"));
                    }
                }
                match request.call() {
                    Ok(response) => match response.into_string() {
                        Ok(text) => match serde_json::from_str::<ClientInventory>(&text) {
                            Ok(inventory) => {
                                module_updates.push((
                                    client.id.clone(),
                                    inventory
                                        .modules
                                        .into_iter()
                                        .map(|module| (module.module, module.content_hash))
                                        .collect(),
                                ));
                                package_updates.push((client.id.clone(), inventory.packages));
                                heartbeats.push(client.id.clone());
                            }
                            Err(error) => record_event(
                                state,
                                "warn",
                                format!("remote inventory from {} was invalid: {error}", client.id),
                            ),
                        },
                        Err(error) => record_event(
                            state,
                            "warn",
                            format!(
                                "remote inventory from {} could not be read: {error}",
                                client.id
                            ),
                        ),
                    },
                    Err(ureq::Error::Status(404, _)) => {
                        // Older clients only expose a health endpoint. Keep the
                        // lease model working while inventory rolls out.
                        let agent = ureq::AgentBuilder::new()
                            .timeout(std::time::Duration::from_millis(500))
                            .build();
                        let reachable = match agent.get(endpoint).call() {
                            Ok(_) | Err(ureq::Error::Status(_, _)) => true,
                            Err(_) => false,
                        };
                        if reachable {
                            heartbeats.push(client.id.clone());
                        }
                    }
                    Err(ureq::Error::Status(code, _)) if code == 401 || code == 403 => {
                        record_event(
                            state,
                            "warn",
                            format!(
                                "remote inventory from {} rejected manager authentication (HTTP {code})",
                                client.id
                            ),
                        );
                    }
                    Err(_) => {}
                }
            }
        }
    }
    if module_updates.is_empty() && package_updates.is_empty() && heartbeats.is_empty() {
        return Ok(());
    }
    let mut db = lock_db(state)?;
    for (client_id, modules) in module_updates {
        let _ = db.sync_client_modules(&client_id, &modules, now);
    }
    for (client_id, packages) in package_updates {
        if let Err(error) = sync_inventory_packages(&mut db, &client_id, &packages, now) {
            record_event(
                state,
                "warn",
                format!("remote inventory packages from {client_id} were not applied: {error:?}"),
            );
        }
    }
    for client_id in heartbeats {
        // The remote client answered its health probe; renew its lease
        // exactly as a normal heartbeat would.
        let _ = db.heartbeat(&client_id, now, config.lease_ttl_secs);
    }
    Ok(())
}

fn sync_inventory_packages(
    db: &mut Database,
    client_id: &str,
    packages: &[InventoryPackage],
    now: i64,
) -> Result<(), ApiError> {
    let existing = db.client_packages(client_id)?;
    let keep = packages
        .iter()
        .map(|package| (package.name.clone(), package.version.clone()))
        .collect::<std::collections::HashSet<_>>();
    for package in packages {
        db.add_client_package_with_artifacts(
            client_id,
            &package.name,
            &package.version,
            &package.source,
            package.source_hash.as_deref(),
            package.interface_hash.as_deref(),
            package.binary_hash.as_deref(),
            &package.target,
            &package.optimization,
            &package.compiler_version,
            package.abi_version,
            None,
            now,
        )?;
        for hash in [
            package.source_hash.as_deref(),
            package.interface_hash.as_deref(),
            package.binary_hash.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            db.restore_artifact_hash(hash)?;
            db.touch_artifact_hash(hash, now)?;
        }
    }
    for package in existing {
        if !keep.contains(&(package.name.clone(), package.version.clone())) {
            db.remove_client_package(client_id, &package.name, &package.version)?;
        }
    }
    Ok(())
}

fn scan_repository(root: &FsPath) -> Option<Vec<(String, String)>> {
    fn is_ignored_directory(name: &str) -> bool {
        matches!(
            name,
            ".git" | ".hg" | ".svn" | ".saqima" | "target" | "node_modules"
        )
    }

    fn walk(
        root: &FsPath,
        dir: &FsPath,
        depth: usize,
        found: &mut std::collections::BTreeMap<String, String>,
        seen: &mut std::collections::BTreeSet<std::path::PathBuf>,
    ) -> bool {
        // Bound the scan so a mistakenly registered system path cannot turn a
        // reconcile into an unbounded filesystem walk.
        if depth > 64 || found.len() > 10_000 {
            return false;
        }
        // A repository may contain symlinked directories (including cycles).
        // Visit each real directory once so a link cannot fail the whole scan.
        let canonical = dir.canonicalize().unwrap_or_else(|_| dir.to_path_buf());
        if !seen.insert(canonical) {
            return true;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            // A transient I/O failure must not look like "all modules were
            // deleted"; the caller keeps the previous reference set.
            return false;
        };
        for entry in entries {
            let Ok(entry) = entry else {
                return false;
            };
            let path = entry.path();
            if path.is_dir() {
                if !is_ignored_directory(
                    path.file_name()
                        .and_then(|name| name.to_str())
                        .unwrap_or_default(),
                ) && !walk(root, &path, depth + 1, found, seen)
                {
                    return false;
                }
            } else if path.extension().and_then(|ext| ext.to_str()) == Some("sqi") {
                // Symlinked sources are the same module: hashing the same file
                // under a second relative path would make the reported module
                // checksum depend on directory iteration order.
                let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
                if !seen.insert(canonical) {
                    continue;
                }
                let Ok(bytes) = std::fs::read(&path) else {
                    return false;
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
                // The draft defines a module checksum over its source files
                // and their names. Include the repo-relative path so moving a
                // file changes the module identity.
                let relative = path.strip_prefix(root).unwrap_or(&path);
                let mut material = relative.to_string_lossy().as_bytes().to_vec();
                material.push(0);
                material.extend_from_slice(&bytes);
                found.insert(module, ContentHash::new(hash_bytes(&material)).to_hex());
            }
        }
        true
    }
    let mut found = std::collections::BTreeMap::new();
    let mut seen = std::collections::BTreeSet::new();
    if !walk(root, root, 0, &mut found, &mut seen) {
        return None;
    }
    Some(found.into_iter().collect())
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
            default_optimization: "release".to_string(),
            default_compiler_version: None,
            client_inventory_token: None,
            max_cache_bytes: None,
            cache_soft_watermark_percent: 70,
            cache_high_watermark_percent: 85,
            cache_hard_watermark_percent: 95,
            per_client_byte_quota: None,
            per_client_artifact_quota: None,
            max_artifact_bytes: Some(512 * 1024 * 1024),
            download_strategy: DownloadStrategy::HostPlatform,
            alert_webhook: None,
            maintenance_interval_secs: 0,
            log_file: None,
            max_log_bytes: None,
        };
        let state = AppState::new(config).unwrap();
        (dir, state)
    }

    async fn complete_test_action(app: &Router, action_key: &str) -> Response {
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let worker_record: RegisterWorkerResponse = body_json(response).await;

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim", worker_record.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let bytes = b"callback-test-artifact";
        let hash = ContentHash::new(hash_bytes(bytes)).to_hex();
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!(
                        "/v1/artifacts/{hash}?kind=binary&action_key={action_key}"
                    ))
                    .body(Body::from(bytes.as_slice()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);

        app.clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/actions/{action_key}/complete"))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        serde_json::json!({
                            "worker_id": worker_record.worker_id,
                            "success": true,
                            "content_hash": hash,
                            "kind": "binary",
                        })
                        .to_string(),
                    ))
                    .unwrap(),
            )
            .await
            .unwrap()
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
            cache_soft_watermark_percent = 60
            cache_high_watermark_percent = 80
            cache_hard_watermark_percent = 95
            per_client_byte_quota = 8192
            per_client_artifact_quota = 12
            max_log_bytes = 2048
            log_file = "/tmp/saqima.log"
            suspect_grace_secs = 42
            default_optimization = "o3"
            default_compiler_version = "saqc test (host)"
            client_inventory_token = "secret"
            download_strategy = "source_only"
            "#,
        )
        .unwrap();
        let config = ServerConfig::from_file(&path).unwrap();
        assert_eq!(config.bind, "127.0.0.1:9999");
        assert_eq!(config.default_optimization, "o3");
        assert_eq!(
            config.default_compiler_version.as_deref(),
            Some("saqc test (host)")
        );
        assert_eq!(config.client_inventory_token.as_deref(), Some("secret"));
        assert_eq!(config.gc_grace_secs, 86_400);
        assert_eq!(config.lease_ttl_secs, 11);
        assert_eq!(config.max_cache_bytes, Some(4096));
        assert_eq!(config.max_log_bytes, Some(2048));
        assert_eq!(config.suspect_grace_secs, 42);
        assert_eq!(config.download_strategy, DownloadStrategy::SourceOnly);
        assert_eq!(config.cache_soft_watermark_percent, 60);
        assert_eq!(config.cache_high_watermark_percent, 80);
        assert_eq!(config.cache_hard_watermark_percent, 95);
        assert_eq!(config.per_client_byte_quota, Some(8192));
        assert_eq!(config.per_client_artifact_quota, Some(12));

        let overridden = config.with_file(&ServerConfigFile {
            bind: Some("127.0.0.1:7777".to_string()),
            ..ServerConfigFile::default()
        });
        assert_eq!(overridden.bind, "127.0.0.1:7777");
        assert_eq!(overridden.lease_ttl_secs, 11);
        let file: ServerConfigFile = toml::from_str("unknown = 1").unwrap_or_default();
        assert!(file.bind.is_none());
        assert!(ServerConfig::from_file(directory.path().join("missing.toml")).is_err());

        let invalid = ServerConfig {
            lease_ttl_secs: 0,
            ..ServerConfig::default()
        };
        assert!(invalid.validate().is_err());
        let invalid = ServerConfig {
            maintenance_interval_secs: -1,
            ..ServerConfig::default()
        };
        assert!(invalid.validate().is_err());
        let invalid = ServerConfig {
            max_artifact_bytes: Some(0),
            ..ServerConfig::default()
        };
        assert!(invalid.validate().is_err());
        let invalid = ServerConfig {
            default_optimization: "  ".to_string(),
            ..ServerConfig::default()
        };
        assert!(invalid.validate().is_err());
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
    async fn runtime_config_updates_cache_and_log_limits() {
        let directory = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            gc_grace_secs: 0,
            ..ServerConfig::default()
        };
        let state = AppState::new(config).unwrap();
        let app = router(state.clone());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/config")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = body_json(response).await;
        assert!(body["max_cache_bytes"].is_null());
        assert!(body["max_log_bytes"].is_null());

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/v1/config")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"max_cache_bytes":10,"max_log_bytes":2048}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body: serde_json::Value = body_json(response).await;
        assert_eq!(body["max_cache_bytes"], 10);
        assert_eq!(body["max_log_bytes"], 2048);
        assert_eq!(log_limit_bytes(), Some(2048));

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/monitor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let monitor: serde_json::Value = body_json(response).await;
        assert_eq!(monitor["config"]["max_cache_bytes"], 10);
        assert_eq!(monitor["config"]["max_log_bytes"], 2048);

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
        assert!(state.cas.total_size().unwrap() <= 10);

        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri("/v1/config")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"max_cache_bytes":0,"max_log_bytes":0}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        let body: serde_json::Value = body_json(response).await;
        assert!(body["max_cache_bytes"].is_null());
        assert!(body["max_log_bytes"].is_null());
        assert_eq!(log_limit_bytes(), None);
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
            .clone()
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
                    .method("DELETE")
                    .uri("/v1/clients/does-not-exist")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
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
        assert!(body.contains("Runtime limits"));
        assert!(body.contains("Apply limits"));
        assert!(body.contains("Run GC"));
        assert!(body.contains("Add package"));
        assert!(body.contains("Fetch artifact"));
        assert!(body.contains("Recent runtime logs"));

        // Dashboard truncation must count characters rather than bytes; a
        // multi-byte action key used to panic while slicing the string.
        let long_key = "构建缓存".repeat(8);
        let queue_body = serde_json::json!({ "action_key": long_key });
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(serde_json::to_vec(&queue_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .clone()
            .oneshot(Request::builder().uri("/").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let body = String::from_utf8(body.to_vec()).unwrap();
        assert!(body.contains("构建缓存构建缓存构建缓存构建"));

        let response = app
            .clone()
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

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/logs?limit=5&q=metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let logs: Vec<LogEntry> = body_json(response).await;
        assert!(
            logs.iter()
                .any(|entry| entry.path.as_deref() == Some("/metrics")),
            "{logs:?}"
        );

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/monitor")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let monitor: serde_json::Value = body_json(response).await;
        assert_eq!(monitor["status"], "ok");
        assert!(monitor["cas_bytes"].is_number());
    }

    #[tokio::test]
    async fn deduplicated_action_payload_cannot_be_replaced() {
        let (_dir, state) = test_state();
        let app = router(state);
        let original = r#"{"action_key":"payload-lock","payload":"ORIGINAL"}"#;
        let attacker = r#"{"action_key":"payload-lock","payload":"ATTACKER"}"#;
        for body in [original, attacker] {
            let response = app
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
            assert_eq!(response.status(), StatusCode::CREATED);
        }
        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/actions/payload-lock")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.payload.as_deref(), Some("ORIGINAL"));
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
        assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    }

    #[tokio::test]
    async fn preemption_endpoint_requeues_lower_priority_work() {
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
                        r#"{"kind":"remote","endpoint":"http://worker"}"#,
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
                    .body(Body::from(
                        r#"{"action_key":"background","priority":"background"}"#,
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
        let claimed: Option<ActionRecord> = body_json(response).await;
        assert_eq!(claimed.unwrap().action_key, "background");

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"foreground","priority":"foreground"}"#,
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
                    .uri("/v1/actions/background")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let background: ActionRecord = body_json(response).await;
        assert!(background.preempt_requested);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions/background/preempt")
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
        let requeued: ActionRecord = body_json(response).await;
        assert_eq!(requeued.state, "queued");
        assert!(!requeued.preempt_requested);

        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/workers/{}/claim", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let next: Option<ActionRecord> = body_json(response).await;
        assert_eq!(next.unwrap().action_key, "foreground");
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
            action_lease_ttl_secs: 1,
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
        tokio::time::sleep(std::time::Duration::from_millis(1100)).await;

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
                        r#"{"action_key":"gpu-build","payload":"{}","requirements":{"capabilities":["arm64","gpu"],"min_cpus":4,"min_memory_mb":4096,"sandbox":true,"max_threads":6}}"#,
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
        assert_eq!(queued.requirements.max_threads, 6);
        assert!(queued.requirements.sandbox);

        let response = app
            .clone()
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

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/actions")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"action_key":"thread-build","payload":"{}","requirements":{"max_threads":6}}"#,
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
                    .uri(format!("/v1/workers/{}/claim-report", small.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let report: ClaimReport = body_json(response).await;
        assert!(report.action.is_none());
        assert_eq!(report.blocked[0].action_key, "thread-build");
        assert!(
            report.blocked[0].reason.contains("6 compiler threads"),
            "{:?}",
            report.blocked
        );
    }

    #[tokio::test]
    async fn default_optimization_applies_when_package_omits_profile() {
        let (_dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.default_optimization = "o3".to_string();
        config.default_compiler_version = Some("saqc test (host)".to_string());
        state.config = Arc::new(config);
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

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", registered.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"name":"math","version":"1.2.0","source":"registry+test"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let record: ClientPackageRecord = body_json(response).await;
        assert_eq!(record.optimization, "o3");
        assert_eq!(record.target, host_target_triple());
        assert_eq!(record.compiler_version, "saqc test (host)");

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/config")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let config: serde_json::Value = body_json(response).await;
        assert_eq!(config["default_optimization"], "o3");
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

        let response = complete_test_action(&app, "callback-action").await;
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
        let response = complete_test_action(&app, "authenticated-callback").await;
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
        let response = complete_test_action(&app, "durable-callback").await;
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
        let response = complete_test_action(&app, "unreachable").await;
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

    #[cfg(unix)]
    #[test]
    fn scan_repository_ignores_symlink_cycles_and_duplicates() {
        use std::os::unix::fs::symlink;

        let dir = tempfile::tempdir().unwrap();
        std::fs::write(
            dir.path().join("lib.sqi"),
            "module lib;\npub fn value() -> i32 { 7 }\n",
        )
        .unwrap();
        std::fs::create_dir_all(dir.path().join("examples")).unwrap();
        symlink(
            dir.path().join("lib.sqi"),
            dir.path().join("examples/lib.sqi"),
        )
        .unwrap();
        symlink(dir.path(), dir.path().join("loop")).unwrap();

        let modules = scan_repository(dir.path()).expect("repository scan");
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].0, "lib");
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

    async fn put_test_artifact(
        app: &Router,
        bytes: &[u8],
        kind: &str,
        query: &str,
    ) -> ArtifactRecord {
        let hash = ContentHash::new(hash_bytes(bytes));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/artifacts/{hash}?kind={kind}{query}"))
                    .body(Body::from(bytes.to_vec()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let metadata = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/artifacts/{hash}/meta"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        body_json(metadata).await
    }

    #[test]
    fn download_strategy_selects_the_expected_registry_artifacts() {
        let source = RegistryArtifact {
            kind: "source".to_string(),
            target: "native".to_string(),
            abi: "1".to_string(),
            optimization: "default".to_string(),
            content_hash: ContentHash::new([1u8; 32]),
        };
        let host_binary = RegistryArtifact {
            kind: "binary".to_string(),
            target: host_target_triple(),
            abi: "1".to_string(),
            optimization: "release".to_string(),
            content_hash: ContentHash::new([2u8; 32]),
        };
        let other_binary = RegistryArtifact {
            kind: "binary".to_string(),
            target: "x86_64-pc-windows-msvc".to_string(),
            abi: "1".to_string(),
            optimization: "release".to_string(),
            content_hash: ContentHash::new([3u8; 32]),
        };
        let host = host_target_triple();
        assert!(should_download_artifact(
            DownloadStrategy::SourceOnly,
            &source,
            &host,
            None,
            None
        ));
        assert!(!should_download_artifact(
            DownloadStrategy::SourceOnly,
            &host_binary,
            &host,
            None,
            None
        ));
        assert!(should_download_artifact(
            DownloadStrategy::HostPlatform,
            &host_binary,
            &host,
            Some("release"),
            Some(1)
        ));
        assert!(!should_download_artifact(
            DownloadStrategy::HostPlatform,
            &other_binary,
            &host,
            Some("release"),
            Some(1)
        ));
        assert!(should_download_artifact(
            DownloadStrategy::All,
            &other_binary,
            &host,
            Some("debug"),
            Some(99)
        ));
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn package_prepare_fetches_registry_artifacts_by_strategy() {
        let binary_bytes = b"registry-binary";
        let binary_hash = ContentHash::new(hash_bytes(binary_bytes));
        let package = RegistryPackage {
            name: "math".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+test".to_string(),
            checksum: Some("registry-math".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: std::collections::BTreeMap::new(),
            source_files: std::collections::BTreeMap::new(),
            artifacts: vec![RegistryArtifact {
                kind: "binary".to_string(),
                target: "native".to_string(),
                abi: "1".to_string(),
                optimization: "release".to_string(),
                content_hash: binary_hash,
            }],
            signature: None,
        };
        let registry_app = saqima_registry::router(saqima_package::RegistryIndex {
            packages: vec![package],
        });
        let registry_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let registry_address = registry_listener.local_addr().unwrap();
        let registry_task = tokio::spawn(async move {
            axum::serve(registry_listener, registry_app).await.unwrap();
        });
        let registry_url = format!("http://{registry_address}");
        let upload_url = registry_url.clone();
        tokio::task::spawn_blocking(move || {
            saqima_registry::RegistryClient::new(upload_url)
                .put_blob_with_hash(&binary_hash, binary_bytes)
                .unwrap();
        })
        .await
        .unwrap();

        let (_directory, state) = test_state();
        let app = router(state.clone());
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
        let client: RegisterClientResponse = body_json(response).await;
        let source = format!("registry+{registry_url}");
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", client.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"name":"math","version":"1.0.0","source":"{source}","binary_hash":"{binary_hash}","target":"native","optimization":"release","abi_version":1}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1/clients/{}/packages/math/1.0.0/prepare",
                        client.client_id
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"download_strategy":"host_platform","optimization":"release"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let prepared: PreparePackageResponse = body_json(response).await;
        assert_eq!(prepared.state, "ready");
        assert_eq!(prepared.downloaded, 1);
        assert!(state.cas.contains(&binary_hash));
        registry_task.abort();
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn alert_webhook_receives_warning_and_recovery_once() {
        let alerts = Arc::new(Mutex::new(Vec::<serde_json::Value>::new()));
        let captured = Arc::clone(&alerts);
        let webhook_app = Router::new().route(
            "/alert",
            post(move |Json(payload): Json<serde_json::Value>| {
                let captured = Arc::clone(&captured);
                async move {
                    captured.lock().unwrap().push(payload);
                    "ok"
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let webhook_task = tokio::spawn(async move {
            axum::serve(listener, webhook_app).await.unwrap();
        });
        let directory = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            max_cache_bytes: Some(1),
            alert_webhook: Some(format!("http://{address}/alert")),
            ..ServerConfig::default()
        };
        let state = AppState::new(config).unwrap();
        let bytes = b"over-limit";
        let hash = state.cas.put(bytes).unwrap();
        let maintenance = state.clone();
        tokio::task::spawn_blocking(move || maintenance_once(&maintenance))
            .await
            .unwrap()
            .unwrap();
        for _ in 0..100 {
            if !alerts.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        assert_eq!(alerts.lock().unwrap().len(), 1);
        assert_eq!(alerts.lock().unwrap()[0]["status"], "warning");

        state.cas.remove(&hash).unwrap();
        let maintenance = state.clone();
        tokio::task::spawn_blocking(move || maintenance_once(&maintenance))
            .await
            .unwrap()
            .unwrap();
        for _ in 0..100 {
            if alerts.lock().unwrap().len() >= 2 {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
        let alerts = alerts.lock().unwrap();
        assert_eq!(alerts.len(), 2);
        assert_eq!(alerts[1]["status"], "ok");
        webhook_task.abort();
    }

    #[test]
    fn watermark_targets_follow_soft_high_and_hard_limits() {
        let config = ServerConfig {
            max_cache_bytes: Some(1_000),
            cache_soft_watermark_percent: 70,
            cache_high_watermark_percent: 85,
            cache_hard_watermark_percent: 95,
            ..ServerConfig::default()
        };
        assert_eq!(watermark_target(&config, config.max_cache_bytes, 699), None);
        assert_eq!(
            watermark_target(&config, config.max_cache_bytes, 700),
            Some(700)
        );
        assert_eq!(
            watermark_target(&config, config.max_cache_bytes, 849),
            Some(700)
        );
        assert_eq!(
            watermark_target(&config, config.max_cache_bytes, 850),
            Some(850)
        );
        assert_eq!(
            watermark_target(&config, config.max_cache_bytes, 950),
            Some(950)
        );
    }

    #[tokio::test]
    async fn per_client_quotas_reject_excess_roots_and_report_usage() {
        let (_dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.per_client_artifact_quota = Some(1);
        config.per_client_byte_quota = Some(100);
        state.config = Arc::new(config);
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
        let client: RegisterClientResponse = body_json(response).await;
        let first = put_test_artifact(&app, b"quota-one", "object", "").await;
        let second = put_test_artifact(&app, b"quota-two", "object", "").await;
        let add_root = |artifact_id: String| {
            let app = app.clone();
            let owner = client.client_id.clone();
            async move {
                app.oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/roots")
                        .header("content-type", "application/json")
                        .body(Body::from(format!(
                            r#"{{"kind":"lease","owner_id":"{owner}","artifact_id":"{artifact_id}","ttl_secs":600}}"#
                        )))
                        .unwrap(),
                )
                .await
                .unwrap()
            }
        };
        assert_eq!(add_root(first.id).await.status(), StatusCode::CREATED);
        let response = add_root(second.id.clone()).await;
        assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", client.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"name":"over-quota","version":"1.0.0","binary_hash":"{}"}}"#,
                        second.content_hash
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clients/{}/usage", client.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let usage: serde_json::Value = body_json(response).await;
        assert_eq!(usage["usage"]["artifacts"], 1);
        assert_eq!(usage["quotas"]["artifacts"], 1);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
    async fn hundred_agents_deduplicate_build_and_hit_shared_cache_with_quotas() {
        let (_dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.per_client_artifact_quota = Some(1);
        config.per_client_byte_quota = Some(1_000_000);
        state.config = Arc::new(config);
        let app = router(state);
        let mut clients = Vec::new();
        for _ in 0..100 {
            let app = app.clone();
            let response = app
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
            assert_eq!(response.status(), StatusCode::CREATED);
            let client: RegisterClientResponse = body_json(response).await;
            clients.push(client.client_id);
        }

        let action_key = "hundred-agent-action";
        let mut queue = tokio::task::JoinSet::new();
        for _ in 0..100 {
            let app = app.clone();
            let key = action_key.to_string();
            queue.spawn(async move {
                app.oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/actions")
                        .header("content-type", "application/json")
                        .body(Body::from(
                            serde_json::json!({"action_key": key, "payload": "{}"}).to_string(),
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
            });
        }
        while let Some(result) = queue.join_next().await {
            assert_eq!(result.unwrap(), StatusCode::CREATED);
        }
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/actions/{action_key}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(response).await;
        assert_eq!(action.waiters, 100);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/workers")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","endpoint":"http://worker","cpus":8,"memory_mb":8192}"#,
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
                    .uri(format!("/v1/workers/{}/claim", worker.worker_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let claimed: Option<ActionRecord> = body_json(response).await;
        assert_eq!(claimed.unwrap().action_key, action_key);

        let binary = b"hundred-agent-binary";
        let hash = ContentHash::new(hash_bytes(binary));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!(
                        "/v1/artifacts/{hash}?kind=binary&action_key={action_key}"
                    ))
                    .body(Body::from(binary.as_slice()))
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
                    .uri(format!("/v1/actions/{action_key}/complete"))
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"worker_id":"{}","success":true,"content_hash":"{hash}","kind":"binary"}}"#,
                        worker.worker_id
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);

        let mut hits = 0;
        for _ in 0..100 {
            let app = app.clone();
            let response = app
                .oneshot(
                    Request::builder()
                        .uri(format!("/v1/artifacts/by-action/{action_key}?kind=binary"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            if response.status() == StatusCode::OK {
                hits += 1;
            }
        }
        assert_eq!(hits, 100, "all agents must hit the shared cache");

        let artifact_id = format!("binary:{hash}");
        let mut roots = tokio::task::JoinSet::new();
        for client_id in &clients {
            let app = app.clone();
            let owner = client_id.clone();
            let artifact_id = artifact_id.clone();
            roots.spawn(async move {
                app.oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/roots")
                        .header("content-type", "application/json")
                        .body(Body::from(format!(
                            r#"{{"kind":"lease","owner_id":"{owner}","artifact_id":"{artifact_id}","ttl_secs":600}}"#
                        )))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
            });
        }
        while let Some(result) = roots.join_next().await {
            assert_eq!(result.unwrap(), StatusCode::CREATED);
        }

        let second = b"hundred-agent-second";
        let second_hash = ContentHash::new(hash_bytes(second));
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/artifacts/{second_hash}?kind=binary"))
                    .body(Body::from(second.as_slice()))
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
                    .uri("/v1/roots")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"lease","owner_id":"{}","artifact_id":"binary:{second_hash}","ttl_secs":600}}"#,
                        clients[0]
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);

        let response = app
            .oneshot(
                Request::builder()
                    .uri("/v1/stats")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let stats: Stats = body_json(response).await;
        assert_eq!(stats.clients, 100);
        assert_eq!(stats.artifacts, 2);
        assert_eq!(stats.roots, 100);
        assert_eq!(stats.pending_actions, 0);
        assert!(
            stats.total_bytes >= (binary.len() + second.len()) as u64,
            "{stats:?}"
        );
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn maintenance_applies_the_hard_cache_watermark() {
        let directory = tempfile::tempdir().unwrap();
        let config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            max_cache_bytes: Some(1_000),
            cache_soft_watermark_percent: 50,
            cache_high_watermark_percent: 70,
            cache_hard_watermark_percent: 90,
            maintenance_interval_secs: 0,
            ..ServerConfig::default()
        };
        let state = AppState::new(config).unwrap();
        let app = router(state.clone());
        for byte in [1u8, 2, 3] {
            let bytes = vec![byte; 400];
            let hash = ContentHash::new(hash_bytes(&bytes));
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
        assert!(state.cas.total_size().unwrap() > 1_000);
        let maintenance = state.clone();
        tokio::task::spawn_blocking(move || maintenance_once(&maintenance))
            .await
            .unwrap()
            .unwrap();
        assert!(
            state.cas.total_size().unwrap() <= 900,
            "hard watermark should leave the CAS at or below 90%"
        );
    }

    #[tokio::test]
    async fn client_registration_validates_paths_and_endpoints() {
        let (_dir, state) = test_state();
        let app = router(state);
        let register = |body: &'static str| {
            let app = app.clone();
            async move {
                app.oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/clients")
                        .header("content-type", "application/json")
                        .body(Body::from(body))
                        .unwrap(),
                )
                .await
                .unwrap()
            }
        };
        assert_eq!(
            register(r#"{"kind":"remote","root_path":"/repo"}"#)
                .await
                .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            register(r#"{"kind":"remote","root_path":"/repo","endpoint":"not-a-url"}"#)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
        assert_eq!(
            register(
                r#"{"kind":"native","root_path":"/repo","endpoint":"unix:///tmp/manager.sock"}"#
            )
            .await
            .status(),
            StatusCode::CREATED
        );
        assert_eq!(
            register(r#"{"kind":"native","root_path":""}"#)
                .await
                .status(),
            StatusCode::BAD_REQUEST
        );
    }

    #[tokio::test]
    async fn non_loopback_client_endpoints_require_the_inventory_token() {
        let (_dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.client_inventory_token = Some("secret".to_string());
        state.config = Arc::new(config);
        let app = router(state.clone());
        let register = |authorization: Option<&'static str>| {
            let app = app.clone();
            async move {
                let mut request = Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json");
                if let Some(value) = authorization {
                    request = request.header("authorization", value);
                }
                app.oneshot(
                    request
                        .body(Body::from(
                            r#"{"kind":"remote","root_path":"/repo","endpoint":"http://192.0.2.10:9"}"#,
                        ))
                        .unwrap(),
                )
                .await
                .unwrap()
                .status()
            }
        };
        assert_eq!(register(None).await, StatusCode::UNAUTHORIZED);
        assert_eq!(
            register(Some("Bearer wrong")).await,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(register(Some("Bearer secret")).await, StatusCode::CREATED);

        // Loopback inventory endpoints are the supported local path and do
        // not require the outbound bearer token to be presented on register.
        let app = router(state);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"remote","root_path":"/repo","endpoint":"http://127.0.0.1:9"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
    }

    #[tokio::test]
    async fn repo_roots_never_expire() {
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"kind":"native","root_path":"/tmp/saqima-repo-root"}"#,
                    ))
                    .unwrap(),
            )
            .await
            .unwrap();
        let client: RegisterClientResponse = body_json(response).await;
        let artifact = put_test_artifact(&app, b"repo-root", "object", "").await;
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/roots")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"repo","owner_id":"{}","artifact_id":"{}","ttl_secs":1}}"#,
                        client.client_id, artifact.id
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let root: AddRootResponse = body_json(response).await;
        assert_eq!(root.expires_at, 0);
    }

    #[tokio::test]
    async fn artifact_variants_and_dependency_edges_are_queryable() {
        let (_dir, state) = test_state();
        let app = router(state);
        let source = put_test_artifact(&app, b"variant-source", "source", "").await;
        let binary = put_test_artifact(
            &app,
            b"variant-binary",
            "binary",
            "&target=aarch64-apple-darwin&optimization=release&compiler_version=saqc-0.1&abi_version=7&action_key=variant-action",
        )
        .await;
        let variants = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/artifacts/{}/variants", binary.content_hash))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let variants: Vec<ArtifactVariantRecord> = body_json(variants).await;
        assert_eq!(variants.len(), 1);
        assert_eq!(variants[0].target, "aarch64-apple-darwin");
        assert_eq!(variants[0].abi_version, 7);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/artifact-variants/by-action/variant-action?kind=binary&target=aarch64-apple-darwin&optimization=release&compiler_version=saqc-0.1&abi_version=7")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let selected: ArtifactVariantRecord = body_json(response).await;
        assert_eq!(selected.content_hash, binary.content_hash);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/artifact-deps")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"from_artifact":"{}","to_artifact":"{}"}}"#,
                        binary.id, source.id
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let deps = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/artifact-deps/{}/deps", binary.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let deps: serde_json::Value = body_json(deps).await;
        assert_eq!(deps["deps"][0], source.id);
        let dependents = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/artifact-deps/{}/dependents", source.id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let dependents: serde_json::Value = body_json(dependents).await;
        assert_eq!(dependents["dependents"][0], binary.id);
    }

    #[tokio::test]
    async fn package_artifacts_report_missing_binary_variants() {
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
        let client: RegisterClientResponse = body_json(response).await;
        let source = put_test_artifact(&app, b"pkg-source", "source", "").await;
        let interface = put_test_artifact(&app, b"pkg-interface", "interface", "").await;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!("/v1/clients/{}/packages", client.client_id))
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"name":"math","version":"1.0.0","source":"registry+math","source_hash":"{}","interface_hash":"{}","binary_hash":"{}","target":"aarch64-apple-darwin","optimization":"release"}}"#,
                        source.content_hash,
                        interface.content_hash,
                        "00".repeat(32)
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/v1/packages/math/1.0.0/artifacts")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let availability: PackageAvailability = body_json(response).await;
        assert_eq!(availability.clients, 1);
        assert!(!availability.ready);
        assert_eq!(availability.missing, vec!["binary"]);
        assert!(availability.source.as_ref().unwrap().available);
        assert!(!availability.binary.as_ref().unwrap().available);

        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(format!(
                        "/v1/clients/{}/packages/math/1.0.0/prepare",
                        client.client_id
                    ))
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"payload":"{\"module\":\"demo\"}"}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::ACCEPTED);
        let prepared: PreparePackageResponse = body_json(response).await;
        assert_eq!(prepared.state, "queued");
        let action_key = prepared.action_key.expect("action key");
        let action = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/actions/{action_key}"))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let action: ActionRecord = body_json(action).await;
        assert_eq!(action.state, "queued");
        assert_eq!(action.payload.as_deref(), Some(r#"{"module":"demo"}"#));
    }

    #[tokio::test]
    async fn remote_inventory_is_authenticated_and_reconciled() {
        use std::io::{Read, Write};
        use std::net::TcpListener;
        use std::sync::mpsc;
        use std::time::Duration;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = listener.local_addr().unwrap();
        listener.set_nonblocking(true).unwrap();
        let module_hash = "11".repeat(32);
        let package_hash = "22".repeat(32);
        let inventory = serde_json::json!({
            "schema": 1,
            "root_path": "/remote/repo",
            "generated_at": 123,
            "modules": [{"module": "demo.app", "content_hash": module_hash}],
            "packages": [{
                "name": "math",
                "version": "1.0.0",
                "source": "registry+test",
                "source_hash": package_hash,
                "target": host_target_triple(),
                "optimization": "release",
                "compiler_version": "saqc test",
                "abi_version": 1
            }]
        });
        let body = serde_json::to_string(&inventory).unwrap();
        let (auth_tx, auth_rx) = mpsc::channel();
        let stub = std::thread::spawn(move || {
            for _ in 0..500 {
                match listener.accept() {
                    Ok((mut stream, _)) => {
                        let mut request = [0u8; 4096];
                        let read = stream.read(&mut request).unwrap_or(0);
                        let request =
                            String::from_utf8_lossy(&request[..read]).to_ascii_lowercase();
                        let _ = auth_tx.send(request.contains("authorization: bearer secret"));
                        let _ = write!(
                            stream,
                            "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                            body.len(),
                            body
                        );
                        return;
                    }
                    Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(_) => return,
                }
            }
        });

        let (_dir, mut state) = test_state();
        let mut config = (*state.config).clone();
        config.client_inventory_token = Some("secret".to_string());
        state.config = Arc::new(config);
        let app = router(state.clone());
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"remote","root_path":"/remote/repo","endpoint":"http://{address}"}}"#
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let registered: RegisterClientResponse = body_json(response).await;

        refresh_client_reports(&state, saqima_db::now_unix(), &state.config).unwrap();
        stub.join().unwrap();
        assert!(
            auth_rx.recv_timeout(Duration::from_secs(1)).unwrap(),
            "manager did not send the configured bearer token"
        );
        let db = lock_db(&state).unwrap();
        let modules = db.client_modules(&registered.client_id).unwrap();
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].module, "demo.app");
        let packages = db.client_packages(&registered.client_id).unwrap();
        assert_eq!(packages.len(), 1);
        assert_eq!(packages[0].name, "math");
        assert_eq!(packages[0].compiler_version, "saqc test");
    }

    #[tokio::test]
    async fn reconcile_syncs_modules_deleted_from_a_native_repository() {
        let directory = tempfile::tempdir().unwrap();
        let repo = directory.path().join("repo");
        std::fs::create_dir_all(&repo).unwrap();
        std::fs::write(repo.join("a.sqi"), "module a;\nfn main() -> i32 { 0 }\n").unwrap();
        std::fs::write(
            repo.join("b.sqi"),
            "module b;\npub fn value() -> i32 { 1 }\n",
        )
        .unwrap();
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"native","root_path":"{}"}}"#,
                        repo.display()
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        let client: RegisterClientResponse = body_json(response).await;
        let reconcile = || {
            let app = app.clone();
            async move {
                app.oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/v1/reconcile")
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap()
            }
        };
        assert_eq!(reconcile().await.status(), StatusCode::OK);
        let modules = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clients/{}/modules", client.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let modules: Vec<ClientModuleRecord> = body_json(modules).await;
        assert_eq!(modules.len(), 2);

        std::fs::remove_file(repo.join("b.sqi")).unwrap();
        assert_eq!(reconcile().await.status(), StatusCode::OK);
        let modules = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clients/{}/modules", client.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let modules: Vec<ClientModuleRecord> = body_json(modules).await;
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].module, "a");
    }

    #[tokio::test]
    async fn purging_one_artifact_kind_keeps_bytes_used_by_another_kind() {
        let (_dir, state) = test_state();
        let app = router(state.clone());
        let bytes = b"shared-bytes";
        let hash = ContentHash::new(hash_bytes(bytes));
        let object_id = format!("object:{hash}");
        let _object = put_test_artifact(&app, bytes, "object", "").await;
        let _interface = put_test_artifact(&app, bytes, "interface", "").await;
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/roots")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"lease","owner_id":"client","artifact_id":"{}","ttl_secs":600}}"#,
                        object_id
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let response = app
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/gc")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"apply":true,"purge_trash":true}"#))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        assert!(
            state.cas.contains(&hash),
            "ready artifact bytes must survive"
        );
    }

    #[tokio::test]
    async fn local_docker_mounts_are_scanned_by_the_manager() {
        let host = tempfile::tempdir().unwrap();
        std::fs::write(
            host.path().join("lib.sqi"),
            "module mounted.lib;\npub fn value() -> i32 { 1 }\n",
        )
        .unwrap();
        let (_dir, state) = test_state();
        let app = router(state);
        let response = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/v1/clients")
                    .header("content-type", "application/json")
                    .body(Body::from(format!(
                        r#"{{"kind":"local_docker","root_path":"/workspace","sandbox":"docker","mounted_paths":[{{"host_path":"{}","client_path":"/workspace"}}]}}"#,
                        host.path().display()
                    )))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::CREATED);
        let client: RegisterClientResponse = body_json(response).await;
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
        assert_eq!(response.status(), StatusCode::OK);
        let response = app
            .oneshot(
                Request::builder()
                    .uri(format!("/v1/clients/{}/modules", client.client_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let modules: Vec<ClientModuleRecord> = body_json(response).await;
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].module, "mounted.lib");
    }

    #[tokio::test]
    async fn oversized_artifacts_are_rejected_by_the_body_limit() {
        let directory = tempfile::tempdir().unwrap();
        let mut config = ServerConfig {
            db_path: directory.path().join("manager.db"),
            cas_root: directory.path().join("cas"),
            ..ServerConfig::default()
        };
        config.max_artifact_bytes = Some(16);
        let state = AppState::new(config).unwrap();
        let app = router(state);
        let bytes = vec![7u8; 32];
        let hash = ContentHash::new(hash_bytes(&bytes));
        let response = app
            .oneshot(
                Request::builder()
                    .method("PUT")
                    .uri(format!("/v1/artifacts/{hash}?kind=object"))
                    .body(Body::from(bytes))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::INSUFFICIENT_STORAGE);
    }
}
