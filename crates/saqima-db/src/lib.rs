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
    pub state: String,
    pub created_at: Timestamp,
    pub last_seen: Timestamp,
    pub lease_expires_at: Option<Timestamp>,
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
        self.conn.execute(
            "INSERT INTO schema_meta(key, value) VALUES('schema_version', '2')
             ON CONFLICT(key) DO UPDATE SET value = '2'",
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
             )
             SELECT a.id, a.content_hash, a.kind, a.size, a.action_key, a.state,
                    a.created_at, a.last_used, a.recompute_cost_ms
             FROM artifacts a
             WHERE a.state = 'ready' AND a.id NOT IN (SELECT id FROM reachable)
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
        let mut trashed = 0;
        if apply {
            let tx = self.conn.transaction()?;
            for artifact in &candidates {
                trashed += tx.execute(
                    "UPDATE artifacts SET state = 'trash' WHERE id = ?1 AND state = 'ready'",
                    params![artifact.id],
                )?;
            }
            tx.commit()?;
        }
        Ok(GcReport {
            candidates: candidates.len(),
            trashed,
            purged: 0,
            reclaimed_bytes: 0,
        })
    }

    /// Trash artifacts whose grace period has elapsed. The caller can remove
    /// the corresponding CAS objects before calling `purge_trash`.
    pub fn trash_artifacts(&self, now: Timestamp, grace_secs: i64) -> Result<Vec<ArtifactRecord>> {
        let cutoff = now - grace_secs;
        let mut stmt = self.conn.prepare(
            "SELECT id, content_hash, kind, size, action_key, state,
                    created_at, last_used, recompute_cost_ms
             FROM artifacts
             WHERE state = 'trash' AND last_used <= ?1",
        )?;
        let rows = stmt.query_map(params![cutoff], artifact_from_row)?;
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
        let existing: Option<String> = self
            .conn
            .query_row(
                "SELECT action_key FROM build_actions WHERE action_key = ?1",
                params![action_key],
                |row| row.get(0),
            )
            .optional()?;
        if existing.is_some() {
            // A failed action can be retried by queueing it again; a running or
            // completed action is only deduplicated.
            self.conn.execute(
                "UPDATE build_actions
                 SET waiters = waiters + 1,
                     payload = COALESCE(?2, payload),
                     state = CASE WHEN state = 'failed' THEN 'queued' ELSE state END,
                     error = CASE WHEN state = 'failed' THEN NULL ELSE error END,
                     worker_id = CASE WHEN state = 'failed' THEN NULL ELSE worker_id END,
                     started_at = CASE WHEN state = 'failed' THEN NULL ELSE started_at END,
                     finished_at = CASE WHEN state = 'failed' THEN NULL ELSE finished_at END,
                     lease_expires_at = CASE WHEN state = 'failed' THEN NULL ELSE lease_expires_at END
                 WHERE action_key = ?1",
                params![action_key, payload],
            )?;
            Ok(QueueOutcome::Deduplicated)
        } else {
            self.conn.execute(
                "INSERT INTO build_actions(action_key, state, created_at, waiters, payload)
                 VALUES(?1, 'queued', ?2, 1, ?3)",
                params![action_key, now, payload],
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

    /// Atomically claim the oldest queued action for a live worker.
    pub fn claim_action(
        &mut self,
        worker_id: &str,
        now: Timestamp,
        lease_ttl_secs: i64,
    ) -> Result<Option<ActionRecord>> {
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
        let action_key: Option<String> = self
            .conn
            .query_row(
                "SELECT action_key FROM build_actions
                 WHERE state = 'queued'
                 ORDER BY created_at ASC, rowid ASC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        let Some(action_key) = action_key else {
            self.conn.execute(
                "UPDATE workers SET state = 'idle', last_seen = ?1,
                        lease_expires_at = ?2 WHERE id = ?3",
                params![now, now + lease_ttl_secs, worker_id],
            )?;
            return Ok(None);
        };
        let lease_expires_at = now + lease_ttl_secs;
        let claimed = self.conn.execute(
            "UPDATE build_actions
             SET state = 'running', worker_id = ?1, started_at = ?2,
                 lease_expires_at = ?3, attempts = attempts + 1, error = NULL
             WHERE action_key = ?4 AND state = 'queued'",
            params![worker_id, now, lease_expires_at, action_key],
        )?;
        if claimed == 0 {
            return Ok(None);
        }
        self.conn.execute(
            "UPDATE workers SET state = 'busy', last_seen = ?1,
                    lease_expires_at = ?2 WHERE id = ?3",
            params![now, lease_expires_at, worker_id],
        )?;
        self.action(&action_key)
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
                        lease_expires_at, attempts, error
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
                    lease_expires_at, attempts, error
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
        let id = Uuid::new_v4().to_string();
        let capabilities = capabilities.join(",");
        self.conn.execute(
            "INSERT INTO workers(id, kind, endpoint, capabilities, state, created_at, last_seen, lease_expires_at)
             VALUES(?1, ?2, ?3, ?4, 'idle', ?5, ?5, ?6)",
            params![id, kind, endpoint, capabilities, now, now + lease_ttl_secs],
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

    pub fn worker(&self, worker_id: &str) -> Result<Option<WorkerRecord>> {
        self.conn
            .query_row(
                "SELECT id, kind, endpoint, capabilities, state, created_at,
                        last_seen, lease_expires_at
                 FROM workers WHERE id = ?1",
                params![worker_id],
                worker_from_row,
            )
            .optional()
            .map_err(DbError::from)
    }

    pub fn list_workers(&self) -> Result<Vec<WorkerRecord>> {
        let mut stmt = self.conn.prepare(
            "SELECT id, kind, endpoint, capabilities, state, created_at,
                    last_seen, lease_expires_at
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
    })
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
        state: row.get(4)?,
        created_at: row.get(5)?,
        last_seen: row.get(6)?,
        lease_expires_at: row.get(7)?,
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
    error TEXT
);

CREATE TABLE IF NOT EXISTS workers (
    id TEXT PRIMARY KEY,
    kind TEXT NOT NULL,
    endpoint TEXT NOT NULL,
    capabilities TEXT NOT NULL DEFAULT '',
    state TEXT NOT NULL DEFAULT 'idle',
    created_at INTEGER NOT NULL,
    last_seen INTEGER NOT NULL,
    lease_expires_at INTEGER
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
