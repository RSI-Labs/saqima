//! SQLite-backed global manager state.
//!
//! The schema deliberately separates three lifecycles that the original draft
//! conflated:
//!
//! * `clients` / `leases` — ephemeral agents, renewed by heartbeat.
//! * `roots` — why an artifact is retained (lease, pin, repo).
//! * `artifacts` / `artifact_deps` — rebuildable content-addressed objects.
//!
//! A build artifact is never a source of truth. It can always be rebuilt, so
//! reachability is a safety property and cost is an efficiency property.

use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};

use rusqlite::{params, Connection, OptionalExtension, Row};
use saqima_common::{ActionPriority, ActionRequirements, WorkerPressure, WorkerResources};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use uuid::Uuid;

pub type Timestamp = i64;

pub fn now_unix() -> Timestamp {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as Timestamp
}

#[derive(Debug, Error)]
pub enum DbError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("client `{0}` not found")]
    ClientNotFound(String),
    #[error("invalid value: {0}")]
    Invalid(String),
}

pub type Result<T> = std::result::Result<T, DbError>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ClientKind {
    Native,
    LocalDocker,
    Remote,
}

impl ClientKind {
    pub fn as_str(self) -> &'static str {
        match self {
            ClientKind::Native => "native",
            ClientKind::LocalDocker => "local_docker",
            ClientKind::Remote => "remote",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "native" => Ok(Self::Native),
            "local_docker" => Ok(Self::LocalDocker),
            "remote" => Ok(Self::Remote),
            other => Err(DbError::Invalid(format!("unknown client kind `{other}`"))),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RootKind {
    Lease,
    Pin,
    Repo,
}

impl RootKind {
    pub fn as_str(self) -> &'static str {
        match self {
            RootKind::Lease => "lease",
            RootKind::Pin => "pin",
            RootKind::Repo => "repo",
        }
    }

    pub fn parse(value: &str) -> Result<Self> {
        match value {
            "lease" => Ok(Self::Lease),
            "pin" => Ok(Self::Pin),
            "repo" => Ok(Self::Repo),
            other => Err(DbError::Invalid(format!("unknown root kind `{other}`"))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientRecord {
    pub id: String,
    pub kind: ClientKind,
    pub endpoint: Option<String>,
    pub root_path: String,
    pub state: String,
    pub created_at: Timestamp,
    pub last_seen: Timestamp,
    /// When the client first became suspect. `None` while active.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suspect_at: Option<Timestamp>,
    pub lease_expires_at: Option<Timestamp>,
    #[serde(default)]
    pub same_host: bool,
    #[serde(default)]
    pub outbound_only: bool,
    #[serde(default = "default_sandbox")]
    pub sandbox: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mounted_paths: Vec<ClientPathMapping>,
}

fn default_sandbox() -> String {
    "none".to_string()
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientPathMapping {
    /// Path as seen by the manager.
    pub host_path: String,
    /// Path as seen by the client/container.
    pub client_path: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClientCapabilities {
    pub same_host: bool,
    pub outbound_only: bool,
    pub sandbox: String,
    pub mounted_paths: Vec<ClientPathMapping>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct WorkerRecord {
    pub id: String,
    pub kind: String,
    pub endpoint: String,
    pub capabilities: Vec<String>,
    pub cpus: u32,
    pub memory_mb: u64,
    pub sandbox: bool,
    pub host: String,
    pub load_percent: u32,
    pub available_memory_mb: u64,
    pub state: String,
    pub created_at: Timestamp,
    pub last_seen: Timestamp,
    pub lease_expires_at: Option<Timestamp>,
}

impl WorkerRecord {
    pub fn resources(&self) -> WorkerResources {
        WorkerResources::new(self.cpus, self.memory_mb, self.sandbox)
    }

    pub fn pressure(&self) -> WorkerPressure {
        WorkerPressure::new(self.load_percent, self.available_memory_mb)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientPackageRecord {
    pub client_id: String,
    pub name: String,
    pub version: String,
    pub source: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_hash: Option<String>,
    /// Compiled artifact requested/used by this client for this package.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_hash: Option<String>,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub optimization: String,
    #[serde(default)]
    pub compiler_version: String,
    #[serde(default)]
    pub abi_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_key: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageReference {
    pub name: String,
    pub version: String,
    pub clients: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientModuleRecord {
    pub client_id: String,
    pub module: String,
    pub content_hash: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub binary_hash: Option<String>,
    pub created_at: Timestamp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ModuleReference {
    pub module: String,
    pub clients: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ActionRecord {
    pub action_key: String,
    pub state: String,
    pub worker_id: Option<String>,
    pub created_at: Timestamp,
    pub started_at: Option<Timestamp>,
    pub finished_at: Option<Timestamp>,
    pub waiters: u32,
    pub payload: Option<String>,
    pub lease_expires_at: Option<Timestamp>,
    pub attempts: u32,
    pub error: Option<String>,
    #[serde(default)]
    pub requirements: ActionRequirements,
    #[serde(default)]
    pub priority: ActionPriority,
    /// Optional completion callback URL.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub callback_url: Option<String>,
    /// Bearer token sent to the callback. Never serialized back to clients.
    #[serde(default, skip_serializing)]
    pub callback_token: Option<String>,
    /// Set by the manager when higher-priority work is waiting; the worker
    /// must stop and requeue this action.
    #[serde(default)]
    pub preempt_requested: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CallbackDelivery {
    pub id: i64,
    pub action_key: String,
    pub url: String,
    pub token: Option<String>,
    pub payload: String,
    pub attempts: u32,
    pub next_attempt: Timestamp,
    pub state: String,
    pub last_error: Option<String>,
    pub created_at: Timestamp,
}

/// Why a queued action could not be claimed by a worker, with the admission
/// rule that rejected it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct BlockedAction {
    pub action_key: String,
    pub reason: String,
}

/// Result of a claim attempt. `action` is `Some` when an action was admitted;
/// otherwise `blocked` lists the queued actions that did not match so a worker
/// can report a useful diagnostic instead of a silent idle poll.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClaimReport {
    pub action: Option<ActionRecord>,
    #[serde(default)]
    pub blocked: Vec<BlockedAction>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactRecord {
    pub id: String,
    pub content_hash: String,
    pub kind: String,
    pub size: u64,
    pub action_key: Option<String>,
    pub state: String,
    pub created_at: Timestamp,
    pub last_used: Timestamp,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trashed_at: Option<Timestamp>,
    pub recompute_cost_ms: u64,
    /// Successful cache reads/references, used for reuse-probability scoring.
    #[serde(default)]
    pub access_count: u64,
    /// Estimated cost of fetching these bytes from a remote registry.
    #[serde(default)]
    pub network_fetch_cost_ms: u64,
}

impl ArtifactRecord {
    pub fn new(
        content_hash: impl ToString,
        kind: impl Into<String>,
        size: u64,
        now: Timestamp,
    ) -> Self {
        let content_hash = content_hash.to_string();
        let kind = kind.into();
        Self {
            id: artifact_id(&kind, &content_hash),
            content_hash,
            kind,
            size,
            action_key: None,
            state: "ready".to_string(),
            created_at: now,
            last_used: now,
            trashed_at: None,
            recompute_cost_ms: 0,
            access_count: 0,
            network_fetch_cost_ms: 0,
        }
    }

    pub fn with_action_key(mut self, action_key: impl Into<String>) -> Self {
        self.action_key = Some(action_key.into());
        self
    }

    pub fn with_recompute_cost(mut self, cost_ms: u64) -> Self {
        self.recompute_cost_ms = cost_ms;
        self
    }
}

fn artifact_id(kind: &str, content_hash: &str) -> String {
    format!("{kind}:{content_hash}")
}

/// Estimated rebuild cost when no measured cost was reported.
pub fn artifact_recompute_cost_ms(artifact: &ArtifactRecord) -> u64 {
    if artifact.recompute_cost_ms > 0 {
        return artifact.recompute_cost_ms;
    }
    let base: u64 = match artifact.kind.as_str() {
        "source" => 800,
        "interface" => 600,
        "object" => 1_500,
        "binary" => 3_000,
        "bitcode" => 1_200,
        _ => 1_000,
    };
    base.saturating_add((artifact.size / (1024 * 1024)).saturating_mul(1_000))
}

/// Cost-aware eviction score. Higher scores are more valuable and therefore
/// evicted last. The score combines:
///
/// * reuse probability from access count and recency;
/// * measured/default recompute cost;
/// * expected network-fetch cost;
/// * rarity from reverse dependency fan-in and non-source kind.
///
/// The final division by bytes makes score a value-per-byte density.
pub fn artifact_eviction_score(
    artifact: &ArtifactRecord,
    now: Timestamp,
    dependent_count: u64,
) -> f64 {
    let age_hours = now.saturating_sub(artifact.last_used) as f64 / 3_600.0;
    let reuse_probability =
        ((artifact.access_count.saturating_add(1)) as f64 / (1.0 + age_hours * 0.05)).min(1.0);
    let recompute = artifact_recompute_cost_ms(artifact) as f64;
    let network = artifact.network_fetch_cost_ms as f64;
    let rarity = dependent_count as f64 * 750.0
        + if matches!(artifact.kind.as_str(), "source" | "interface") {
            250.0
        } else {
            0.0
        };
    reuse_probability * (recompute + network + rarity) / artifact.size.max(1) as f64
}

/// A target/optimization-specific use of a content-addressed object. The bytes
/// are shared globally; the variant records which platform and profile the
/// bytes are valid for, together with the compiler that produced them.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ArtifactVariantRecord {
    pub content_hash: String,
    pub kind: String,
    #[serde(default)]
    pub target: String,
    #[serde(default)]
    pub optimization: String,
    #[serde(default)]
    pub compiler_version: String,
    #[serde(default)]
    pub abi_version: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interface_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_hash: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub action_key: Option<String>,
    pub created_at: Timestamp,
    pub last_used: Timestamp,
}

impl ArtifactVariantRecord {
    pub fn new(content_hash: impl Into<String>, kind: impl Into<String>, now: Timestamp) -> Self {
        Self {
            content_hash: content_hash.into(),
            kind: kind.into(),
            target: String::new(),
            optimization: String::new(),
            compiler_version: String::new(),
            abi_version: 0,
            interface_hash: None,
            source_hash: None,
            action_key: None,
            created_at: now,
            last_used: now,
        }
    }

    pub fn is_unqualified(&self) -> bool {
        self.target.is_empty()
            && self.optimization.is_empty()
            && self.compiler_version.is_empty()
            && self.abi_version == 0
            && self.interface_hash.is_none()
            && self.source_hash.is_none()
            && self.action_key.is_none()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub candidates: usize,
    pub trashed: usize,
    pub purged: usize,
    pub reclaimed_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct ClientUsage {
    /// Distinct content bytes reachable from the client's roots/references.
    pub bytes: u64,
    /// Distinct artifacts (content hashes) reachable by the client.
    pub artifacts: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub clients: u64,
    pub active_leases: u64,
    pub artifacts: u64,
    pub trash_artifacts: u64,
    pub roots: u64,
    #[serde(default)]
    pub pin_roots: u64,
    pub pending_actions: u64,
    pub total_bytes: u64,
    #[serde(default)]
    pub workers: u64,
    #[serde(default)]
    pub package_references: u64,
    #[serde(default)]
    pub module_references: u64,
    #[serde(default)]
    pub pending_callbacks: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueueOutcome {
    New,
    Deduplicated,
}

/// The global manager database.
pub struct Database {
    conn: Connection,
}

impl Database {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let conn = Connection::open(path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let database = Self { conn };
        database.migrate()?;
        Ok(database)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        conn.pragma_update(None, "foreign_keys", "ON")?;
        let database = Self { conn };
        database.migrate()?;
        Ok(database)
    }

    pub fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(SCHEMA)?;
        self.ensure_column("build_actions", "payload", "TEXT")?;
        self.ensure_column("build_actions", "lease_expires_at", "INTEGER")?;
        self.ensure_column("build_actions", "attempts", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("build_actions", "error", "TEXT")?;
        self.ensure_column("workers", "lease_expires_at", "INTEGER")?;
        self.ensure_column("workers", "cpus", "INTEGER NOT NULL DEFAULT 1")?;
        self.ensure_column("workers", "memory_mb", "INTEGER NOT NULL DEFAULT 1024")?;
        self.ensure_column("workers", "sandbox", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("workers", "host", "TEXT NOT NULL DEFAULT 'unknown'")?;
        self.ensure_column("workers", "load_percent", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column(
            "workers",
            "available_memory_mb",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "build_actions",
            "required_capabilities",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column("build_actions", "min_cpus", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column(
            "build_actions",
            "min_memory_mb",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column(
            "build_actions",
            "require_sandbox",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column("build_actions", "max_threads", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("build_actions", "priority", "INTEGER NOT NULL DEFAULT 1")?;
        self.ensure_column("build_actions", "callback_url", "TEXT")?;
        self.ensure_column("build_actions", "callback_token", "TEXT")?;
        self.ensure_column(
            "build_actions",
            "preempt_requested",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column("clients", "suspect_at", "INTEGER")?;
        self.ensure_column("clients", "same_host", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("clients", "outbound_only", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column("clients", "sandbox", "TEXT NOT NULL DEFAULT 'none'")?;
        self.ensure_column("artifacts", "trashed_at", "INTEGER")?;
        self.ensure_column("artifacts", "access_count", "INTEGER NOT NULL DEFAULT 0")?;
        self.ensure_column(
            "artifacts",
            "network_fetch_cost_ms",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.conn.execute(
            "UPDATE artifacts SET trashed_at = last_used
             WHERE state = 'trash' AND trashed_at IS NULL",
            [],
        )?;
        self.ensure_column("client_packages", "binary_hash", "TEXT")?;
        self.ensure_column("client_packages", "target", "TEXT NOT NULL DEFAULT ''")?;
        self.ensure_column(
            "client_packages",
            "optimization",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "client_packages",
            "compiler_version",
            "TEXT NOT NULL DEFAULT ''",
        )?;
        self.ensure_column(
            "client_packages",
            "abi_version",
            "INTEGER NOT NULL DEFAULT 0",
        )?;
        self.ensure_column("client_packages", "action_key", "TEXT")?;
        self.conn.execute(
            "INSERT INTO schema_meta(key, value) VALUES('schema_version', '14')
             ON CONFLICT(key) DO UPDATE SET value = '14'",
            [],
        )?;
        Ok(())
    }

    fn ensure_column(&self, table: &str, column: &str, definition: &str) -> Result<()> {
        let mut statement = self.conn.prepare(&format!("PRAGMA table_info({table})"))?;
        let names = statement
            .query_map([], |row| row.get::<_, String>(1))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        if !names.iter().any(|name| name == column) {
            self.conn.execute(
                &format!("ALTER TABLE {table} ADD COLUMN {column} {definition}"),
                [],
            )?;
        }
        Ok(())
    }

    // -----------------------------------------------------------------
    // Clients and leases
    // -----------------------------------------------------------------

    pub fn register_client(
        &mut self,
        kind: ClientKind,
        endpoint: Option<String>,
        root_path: impl Into<String>,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<ClientRecord> {
        self.register_client_with_capabilities(
            kind,
            endpoint,
            root_path,
            &ClientCapabilities {
                same_host: kind == ClientKind::Native,
                sandbox: default_sandbox(),
                ..ClientCapabilities::default()
            },
            now,
            lease_ttl_secs,
        )
    }

    /// Register a client with negotiated filesystem/transport capabilities.
    #[allow(clippy::too_many_arguments)]
    pub fn register_client_with_capabilities(
        &mut self,
        kind: ClientKind,
        endpoint: Option<String>,
        root_path: impl Into<String>,
        capabilities: &ClientCapabilities,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<ClientRecord> {
        let id = Uuid::new_v4().to_string();
        let root_path = root_path.into();
        let expires_at = now.saturating_add(lease_ttl_secs);
        let sandbox = if capabilities.sandbox.trim().is_empty() {
            default_sandbox()
        } else {
            capabilities.sandbox.clone()
        };
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO clients(
                 id, kind, endpoint, root_path, state, created_at, last_seen,
                 same_host, outbound_only, sandbox
             ) VALUES(?1, ?2, ?3, ?4, 'active', ?5, ?5, ?6, ?7, ?8)",
            params![
                id,
                kind.as_str(),
                endpoint,
                root_path,
                now,
                i64::from(capabilities.same_host),
                i64::from(capabilities.outbound_only),
                sandbox
            ],
        )?;
        tx.execute(
            "INSERT INTO leases(client_id, expires_at, last_heartbeat)
             VALUES(?1, ?2, ?3)",
            params![id, expires_at, now],
        )?;
        for mapping in &capabilities.mounted_paths {
            tx.execute(
                "INSERT OR REPLACE INTO client_mounts(client_id, host_path, client_path)
                 VALUES(?1, ?2, ?3)",
                params![id, mapping.host_path, mapping.client_path],
            )?;
        }
        tx.commit()?;
        self.client(&id)?.ok_or_else(|| DbError::ClientNotFound(id))
    }

    pub fn client_mounts(&self, client_id: &str) -> Result<Vec<ClientPathMapping>> {
        let mut statement = self.conn.prepare(
            "SELECT host_path, client_path FROM client_mounts
             WHERE client_id = ?1 ORDER BY host_path, client_path",
        )?;
        let rows = statement.query_map(params![client_id], |row| {
            Ok(ClientPathMapping {
                host_path: row.get(0)?,
                client_path: row.get(1)?,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    pub fn heartbeat(
        &mut self,
        client_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<Timestamp> {
        let expires_at = now.saturating_add(lease_ttl_secs);
        let state: Option<String> = self
            .conn
            .query_row(
                "SELECT state FROM clients WHERE id = ?1",
                params![client_id],
                |row| row.get(0),
            )
            .optional()?;
        match state.as_deref() {
            Some("offline") => {
                return Err(DbError::Invalid(format!(
                    "client `{client_id}` is offline; register again"
                )));
            }
            None => return Err(DbError::ClientNotFound(client_id.to_string())),
            Some(_) => {}
        }
        let tx = self.conn.transaction()?;
        let updated = tx.execute(
            "UPDATE clients SET state = 'active', last_seen = ?1, suspect_at = NULL
             WHERE id = ?2",
            params![now, client_id],
        )?;
        if updated == 0 {
            return Err(DbError::ClientNotFound(client_id.to_string()));
        }
        tx.execute(
            "INSERT INTO leases(client_id, expires_at, last_heartbeat)
             VALUES(?1, ?2, ?3)
             ON CONFLICT(client_id) DO UPDATE SET
                 expires_at = excluded.expires_at,
                 last_heartbeat = excluded.last_heartbeat",
            params![client_id, expires_at, now],
        )?;
        tx.commit()?;
        Ok(expires_at)
    }

    pub fn client(&self, client_id: &str) -> Result<Option<ClientRecord>> {
        let mut client = self
            .conn
            .query_row(
                "SELECT c.id, c.kind, c.endpoint, c.root_path, c.state, c.created_at,
                        c.last_seen, c.suspect_at, l.expires_at,
                        c.same_host, c.outbound_only, c.sandbox
                 FROM clients c LEFT JOIN leases l ON l.client_id = c.id
                 WHERE c.id = ?1",
                params![client_id],
                client_from_row,
            )
            .optional()
            .map_err(DbError::from)?;
        if let Some(client) = &mut client {
            client.mounted_paths = self.client_mounts(client_id)?;
        }
        Ok(client)
    }

    pub fn list_clients(&self) -> Result<Vec<ClientRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.kind, c.endpoint, c.root_path, c.state, c.created_at,
                    c.last_seen, c.suspect_at, l.expires_at,
                    c.same_host, c.outbound_only, c.sandbox
             FROM clients c LEFT JOIN leases l ON l.client_id = c.id
             ORDER BY c.created_at ASC",
        )?;
        let rows = stmt.query_map([], client_from_row)?;
        let mut clients = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)?;
        for client in &mut clients {
            client.mounted_paths = self.client_mounts(&client.id)?;
        }
        Ok(clients)
    }

    /// Mark clients whose heartbeat is older than the grace period as suspect.
    /// Their roots are *not* deleted yet; expiration does that later.
    pub fn mark_suspect_clients(&mut self, now: Timestamp, grace_secs: i64) -> Result<usize> {
        let cutoff = now.saturating_sub(grace_secs);
        let updated = self.conn.execute(
            "UPDATE clients SET state = 'suspect', suspect_at = ?1
             WHERE state = 'active' AND last_seen < ?2",
            params![now, cutoff],
        )?;
        Ok(updated)
    }

    // -----------------------------------------------------------------
    // Durable callback outbox
    // -----------------------------------------------------------------

    pub fn enqueue_callback(
        &mut self,
        action_key: &str,
        url: &str,
        token: Option<&str>,
        payload: &str,
        now: Timestamp,
    ) -> Result<i64> {
        let existing: Option<i64> = self
            .conn
            .query_row(
                "SELECT id FROM callback_outbox
                 WHERE action_key = ?1 AND state IN ('pending', 'delivered')",
                params![action_key],
                |row| row.get(0),
            )
            .optional()?;
        if let Some(id) = existing {
            return Ok(id);
        }
        self.conn.execute(
            "INSERT INTO callback_outbox(
                 action_key, url, token, payload, attempts, next_attempt, state, created_at
             ) VALUES(?1, ?2, ?3, ?4, 0, ?5, 'pending', ?5)",
            params![action_key, url, token, payload, now],
        )?;
        Ok(self.conn.last_insert_rowid())
    }

    pub fn due_callbacks(&self, now: Timestamp, limit: u32) -> Result<Vec<CallbackDelivery>> {
        let mut statement = self.conn.prepare(
            "SELECT id, action_key, url, token, payload, attempts, next_attempt,
                    state, last_error, created_at
             FROM callback_outbox
             WHERE state = 'pending' AND next_attempt <= ?1
             ORDER BY next_attempt, id LIMIT ?2",
        )?;
        let rows = statement.query_map(params![now, limit as i64], callback_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    pub fn complete_callback(&mut self, id: i64, now: Timestamp) -> Result<()> {
        self.conn.execute(
            "UPDATE callback_outbox SET state = 'delivered', last_error = NULL,
                    next_attempt = ?1 WHERE id = ?2",
            params![now, id],
        )?;
        Ok(())
    }

    pub fn retry_callback(&mut self, id: i64, next_attempt: Timestamp, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE callback_outbox SET attempts = attempts + 1,
                    next_attempt = ?1, last_error = ?2
             WHERE id = ?3 AND state = 'pending'",
            params![next_attempt, error, id],
        )?;
        Ok(())
    }

    pub fn fail_callback(&mut self, id: i64, error: &str) -> Result<()> {
        self.conn.execute(
            "UPDATE callback_outbox SET state = 'failed', attempts = attempts + 1,
                    last_error = ?1 WHERE id = ?2",
            params![error, id],
        )?;
        Ok(())
    }

    /// Drop old terminal callback rows. Pending/retrying deliveries are never
    /// removed.
    pub fn prune_callbacks(&mut self, cutoff: Timestamp) -> Result<usize> {
        Ok(self.conn.execute(
            "DELETE FROM callback_outbox
             WHERE state IN ('delivered', 'failed') AND created_at < ?1",
            params![cutoff],
        )?)
    }

    pub fn pending_callback_count(&self) -> Result<u64> {
        self.conn
            .query_row(
                "SELECT COUNT(*) FROM callback_outbox WHERE state = 'pending'",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value as u64)
            .map_err(DbError::from)
    }

    // -----------------------------------------------------------------
    // Client package references
    // -----------------------------------------------------------------

    #[allow(clippy::too_many_arguments)]
    pub fn add_client_package(
        &mut self,
        client_id: &str,
        name: &str,
        version: &str,
        source: &str,
        source_hash: Option<&str>,
        interface_hash: Option<&str>,
        now: Timestamp,
    ) -> Result<ClientPackageRecord> {
        self.add_client_package_with_artifacts(
            client_id,
            name,
            version,
            source,
            source_hash,
            interface_hash,
            None,
            "",
            "",
            "",
            0,
            None,
            now,
        )
    }

    /// Report a package reference including the exact binary variant the
    /// client wants the manager to keep available.
    #[allow(clippy::too_many_arguments)]
    pub fn add_client_package_with_artifacts(
        &mut self,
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
        now: Timestamp,
    ) -> Result<ClientPackageRecord> {
        if name.trim().is_empty() || version.trim().is_empty() {
            return Err(DbError::Invalid(
                "package name and version must not be empty".to_string(),
            ));
        }
        if target.len() > 255 || optimization.len() > 64 || compiler_version.len() > 255 {
            return Err(DbError::Invalid(
                "package target/optimization/compiler metadata is too long".to_string(),
            ));
        }
        for hash in [source_hash, interface_hash, binary_hash]
            .into_iter()
            .flatten()
        {
            saqima_common::ContentHash::from_hex(hash)
                .map_err(|error| DbError::Invalid(format!("invalid hash `{hash}`: {error}")))?;
        }
        match self.client(client_id)? {
            None => return Err(DbError::ClientNotFound(client_id.to_string())),
            Some(client) if client.state == "offline" => {
                return Err(DbError::Invalid(format!(
                    "client `{client_id}` is offline; register again"
                )));
            }
            Some(_) => {}
        }
        self.conn.execute(
            "INSERT INTO client_packages(
                 client_id, name, version, source, source_hash, interface_hash,
                 binary_hash, target, optimization, compiler_version, abi_version,
                 action_key, created_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)
             ON CONFLICT(client_id, name, version) DO UPDATE SET
                 source = CASE WHEN excluded.source = '' THEN client_packages.source ELSE excluded.source END,
                 source_hash = COALESCE(excluded.source_hash, client_packages.source_hash),
                 interface_hash = COALESCE(excluded.interface_hash, client_packages.interface_hash),
                 binary_hash = COALESCE(excluded.binary_hash, client_packages.binary_hash),
                 target = CASE WHEN excluded.target = '' THEN client_packages.target ELSE excluded.target END,
                 optimization = CASE WHEN excluded.optimization = '' THEN client_packages.optimization ELSE excluded.optimization END,
                 compiler_version = CASE WHEN excluded.compiler_version = '' THEN client_packages.compiler_version ELSE excluded.compiler_version END,
                 abi_version = CASE WHEN excluded.abi_version = 0 THEN client_packages.abi_version ELSE excluded.abi_version END,
                 action_key = COALESCE(excluded.action_key, client_packages.action_key)",
            params![
                client_id,
                name,
                version,
                source,
                source_hash,
                interface_hash,
                binary_hash,
                target,
                optimization,
                compiler_version,
                abi_version as i64,
                action_key,
                now
            ],
        )?;
        self.client_package(client_id, name, version)?
            .ok_or_else(|| DbError::Invalid("package reference was not stored".to_string()))
    }

    pub fn remove_client_package(
        &mut self,
        client_id: &str,
        name: &str,
        version: &str,
    ) -> Result<bool> {
        let removed = self.conn.execute(
            "DELETE FROM client_packages
             WHERE client_id = ?1 AND name = ?2 AND version = ?3",
            params![client_id, name, version],
        )?;
        Ok(removed > 0)
    }

    pub fn client_package(
        &self,
        client_id: &str,
        name: &str,
        version: &str,
    ) -> Result<Option<ClientPackageRecord>> {
        self.conn
            .query_row(
                "SELECT client_id, name, version, source, source_hash, interface_hash,
                        binary_hash, target, optimization, compiler_version, abi_version,
                        action_key, created_at
                 FROM client_packages
                 WHERE client_id = ?1 AND name = ?2 AND version = ?3",
                params![client_id, name, version],
                client_package_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn client_packages(&self, client_id: &str) -> Result<Vec<ClientPackageRecord>> {
        let mut statement = self.conn.prepare(
            "SELECT client_id, name, version, source, source_hash, interface_hash,
                    binary_hash, target, optimization, compiler_version, abi_version,
                    action_key, created_at
             FROM client_packages WHERE client_id = ?1
             ORDER BY name, version",
        )?;
        let rows = statement.query_map(params![client_id], client_package_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    pub fn package_references(&self) -> Result<Vec<PackageReference>> {
        let mut statement = self.conn.prepare(
            "SELECT name, version, COUNT(*) FROM client_packages
             GROUP BY name, version ORDER BY name, version",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(PackageReference {
                name: row.get(0)?,
                version: row.get(1)?,
                clients: row.get::<_, i64>(2)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Every client reference for a package version, including its requested
    /// binary variant. Used by the manager to prepare or audit a dependency.
    pub fn package_reference_records(
        &self,
        name: &str,
        version: &str,
    ) -> Result<Vec<ClientPackageRecord>> {
        let mut statement = self.conn.prepare(
            "SELECT client_id, name, version, source, source_hash, interface_hash,
                    binary_hash, target, optimization, compiler_version, abi_version,
                    action_key, created_at
             FROM client_packages WHERE name = ?1 AND version = ?2
             ORDER BY client_id",
        )?;
        let rows = statement.query_map(params![name, version], client_package_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn add_client_module(
        &mut self,
        client_id: &str,
        module: &str,
        content_hash: &str,
        interface_hash: Option<&str>,
        binary_hash: Option<&str>,
        now: Timestamp,
    ) -> Result<ClientModuleRecord> {
        if module.trim().is_empty() {
            return Err(DbError::Invalid(
                "module name must not be empty".to_string(),
            ));
        }
        for hash in [Some(content_hash), interface_hash, binary_hash]
            .into_iter()
            .flatten()
        {
            saqima_common::ContentHash::from_hex(hash)
                .map_err(|error| DbError::Invalid(format!("invalid hash `{hash}`: {error}")))?;
        }
        match self.client(client_id)? {
            None => return Err(DbError::ClientNotFound(client_id.to_string())),
            Some(client) if client.state == "offline" => {
                return Err(DbError::Invalid(format!(
                    "client `{client_id}` is offline; register again"
                )));
            }
            Some(_) => {}
        }
        self.conn.execute(
            "INSERT INTO client_modules(
                 client_id, module, content_hash, interface_hash, binary_hash, created_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(client_id, module) DO UPDATE SET
                 content_hash = excluded.content_hash,
                 interface_hash = COALESCE(excluded.interface_hash, client_modules.interface_hash),
                 binary_hash = COALESCE(excluded.binary_hash, client_modules.binary_hash)",
            params![
                client_id,
                module,
                content_hash,
                interface_hash,
                binary_hash,
                now
            ],
        )?;
        self.client_module(client_id, module)?
            .ok_or_else(|| DbError::Invalid("module reference was not stored".to_string()))
    }

    pub fn remove_client_module(&mut self, client_id: &str, module: &str) -> Result<bool> {
        let removed = self.conn.execute(
            "DELETE FROM client_modules WHERE client_id = ?1 AND module = ?2",
            params![client_id, module],
        )?;
        Ok(removed > 0)
    }

    /// Replace a client's scanned module set. Modules that disappeared from
    /// the repository are removed from the reference graph; reported interface
    /// and binary hashes for surviving modules are preserved because a source
    /// scan can only observe source content.
    pub fn sync_client_modules(
        &mut self,
        client_id: &str,
        modules: &[(String, String)],
        now: Timestamp,
    ) -> Result<(usize, usize)> {
        let Some(client) = self.client(client_id)? else {
            return Err(DbError::ClientNotFound(client_id.to_string()));
        };
        // A reconcile scan may have started before an explicit delete. Never
        // resurrect references for an offline client.
        if client.state == "offline" {
            return Ok((0, 0));
        }
        let existing = self.client_modules(client_id)?;
        let keep = modules
            .iter()
            .map(|(module, _)| module.as_str())
            .collect::<std::collections::HashSet<_>>();
        let mut removed = 0;
        let tx = self.conn.transaction()?;
        for record in &existing {
            if !keep.contains(record.module.as_str()) {
                removed += tx.execute(
                    "DELETE FROM client_modules WHERE client_id = ?1 AND module = ?2",
                    params![client_id, record.module],
                )?;
            }
        }
        for (module, content_hash) in modules {
            if module.trim().is_empty() {
                continue;
            }
            saqima_common::ContentHash::from_hex(content_hash).map_err(|error| {
                DbError::Invalid(format!("invalid hash `{content_hash}`: {error}"))
            })?;
            tx.execute(
                "INSERT INTO client_modules(
                     client_id, module, content_hash, interface_hash, binary_hash, created_at
                 ) VALUES(?1, ?2, ?3, NULL, NULL, ?4)
                 ON CONFLICT(client_id, module) DO UPDATE SET
                     content_hash = excluded.content_hash",
                params![client_id, module, content_hash, now],
            )?;
        }
        tx.commit()?;
        Ok((modules.len(), removed))
    }

    pub fn client_module(
        &self,
        client_id: &str,
        module: &str,
    ) -> Result<Option<ClientModuleRecord>> {
        self.conn
            .query_row(
                "SELECT client_id, module, content_hash, interface_hash, binary_hash, created_at
                 FROM client_modules WHERE client_id = ?1 AND module = ?2",
                params![client_id, module],
                client_module_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn client_modules(&self, client_id: &str) -> Result<Vec<ClientModuleRecord>> {
        let mut statement = self.conn.prepare(
            "SELECT client_id, module, content_hash, interface_hash, binary_hash, created_at
             FROM client_modules WHERE client_id = ?1 ORDER BY module",
        )?;
        let rows = statement.query_map(params![client_id], client_module_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    pub fn module_references(&self) -> Result<Vec<ModuleReference>> {
        let mut statement = self.conn.prepare(
            "SELECT module, COUNT(*) FROM client_modules
             GROUP BY module ORDER BY module",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(ModuleReference {
                module: row.get(0)?,
                clients: row.get::<_, i64>(1)? as u64,
            })
        })?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Release clients that have stayed suspect past the grace period.
    pub fn release_suspect_clients(&mut self, now: Timestamp, grace_secs: i64) -> Result<usize> {
        // The grace period starts when the client becomes suspect, not when its
        // last heartbeat was seen. Using `last_seen` here would release a
        // default-configured client (lease 1 h, grace 5 min) in the very first
        // reconcile pass.
        let cutoff = now.saturating_sub(grace_secs);
        let ids = {
            let mut statement = self.conn.prepare(
                "SELECT id FROM clients
                 WHERE state = 'suspect' AND COALESCE(suspect_at, last_seen) <= ?1
                 ORDER BY id",
            )?;
            let rows = statement.query_map(params![cutoff], |row| row.get::<_, String>(0))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        for id in &ids {
            self.release_client(id)?;
        }
        Ok(ids.len())
    }

    /// Release every root owned by a client. Used when a repo is deleted or a
    /// client is explicitly removed. Client rows are retained for audit.
    pub fn release_client(&mut self, client_id: &str) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let roots = tx.execute("DELETE FROM roots WHERE owner_id = ?1", params![client_id])?;
        tx.execute(
            "DELETE FROM leases WHERE client_id = ?1",
            params![client_id],
        )?;
        tx.execute(
            "DELETE FROM client_packages WHERE client_id = ?1",
            params![client_id],
        )?;
        tx.execute(
            "DELETE FROM client_modules WHERE client_id = ?1",
            params![client_id],
        )?;
        tx.execute("DELETE FROM repos WHERE client_id = ?1", params![client_id])?;
        tx.execute(
            "DELETE FROM client_mounts WHERE client_id = ?1",
            params![client_id],
        )?;
        tx.execute(
            "UPDATE clients SET state = 'offline', suspect_at = NULL WHERE id = ?1",
            params![client_id],
        )?;
        tx.commit()?;
        Ok(roots)
    }

    /// Remove expired lease roots and lease rows. Pins never expire
    /// automatically.
    pub fn expire_leases(&mut self, now: Timestamp) -> Result<usize> {
        let tx = self.conn.transaction()?;
        let roots = tx.execute(
            "DELETE FROM roots
             WHERE kind = 'lease' AND expires_at > 0 AND expires_at <= ?1",
            params![now],
        )?;
        let leases = tx.execute(
            "DELETE FROM leases WHERE expires_at > 0 AND expires_at <= ?1",
            params![now],
        )?;
        tx.commit()?;
        Ok(roots + leases)
    }

    // -----------------------------------------------------------------
    // Artifacts and roots
    // -----------------------------------------------------------------

    pub fn upsert_artifact(&mut self, artifact: &ArtifactRecord) -> Result<()> {
        self.conn.execute(
            "INSERT INTO artifacts(
                id, content_hash, kind, size, action_key, state,
                created_at, last_used, trashed_at, recompute_cost_ms, access_count, network_fetch_cost_ms
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)
             ON CONFLICT(id) DO UPDATE SET
                size = excluded.size,
                action_key = CASE WHEN excluded.action_key IS NOT NULL
                                  THEN excluded.action_key
                                  ELSE artifacts.action_key END,
                state = excluded.state,
                last_used = MAX(artifacts.last_used, excluded.last_used),
                trashed_at = excluded.trashed_at,
                recompute_cost_ms = MAX(artifacts.recompute_cost_ms, excluded.recompute_cost_ms),
                access_count = MAX(artifacts.access_count, excluded.access_count),
                network_fetch_cost_ms = MAX(artifacts.network_fetch_cost_ms, excluded.network_fetch_cost_ms)",
            params![
                artifact.id,
                artifact.content_hash,
                artifact.kind,
                artifact.size as i64,
                artifact.action_key,
                artifact.state,
                artifact.created_at,
                artifact.last_used,
                artifact.trashed_at,
                artifact.recompute_cost_ms as i64,
                artifact.access_count as i64,
                artifact.network_fetch_cost_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn get_artifact_by_hash(&self, content_hash: &str) -> Result<Option<ArtifactRecord>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, size, action_key, state,
                        created_at, last_used, trashed_at, recompute_cost_ms, access_count, network_fetch_cost_ms
                 FROM artifacts WHERE content_hash = ?1
                 ORDER BY CASE WHEN state = 'ready' THEN 0 ELSE 1 END,
                          created_at DESC
                 LIMIT 1",
                params![content_hash],
                artifact_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    /// Record a read for LRU/cost-aware GC. Only ready artifacts are touched;
    /// touching trash must not postpone its purge.
    pub fn touch_artifact(&mut self, artifact_id: &str, now: Timestamp) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE artifacts SET last_used = ?1, access_count = access_count + 1
             WHERE id = ?2 AND state = 'ready'",
            params![now, artifact_id],
        )? > 0)
    }

    /// Touch every ready artifact row that shares a content hash. A single
    /// object can be registered under multiple artifact kinds (for example an
    /// interface and a source bundle with identical bytes).
    pub fn touch_artifact_hash(&mut self, content_hash: &str, now: Timestamp) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE artifacts SET last_used = ?1, access_count = access_count + 1
             WHERE content_hash = ?2 AND state = 'ready'",
            params![now, content_hash],
        )?)
    }

    pub fn artifact(&self, id: &str) -> Result<Option<ArtifactRecord>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, size, action_key, state,
                        created_at, last_used, trashed_at, recompute_cost_ms, access_count, network_fetch_cost_ms
                 FROM artifacts WHERE id = ?1",
                params![id],
                artifact_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn find_artifact_by_action_key(
        &self,
        action_key: &str,
        kind: Option<&str>,
    ) -> Result<Option<ArtifactRecord>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, size, action_key, state,
                        created_at, last_used, trashed_at, recompute_cost_ms, access_count, network_fetch_cost_ms
                 FROM artifacts
                 WHERE action_key = ?1 AND state = 'ready'
                   AND (?2 IS NULL OR kind = ?2)
                 ORDER BY created_at DESC LIMIT 1",
                params![action_key, kind],
                artifact_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    /// Whether any artifact row still references these bytes. Used before
    /// deleting a CAS object shared by several artifact kinds.
    pub fn artifact_hash_exists(&self, content_hash: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT 1 FROM artifacts WHERE content_hash = ?1 LIMIT 1",
                params![content_hash],
                |_| Ok(true),
            )
            .optional()
            .map(|value| value.unwrap_or(false))
            .map_err(DbError::from)
    }

    pub fn list_artifacts(&self, limit: u32) -> Result<Vec<ArtifactRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, content_hash, kind, size, action_key, state,
                    created_at, last_used, trashed_at, recompute_cost_ms, access_count, network_fetch_cost_ms
             FROM artifacts ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], artifact_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    pub fn add_artifact_dep(&mut self, from_artifact: &str, to_artifact: &str) -> Result<()> {
        if from_artifact == to_artifact {
            return Err(DbError::Invalid(
                "an artifact cannot depend on itself".to_string(),
            ));
        }
        if self.artifact(from_artifact)?.is_none() {
            return Err(DbError::Invalid(format!(
                "artifact `{from_artifact}` does not exist"
            )));
        }
        if self.artifact(to_artifact)?.is_none() {
            return Err(DbError::Invalid(format!(
                "artifact `{to_artifact}` does not exist"
            )));
        }
        self.conn.execute(
            "INSERT OR IGNORE INTO artifact_deps(from_artifact, to_artifact)
             VALUES(?1, ?2)",
            params![from_artifact, to_artifact],
        )?;
        Ok(())
    }

    /// Direct dependencies of an artifact (the objects it was built from).
    pub fn artifact_deps(&self, from_artifact: &str) -> Result<Vec<String>> {
        let mut statement = self.conn.prepare(
            "SELECT to_artifact FROM artifact_deps
             WHERE from_artifact = ?1 ORDER BY to_artifact",
        )?;
        let rows = statement.query_map(params![from_artifact], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Reverse dependency lookup: every artifact that directly depends on the
    /// requested object.
    pub fn artifact_dependents(&self, to_artifact: &str) -> Result<Vec<String>> {
        let mut statement = self.conn.prepare(
            "SELECT from_artifact FROM artifact_deps
             WHERE to_artifact = ?1 ORDER BY from_artifact",
        )?;
        let rows = statement.query_map(params![to_artifact], |row| row.get(0))?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Upsert a target/optimization variant record for an existing object.
    pub fn add_artifact_variant(&mut self, variant: &ArtifactVariantRecord) -> Result<()> {
        if variant.kind.trim().is_empty() {
            return Err(DbError::Invalid(
                "artifact kind must not be empty".to_string(),
            ));
        }
        for hash in [
            Some(variant.content_hash.as_str()),
            variant.interface_hash.as_deref(),
            variant.source_hash.as_deref(),
        ]
        .into_iter()
        .flatten()
        {
            saqima_common::ContentHash::from_hex(hash)
                .map_err(|error| DbError::Invalid(format!("invalid hash `{hash}`: {error}")))?;
        }
        self.conn.execute(
            "INSERT INTO artifact_variants(
                 content_hash, kind, target, optimization, compiler_version,
                 abi_version, interface_hash, source_hash, action_key,
                 created_at, last_used
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)
             ON CONFLICT(content_hash, kind, target, optimization, compiler_version, abi_version)
             DO UPDATE SET
                 interface_hash = COALESCE(excluded.interface_hash, artifact_variants.interface_hash),
                 source_hash = COALESCE(excluded.source_hash, artifact_variants.source_hash),
                 action_key = COALESCE(excluded.action_key, artifact_variants.action_key),
                 last_used = MAX(artifact_variants.last_used, excluded.last_used)",
            params![
                variant.content_hash,
                variant.kind,
                variant.target,
                variant.optimization,
                variant.compiler_version,
                variant.abi_version as i64,
                variant.interface_hash,
                variant.source_hash,
                variant.action_key,
                variant.created_at,
                variant.last_used,
            ],
        )?;
        Ok(())
    }

    pub fn artifact_variants(&self, content_hash: &str) -> Result<Vec<ArtifactVariantRecord>> {
        let mut statement = self.conn.prepare(
            "SELECT content_hash, kind, target, optimization, compiler_version,
                    abi_version, interface_hash, source_hash, action_key,
                    created_at, last_used
             FROM artifact_variants WHERE content_hash = ?1
             ORDER BY kind, target, optimization, compiler_version, abi_version",
        )?;
        let rows = statement.query_map(params![content_hash], artifact_variant_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Select the newest matching variant for an action key. Empty filter
    /// fields are wildcards.
    #[allow(clippy::too_many_arguments)]
    pub fn find_variant_by_action_key(
        &self,
        action_key: &str,
        kind: &str,
        target: Option<&str>,
        optimization: Option<&str>,
        compiler_version: Option<&str>,
        abi_version: Option<u32>,
    ) -> Result<Option<ArtifactVariantRecord>> {
        self.conn
            .query_row(
                "SELECT v.content_hash, v.kind, v.target, v.optimization,
                        v.compiler_version, v.abi_version, v.interface_hash,
                        v.source_hash, v.action_key, v.created_at, v.last_used
                 FROM artifact_variants v
                 JOIN artifacts a ON a.content_hash = v.content_hash AND a.kind = v.kind
                 WHERE v.action_key = ?1 AND v.kind = ?2 AND a.state = 'ready'
                   AND (?3 IS NULL OR v.target = ?3)
                   AND (?4 IS NULL OR v.optimization = ?4)
                   AND (?5 IS NULL OR v.compiler_version = ?5)
                   AND (?6 IS NULL OR v.abi_version = ?6)
                 ORDER BY v.created_at DESC LIMIT 1",
                params![
                    action_key,
                    kind,
                    target,
                    optimization,
                    compiler_version,
                    abi_version.map(i64::from)
                ],
                artifact_variant_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    /// Touch a variant after a successful variant-aware cache hit.
    pub fn touch_variant(&mut self, variant: &ArtifactVariantRecord, now: Timestamp) -> Result<()> {
        self.conn.execute(
            "UPDATE artifact_variants SET last_used = ?1
             WHERE content_hash = ?2 AND kind = ?3 AND target = ?4
               AND optimization = ?5 AND compiler_version = ?6 AND abi_version = ?7",
            params![
                now,
                variant.content_hash,
                variant.kind,
                variant.target,
                variant.optimization,
                variant.compiler_version,
                variant.abi_version as i64,
            ],
        )?;
        Ok(())
    }

    pub fn add_root(
        &mut self,
        kind: RootKind,
        owner_id: &str,
        artifact_id: &str,
        now: Timestamp,
        expires_at: Timestamp,
    ) -> Result<String> {
        let id = Uuid::new_v4().to_string();
        self.conn.execute(
            "INSERT INTO roots(id, kind, owner_id, artifact_id, created_at, expires_at)
             VALUES(?1, ?2, ?3, ?4, ?5, ?6)",
            params![id, kind.as_str(), owner_id, artifact_id, now, expires_at],
        )?;
        Ok(id)
    }

    pub fn remove_root(&mut self, root_id: &str) -> Result<bool> {
        Ok(self
            .conn
            .execute("DELETE FROM roots WHERE id = ?1", params![root_id])?
            > 0)
    }

    pub fn root_count(&self) -> Result<u64> {
        self.conn
            .query_row("SELECT COUNT(*) FROM roots", [], |row| row.get::<_, i64>(0))
            .map(|value| value as u64)
            .map_err(DbError::from)
    }

    /// Whether a content hash is already direct-referenced by the client.
    /// Used to avoid double-counting a projected hash during admission.
    pub fn client_references_hash(&self, client_id: &str, content_hash: &str) -> Result<bool> {
        self.conn
            .query_row(
                "SELECT 1 WHERE EXISTS (
                     SELECT 1 FROM client_modules
                     WHERE client_id = ?1 AND (
                        content_hash = ?2 OR interface_hash = ?2 OR binary_hash = ?2
                     )
                 ) OR EXISTS (
                     SELECT 1 FROM client_packages
                     WHERE client_id = ?1 AND (
                        source_hash = ?2 OR interface_hash = ?2 OR binary_hash = ?2
                     )
                 ) OR EXISTS (
                     SELECT 1 FROM roots r
                     JOIN artifacts a ON a.id = r.artifact_id
                     WHERE r.owner_id = ?1 AND a.content_hash = ?2
                 )",
                params![client_id, content_hash],
                |_| Ok(true),
            )
            .optional()
            .map(|value| value.unwrap_or(false))
            .map_err(DbError::from)
    }

    /// Per-tenant reachable storage. `extra_artifact` lets admission check the
    /// projected usage before adding a root.
    pub fn client_usage(
        &self,
        client_id: &str,
        extra_artifact: Option<&str>,
        now: Timestamp,
    ) -> Result<ClientUsage> {
        let (artifacts, bytes) = self.conn.query_row(
            "WITH RECURSIVE
             seeds(id) AS (
                 SELECT artifact_id FROM roots
                 WHERE owner_id = ?1 AND (expires_at = 0 OR expires_at > ?2)
                 UNION
                 SELECT ?3 WHERE ?3 IS NOT NULL
                 UNION
                 SELECT a.id FROM artifacts a
                 WHERE a.content_hash IN (
                     SELECT content_hash FROM client_modules WHERE client_id = ?1
                     UNION SELECT interface_hash FROM client_modules
                       WHERE client_id = ?1 AND interface_hash IS NOT NULL
                     UNION SELECT binary_hash FROM client_modules
                       WHERE client_id = ?1 AND binary_hash IS NOT NULL
                     UNION SELECT source_hash FROM client_packages
                       WHERE client_id = ?1 AND source_hash IS NOT NULL
                     UNION SELECT interface_hash FROM client_packages
                       WHERE client_id = ?1 AND interface_hash IS NOT NULL
                     UNION SELECT binary_hash FROM client_packages
                       WHERE client_id = ?1 AND binary_hash IS NOT NULL
                 )
             ),
             reachable(id) AS (
                 SELECT id FROM seeds
                 UNION
                 SELECT d.to_artifact FROM artifact_deps d
                 JOIN reachable r ON d.from_artifact = r.id
             )
             SELECT COUNT(*), COALESCE(SUM(size), 0) FROM (
                 SELECT a.content_hash, MAX(a.size) AS size
                 FROM artifacts a
                 JOIN reachable r ON r.id = a.id
                 GROUP BY a.content_hash
             )",
            params![client_id, now, extra_artifact],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
        )?;
        Ok(ClientUsage { bytes, artifacts })
    }

    /// Artifacts that are ready but not reachable from any unexpired root.
    /// Ordered cheapest-to-rebuild first, then least-recently used.
    pub fn gc_candidates(&self, now: Timestamp) -> Result<Vec<ArtifactRecord>> {
        self.gc_candidates_with_policy(now, true)
    }

    /// GC candidates under a pin policy. When `pins_protect` is false, pin
    /// roots stop protecting their artifacts, which is how an operator uses
    /// `pins_enabled = false` to reclaim pinned-but-unreferenced data.
    pub fn gc_candidates_with_policy(
        &self,
        now: Timestamp,
        pins_protect: bool,
    ) -> Result<Vec<ArtifactRecord>> {
        let mut stmt = self.conn.prepare(
            "WITH RECURSIVE
             refs(hash) AS (
                 SELECT m.content_hash FROM client_modules m
                 JOIN clients c ON c.id = m.client_id WHERE c.state != 'offline'
                 UNION SELECT m.interface_hash FROM client_modules m
                 JOIN clients c ON c.id = m.client_id
                 WHERE c.state != 'offline' AND m.interface_hash IS NOT NULL
                 UNION SELECT m.binary_hash FROM client_modules m
                 JOIN clients c ON c.id = m.client_id
                 WHERE c.state != 'offline' AND m.binary_hash IS NOT NULL
                 UNION SELECT p.source_hash FROM client_packages p
                 JOIN clients c ON c.id = p.client_id
                 WHERE c.state != 'offline' AND p.source_hash IS NOT NULL
                 UNION SELECT p.interface_hash FROM client_packages p
                 JOIN clients c ON c.id = p.client_id
                 WHERE c.state != 'offline' AND p.interface_hash IS NOT NULL
                 UNION SELECT p.binary_hash FROM client_packages p
                 JOIN clients c ON c.id = p.client_id
                 WHERE c.state != 'offline' AND p.binary_hash IS NOT NULL
             ),
             seeds(id) AS (
                 SELECT a.id FROM artifacts a
                 WHERE a.content_hash IN (SELECT hash FROM refs)
             ),
             reachable(id) AS (
                 SELECT artifact_id FROM roots
                 WHERE (expires_at = 0 OR expires_at > ?1)
                   AND (kind != 'pin' OR ?2 != 0)
                 UNION
                 SELECT id FROM seeds
                 UNION
                 SELECT d.to_artifact
                 FROM artifact_deps d
                 JOIN reachable r ON d.from_artifact = r.id
             )
             SELECT a.id, a.content_hash, a.kind, a.size, a.action_key, a.state,
                    a.created_at, a.last_used, a.trashed_at, a.recompute_cost_ms,
                    a.access_count, a.network_fetch_cost_ms
             FROM artifacts a
             WHERE a.state = 'ready' AND a.id NOT IN (SELECT id FROM reachable)
             ORDER BY a.recompute_cost_ms ASC, a.last_used ASC, a.size DESC",
        )?;
        let rows = stmt.query_map(params![now, i64::from(pins_protect)], artifact_from_row)?;
        let mut candidates = rows
            .collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)?;
        let dependent_counts = self.dependent_counts()?;
        candidates.sort_by(|left, right| {
            let left_score =
                artifact_eviction_score(left, now, *dependent_counts.get(&left.id).unwrap_or(&0));
            let right_score =
                artifact_eviction_score(right, now, *dependent_counts.get(&right.id).unwrap_or(&0));
            left_score
                .total_cmp(&right_score)
                .then_with(|| left.last_used.cmp(&right.last_used))
                .then_with(|| left.id.cmp(&right.id))
        });
        Ok(candidates)
    }

    fn dependent_counts(&self) -> Result<std::collections::HashMap<String, u64>> {
        let mut statement = self
            .conn
            .prepare("SELECT to_artifact, COUNT(*) FROM artifact_deps GROUP BY to_artifact")?;
        let rows = statement.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)? as u64))
        })?;
        let mut counts = std::collections::HashMap::new();
        for row in rows {
            let (id, count) = row?;
            counts.insert(id, count);
        }
        Ok(counts)
    }

    /// Mark unreachable artifacts as trash. This is deliberately reversible;
    /// purging is a separate operation.
    pub fn run_gc(&mut self, now: Timestamp, apply: bool) -> Result<GcReport> {
        self.run_gc_with_policy(now, apply, true)
    }

    pub fn run_gc_with_policy(
        &mut self,
        now: Timestamp,
        apply: bool,
        pins_protect: bool,
    ) -> Result<GcReport> {
        let candidates = self.gc_candidates_with_policy(now, pins_protect)?;
        self.trash_records(&candidates, apply, candidates.len(), now)
    }

    /// Trash only the cheapest unreferenced artifacts needed to satisfy a
    /// byte budget. Pinned/reported artifacts are excluded by gc_candidates.
    pub fn run_gc_to_limit(
        &mut self,
        now: Timestamp,
        max_bytes: u64,
        apply: bool,
    ) -> Result<GcReport> {
        self.run_gc_to_limit_with_policy(now, max_bytes, apply, true)
    }

    pub fn run_gc_to_limit_with_policy(
        &mut self,
        now: Timestamp,
        max_bytes: u64,
        apply: bool,
        pins_protect: bool,
    ) -> Result<GcReport> {
        let candidates = self.gc_candidates_with_policy(now, pins_protect)?;
        // Count each content hash once: source/interface/binary rows can share
        // the same CAS bytes, and quota pressure is about physical storage.
        let total: u64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(size), 0) FROM (
                     SELECT MAX(size) AS size FROM artifacts
                     WHERE state IN ('ready', 'trash')
                     GROUP BY content_hash
                 )",
                [],
                |row| row.get::<_, i64>(0),
            )
            .map(|value| value as u64)?;
        let mut projected = total;
        let mut selected = Vec::new();
        for artifact in candidates {
            if projected <= max_bytes {
                break;
            }
            projected = projected.saturating_sub(artifact.size);
            selected.push(artifact);
        }
        let count = selected.len();
        self.trash_records(&selected, apply, count, now)
    }

    fn trash_records(
        &mut self,
        candidates: &[ArtifactRecord],
        apply: bool,
        candidate_count: usize,
        now: Timestamp,
    ) -> Result<GcReport> {
        let mut trashed = 0;
        if apply {
            let tx = self.conn.transaction()?;
            for artifact in candidates {
                trashed += tx.execute(
                    "UPDATE artifacts SET state = 'trash', trashed_at = ?1
                     WHERE id = ?2 AND state = 'ready'",
                    params![now, artifact.id],
                )?;
            }
            tx.commit()?;
        }
        Ok(GcReport {
            candidates: candidate_count,
            trashed,
            purged: 0,
            reclaimed_bytes: 0,
        })
    }

    /// Revive a trashed artifact when a new root claims it.
    pub fn restore_artifact(&mut self, artifact_id: &str) -> Result<bool> {
        Ok(self.conn.execute(
            "UPDATE artifacts SET state = 'ready', trashed_at = NULL
             WHERE id = ?1 AND state = 'trash'",
            params![artifact_id],
        )? > 0)
    }

    /// Revive every artifact kind that shares a content hash. A fresh client
    /// reference is an access; it must not leave the object half-trashed.
    pub fn restore_artifact_hash(&mut self, content_hash: &str) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE artifacts SET state = 'ready', trashed_at = NULL
             WHERE content_hash = ?1 AND state = 'trash'",
            params![content_hash],
        )?)
    }

    /// Trash artifacts whose grace period has elapsed and which are still not
    /// reachable from roots or active client reports.
    pub fn trash_artifacts(&self, now: Timestamp, grace_secs: i64) -> Result<Vec<ArtifactRecord>> {
        self.trash_artifacts_with_policy(now, grace_secs, true)
    }

    pub fn trash_artifacts_with_policy(
        &self,
        now: Timestamp,
        grace_secs: i64,
        pins_protect: bool,
    ) -> Result<Vec<ArtifactRecord>> {
        let cutoff = now.saturating_sub(grace_secs);
        let mut stmt = self.conn.prepare(
            "WITH RECURSIVE
             refs(hash) AS (
                 SELECT m.content_hash FROM client_modules m
                 JOIN clients c ON c.id = m.client_id WHERE c.state != 'offline'
                 UNION SELECT m.interface_hash FROM client_modules m
                 JOIN clients c ON c.id = m.client_id
                 WHERE c.state != 'offline' AND m.interface_hash IS NOT NULL
                 UNION SELECT m.binary_hash FROM client_modules m
                 JOIN clients c ON c.id = m.client_id
                 WHERE c.state != 'offline' AND m.binary_hash IS NOT NULL
                 UNION SELECT p.source_hash FROM client_packages p
                 JOIN clients c ON c.id = p.client_id
                 WHERE c.state != 'offline' AND p.source_hash IS NOT NULL
                 UNION SELECT p.interface_hash FROM client_packages p
                 JOIN clients c ON c.id = p.client_id
                 WHERE c.state != 'offline' AND p.interface_hash IS NOT NULL
                 UNION SELECT p.binary_hash FROM client_packages p
                 JOIN clients c ON c.id = p.client_id
                 WHERE c.state != 'offline' AND p.binary_hash IS NOT NULL
             ),
             seeds(id) AS (
                 SELECT a.id FROM artifacts a
                 WHERE a.content_hash IN (SELECT hash FROM refs)
             ),
             reachable(id) AS (
                 SELECT artifact_id FROM roots
                 WHERE (expires_at = 0 OR expires_at > ?1)
                   AND (kind != 'pin' OR ?3 != 0)
                 UNION
                 SELECT id FROM seeds
                 UNION
                 SELECT d.to_artifact FROM artifact_deps d
                 JOIN reachable r ON d.from_artifact = r.id
             )
             SELECT a.id, a.content_hash, a.kind, a.size, a.action_key, a.state,
                    a.created_at, a.last_used, a.trashed_at, a.recompute_cost_ms,
                    a.access_count, a.network_fetch_cost_ms
             FROM artifacts a
             WHERE a.state = 'trash' AND a.trashed_at IS NOT NULL
               AND a.trashed_at <= ?2
               AND a.id NOT IN (SELECT id FROM reachable)",
        )?;
        let rows = stmt.query_map(
            params![now, cutoff, i64::from(pins_protect)],
            artifact_from_row,
        )?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Permanently remove trash artifacts older than the grace period.
    pub fn purge_trash(&mut self, now: Timestamp, grace_secs: i64) -> Result<GcReport> {
        self.purge_trash_with_policy(now, grace_secs, true)
    }

    pub fn purge_trash_with_policy(
        &mut self,
        now: Timestamp,
        grace_secs: i64,
        pins_protect: bool,
    ) -> Result<GcReport> {
        let purged = self.trash_artifacts_with_policy(now, grace_secs, pins_protect)?;
        let reclaimed_bytes: u64 = purged.iter().map(|artifact| artifact.size).sum();
        let tx = self.conn.transaction()?;
        for artifact in &purged {
            // Variants have no foreign key because their key is the
            // (hash, kind, target, optimization, compiler) tuple rather than a
            // single artifact id. Remove them together with the artifact row.
            tx.execute(
                "DELETE FROM artifact_variants WHERE content_hash = ?1 AND kind = ?2",
                params![artifact.content_hash, artifact.kind],
            )?;
            tx.execute("DELETE FROM artifacts WHERE id = ?1", params![artifact.id])?;
        }
        tx.commit()?;

        Ok(GcReport {
            candidates: 0,
            trashed: 0,
            purged: purged.len(),
            reclaimed_bytes,
        })
    }

    pub fn stats(&self) -> Result<Stats> {
        let clients = self.count("SELECT COUNT(*) FROM clients")?;
        let active_leases = self.count("SELECT COUNT(*) FROM leases")?;
        let artifacts = self.count("SELECT COUNT(*) FROM artifacts")?;
        let trash_artifacts = self.count("SELECT COUNT(*) FROM artifacts WHERE state = 'trash'")?;
        let roots = self.count("SELECT COUNT(*) FROM roots")?;
        let pin_roots = self.count("SELECT COUNT(*) FROM roots WHERE kind = 'pin'")?;
        let pending_actions =
            self.count("SELECT COUNT(*) FROM build_actions WHERE state IN ('queued', 'running')")?;
        let total_bytes = self.count("SELECT COALESCE(SUM(size), 0) FROM artifacts")?;
        let workers = self.count("SELECT COUNT(*) FROM workers")?;
        let package_references = self.count("SELECT COUNT(*) FROM client_packages")?;
        let module_references = self.count("SELECT COUNT(*) FROM client_modules")?;
        let pending_callbacks =
            self.count("SELECT COUNT(*) FROM callback_outbox WHERE state = 'pending'")?;
        Ok(Stats {
            clients,
            active_leases,
            artifacts,
            trash_artifacts,
            roots,
            pin_roots,
            pending_actions,
            total_bytes,
            workers,
            package_references,
            module_references,
            pending_callbacks,
        })
    }

    fn count(&self, sql: &str) -> Result<u64> {
        self.conn
            .query_row(sql, [], |row| row.get::<_, i64>(0))
            .map(|value| value as u64)
            .map_err(DbError::from)
    }

    // -----------------------------------------------------------------
    // Build actions
    // -----------------------------------------------------------------

    pub fn queue_action(&mut self, action_key: &str, now: Timestamp) -> Result<QueueOutcome> {
        self.queue_action_with_payload(action_key, now, None)
    }

    pub fn queue_action_with_payload(
        &mut self,
        action_key: &str,
        now: Timestamp,
        payload: Option<&str>,
    ) -> Result<QueueOutcome> {
        self.queue_action_with_priority(
            action_key,
            now,
            payload,
            &ActionRequirements::default(),
            ActionPriority::Foreground,
        )
    }

    /// Queue an action together with its admission requirements. Re-queueing a
    /// deduplicated action merges requirements conservatively so a second
    /// client cannot weaken the resources promised to the first waiter.
    pub fn queue_action_with_requirements(
        &mut self,
        action_key: &str,
        now: Timestamp,
        payload: Option<&str>,
        requirements: &ActionRequirements,
    ) -> Result<QueueOutcome> {
        self.queue_action_with_priority(
            action_key,
            now,
            payload,
            requirements,
            ActionPriority::Foreground,
        )
    }

    /// Queue with explicit scheduling priority. A deduplicated action keeps
    /// the highest priority requested by any waiter.
    pub fn queue_action_with_priority(
        &mut self,
        action_key: &str,
        now: Timestamp,
        payload: Option<&str>,
        requirements: &ActionRequirements,
        priority: ActionPriority,
    ) -> Result<QueueOutcome> {
        self.queue_action_with_options(action_key, now, payload, requirements, priority, None, None)
    }

    /// Queue with all scheduler/notification options.
    #[allow(clippy::too_many_arguments)]
    pub fn queue_action_with_options(
        &mut self,
        action_key: &str,
        now: Timestamp,
        payload: Option<&str>,
        requirements: &ActionRequirements,
        priority: ActionPriority,
        callback_url: Option<&str>,
        callback_token: Option<&str>,
    ) -> Result<QueueOutcome> {
        let mut requirements = requirements.clone();
        requirements.normalize();
        requirements.validate().map_err(DbError::Invalid)?;
        let existing: Option<ActionRequirements> = self
            .conn
            .query_row(
                "SELECT required_capabilities, min_cpus, min_memory_mb, require_sandbox, max_threads
                 FROM build_actions WHERE action_key = ?1",
                params![action_key],
                requirements_from_row,
            )
            .optional()?;
        if let Some(mut existing) = existing {
            existing.merge(&requirements);
            let (capabilities, min_cpus, min_memory_mb, require_sandbox, max_threads) =
                encode_requirements(&existing);
            // A failed action can be retried by queueing it again; a running or
            // completed action is only deduplicated.
            self.conn.execute(
                "UPDATE build_actions
                 SET waiters = waiters + 1,
                     -- A deduplicated action must keep its original payload;
                     -- clients can poll the payload and an unauthenticated
                     -- second queue must not replace the source being built.
                     payload = COALESCE(payload, ?2),
                     required_capabilities = ?3,
                     min_cpus = ?4,
                     min_memory_mb = ?5,
                     require_sandbox = ?6,
                     max_threads = ?7,
                     priority = MAX(priority, ?8),
                     callback_url = CASE WHEN state = 'failed' THEN ?9 ELSE callback_url END,
                     callback_token = CASE WHEN state = 'failed' THEN ?10 ELSE callback_token END,
                     state = CASE WHEN state = 'failed' THEN 'queued' ELSE state END,
                     error = CASE WHEN state = 'failed' THEN NULL ELSE error END,
                     worker_id = CASE WHEN state = 'failed' THEN NULL ELSE worker_id END,
                     started_at = CASE WHEN state = 'failed' THEN NULL ELSE started_at END,
                     finished_at = CASE WHEN state = 'failed' THEN NULL ELSE finished_at END,
                     lease_expires_at = CASE WHEN state = 'failed' THEN NULL ELSE lease_expires_at END
                 WHERE action_key = ?1",
                params![
                    action_key,
                    payload,
                    capabilities,
                    min_cpus,
                    min_memory_mb,
                    require_sandbox,
                    max_threads,
                    priority.as_i64(),
                    callback_url,
                    callback_token
                ],
            )?;
            Ok(QueueOutcome::Deduplicated)
        } else {
            let (capabilities, min_cpus, min_memory_mb, require_sandbox, max_threads) =
                encode_requirements(&requirements);
            self.conn.execute(
                "INSERT INTO build_actions(
                     action_key, state, created_at, waiters, payload,
                     required_capabilities, min_cpus, min_memory_mb, require_sandbox,
                     max_threads, priority, callback_url, callback_token
                 ) VALUES(?1, 'queued', ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11)",
                params![
                    action_key,
                    now,
                    payload,
                    capabilities,
                    min_cpus,
                    min_memory_mb,
                    require_sandbox,
                    max_threads,
                    priority.as_i64(),
                    callback_url,
                    callback_token
                ],
            )?;
            Ok(QueueOutcome::New)
        }
    }

    pub fn start_action(
        &mut self,
        action_key: &str,
        worker_id: &str,
        now: Timestamp,
    ) -> Result<()> {
        self.conn.execute(
            "UPDATE build_actions SET state = 'running', worker_id = ?1, started_at = ?2
             WHERE action_key = ?3",
            params![worker_id, now, action_key],
        )?;
        Ok(())
    }

    pub fn complete_action(&mut self, action_key: &str, now: Timestamp) -> Result<()> {
        self.conn.execute(
            "UPDATE build_actions SET state = 'done', finished_at = ?1,
                    lease_expires_at = NULL, error = NULL
             WHERE action_key = ?2",
            params![now, action_key],
        )?;
        Ok(())
    }

    /// Atomically claim the oldest queued action whose requirements the worker
    /// satisfies.
    pub fn claim_action(
        &mut self,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<Option<ActionRecord>> {
        Ok(self
            .claim_action_report(worker_id, now, lease_ttl_secs)?
            .action)
    }

    /// Claim an action and report why queued actions were not admitted. A
    /// non-matching action remains queued; the report lets a worker log a
    /// precise capacity diagnostic instead of polling silently.
    pub fn claim_action_report(
        &mut self,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<ClaimReport> {
        self.claim_action_report_limited(worker_id, now, lease_ttl_secs, None, false)
    }

    /// Claim with a per-host running-action quota and optional live pressure
    /// admission.
    pub fn claim_action_report_limited(
        &mut self,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
        max_actions_per_host: Option<u32>,
        enforce_pressure: bool,
    ) -> Result<ClaimReport> {
        let worker = self
            .worker(worker_id)?
            .ok_or_else(|| DbError::ClientNotFound(worker_id.to_string()))?;
        if worker
            .lease_expires_at
            .is_some_and(|expires_at| expires_at <= now)
        {
            return Err(DbError::Invalid(format!(
                "worker `{worker_id}` lease expired"
            )));
        }
        self.requeue_expired_actions(now)?;
        if let Some(limit) = max_actions_per_host.filter(|limit| *limit > 0) {
            let active: i64 = self.conn.query_row(
                "SELECT COUNT(*) FROM build_actions a
                 JOIN workers w ON a.worker_id = w.id
                 WHERE a.state = 'running' AND w.host = ?1",
                params![worker.host],
                |row| row.get(0),
            )?;
            if active >= limit as i64 {
                return Ok(ClaimReport {
                    action: None,
                    blocked: vec![BlockedAction {
                        action_key: format!("host:{}", worker.host),
                        reason: format!(
                            "host `{}` already has {active} running action(s), quota {limit}",
                            worker.host
                        ),
                    }],
                });
            }
        }
        let queued = {
            let mut statement = self.conn.prepare(
                "SELECT action_key, state, worker_id, created_at,
                        started_at, finished_at, waiters, payload,
                        lease_expires_at, attempts, error,
                        required_capabilities, min_cpus, min_memory_mb, require_sandbox,
                        max_threads, priority, callback_url, callback_token, preempt_requested
                 FROM build_actions
                 WHERE state = 'queued'
                 ORDER BY priority DESC, created_at ASC, rowid ASC",
            )?;
            let rows = statement.query_map([], action_from_row)?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let resources = worker.resources();
        let mut blocked = Vec::new();
        let mut admitted = None;
        let pressure = worker.pressure();
        for action in queued {
            let failure = action
                .requirements
                .admission_failure(&worker.capabilities, &resources)
                .or_else(|| {
                    if enforce_pressure {
                        pressure.admission_failure(&resources, action.requirements.min_memory_mb)
                    } else {
                        None
                    }
                });
            if let Some(reason) = failure {
                blocked.push(BlockedAction {
                    action_key: action.action_key.clone(),
                    reason,
                });
            } else {
                admitted = Some(action);
                break;
            }
        }
        let Some(action) = admitted else {
            self.conn.execute(
                "UPDATE workers SET state = 'idle', last_seen = ?1,
                        lease_expires_at = ?2 WHERE id = ?3",
                params![now, now.saturating_add(lease_ttl_secs), worker_id],
            )?;
            return Ok(ClaimReport {
                action: None,
                blocked,
            });
        };
        let action_key = action.action_key.clone();
        let lease_expires_at = now.saturating_add(lease_ttl_secs);
        let claimed = self.conn.execute(
            "UPDATE build_actions
             SET state = 'running', worker_id = ?1, started_at = ?2,
                 lease_expires_at = ?3, attempts = attempts + 1, error = NULL
             WHERE action_key = ?4 AND state = 'queued'",
            params![worker_id, now, lease_expires_at, action_key],
        )?;
        if claimed == 0 {
            return Ok(ClaimReport {
                action: None,
                blocked,
            });
        }
        self.conn.execute(
            "UPDATE workers SET state = 'busy', last_seen = ?1,
                    lease_expires_at = ?2 WHERE id = ?3",
            params![now, lease_expires_at, worker_id],
        )?;
        Ok(ClaimReport {
            action: self.action(&action_key)?,
            blocked,
        })
    }

    pub fn heartbeat_action(
        &mut self,
        action_key: &str,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<ActionRecord> {
        let lease_expires_at = now.saturating_add(lease_ttl_secs);
        let updated = self.conn.execute(
            "UPDATE build_actions SET lease_expires_at = ?1
             WHERE action_key = ?2 AND worker_id = ?3 AND state = 'running'",
            params![lease_expires_at, action_key, worker_id],
        )?;
        if updated == 0 {
            return Err(DbError::Invalid(format!(
                "action `{action_key}` is not running for worker `{worker_id}`"
            )));
        }
        self.conn.execute(
            "UPDATE workers SET last_seen = ?1, lease_expires_at = ?2 WHERE id = ?3",
            params![now, lease_expires_at, worker_id],
        )?;
        self.action(action_key)?
            .ok_or_else(|| DbError::Invalid(format!("action `{action_key}` vanished")))
    }

    /// Mark one running lower-priority action for preemption when a
    /// higher-priority action is queued and no worker is idle.
    pub fn request_preemption(&mut self, now: Timestamp) -> Result<Vec<String>> {
        let idle: i64 = self.conn.query_row(
            "SELECT COUNT(*) FROM workers
             WHERE state = 'idle'
               AND (lease_expires_at IS NULL OR lease_expires_at > ?1)",
            params![now],
            |row| row.get(0),
        )?;
        if idle > 0 {
            return Ok(Vec::new());
        }
        let candidate: Option<String> = self
            .conn
            .query_row(
                "SELECT r.action_key FROM build_actions r
                 WHERE r.state = 'running' AND r.preempt_requested = 0
                   AND EXISTS (
                       SELECT 1 FROM build_actions q
                       WHERE q.state = 'queued' AND q.priority > r.priority
                   )
                 ORDER BY r.priority ASC, r.started_at ASC, r.rowid ASC
                 LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(action_key) = candidate else {
            return Ok(Vec::new());
        };
        self.conn.execute(
            "UPDATE build_actions SET preempt_requested = 1
             WHERE action_key = ?1 AND state = 'running'",
            params![action_key],
        )?;
        Ok(vec![action_key])
    }

    /// Acknowledge preemption: return the action to the queue so a later claim
    /// can run it. Only the worker holding a requested preemption may do this.
    pub fn preempt_action_by(
        &mut self,
        action_key: &str,
        worker_id: &str,
        now: Timestamp,
    ) -> Result<ActionRecord> {
        let updated = self.conn.execute(
            "UPDATE build_actions
             SET state = 'queued', worker_id = NULL, started_at = NULL,
                 finished_at = NULL, lease_expires_at = NULL,
                 preempt_requested = 0, error = NULL
             WHERE action_key = ?1 AND worker_id = ?2 AND state = 'running'
               AND preempt_requested = 1",
            params![action_key, worker_id],
        )?;
        if updated == 0 {
            return Err(DbError::Invalid(format!(
                "action `{action_key}` is not running for worker `{worker_id}` with a pending preemption"
            )));
        }
        self.conn.execute(
            "UPDATE workers SET state = 'idle', last_seen = ?1 WHERE id = ?2",
            params![now, worker_id],
        )?;
        self.action(action_key)?
            .ok_or_else(|| DbError::Invalid(format!("action `{action_key}` vanished")))
    }

    pub fn complete_action_by(
        &mut self,
        action_key: &str,
        worker_id: &str,
        now: Timestamp,
        success: bool,
        error: Option<&str>,
    ) -> Result<ActionRecord> {
        let state = if success { "done" } else { "failed" };
        let updated = self.conn.execute(
            "UPDATE build_actions
             SET state = ?1, finished_at = ?2, lease_expires_at = NULL, error = ?3
             WHERE action_key = ?4 AND worker_id = ?5 AND state = 'running'
               AND lease_expires_at IS NOT NULL AND lease_expires_at > ?2",
            params![state, now, error, action_key, worker_id],
        )?;
        if updated == 0 {
            let running = self.action(action_key)?.filter(|action| {
                action.state == "running" && action.worker_id.as_deref() == Some(worker_id)
            });
            if running.is_some_and(|action| {
                action
                    .lease_expires_at
                    .is_some_and(|expires_at| expires_at <= now)
            }) {
                return Err(DbError::Invalid(format!(
                    "action `{action_key}` lease expired for worker `{worker_id}`"
                )));
            }
            return Err(DbError::Invalid(format!(
                "action `{action_key}` is not running for worker `{worker_id}`"
            )));
        }
        self.conn.execute(
            "UPDATE workers SET state = 'idle' WHERE id = ?1",
            params![worker_id],
        )?;
        self.action(action_key)?
            .ok_or_else(|| DbError::Invalid(format!("action `{action_key}` vanished")))
    }

    /// Return running actions whose lease expired to the queue and mark their
    /// workers idle. Called by claim and reconcile.
    pub fn requeue_expired_actions(&mut self, now: Timestamp) -> Result<usize> {
        let requeued = self.conn.execute(
            "UPDATE build_actions
             SET state = 'queued', worker_id = NULL, started_at = NULL,
                 lease_expires_at = NULL
             WHERE state = 'running' AND lease_expires_at IS NOT NULL
               AND lease_expires_at <= ?1",
            params![now],
        )?;
        self.conn.execute(
            "UPDATE workers SET state = 'idle'
             WHERE state = 'busy' AND id NOT IN (
                 SELECT worker_id FROM build_actions
                 WHERE state = 'running' AND worker_id IS NOT NULL
             )",
            [],
        )?;
        Ok(requeued)
    }

    pub fn action(&self, action_key: &str) -> Result<Option<ActionRecord>> {
        self.conn
            .query_row(
                "SELECT action_key, state, worker_id, created_at,
                        started_at, finished_at, waiters, payload,
                        lease_expires_at, attempts, error,
                        required_capabilities, min_cpus, min_memory_mb, require_sandbox,
                        max_threads, priority, callback_url, callback_token, preempt_requested
                 FROM build_actions WHERE action_key = ?1",
                params![action_key],
                action_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn list_actions(&self, limit: u32) -> Result<Vec<ActionRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT action_key, state, worker_id, created_at,
                    started_at, finished_at, waiters, payload,
                    lease_expires_at, attempts, error,
                    required_capabilities, min_cpus, min_memory_mb, require_sandbox,
                    max_threads, priority, callback_url, callback_token, preempt_requested
             FROM build_actions ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], action_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    // -----------------------------------------------------------------
    // Workers
    // -----------------------------------------------------------------

    pub fn register_worker(
        &mut self,
        kind: &str,
        endpoint: &str,
        capabilities: &[String],
        now: Timestamp,
    ) -> Result<WorkerRecord> {
        self.register_worker_with_lease(kind, endpoint, capabilities, now, 60)
    }

    pub fn register_worker_with_lease(
        &mut self,
        kind: &str,
        endpoint: &str,
        capabilities: &[String],
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<WorkerRecord> {
        self.register_worker_with_resources(
            kind,
            endpoint,
            capabilities,
            &WorkerResources::default(),
            now,
            lease_ttl_secs,
        )
    }

    /// Register a worker with an explicit CPU/memory/sandbox declaration.
    pub fn register_worker_with_resources(
        &mut self,
        kind: &str,
        endpoint: &str,
        capabilities: &[String],
        resources: &WorkerResources,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<WorkerRecord> {
        self.register_worker_with_host(
            kind,
            endpoint,
            "unknown",
            capabilities,
            resources,
            &WorkerPressure::default(),
            now,
            lease_ttl_secs,
        )
    }

    /// Register a worker with a host identity and initial pressure report.
    #[allow(clippy::too_many_arguments)]
    pub fn register_worker_with_host(
        &mut self,
        kind: &str,
        endpoint: &str,
        host: &str,
        capabilities: &[String],
        resources: &WorkerResources,
        pressure: &WorkerPressure,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<WorkerRecord> {
        resources.validate().map_err(DbError::Invalid)?;
        if host.trim().is_empty() || host.len() > 255 {
            return Err(DbError::Invalid(
                "worker host must be 1..=255 characters".to_string(),
            ));
        }
        let capabilities =
            saqima_common::normalize_capabilities(capabilities).map_err(DbError::Invalid)?;
        let id = Uuid::new_v4().to_string();
        let capabilities = capabilities.join(",");
        let available_memory_mb = if pressure.available_memory_mb == 0 {
            resources.memory_mb
        } else {
            pressure.available_memory_mb
        };
        self.conn.execute(
            "INSERT INTO workers(
                 id, kind, endpoint, capabilities, state, created_at, last_seen,
                 lease_expires_at, cpus, memory_mb, sandbox, host, load_percent,
                 available_memory_mb
             ) VALUES(?1, ?2, ?3, ?4, 'idle', ?5, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                id,
                kind,
                endpoint,
                capabilities,
                now,
                now.saturating_add(lease_ttl_secs),
                resources.cpus,
                resources.memory_mb as i64,
                i64::from(resources.sandbox),
                host,
                pressure.load_percent as i64,
                available_memory_mb as i64
            ],
        )?;
        self.worker(&id)?.ok_or_else(|| DbError::ClientNotFound(id))
    }

    pub fn heartbeat_worker(&mut self, worker_id: &str, now: Timestamp) -> Result<()> {
        self.heartbeat_worker_with_lease(worker_id, now, 60)
    }

    pub fn heartbeat_worker_with_lease(
        &mut self,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<()> {
        let updated = self.conn.execute(
            "UPDATE workers SET last_seen = ?1, lease_expires_at = ?2 WHERE id = ?3",
            params![now, now.saturating_add(lease_ttl_secs), worker_id],
        )?;
        if updated == 0 {
            return Err(DbError::ClientNotFound(worker_id.to_string()));
        }
        // A worker heartbeat is also a liveness signal for the actions it is
        // running. Without this, a legitimately long build would be requeued
        // after one action-lease TTL even while its worker stays healthy.
        self.conn.execute(
            "UPDATE build_actions SET lease_expires_at = ?1
             WHERE worker_id = ?2 AND state = 'running'",
            params![now.saturating_add(lease_ttl_secs), worker_id],
        )?;
        Ok(())
    }

    /// Heartbeat plus live pressure. A zero `available_memory_mb` keeps the
    /// previously reported availability.
    pub fn heartbeat_worker_pressure(
        &mut self,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
        pressure: &WorkerPressure,
    ) -> Result<()> {
        let updated = self.conn.execute(
            "UPDATE workers
             SET last_seen = ?1, lease_expires_at = ?2, load_percent = ?3,
                 available_memory_mb = CASE WHEN ?4 = 0
                     THEN available_memory_mb ELSE ?4 END
             WHERE id = ?5",
            params![
                now,
                now.saturating_add(lease_ttl_secs),
                pressure.load_percent as i64,
                pressure.available_memory_mb as i64,
                worker_id
            ],
        )?;
        if updated == 0 {
            return Err(DbError::ClientNotFound(worker_id.to_string()));
        }
        self.conn.execute(
            "UPDATE build_actions SET lease_expires_at = ?1
             WHERE worker_id = ?2 AND state = 'running'",
            params![now.saturating_add(lease_ttl_secs), worker_id],
        )?;
        Ok(())
    }

    /// Mark workers whose lease elapsed as offline. Actions are requeued by
    /// `requeue_expired_actions`; this only fixes the worker registry view.
    pub fn expire_workers(&mut self, now: Timestamp) -> Result<usize> {
        Ok(self.conn.execute(
            "UPDATE workers SET state = 'offline'
             WHERE state != 'offline' AND lease_expires_at IS NOT NULL
               AND lease_expires_at <= ?1",
            params![now],
        )?)
    }

    pub fn worker(&self, worker_id: &str) -> Result<Option<WorkerRecord>> {
        self.conn
            .query_row(
                "SELECT id, kind, endpoint, capabilities, cpus, memory_mb, sandbox,
                        state, created_at, last_seen, lease_expires_at, host,
                        load_percent, available_memory_mb
                 FROM workers WHERE id = ?1",
                params![worker_id],
                worker_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn list_workers(&self) -> Result<Vec<WorkerRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, endpoint, capabilities, cpus, memory_mb, sandbox,
                    state, created_at, last_seen, lease_expires_at, host,
                    load_percent, available_memory_mb
             FROM workers ORDER BY created_at ASC",
        )?;
        let rows = stmt.query_map([], worker_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }
}

fn action_from_row(row: &Row<'_>) -> rusqlite::Result<ActionRecord> {
    Ok(ActionRecord {
        action_key: row.get(0)?,
        state: row.get(1)?,
        worker_id: row.get(2)?,
        created_at: row.get(3)?,
        started_at: row.get(4)?,
        finished_at: row.get(5)?,
        waiters: row.get::<_, i64>(6)? as u32,
        payload: row.get(7)?,
        lease_expires_at: row.get(8)?,
        attempts: row.get::<_, i64>(9)? as u32,
        error: row.get(10)?,
        requirements: requirements_from_row_at(row, 11)?,
        priority: ActionPriority::from_i64(row.get::<_, i64>(16)?),
        callback_url: row.get(17)?,
        callback_token: row.get(18)?,
        preempt_requested: row.get::<_, i64>(19)? != 0,
    })
}

fn requirements_from_row(row: &Row<'_>) -> rusqlite::Result<ActionRequirements> {
    requirements_from_row_at(row, 0)
}

fn requirements_from_row_at(row: &Row<'_>, offset: usize) -> rusqlite::Result<ActionRequirements> {
    let capabilities: String = row.get(offset)?;
    Ok(ActionRequirements {
        capabilities: if capabilities.is_empty() {
            Vec::new()
        } else {
            capabilities.split(',').map(str::to_string).collect()
        },
        min_cpus: row.get::<_, i64>(offset + 1)? as u32,
        min_memory_mb: row.get::<_, i64>(offset + 2)? as u64,
        sandbox: row.get::<_, i64>(offset + 3)? != 0,
        max_threads: row.get::<_, i64>(offset + 4)? as u32,
    })
}

fn encode_requirements(requirements: &ActionRequirements) -> (String, i64, i64, i64, i64) {
    (
        requirements.capabilities.join(","),
        requirements.min_cpus as i64,
        requirements.min_memory_mb as i64,
        i64::from(requirements.sandbox),
        requirements.max_threads as i64,
    )
}

fn worker_from_row(row: &Row<'_>) -> rusqlite::Result<WorkerRecord> {
    let capabilities: String = row.get(3)?;
    Ok(WorkerRecord {
        id: row.get(0)?,
        kind: row.get(1)?,
        endpoint: row.get(2)?,
        capabilities: if capabilities.is_empty() {
            Vec::new()
        } else {
            capabilities.split(',').map(str::to_string).collect()
        },
        cpus: row.get::<_, i64>(4)? as u32,
        memory_mb: row.get::<_, i64>(5)? as u64,
        sandbox: row.get::<_, i64>(6)? != 0,
        state: row.get(7)?,
        created_at: row.get(8)?,
        last_seen: row.get(9)?,
        lease_expires_at: row.get(10)?,
        host: row.get(11)?,
        load_percent: row.get::<_, i64>(12)? as u32,
        available_memory_mb: row.get::<_, i64>(13)? as u64,
    })
}

fn client_from_row(row: &Row<'_>) -> rusqlite::Result<ClientRecord> {
    let kind: String = row.get(1)?;
    Ok(ClientRecord {
        id: row.get(0)?,
        kind: ClientKind::parse(&kind).map_err(|error| {
            rusqlite::Error::FromSqlConversionFailure(
                1,
                rusqlite::types::Type::Text,
                Box::new(error),
            )
        })?,
        endpoint: row.get(2)?,
        root_path: row.get(3)?,
        state: row.get(4)?,
        created_at: row.get(5)?,
        last_seen: row.get(6)?,
        suspect_at: row.get(7)?,
        lease_expires_at: row.get(8)?,
        same_host: row.get::<_, i64>(9)? != 0,
        outbound_only: row.get::<_, i64>(10)? != 0,
        sandbox: row.get(11)?,
        mounted_paths: Vec::new(),
    })
}

fn client_package_from_row(row: &Row<'_>) -> rusqlite::Result<ClientPackageRecord> {
    Ok(ClientPackageRecord {
        client_id: row.get(0)?,
        name: row.get(1)?,
        version: row.get(2)?,
        source: row.get(3)?,
        source_hash: row.get(4)?,
        interface_hash: row.get(5)?,
        binary_hash: row.get(6)?,
        target: row.get(7)?,
        optimization: row.get(8)?,
        compiler_version: row.get(9)?,
        abi_version: row.get::<_, i64>(10)? as u32,
        action_key: row.get(11)?,
        created_at: row.get(12)?,
    })
}

fn client_module_from_row(row: &Row<'_>) -> rusqlite::Result<ClientModuleRecord> {
    Ok(ClientModuleRecord {
        client_id: row.get(0)?,
        module: row.get(1)?,
        content_hash: row.get(2)?,
        interface_hash: row.get(3)?,
        binary_hash: row.get(4)?,
        created_at: row.get(5)?,
    })
}

fn artifact_variant_from_row(row: &Row<'_>) -> rusqlite::Result<ArtifactVariantRecord> {
    Ok(ArtifactVariantRecord {
        content_hash: row.get(0)?,
        kind: row.get(1)?,
        target: row.get(2)?,
        optimization: row.get(3)?,
        compiler_version: row.get(4)?,
        abi_version: row.get::<_, i64>(5)? as u32,
        interface_hash: row.get(6)?,
        source_hash: row.get(7)?,
        action_key: row.get(8)?,
        created_at: row.get(9)?,
        last_used: row.get(10)?,
    })
}

fn callback_from_row(row: &Row<'_>) -> rusqlite::Result<CallbackDelivery> {
    Ok(CallbackDelivery {
        id: row.get(0)?,
        action_key: row.get(1)?,
        url: row.get(2)?,
        token: row.get(3)?,
        payload: row.get(4)?,
        attempts: row.get::<_, i64>(5)? as u32,
        next_attempt: row.get(6)?,
        state: row.get(7)?,
        last_error: row.get(8)?,
        created_at: row.get(9)?,
    })
}

fn artifact_from_row(row: &Row<'_>) -> rusqlite::Result<ArtifactRecord> {
    Ok(ArtifactRecord {
        id: row.get(0)?,
        content_hash: row.get(1)?,
        kind: row.get(2)?,
        size: row.get::<_, i64>(3)? as u64,
        action_key: row.get(4)?,
        state: row.get(5)?,
        created_at: row.get(6)?,
        last_used: row.get(7)?,
        trashed_at: row.get(8)?,
        recompute_cost_ms: row.get::<_, i64>(9)? as u64,
        access_count: row.get::<_, i64>(10)? as u64,
        network_fetch_cost_ms: row.get::<_, i64>(11)? as u64,
    })
}

const SCHEMA: &str = r#"
CREATE TABLE IF NOT EXISTS schema_meta (
    key TEXT PRIMARY KEY,
    value TEXT NOT NULL
);

CREATE TABLE IF NOT EXISTS clients (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    endpoint TEXT,
    root_path TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'active',
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    suspect_at INTEGER,
    same_host INTEGER NOT NULL DEFAULT 0,
    outbound_only INTEGER NOT NULL DEFAULT 0,
    sandbox TEXT NOT NULL DEFAULT 'none'
);

CREATE TABLE IF NOT EXISTS client_mounts (
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    host_path TEXT NOT NULL,
    client_path TEXT NOT NULL,
    PRIMARY KEY(client_id, host_path, client_path)
);

CREATE TABLE IF NOT EXISTS leases (
    client_id TEXT PRIMARY KEY REFERENCES clients(id) ON DELETE CASCADE,
    expires_at INTEGER NOT NULL,
    last_heartbeat INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS client_packages (
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    version TEXT NOT NULL,
    source TEXT NOT NULL DEFAULT '',
    source_hash TEXT,
    interface_hash TEXT,
    binary_hash TEXT,
    target TEXT NOT NULL DEFAULT '',
    optimization TEXT NOT NULL DEFAULT '',
    compiler_version TEXT NOT NULL DEFAULT '',
    abi_version INTEGER NOT NULL DEFAULT 0,
    action_key TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(client_id, name, version)
);

CREATE TABLE IF NOT EXISTS client_modules (
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    module TEXT NOT NULL,
    content_hash TEXT NOT NULL,
    interface_hash TEXT,
    binary_hash TEXT,
    created_at INTEGER NOT NULL,
    PRIMARY KEY(client_id, module)
);

CREATE TABLE IF NOT EXISTS callback_outbox (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    action_key TEXT NOT NULL,
    url TEXT NOT NULL,
    token TEXT,
    payload TEXT NOT NULL,
    attempts INTEGER NOT NULL DEFAULT 0,
    next_attempt INTEGER NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending',
    last_error TEXT,
    created_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS repos (
    id TEXT PRIMARY KEY,
    client_id TEXT NOT NULL REFERENCES clients(id) ON DELETE CASCADE,
    path TEXT NOT NULL,
    vcs_commit TEXT,
    manifest_hash TEXT
);

CREATE TABLE IF NOT EXISTS artifacts (
    id TEXT PRIMARY KEY,
    content_hash TEXT NOT NULL,
    kind TEXT NOT NULL,
    size INTEGER NOT NULL,
    action_key TEXT,
    state TEXT NOT NULL DEFAULT 'ready',
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL,
    trashed_at INTEGER,
    recompute_cost_ms INTEGER NOT NULL DEFAULT 0,
    access_count INTEGER NOT NULL DEFAULT 0,
    network_fetch_cost_ms INTEGER NOT NULL DEFAULT 0,
    UNIQUE(kind, content_hash)
);

CREATE TABLE IF NOT EXISTS artifact_deps (
    from_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    to_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY(from_artifact, to_artifact)
);

CREATE TABLE IF NOT EXISTS artifact_variants (
    content_hash TEXT NOT NULL,
    kind TEXT NOT NULL,
    target TEXT NOT NULL DEFAULT '',
    optimization TEXT NOT NULL DEFAULT '',
    compiler_version TEXT NOT NULL DEFAULT '',
    abi_version INTEGER NOT NULL DEFAULT 0,
    interface_hash TEXT,
    source_hash TEXT,
    action_key TEXT,
    created_at INTEGER NOT NULL,
    last_used INTEGER NOT NULL,
    PRIMARY KEY(content_hash, kind, target, optimization, compiler_version, abi_version)
);

CREATE TABLE IF NOT EXISTS roots (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    owner_id TEXT NOT NULL,
    artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS build_actions (
    action_key TEXT PRIMARY KEY,
    state TEXT NOT NULL,
    worker_id TEXT,
    created_at INTEGER NOT NULL,
    started_at INTEGER,
    finished_at INTEGER,
    waiters INTEGER NOT NULL DEFAULT 1,
    payload TEXT,
    lease_expires_at INTEGER,
    attempts INTEGER NOT NULL DEFAULT 0,
    error TEXT,
    required_capabilities TEXT NOT NULL DEFAULT '',
    min_cpus INTEGER NOT NULL DEFAULT 0,
    min_memory_mb INTEGER NOT NULL DEFAULT 0,
    require_sandbox INTEGER NOT NULL DEFAULT 0,
    max_threads INTEGER NOT NULL DEFAULT 0,
    priority INTEGER NOT NULL DEFAULT 1,
    callback_url TEXT,
    callback_token TEXT,
    preempt_requested INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE IF NOT EXISTS workers (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    capabilities TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'idle',
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    lease_expires_at INTEGER,
    cpus INTEGER NOT NULL DEFAULT 1,
    memory_mb INTEGER NOT NULL DEFAULT 1024,
    sandbox INTEGER NOT NULL DEFAULT 0,
    host TEXT NOT NULL DEFAULT 'unknown',
    load_percent INTEGER NOT NULL DEFAULT 0,
    available_memory_mb INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX IF NOT EXISTS idx_artifacts_content ON artifacts(content_hash);
CREATE INDEX IF NOT EXISTS idx_artifacts_action ON artifacts(action_key);
CREATE INDEX IF NOT EXISTS idx_artifacts_state ON artifacts(state);
CREATE INDEX IF NOT EXISTS idx_roots_artifact ON roots(artifact_id);
CREATE INDEX IF NOT EXISTS idx_roots_owner ON roots(owner_id);
CREATE INDEX IF NOT EXISTS idx_roots_expiry ON roots(expires_at);
CREATE INDEX IF NOT EXISTS idx_deps_to ON artifact_deps(to_artifact);
CREATE INDEX IF NOT EXISTS idx_variants_action ON artifact_variants(action_key);
CREATE INDEX IF NOT EXISTS idx_variants_hash ON artifact_variants(content_hash);
CREATE INDEX IF NOT EXISTS idx_actions_state ON build_actions(state);
"#;

#[cfg(test)]
mod tests {
    use super::*;

    fn artifact(hash: &str, kind: &str, size: u64, now: Timestamp) -> ArtifactRecord {
        ArtifactRecord::new(
            saqima_common::ContentHash::new(saqima_common::hash_str(hash)),
            kind,
            size,
            now,
        )
    }

    #[test]
    fn client_registration_and_heartbeat() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(ClientKind::Native, None, "/tmp/repo", 100, 60)
            .unwrap();
        assert_eq!(client.state, "active");
        assert_eq!(client.lease_expires_at, Some(160));
        assert_eq!(db.list_clients().unwrap().len(), 1);

        let expires = db.heartbeat(&client.id, 200, 60).unwrap();
        assert_eq!(expires, 260);
        let refreshed = db.client(&client.id).unwrap().unwrap();
        assert_eq!(refreshed.last_seen, 200);
        assert_eq!(refreshed.lease_expires_at, Some(260));
    }

    #[test]
    fn client_capabilities_and_mounts_roundtrip_and_release() {
        let mut db = Database::open_in_memory().unwrap();
        let capabilities = ClientCapabilities {
            same_host: false,
            outbound_only: true,
            sandbox: "docker".to_string(),
            mounted_paths: vec![ClientPathMapping {
                host_path: "/host/project".to_string(),
                client_path: "/workspace".to_string(),
            }],
        };
        let client = db
            .register_client_with_capabilities(
                ClientKind::LocalDocker,
                None,
                "/workspace",
                &capabilities,
                100,
                60,
            )
            .unwrap();
        assert!(client.outbound_only);
        assert!(!client.same_host);
        assert_eq!(client.sandbox, "docker");
        assert_eq!(client.mounted_paths, capabilities.mounted_paths);
        assert_eq!(
            db.list_clients().unwrap()[0].mounted_paths,
            capabilities.mounted_paths
        );
        db.release_client(&client.id).unwrap();
        assert!(db.client_mounts(&client.id).unwrap().is_empty());
    }

    #[test]
    fn lease_expiry_releases_lease_roots() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(
                ClientKind::Remote,
                Some("http://agent".into()),
                "/srv/repo",
                100,
                10,
            )
            .unwrap();
        let artifact = artifact("a", "object", 10, 100);
        db.upsert_artifact(&artifact).unwrap();
        db.add_root(RootKind::Lease, &client.id, &artifact.id, 100, 110)
            .unwrap();
        assert!(db.gc_candidates(105).unwrap().is_empty());

        db.expire_leases(120).unwrap();
        assert_eq!(db.root_count().unwrap(), 0);
        assert_eq!(db.gc_candidates(120).unwrap().len(), 1);
    }

    #[test]
    fn reachability_protects_transitive_dependencies() {
        let mut db = Database::open_in_memory().unwrap();
        let now = 100;
        let root = artifact("root", "binary", 30, now);
        let middle = artifact("middle", "object", 20, now);
        let leaf = artifact("leaf", "interface", 10, now);
        let orphan = artifact("orphan", "object", 5, now);
        for item in [&root, &middle, &leaf, &orphan] {
            db.upsert_artifact(item).unwrap();
        }
        db.add_artifact_dep(&root.id, &middle.id).unwrap();
        db.add_artifact_dep(&middle.id, &leaf.id).unwrap();
        db.add_root(RootKind::Pin, "user", &root.id, now, 0)
            .unwrap();

        let candidates = db.gc_candidates(now).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(candidates[0].id, orphan.id);
    }

    #[test]
    fn expired_root_makes_the_whole_chain_collectable() {
        let mut db = Database::open_in_memory().unwrap();
        let now = 100;
        let root = artifact("root", "binary", 30, now);
        let dep = artifact("dep", "object", 20, now);
        db.upsert_artifact(&root).unwrap();
        db.upsert_artifact(&dep).unwrap();
        db.add_artifact_dep(&root.id, &dep.id).unwrap();
        db.add_root(RootKind::Lease, "client", &root.id, now, 110)
            .unwrap();
        assert!(db.gc_candidates(105).unwrap().is_empty());
        assert_eq!(db.gc_candidates(120).unwrap().len(), 2);
    }

    #[test]
    fn gc_candidates_are_ordered_by_recompute_cost() {
        let mut db = Database::open_in_memory().unwrap();
        let now = 100;
        let cheap = artifact("cheap", "object", 10, now).with_recompute_cost(10);
        let expensive = artifact("expensive", "object", 10, now).with_recompute_cost(10_000);
        let medium = artifact("medium", "object", 10, now).with_recompute_cost(1_000);
        for item in [&expensive, &cheap, &medium] {
            db.upsert_artifact(item).unwrap();
        }
        let candidates = db.gc_candidates(now).unwrap();
        assert_eq!(candidates[0].id, cheap.id);
        assert_eq!(candidates[1].id, medium.id);
        assert_eq!(candidates[2].id, expensive.id);
    }

    #[test]
    fn cost_aware_score_uses_reuse_network_and_rarity() {
        let now = 10_000;
        let mut base = artifact("score-base", "binary", 100, now);
        base.recompute_cost_ms = 1_000;
        base.last_used = now - 3_600;
        let baseline = artifact_eviction_score(&base, now, 0);
        let mut accessed = base.clone();
        accessed.access_count = 10;
        assert!(artifact_eviction_score(&accessed, now, 0) > baseline);
        let mut networked = base.clone();
        networked.network_fetch_cost_ms = 5_000;
        assert!(artifact_eviction_score(&networked, now, 0) > baseline);
        assert!(artifact_eviction_score(&base, now, 3) > baseline);
        let mut stale = base.clone();
        stale.last_used = now - 10_000;
        assert!(artifact_eviction_score(&stale, now, 0) < baseline);
    }

    #[test]
    fn client_usage_counts_roots_references_and_projected_artifacts() {
        let mut db = Database::open_in_memory().unwrap();
        let first = db
            .register_client(ClientKind::Native, None, "/repo-a", 100, 60)
            .unwrap();
        let second = db
            .register_client(ClientKind::Native, None, "/repo-b", 100, 60)
            .unwrap();
        let a = artifact("usage-a", "object", 10, 100);
        let b = artifact("usage-b", "object", 20, 100);
        db.upsert_artifact(&a).unwrap();
        db.upsert_artifact(&b).unwrap();
        db.add_root(RootKind::Lease, &first.id, &a.id, 100, 160)
            .unwrap();
        assert_eq!(
            db.client_usage(&first.id, None, 100).unwrap(),
            ClientUsage {
                bytes: 10,
                artifacts: 1
            }
        );
        assert_eq!(
            db.client_usage(&first.id, Some(&b.id), 100).unwrap(),
            ClientUsage {
                bytes: 30,
                artifacts: 2
            }
        );
        db.add_client_package_with_artifacts(
            &second.id,
            "math",
            "1.0.0",
            "registry+test",
            None,
            None,
            Some(&b.content_hash),
            "native",
            "release",
            "saqc",
            1,
            None,
            100,
        )
        .unwrap();
        assert_eq!(
            db.client_usage(&second.id, None, 100).unwrap(),
            ClientUsage {
                bytes: 20,
                artifacts: 1
            }
        );
    }

    #[test]
    fn trash_is_reversible_and_purge_removes_bytes() {
        let mut db = Database::open_in_memory().unwrap();
        let now = 100;
        let item = artifact("trash-me", "object", 42, now);
        db.upsert_artifact(&item).unwrap();

        let report = db.run_gc(now, true).unwrap();
        assert_eq!(report.candidates, 1);
        assert_eq!(report.trashed, 1);
        let trashed = db.artifact(&item.id).unwrap().unwrap();
        assert_eq!(trashed.state, "trash");

        let report = db.purge_trash(now + 100, 50).unwrap();
        assert_eq!(report.purged, 1);
        assert_eq!(report.reclaimed_bytes, 42);
        assert!(db.artifact(&item.id).unwrap().is_none());
    }

    #[test]
    fn trash_grace_starts_when_the_artifact_is_trashed() {
        let mut db = Database::open_in_memory().unwrap();
        let item = artifact("old-unused", "object", 10, 0);
        db.upsert_artifact(&item).unwrap();
        assert_eq!(db.run_gc(1_000, true).unwrap().trashed, 1);
        assert_eq!(
            db.artifact(&item.id).unwrap().unwrap().trashed_at,
            Some(1_000)
        );
        assert!(db.trash_artifacts(1_010, 50).unwrap().is_empty());
        assert_eq!(db.trash_artifacts(1_050, 50).unwrap().len(), 1);
    }

    #[test]
    fn pin_protects_an_unreachable_artifact() {
        let mut db = Database::open_in_memory().unwrap();
        let item = artifact("pinned", "binary", 10, 100);
        db.upsert_artifact(&item).unwrap();
        db.add_root(RootKind::Pin, "user", &item.id, 100, 0)
            .unwrap();
        assert!(db.gc_candidates(10_000).unwrap().is_empty());
    }

    #[test]
    fn releasing_a_client_removes_its_roots() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(ClientKind::Native, None, "/repo", 100, 60)
            .unwrap();
        let item = artifact("item", "object", 10, 100);
        db.upsert_artifact(&item).unwrap();
        db.add_root(RootKind::Lease, &client.id, &item.id, 100, 160)
            .unwrap();
        db.add_root(RootKind::Pin, &client.id, &item.id, 100, 0)
            .unwrap();
        assert_eq!(db.release_client(&client.id).unwrap(), 2);
        assert_eq!(db.root_count().unwrap(), 0);
    }

    #[test]
    fn preemption_flags_and_requeues_lower_priority_work() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = db
            .register_worker_with_resources(
                "remote",
                "http://worker",
                &[],
                &WorkerResources::default(),
                100,
                60,
            )
            .unwrap();
        let requirements = ActionRequirements::default();
        db.queue_action_with_priority(
            "background",
            101,
            None,
            &requirements,
            ActionPriority::Background,
        )
        .unwrap();
        let claimed = db
            .claim_action_report(&worker.id, 102, 60)
            .unwrap()
            .action
            .unwrap();
        assert_eq!(claimed.action_key, "background");
        assert!(!claimed.preempt_requested);
        assert!(db.request_preemption(103).unwrap().is_empty());

        db.queue_action_with_priority(
            "foreground",
            104,
            None,
            &requirements,
            ActionPriority::Foreground,
        )
        .unwrap();
        assert_eq!(
            db.request_preemption(105).unwrap(),
            vec!["background".to_string()]
        );
        let flagged = db.action("background").unwrap().unwrap();
        assert!(flagged.preempt_requested);
        assert!(
            db.heartbeat_action("background", &worker.id, 106, 60)
                .unwrap()
                .preempt_requested
        );
        assert!(db.preempt_action_by("background", "other", 107).is_err());

        let requeued = db.preempt_action_by("background", &worker.id, 108).unwrap();
        assert_eq!(requeued.state, "queued");
        assert!(!requeued.preempt_requested);
        assert!(requeued.worker_id.is_none());
        assert_eq!(db.worker(&worker.id).unwrap().unwrap().state, "idle");

        let next = db
            .claim_action_report(&worker.id, 109, 60)
            .unwrap()
            .action
            .unwrap();
        assert_eq!(next.action_key, "foreground");
    }

    #[test]
    fn claims_follow_priority_then_age() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = db
            .register_worker_with_resources(
                "remote",
                "http://worker",
                &[],
                &WorkerResources::default(),
                100,
                60,
            )
            .unwrap();
        let requirements = ActionRequirements::default();
        db.queue_action_with_priority(
            "background",
            101,
            None,
            &requirements,
            ActionPriority::Background,
        )
        .unwrap();
        db.queue_action_with_priority(
            "foreground",
            102,
            None,
            &requirements,
            ActionPriority::Foreground,
        )
        .unwrap();
        db.queue_action_with_priority(
            "interactive",
            103,
            None,
            &requirements,
            ActionPriority::Interactive,
        )
        .unwrap();
        assert_eq!(
            db.claim_action_report(&worker.id, 104, 60)
                .unwrap()
                .action
                .unwrap()
                .action_key,
            "interactive"
        );
        assert_eq!(
            db.claim_action_report(&worker.id, 105, 60)
                .unwrap()
                .action
                .unwrap()
                .action_key,
            "foreground"
        );
        assert_eq!(
            db.claim_action_report(&worker.id, 106, 60)
                .unwrap()
                .action
                .unwrap()
                .action_key,
            "background"
        );
    }

    #[test]
    fn client_package_references_are_counted_and_released() {
        let mut db = Database::open_in_memory().unwrap();
        let first = db
            .register_client(ClientKind::Native, None, "/repo-a", 100, 60)
            .unwrap();
        let second = db
            .register_client(ClientKind::Native, None, "/repo-b", 101, 60)
            .unwrap();
        let hash = "11".repeat(32);
        db.add_client_package(
            &first.id,
            "math",
            "1.2.0",
            "registry+test",
            Some(&hash),
            None,
            102,
        )
        .unwrap();
        db.add_client_package(
            &second.id,
            "math",
            "1.2.0",
            "registry+test",
            None,
            None,
            103,
        )
        .unwrap();
        db.add_client_package(&first.id, "core", "1.0.0", "registry+test", None, None, 104)
            .unwrap();

        let references = db.package_references().unwrap();
        let math = references
            .iter()
            .find(|reference| reference.name == "math")
            .unwrap();
        assert_eq!(math.clients, 2);
        assert_eq!(db.client_packages(&first.id).unwrap().len(), 2);

        assert!(db
            .remove_client_package(&second.id, "math", "1.2.0")
            .unwrap());
        let math = db
            .package_references()
            .unwrap()
            .into_iter()
            .find(|reference| reference.name == "math")
            .unwrap();
        assert_eq!(math.clients, 1);

        db.release_client(&second.id).unwrap();
        db.release_client(&first.id).unwrap();
        assert!(db.package_references().unwrap().is_empty());
        assert!(db.client_packages(&first.id).unwrap().is_empty());
        assert!(db
            .add_client_package("missing", "x", "1.0.0", "", None, None, 105)
            .is_err());
        assert!(db
            .add_client_package(&first.id, "x", "1.0.0", "", Some("not-hex"), None, 106)
            .is_err());
    }

    #[test]
    fn client_module_references_are_counted_and_released() {
        let mut db = Database::open_in_memory().unwrap();
        let first = db
            .register_client(ClientKind::Native, None, "/repo-a", 100, 60)
            .unwrap();
        let second = db
            .register_client(ClientKind::Native, None, "/repo-b", 101, 60)
            .unwrap();
        let content = "22".repeat(32);
        let interface = "33".repeat(32);
        db.add_client_module(&first.id, "lib.math", &content, Some(&interface), None, 102)
            .unwrap();
        db.add_client_module(&second.id, "lib.math", &content, None, None, 103)
            .unwrap();
        let reference = db
            .module_references()
            .unwrap()
            .into_iter()
            .find(|reference| reference.module == "lib.math")
            .unwrap();
        assert_eq!(reference.clients, 2);
        assert_eq!(db.client_modules(&first.id).unwrap().len(), 1);

        db.release_client(&second.id).unwrap();
        let reference = db
            .module_references()
            .unwrap()
            .into_iter()
            .find(|reference| reference.module == "lib.math")
            .unwrap();
        assert_eq!(reference.clients, 1);
        assert!(db.remove_client_module(&first.id, "lib.math").unwrap());
        assert!(db.module_references().unwrap().is_empty());
        assert!(db
            .add_client_module(&first.id, "bad", "not-hex", None, None, 104)
            .is_err());
    }

    #[test]
    fn suspect_clients_are_released_after_grace() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(ClientKind::Native, None, "/repo", 100, 60)
            .unwrap();
        db.add_client_package(
            &client.id,
            "math",
            "1.2.0",
            "registry+test",
            None,
            None,
            101,
        )
        .unwrap();
        assert_eq!(db.mark_suspect_clients(200, 60).unwrap(), 1);
        assert_eq!(db.release_suspect_clients(200, 100).unwrap(), 0);
        assert_eq!(db.client_packages(&client.id).unwrap().len(), 1);
        assert_eq!(db.release_suspect_clients(200, 0).unwrap(), 1);
        assert!(db.client_packages(&client.id).unwrap().is_empty());
        assert_eq!(db.client(&client.id).unwrap().unwrap().state, "offline");
        assert!(db.heartbeat(&client.id, 201, 60).is_err());
        assert_eq!(
            db.sync_client_modules(&client.id, &[("late".to_string(), "00".repeat(32))], 201)
                .unwrap(),
            (0, 0)
        );
        assert!(db.client_modules(&client.id).unwrap().is_empty());
        assert!(db
            .add_client_package(&client.id, "late", "1.0.0", "", None, None, 201)
            .is_err());
    }

    #[test]
    fn build_actions_are_single_flighted() {
        let mut db = Database::open_in_memory().unwrap();
        assert_eq!(db.queue_action("key", 100).unwrap(), QueueOutcome::New);
        assert_eq!(
            db.queue_action("key", 101).unwrap(),
            QueueOutcome::Deduplicated
        );
        db.start_action("key", "worker-1", 102).unwrap();
        db.complete_action("key", 103).unwrap();
        assert_eq!(db.stats().unwrap().pending_actions, 0);
    }

    fn register_test_worker(
        db: &mut Database,
        capabilities: &[&str],
        cpus: u32,
        memory_mb: u64,
        sandbox: bool,
    ) -> WorkerRecord {
        db.register_worker_with_resources(
            "remote",
            "http://worker",
            &capabilities
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>(),
            &WorkerResources::new(cpus, memory_mb, sandbox),
            100,
            60,
        )
        .unwrap()
    }

    fn register_test_worker_on_host(
        db: &mut Database,
        host: &str,
        capabilities: &[&str],
        cpus: u32,
        memory_mb: u64,
        sandbox: bool,
    ) -> WorkerRecord {
        db.register_worker_with_host(
            "remote",
            "http://worker",
            host,
            &capabilities
                .iter()
                .map(|value| value.to_string())
                .collect::<Vec<_>>(),
            &WorkerResources::new(cpus, memory_mb, sandbox),
            &WorkerPressure::new(0, memory_mb),
            100,
            60,
        )
        .unwrap()
    }

    #[test]
    fn per_host_quota_blocks_additional_running_actions() {
        let mut db = Database::open_in_memory().unwrap();
        let first = register_test_worker_on_host(&mut db, "host-a", &[], 4, 4096, false);
        let second = register_test_worker_on_host(&mut db, "host-a", &[], 4, 4096, false);
        let other = register_test_worker_on_host(&mut db, "host-b", &[], 4, 4096, false);
        db.queue_action_with_requirements("one", 101, None, &ActionRequirements::default())
            .unwrap();
        db.queue_action_with_requirements("two", 102, None, &ActionRequirements::default())
            .unwrap();

        let report = db
            .claim_action_report_limited(&first.id, 103, 60, Some(1), false)
            .unwrap();
        assert_eq!(report.action.unwrap().action_key, "one");

        let report = db
            .claim_action_report_limited(&second.id, 104, 60, Some(1), false)
            .unwrap();
        assert!(report.action.is_none());
        assert!(
            report.blocked[0].reason.contains("quota 1"),
            "{:?}",
            report.blocked
        );

        let report = db
            .claim_action_report_limited(&other.id, 105, 60, Some(1), false)
            .unwrap();
        assert_eq!(report.action.unwrap().action_key, "two");
    }

    #[test]
    fn live_pressure_blocks_admission_until_it_recovers() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = register_test_worker_on_host(&mut db, "host-a", &[], 4, 1024, false);
        db.queue_action_with_requirements(
            "heavy",
            101,
            None,
            &ActionRequirements::default().with_memory_mb(512),
        )
        .unwrap();

        db.heartbeat_worker_pressure(&worker.id, 102, 60, &WorkerPressure::new(450, 256))
            .unwrap();
        let report = db
            .claim_action_report_limited(&worker.id, 103, 60, None, true)
            .unwrap();
        assert!(report.action.is_none());
        assert!(
            report.blocked[0].reason.contains("450%")
                || report.blocked[0].reason.contains("only 256 MiB"),
            "{:?}",
            report.blocked
        );

        db.heartbeat_worker_pressure(&worker.id, 104, 60, &WorkerPressure::new(50, 8192))
            .unwrap();
        let report = db
            .claim_action_report_limited(&worker.id, 105, 60, None, true)
            .unwrap();
        assert_eq!(report.action.unwrap().action_key, "heavy");
    }

    #[test]
    fn claims_only_actions_whose_requirements_match() {
        let mut db = Database::open_in_memory().unwrap();
        let small = register_test_worker(&mut db, &["x86_64"], 2, 2048, false);
        let big = register_test_worker(&mut db, &["ARM64", "gpu"], 8, 8192, true);
        assert_eq!(big.capabilities, vec!["arm64", "gpu"]);
        assert_eq!(big.cpus, 8);
        assert!(big.sandbox);

        let requirements = ActionRequirements::default()
            .with_capability("arm64")
            .with_cpus(4)
            .with_memory_mb(4096)
            .with_sandbox(true)
            .with_max_threads(6);
        db.queue_action_with_requirements("sandboxed", 101, Some("{}"), &requirements)
            .unwrap();

        let report = db.claim_action_report(&small.id, 102, 60).unwrap();
        assert!(report.action.is_none());
        assert_eq!(report.blocked.len(), 1);
        assert!(report.blocked[0].reason.contains("arm64"));
        assert_eq!(
            db.action("sandboxed").unwrap().unwrap().state,
            "queued",
            "a rejected action must remain queued"
        );

        let report = db.claim_action_report(&big.id, 102, 60).unwrap();
        let action = report.action.expect("big worker admits the action");
        assert_eq!(action.action_key, "sandboxed");
        assert_eq!(action.state, "running");
        assert_eq!(action.requirements, requirements);
        assert!(report.blocked.is_empty());
    }

    #[test]
    fn admission_skips_blocked_older_actions_and_claims_the_next_match() {
        let mut db = Database::open_in_memory().unwrap();
        let cpu_worker = register_test_worker(&mut db, &["arm64"], 8, 8192, false);
        db.queue_action_with_requirements(
            "needs-gpu",
            100,
            None,
            &ActionRequirements::default().with_capability("gpu"),
        )
        .unwrap();
        db.queue_action_with_requirements(
            "needs-cpu",
            101,
            None,
            &ActionRequirements::default()
                .with_capability("arm64")
                .with_cpus(4),
        )
        .unwrap();

        let report = db.claim_action_report(&cpu_worker.id, 102, 60).unwrap();
        let action = report.action.expect("second action matches");
        assert_eq!(action.action_key, "needs-cpu");
        assert_eq!(report.blocked.len(), 1);
        assert_eq!(report.blocked[0].action_key, "needs-gpu");
        assert!(report.blocked[0].reason.contains("gpu"));
    }

    #[test]
    fn max_threads_limits_claiming_workers_and_survives_roundtrip() {
        let mut db = Database::open_in_memory().unwrap();
        let small = register_test_worker(&mut db, &[], 2, 2048, false);
        db.queue_action_with_requirements(
            "thread-capped",
            100,
            None,
            &ActionRequirements::default().with_max_threads(4),
        )
        .unwrap();
        let report = db.claim_action_report(&small.id, 101, 60).unwrap();
        assert!(report.action.is_none());
        assert!(
            report.blocked[0].reason.contains("4 compiler threads"),
            "{:?}",
            report.blocked
        );
        let action = db.action("thread-capped").unwrap().unwrap();
        assert_eq!(action.requirements.max_threads, 4);

        let large = register_test_worker(&mut db, &[], 4, 2048, false);
        let report = db.claim_action_report(&large.id, 102, 60).unwrap();
        assert_eq!(report.action.unwrap().action_key, "thread-capped");
    }

    #[test]
    fn rejected_action_stays_queued_for_a_later_capable_worker() {
        let mut db = Database::open_in_memory().unwrap();
        let weak = register_test_worker(&mut db, &[], 2, 1024, false);
        db.queue_action_with_requirements(
            "heavy",
            100,
            None,
            &ActionRequirements::default()
                .with_cpus(8)
                .with_memory_mb(4096),
        )
        .unwrap();
        let report = db.claim_action_report(&weak.id, 101, 60).unwrap();
        assert!(report.action.is_none());
        let reason = &report.blocked[0].reason;
        assert!(
            reason.contains("8 CPUs") || reason.contains("4096 MiB"),
            "{reason}"
        );

        let strong = register_test_worker(&mut db, &[], 8, 4096, false);
        let report = db.claim_action_report(&strong.id, 102, 60).unwrap();
        assert_eq!(report.action.unwrap().action_key, "heavy");
    }

    #[test]
    fn requeued_action_merges_requirements_conservatively() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = register_test_worker(&mut db, &["arm64"], 8, 4096, false);
        db.queue_action_with_requirements(
            "merged",
            100,
            None,
            &ActionRequirements::default()
                .with_cpus(2)
                .with_max_threads(2),
        )
        .unwrap();
        db.queue_action_with_requirements(
            "merged",
            101,
            None,
            &ActionRequirements::default()
                .with_capability("gpu")
                .with_memory_mb(2048)
                .with_max_threads(4),
        )
        .unwrap();
        let action = db.action("merged").unwrap().unwrap();
        assert_eq!(action.waiters, 2);
        assert_eq!(action.requirements.min_cpus, 2);
        assert_eq!(action.requirements.min_memory_mb, 2048);
        assert_eq!(action.requirements.max_threads, 4);
        assert_eq!(action.requirements.capabilities, vec!["gpu"]);
        let report = db.claim_action_report(&worker.id, 102, 60).unwrap();
        assert!(report.action.is_none());
        assert!(report.blocked[0].reason.contains("gpu"));
    }

    #[test]
    fn worker_resources_survive_reopen_and_migration_defaults_legacy_rows() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("manager.db");
        {
            let mut db = Database::open(&path).unwrap();
            register_test_worker(&mut db, &["arm64"], 6, 6144, true);
        }
        let db = Database::open(&path).unwrap();
        let workers = db.list_workers().unwrap();
        assert_eq!(workers.len(), 1);
        assert_eq!(workers[0].cpus, 6);
        assert_eq!(workers[0].memory_mb, 6144);
        assert!(workers[0].sandbox);

        let legacy = directory.path().join("legacy.db");
        let connection = Connection::open(&legacy).unwrap();
        connection
            .execute_batch(
                "CREATE TABLE workers (
                    id TEXT PRIMARY KEY,
                    kind TEXT NOT NULL,
                    endpoint TEXT NOT NULL,
                    capabilities TEXT NOT NULL DEFAULT '',
                    state TEXT NOT NULL DEFAULT 'idle',
                    created_at INTEGER NOT NULL,
                    last_seen INTEGER NOT NULL
                 );
                 INSERT INTO workers
                    (id, kind, endpoint, capabilities, state, created_at, last_seen)
                 VALUES ('legacy', 'remote', 'http://worker', 'arm64', 'idle', 1, 1);",
            )
            .unwrap();
        drop(connection);
        let db = Database::open(&legacy).unwrap();
        let worker = db.worker("legacy").unwrap().unwrap();
        assert_eq!(worker.cpus, 1);
        assert_eq!(worker.memory_mb, 1024);
        assert!(!worker.sandbox);
    }

    #[test]
    fn deduplicated_actions_do_not_adopt_a_token_without_a_callback_url() {
        let mut db = Database::open_in_memory().unwrap();
        db.queue_action_with_options(
            "callback-action",
            100,
            None,
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            None,
        )
        .unwrap();
        db.queue_action_with_options(
            "callback-action",
            101,
            None,
            &ActionRequirements::default(),
            ActionPriority::Foreground,
            None,
            Some("secret"),
        )
        .unwrap();
        let action = db.action("callback-action").unwrap().unwrap();
        assert!(action.callback_url.is_none());
        assert!(action.callback_token.is_none());
    }

    #[test]
    fn a_new_reference_restores_a_trashed_object_by_hash() {
        let mut db = Database::open_in_memory().unwrap();
        let item = artifact("restored", "binary", 10, 100);
        db.upsert_artifact(&item).unwrap();
        assert_eq!(db.run_gc(100, true).unwrap().trashed, 1);
        assert_eq!(db.artifact(&item.id).unwrap().unwrap().state, "trash");
        assert_eq!(db.restore_artifact_hash(&item.content_hash).unwrap(), 1);
        assert_eq!(db.artifact(&item.id).unwrap().unwrap().state, "ready");
    }

    #[test]
    fn expired_worker_leases_mark_workers_offline() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = db
            .register_worker_with_lease("remote", "http://worker", &[], 100, 10)
            .unwrap();
        assert_eq!(db.expire_workers(109).unwrap(), 0);
        assert_eq!(db.expire_workers(110).unwrap(), 1);
        assert_eq!(db.worker(&worker.id).unwrap().unwrap().state, "offline");
    }

    #[test]
    fn stats_report_storage_and_counts() {
        let mut db = Database::open_in_memory().unwrap();
        let item = artifact("stats", "object", 99, 100);
        db.upsert_artifact(&item).unwrap();
        let stats = db.stats().unwrap();
        assert_eq!(stats.artifacts, 1);
        assert_eq!(stats.total_bytes, 99);
    }

    #[test]
    fn suspect_grace_starts_when_the_client_becomes_suspect() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(ClientKind::Native, None, "/repo", 100, 3_600)
            .unwrap();
        assert_eq!(db.mark_suspect_clients(4_000, 3_600).unwrap(), 1);
        // The default suspect grace is far shorter than the lease TTL. The
        // client must not be released in the same reconcile pass.
        assert_eq!(db.release_suspect_clients(4_000, 300).unwrap(), 0);
        assert_eq!(db.client(&client.id).unwrap().unwrap().state, "suspect");
        assert_eq!(db.release_suspect_clients(4_300, 300).unwrap(), 1);
        assert_eq!(db.client(&client.id).unwrap().unwrap().state, "offline");
    }

    #[test]
    fn disabling_pins_makes_pinned_artifacts_collectable() {
        let mut db = Database::open_in_memory().unwrap();
        let item = artifact("pinned", "object", 10, 100);
        db.upsert_artifact(&item).unwrap();
        db.add_root(RootKind::Pin, "user", &item.id, 100, 0)
            .unwrap();
        assert!(db.gc_candidates(100).unwrap().is_empty());
        let candidates = db.gc_candidates_with_policy(100, false).unwrap();
        assert_eq!(candidates.len(), 1);
        assert_eq!(db.run_gc_with_policy(100, true, false).unwrap().trashed, 1);
    }

    #[test]
    fn artifact_upsert_preserves_action_key_and_tracks_reads() {
        let mut db = Database::open_in_memory().unwrap();
        let mut item = artifact("reput", "binary", 10, 100);
        item = item.with_action_key("action-1").with_recompute_cost(25);
        db.upsert_artifact(&item).unwrap();
        let mut republished = artifact("reput", "binary", 10, 200);
        republished.recompute_cost_ms = 0;
        db.upsert_artifact(&republished).unwrap();
        let stored = db.artifact(&item.id).unwrap().unwrap();
        assert_eq!(stored.action_key.as_deref(), Some("action-1"));
        assert_eq!(stored.recompute_cost_ms, 25);
        assert!(db.touch_artifact(&item.id, 500).unwrap());
        assert_eq!(db.artifact(&item.id).unwrap().unwrap().last_used, 500);
        let mut retried = artifact("reput", "binary", 10, 600);
        retried = retried.with_action_key("action-2");
        db.upsert_artifact(&retried).unwrap();
        assert_eq!(
            db.artifact(&item.id)
                .unwrap()
                .unwrap()
                .action_key
                .as_deref(),
            Some("action-2")
        );
    }

    #[test]
    fn artifact_variants_and_reverse_dependencies_round_trip() {
        let mut db = Database::open_in_memory().unwrap();
        let source = artifact("source", "source", 10, 100);
        let binary = artifact("binary", "binary", 20, 100);
        db.upsert_artifact(&source).unwrap();
        db.upsert_artifact(&binary).unwrap();
        db.add_artifact_dep(&binary.id, &source.id).unwrap();
        assert_eq!(
            db.artifact_deps(&binary.id).unwrap(),
            vec![source.id.clone()]
        );
        assert_eq!(
            db.artifact_dependents(&source.id).unwrap(),
            vec![binary.id.clone()]
        );
        let mut variant = ArtifactVariantRecord::new(binary.content_hash.clone(), "binary", 100);
        variant.target = "aarch64-apple-darwin".to_string();
        variant.optimization = "release".to_string();
        variant.compiler_version = "saqc 0.1.0".to_string();
        variant.abi_version = 7;
        variant.action_key = Some("action-variant".to_string());
        db.add_artifact_variant(&variant).unwrap();
        let found = db
            .find_variant_by_action_key(
                "action-variant",
                "binary",
                Some("aarch64-apple-darwin"),
                Some("release"),
                Some("saqc 0.1.0"),
                Some(7),
            )
            .unwrap()
            .expect("variant");
        assert_eq!(found.content_hash, binary.content_hash);
        assert_eq!(db.artifact_variants(&binary.content_hash).unwrap().len(), 1);
    }

    #[test]
    fn worker_heartbeat_extends_running_action_leases() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = db
            .register_worker_with_lease("remote", "http://worker", &[], 100, 10)
            .unwrap();
        db.queue_action("long-action", 100).unwrap();
        db.claim_action(&worker.id, 100, 10).unwrap();
        assert_eq!(
            db.action("long-action").unwrap().unwrap().lease_expires_at,
            Some(110)
        );
        db.heartbeat_worker_with_lease(&worker.id, 105, 10).unwrap();
        assert_eq!(
            db.action("long-action").unwrap().unwrap().lease_expires_at,
            Some(115)
        );
    }

    #[test]
    fn expired_action_leases_cannot_be_completed() {
        let mut db = Database::open_in_memory().unwrap();
        let worker = db
            .register_worker_with_lease("remote", "http://worker", &[], 100, 10)
            .unwrap();
        db.queue_action("expired-action", 100).unwrap();
        db.claim_action(&worker.id, 100, 10).unwrap();
        let error = db
            .complete_action_by("expired-action", &worker.id, 111, false, Some("late"))
            .unwrap_err();
        assert!(error.to_string().contains("lease expired"), "{error}");
    }

    #[test]
    fn package_references_protect_transitive_artifact_dependencies() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(ClientKind::Native, None, "/repo", 100, 60)
            .unwrap();
        let source = artifact("dep-source", "source", 10, 100);
        let binary = artifact("dep-binary", "binary", 20, 100);
        db.upsert_artifact(&source).unwrap();
        db.upsert_artifact(&binary).unwrap();
        db.add_artifact_dep(&binary.id, &source.id).unwrap();
        db.add_client_package_with_artifacts(
            &client.id,
            "math",
            "1.0.0",
            "registry+math",
            Some(&source.content_hash),
            None,
            Some(&binary.content_hash),
            "aarch64-apple-darwin",
            "release",
            "saqc 0.1.0",
            7,
            Some("action"),
            100,
        )
        .unwrap();
        assert!(
            db.gc_candidates(100).unwrap().is_empty(),
            "the referenced binary and its source dependency must both survive"
        );
        db.remove_client_package(&client.id, "math", "1.0.0")
            .unwrap();
        assert_eq!(db.gc_candidates(100).unwrap().len(), 2);
    }

    #[test]
    fn module_sync_removes_modules_deleted_from_the_repository() {
        let mut db = Database::open_in_memory().unwrap();
        let client = db
            .register_client(ClientKind::Native, None, "/repo", 100, 60)
            .unwrap();
        let first = saqima_common::ContentHash::new(saqima_common::hash_str("first")).to_hex();
        let second = saqima_common::ContentHash::new(saqima_common::hash_str("second")).to_hex();
        db.sync_client_modules(
            &client.id,
            &[
                ("a".to_string(), first.clone()),
                ("b".to_string(), second.clone()),
            ],
            100,
        )
        .unwrap();
        assert_eq!(db.client_modules(&client.id).unwrap().len(), 2);
        let (kept, removed) = db
            .sync_client_modules(&client.id, &[("a".to_string(), first.clone())], 101)
            .unwrap();
        assert_eq!((kept, removed), (1, 1));
        let modules = db.client_modules(&client.id).unwrap();
        assert_eq!(modules.len(), 1);
        assert_eq!(modules[0].module, "a");
    }
}
