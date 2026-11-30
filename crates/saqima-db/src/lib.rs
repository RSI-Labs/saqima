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
    pub lease_expires_at: Option<Timestamp>,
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
    pub recompute_cost_ms: u64,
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
            recompute_cost_ms: 0,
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

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct GcReport {
    pub candidates: usize,
    pub trashed: usize,
    pub purged: usize,
    pub reclaimed_bytes: u64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Stats {
    pub clients: u64,
    pub active_leases: u64,
    pub artifacts: u64,
    pub trash_artifacts: u64,
    pub roots: u64,
    pub pending_actions: u64,
    pub total_bytes: u64,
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
        self.ensure_column("build_actions", "priority", "INTEGER NOT NULL DEFAULT 1")?;
        self.conn.execute(
            "INSERT INTO schema_meta(key, value) VALUES('schema_version', '9')
             ON CONFLICT(key) DO UPDATE SET value = '9'",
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
        let id = Uuid::new_v4().to_string();
        let root_path = root_path.into();
        let expires_at = now + lease_ttl_secs;
        let tx = self.conn.transaction()?;
        tx.execute(
            "INSERT INTO clients(id, kind, endpoint, root_path, state, created_at, last_seen)
             VALUES(?1, ?2, ?3, ?4, 'active', ?5, ?5)",
            params![id, kind.as_str(), endpoint, root_path, now],
        )?;
        tx.execute(
            "INSERT INTO leases(client_id, expires_at, last_heartbeat)
             VALUES(?1, ?2, ?3)",
            params![id, expires_at, now],
        )?;
        tx.commit()?;
        self.client(&id)?.ok_or_else(|| DbError::ClientNotFound(id))
    }

    pub fn heartbeat(
        &mut self,
        client_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<Timestamp> {
        let expires_at = now + lease_ttl_secs;
        let tx = self.conn.transaction()?;
        let updated = tx.execute(
            "UPDATE clients SET state = 'active', last_seen = ?1 WHERE id = ?2",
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
        self.conn
            .query_row(
                "SELECT c.id, c.kind, c.endpoint, c.root_path, c.state, c.created_at,
                        c.last_seen, l.expires_at
                 FROM clients c LEFT JOIN leases l ON l.client_id = c.id
                 WHERE c.id = ?1",
                params![client_id],
                client_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn list_clients(&self) -> Result<Vec<ClientRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT c.id, c.kind, c.endpoint, c.root_path, c.state, c.created_at,
                    c.last_seen, l.expires_at
             FROM clients c LEFT JOIN leases l ON l.client_id = c.id
             ORDER BY c.created_at ASC",
        )?;
        let rows = stmt.query_map([], client_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Mark clients whose heartbeat is older than the grace period as suspect.
    /// Their roots are *not* deleted yet; expiration does that later.
    pub fn mark_suspect_clients(&mut self, now: Timestamp, grace_secs: i64) -> Result<usize> {
        let cutoff = now - grace_secs;
        let updated = self.conn.execute(
            "UPDATE clients SET state = 'suspect'
             WHERE state = 'active' AND last_seen < ?1",
            params![cutoff],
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
        if name.trim().is_empty() || version.trim().is_empty() {
            return Err(DbError::Invalid(
                "package name and version must not be empty".to_string(),
            ));
        }
        for hash in [source_hash, interface_hash].into_iter().flatten() {
            saqima_common::ContentHash::from_hex(hash)
                .map_err(|error| DbError::Invalid(format!("invalid hash `{hash}`: {error}")))?;
        }
        if self.client(client_id)?.is_none() {
            return Err(DbError::ClientNotFound(client_id.to_string()));
        }
        self.conn.execute(
            "INSERT INTO client_packages(
                 client_id, name, version, source, source_hash, interface_hash, created_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7)
             ON CONFLICT(client_id, name, version) DO UPDATE SET
                 source = excluded.source,
                 source_hash = excluded.source_hash,
                 interface_hash = excluded.interface_hash",
            params![
                client_id,
                name,
                version,
                source,
                source_hash,
                interface_hash,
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
                "SELECT client_id, name, version, source, source_hash, interface_hash, created_at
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
            "SELECT client_id, name, version, source, source_hash, interface_hash, created_at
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
        if self.client(client_id)?.is_none() {
            return Err(DbError::ClientNotFound(client_id.to_string()));
        }
        self.conn.execute(
            "INSERT INTO client_modules(
                 client_id, module, content_hash, interface_hash, binary_hash, created_at
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6)
             ON CONFLICT(client_id, module) DO UPDATE SET
                 content_hash = excluded.content_hash,
                 interface_hash = excluded.interface_hash,
                 binary_hash = excluded.binary_hash",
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
        let cutoff = now - grace_secs;
        let ids = {
            let mut statement = self.conn.prepare(
                "SELECT id FROM clients
                 WHERE state = 'suspect' AND last_seen < ?1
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
        tx.execute(
            "UPDATE clients SET state = 'offline' WHERE id = ?1",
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
                created_at, last_used, recompute_cost_ms
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)
             ON CONFLICT(id) DO UPDATE SET
                size = excluded.size,
                action_key = excluded.action_key,
                state = excluded.state,
                last_used = excluded.last_used,
                recompute_cost_ms = excluded.recompute_cost_ms",
            params![
                artifact.id,
                artifact.content_hash,
                artifact.kind,
                artifact.size as i64,
                artifact.action_key,
                artifact.state,
                artifact.created_at,
                artifact.last_used,
                artifact.recompute_cost_ms as i64,
            ],
        )?;
        Ok(())
    }

    pub fn get_artifact_by_hash(&self, content_hash: &str) -> Result<Option<ArtifactRecord>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, size, action_key, state,
                        created_at, last_used, recompute_cost_ms
                 FROM artifacts WHERE content_hash = ?1
                 ORDER BY created_at DESC LIMIT 1",
                params![content_hash],
                artifact_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn artifact(&self, id: &str) -> Result<Option<ArtifactRecord>> {
        self.conn
            .query_row(
                "SELECT id, content_hash, kind, size, action_key, state,
                        created_at, last_used, recompute_cost_ms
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
                        created_at, last_used, recompute_cost_ms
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

    pub fn list_artifacts(&self, limit: u32) -> Result<Vec<ArtifactRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, content_hash, kind, size, action_key, state,
                    created_at, last_used, recompute_cost_ms
             FROM artifacts ORDER BY created_at DESC LIMIT ?1",
        )?;
        let rows = stmt.query_map(params![limit as i64], artifact_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    pub fn add_artifact_dep(&mut self, from_artifact: &str, to_artifact: &str) -> Result<()> {
        self.conn.execute(
            "INSERT OR IGNORE INTO artifact_deps(from_artifact, to_artifact)
             VALUES(?1, ?2)",
            params![from_artifact, to_artifact],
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

    /// Artifacts that are ready but not reachable from any unexpired root.
    /// Ordered cheapest-to-rebuild first, then least-recently used.
    pub fn gc_candidates(&self, now: Timestamp) -> Result<Vec<ArtifactRecord>> {
        let mut stmt = self.conn.prepare(
            "WITH RECURSIVE reachable(id) AS (
                 SELECT artifact_id FROM roots
                 WHERE expires_at = 0 OR expires_at > ?1
                 UNION
                 SELECT d.to_artifact
                 FROM artifact_deps d
                 JOIN reachable r ON d.from_artifact = r.id
             ),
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
             )
             SELECT a.id, a.content_hash, a.kind, a.size, a.action_key, a.state,
                    a.created_at, a.last_used, a.recompute_cost_ms
             FROM artifacts a
             WHERE a.state = 'ready' AND a.id NOT IN (SELECT id FROM reachable)
               AND a.content_hash NOT IN (SELECT hash FROM refs)
             ORDER BY a.recompute_cost_ms ASC, a.last_used ASC, a.size DESC",
        )?;
        let rows = stmt.query_map(params![now], artifact_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Mark unreachable artifacts as trash. This is deliberately reversible;
    /// purging is a separate operation.
    pub fn run_gc(&mut self, now: Timestamp, apply: bool) -> Result<GcReport> {
        let candidates = self.gc_candidates(now)?;
        self.trash_records(&candidates, apply, candidates.len())
    }

    /// Trash only the cheapest unreferenced artifacts needed to satisfy a
    /// byte budget. Pinned/reported artifacts are excluded by gc_candidates.
    pub fn run_gc_to_limit(
        &mut self,
        now: Timestamp,
        max_bytes: u64,
        apply: bool,
    ) -> Result<GcReport> {
        let candidates = self.gc_candidates(now)?;
        let total: u64 = self
            .conn
            .query_row(
                "SELECT COALESCE(SUM(size), 0) FROM artifacts WHERE state IN ('ready', 'trash')",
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
        self.trash_records(&selected, apply, count)
    }

    fn trash_records(
        &mut self,
        candidates: &[ArtifactRecord],
        apply: bool,
        candidate_count: usize,
    ) -> Result<GcReport> {
        let mut trashed = 0;
        if apply {
            let tx = self.conn.transaction()?;
            for artifact in candidates {
                trashed += tx.execute(
                    "UPDATE artifacts SET state = 'trash' WHERE id = ?1 AND state = 'ready'",
                    params![artifact.id],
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
            "UPDATE artifacts SET state = 'ready' WHERE id = ?1 AND state = 'trash'",
            params![artifact_id],
        )? > 0)
    }

    /// Trash artifacts whose grace period has elapsed and which are still not
    /// reachable from roots or active client reports.
    pub fn trash_artifacts(&self, now: Timestamp, grace_secs: i64) -> Result<Vec<ArtifactRecord>> {
        let cutoff = now - grace_secs;
        let mut stmt = self.conn.prepare(
            "WITH RECURSIVE reachable(id) AS (
                 SELECT artifact_id FROM roots
                 WHERE expires_at = 0 OR expires_at > ?1
                 UNION
                 SELECT d.to_artifact FROM artifact_deps d
                 JOIN reachable r ON d.from_artifact = r.id
             ),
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
             )
             SELECT a.id, a.content_hash, a.kind, a.size, a.action_key, a.state,
                    a.created_at, a.last_used, a.recompute_cost_ms
             FROM artifacts a
             WHERE a.state = 'trash' AND a.last_used <= ?2
               AND a.id NOT IN (SELECT id FROM reachable)
               AND a.content_hash NOT IN (SELECT hash FROM refs)",
        )?;
        let rows = stmt.query_map(params![now, cutoff], artifact_from_row)?;
        rows.collect::<rusqlite::Result<Vec<_>>>()
            .map_err(DbError::from)
    }

    /// Permanently remove trash artifacts older than the grace period.
    pub fn purge_trash(&mut self, now: Timestamp, grace_secs: i64) -> Result<GcReport> {
        let purged = self.trash_artifacts(now, grace_secs)?;
        let reclaimed_bytes: u64 = purged.iter().map(|artifact| artifact.size).sum();
        let tx = self.conn.transaction()?;
        for artifact in &purged {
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
        let pending_actions =
            self.count("SELECT COUNT(*) FROM build_actions WHERE state IN ('queued', 'running')")?;
        let total_bytes = self.count("SELECT COALESCE(SUM(size), 0) FROM artifacts")?;
        Ok(Stats {
            clients,
            active_leases,
            artifacts,
            trash_artifacts,
            roots,
            pending_actions,
            total_bytes,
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
                "SELECT required_capabilities, min_cpus, min_memory_mb, require_sandbox
                 FROM build_actions WHERE action_key = ?1",
                params![action_key],
                requirements_from_row,
            )
            .optional()?;
        if let Some(mut existing) = existing {
            existing.merge(&requirements);
            let (capabilities, min_cpus, min_memory_mb, require_sandbox) =
                encode_requirements(&existing);
            // A failed action can be retried by queueing it again; a running or
            // completed action is only deduplicated.
            self.conn.execute(
                "UPDATE build_actions
                 SET waiters = waiters + 1,
                     payload = COALESCE(?2, payload),
                     required_capabilities = ?3,
                     min_cpus = ?4,
                     min_memory_mb = ?5,
                     require_sandbox = ?6,
                     priority = MAX(priority, ?7),
                     callback_url = COALESCE(?8, callback_url),
                     callback_token = COALESCE(?9, callback_token),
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
                    priority.as_i64(),
                    callback_url,
                    callback_token
                ],
            )?;
            Ok(QueueOutcome::Deduplicated)
        } else {
            let (capabilities, min_cpus, min_memory_mb, require_sandbox) =
                encode_requirements(&requirements);
            self.conn.execute(
                "INSERT INTO build_actions(
                     action_key, state, created_at, waiters, payload,
                     required_capabilities, min_cpus, min_memory_mb, require_sandbox,
                     priority, callback_url, callback_token
                 ) VALUES(?1, 'queued', ?2, 1, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    action_key,
                    now,
                    payload,
                    capabilities,
                    min_cpus,
                    min_memory_mb,
                    require_sandbox,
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
                        priority, callback_url, callback_token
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
                params![now, now + lease_ttl_secs, worker_id],
            )?;
            return Ok(ClaimReport {
                action: None,
                blocked,
            });
        };
        let action_key = action.action_key.clone();
        let lease_expires_at = now + lease_ttl_secs;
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
        let lease_expires_at = now + lease_ttl_secs;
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
             WHERE action_key = ?4 AND worker_id = ?5 AND state = 'running'",
            params![state, now, error, action_key, worker_id],
        )?;
        if updated == 0 {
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
                        priority, callback_url, callback_token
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
                    priority, callback_url, callback_token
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
                now + lease_ttl_secs,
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
            params![now, now + lease_ttl_secs, worker_id],
        )?;
        if updated == 0 {
            return Err(DbError::ClientNotFound(worker_id.to_string()));
        }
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
                now + lease_ttl_secs,
                pressure.load_percent as i64,
                pressure.available_memory_mb as i64,
                worker_id
            ],
        )?;
        if updated == 0 {
            return Err(DbError::ClientNotFound(worker_id.to_string()));
        }
        Ok(())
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
        priority: ActionPriority::from_i64(row.get::<_, i64>(15)?),
        callback_url: row.get(16)?,
        callback_token: row.get(17)?,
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
    })
}

fn encode_requirements(requirements: &ActionRequirements) -> (String, i64, i64, i64) {
    (
        requirements.capabilities.join(","),
        requirements.min_cpus as i64,
        requirements.min_memory_mb as i64,
        i64::from(requirements.sandbox),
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
        lease_expires_at: row.get(7)?,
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
        created_at: row.get(6)?,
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
        recompute_cost_ms: row.get::<_, i64>(8)? as u64,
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
    last_seen INTEGER NOT NULL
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
    recompute_cost_ms INTEGER NOT NULL DEFAULT 0,
    UNIQUE(kind, content_hash)
);

CREATE TABLE IF NOT EXISTS artifact_deps (
    from_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    to_artifact TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
    PRIMARY KEY(from_artifact, to_artifact)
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
    priority INTEGER NOT NULL DEFAULT 1,
    callback_url TEXT,
    callback_token TEXT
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
CREATE INDEX IF NOT EXISTS idx_artifacts_state ON artifacts(state);
CREATE INDEX IF NOT EXISTS idx_roots_artifact ON roots(artifact_id);
CREATE INDEX IF NOT EXISTS idx_roots_owner ON roots(owner_id);
CREATE INDEX IF NOT EXISTS idx_roots_expiry ON roots(expires_at);
CREATE INDEX IF NOT EXISTS idx_deps_to ON artifact_deps(to_artifact);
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
            .with_sandbox(true);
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
            &ActionRequirements::default().with_cpus(2),
        )
        .unwrap();
        db.queue_action_with_requirements(
            "merged",
            101,
            None,
            &ActionRequirements::default()
                .with_capability("gpu")
                .with_memory_mb(2048),
        )
        .unwrap();
        let action = db.action("merged").unwrap().unwrap();
        assert_eq!(action.waiters, 2);
        assert_eq!(action.requirements.min_cpus, 2);
        assert_eq!(action.requirements.min_memory_mb, 2048);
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
    fn stats_report_storage_and_counts() {
        let mut db = Database::open_in_memory().unwrap();
        let item = artifact("stats", "object", 99, 100);
        db.upsert_artifact(&item).unwrap();
        let stats = db.stats().unwrap();
        assert_eq!(stats.artifacts, 1);
        assert_eq!(stats.total_bytes, 99);
    }
}
