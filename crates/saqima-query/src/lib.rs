//! Persistent compiler query database.
//!
//! A query key is a complete, canonical identity: kind, module, input hash,
//! compiler fingerprint and schema version. Values are opaque bytes owned by
//! the query caller (the driver stores serialized check results and canonical
//! IR here). The database is deliberately separate from the artifact CAS: a
//! query value is a memoized computation, while a CAS object is a build output.

use std::fs;
use std::path::{Path, PathBuf};

use rusqlite::{params, Connection, OptionalExtension};
use saqima_common::{hash_bytes, hash_canonical_json, to_hex, ContentHash};
use serde::{Deserialize, Serialize};
use thiserror::Error;

pub const QUERY_SCHEMA_VERSION: u32 = 10;

#[derive(Debug, Error)]
pub enum QueryError {
    #[error("sqlite error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: std::io::Error,
    },
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, QueryError>;

/// Canonical query identity.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryKey {
    pub kind: String,
    pub module: String,
    pub input_hash: ContentHash,
    pub compiler: String,
    pub schema: u32,
}

impl QueryKey {
    pub fn new(
        kind: impl Into<String>,
        module: impl Into<String>,
        input_hash: ContentHash,
        compiler: impl Into<String>,
    ) -> Self {
        Self {
            kind: kind.into(),
            module: module.into(),
            input_hash,
            compiler: compiler.into(),
            schema: QUERY_SCHEMA_VERSION,
        }
    }

    pub fn digest(&self) -> ContentHash {
        ContentHash::new(hash_canonical_json(self).expect("query key must serialize canonically"))
    }

    pub fn hex(&self) -> String {
        self.digest().to_hex()
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryStats {
    pub entries: u64,
    pub bytes: u64,
    pub total_hits: u64,
}

/// Per-kind accounting used by eviction reports and the `saq query stats`
/// command.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct KindStats {
    pub kind: String,
    pub entries: u64,
    pub bytes: u64,
    pub total_hits: u64,
}

/// SQLite-backed memoization store.
#[derive(Debug)]
pub struct QueryDatabase {
    conn: Connection,
    path: Option<PathBuf>,
}

impl QueryDatabase {
    pub fn open(path: impl AsRef<Path>) -> Result<Self> {
        let path = path.as_ref().to_path_buf();
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|source| QueryError::Io {
                path: parent.to_path_buf(),
                source,
            })?;
        }
        let conn = Connection::open(&path)?;
        conn.pragma_update(None, "journal_mode", "WAL")?;
        let database = Self {
            conn,
            path: Some(path),
        };
        database.migrate()?;
        Ok(database)
    }

    pub fn open_in_memory() -> Result<Self> {
        let conn = Connection::open_in_memory()?;
        let database = Self { conn, path: None };
        database.migrate()?;
        Ok(database)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    fn migrate(&self) -> Result<()> {
        self.conn.execute_batch(
            r#"
            CREATE TABLE IF NOT EXISTS queries (
                key TEXT PRIMARY KEY,
                kind TEXT NOT NULL,
                module TEXT NOT NULL,
                input_hash TEXT NOT NULL,
                compiler TEXT NOT NULL,
                schema_version INTEGER NOT NULL,
                value BLOB NOT NULL,
                value_hash TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                last_used INTEGER NOT NULL,
                hits INTEGER NOT NULL DEFAULT 0,
                last_seq INTEGER NOT NULL DEFAULT 0
            );
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value INTEGER NOT NULL
            );
            INSERT OR IGNORE INTO meta(key, value) VALUES('use_seq', 0);
            CREATE INDEX IF NOT EXISTS idx_queries_kind ON queries(kind);
            CREATE INDEX IF NOT EXISTS idx_queries_module ON queries(module);
            "#,
        )?;

        // Databases created before schema v2 have no `last_seq` column. Add
        // it, then drop rows from older schemas: their keys are no longer
        // reachable because the key digest includes the schema version.
        let mut columns = Vec::new();
        {
            let mut statement = self.conn.prepare("PRAGMA table_info(queries)")?;
            let rows = statement.query_map([], |row| row.get::<_, String>(1))?;
            for row in rows {
                columns.push(row?);
            }
        }
        if !columns.iter().any(|column| column == "last_seq") {
            self.conn.execute(
                "ALTER TABLE queries ADD COLUMN last_seq INTEGER NOT NULL DEFAULT 0",
                [],
            )?;
        }
        self.conn.execute(
            "DELETE FROM queries WHERE schema_version != ?1",
            params![QUERY_SCHEMA_VERSION as i64],
        )?;
        self.conn.execute(
            "UPDATE meta SET value = MAX(value, COALESCE((SELECT MAX(last_seq) FROM queries), 0)) WHERE key = 'use_seq'",
            [],
        )?;
        self.conn.execute_batch(
            "CREATE INDEX IF NOT EXISTS idx_queries_last_seq ON queries(last_seq);",
        )?;
        Ok(())
    }

    /// Monotonic, process-independent recency counter. SQLite's `now` has
    /// one-second resolution, which is too coarse to define a deterministic
    /// LRU order inside a single test or build.
    fn next_seq(&mut self) -> Result<i64> {
        self.conn.execute(
            "UPDATE meta SET value = value + 1 WHERE key = 'use_seq'",
            [],
        )?;
        let seq =
            self.conn
                .query_row("SELECT value FROM meta WHERE key = 'use_seq'", [], |row| {
                    row.get(0)
                })?;
        Ok(seq)
    }

    /// Fetch a value and validate its stored digest. A corrupted row is removed
    /// and reported as a miss rather than returning wrong compiler output.
    pub fn get(&mut self, key: &QueryKey) -> Result<Option<Vec<u8>>> {
        let digest = key.digest().to_hex();
        let row: Option<(Vec<u8>, String)> = self
            .conn
            .query_row(
                "SELECT value, value_hash FROM queries WHERE key = ?1 AND schema_version = ?2",
                params![digest, key.schema as i64],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        let Some((value, expected)) = row else {
            return Ok(None);
        };
        let actual = to_hex(&hash_bytes(&value));
        if actual != expected {
            self.conn
                .execute("DELETE FROM queries WHERE key = ?1", params![digest])?;
            return Ok(None);
        }
        let seq = self.next_seq()?;
        self.conn.execute(
            "UPDATE queries SET last_used = strftime('%s','now'), last_seq = ?2, hits = hits + 1 WHERE key = ?1",
            params![digest, seq],
        )?;
        Ok(Some(value))
    }

    pub fn put(&mut self, key: &QueryKey, value: &[u8]) -> Result<()> {
        let digest = key.digest().to_hex();
        let value_hash = to_hex(&hash_bytes(value));
        let seq = self.next_seq()?;
        self.conn.execute(
            "INSERT INTO queries(
                key, kind, module, input_hash, compiler, schema_version,
                value, value_hash, created_at, last_used, hits, last_seq
             ) VALUES(?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8,
                      strftime('%s','now'), strftime('%s','now'), 0, ?9)
             ON CONFLICT(key) DO UPDATE SET
                value = excluded.value,
                value_hash = excluded.value_hash,
                last_used = excluded.last_used,
                last_seq = excluded.last_seq",
            params![
                digest,
                key.kind,
                key.module,
                key.input_hash.to_hex(),
                key.compiler,
                key.schema as i64,
                value,
                value_hash,
                seq,
            ],
        )?;
        Ok(())
    }

    pub fn remove(&mut self, key: &QueryKey) -> Result<bool> {
        Ok(self.conn.execute(
            "DELETE FROM queries WHERE key = ?1",
            params![key.digest().to_hex()],
        )? > 0)
    }

    pub fn clear(&mut self) -> Result<()> {
        self.conn.execute("DELETE FROM queries", [])?;
        Ok(())
    }

    pub fn stats(&self) -> Result<QueryStats> {
        let (entries, bytes, hits): (i64, i64, i64) = self.conn.query_row(
            "SELECT COUNT(*), COALESCE(SUM(LENGTH(value)), 0), COALESCE(SUM(hits), 0) FROM queries",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        Ok(QueryStats {
            entries: entries as u64,
            bytes: bytes as u64,
            total_hits: hits as u64,
        })
    }

    pub fn stats_by_kind(&self) -> Result<Vec<KindStats>> {
        let mut statement = self.conn.prepare(
            "SELECT kind, COUNT(*), COALESCE(SUM(LENGTH(value)), 0), COALESCE(SUM(hits), 0)
             FROM queries GROUP BY kind ORDER BY kind",
        )?;
        let rows = statement.query_map([], |row| {
            Ok(KindStats {
                kind: row.get(0)?,
                entries: row.get::<_, i64>(1)? as u64,
                bytes: row.get::<_, i64>(2)? as u64,
                total_hits: row.get::<_, i64>(3)? as u64,
            })
        })?;
        let mut stats = Vec::new();
        for row in rows {
            stats.push(row?);
        }
        Ok(stats)
    }

    /// Delete every entry of one query kind. Returns the number of rows.
    pub fn prune_kind(&mut self, kind: &str) -> Result<u64> {
        Ok(self
            .conn
            .execute("DELETE FROM queries WHERE kind = ?1", params![kind])? as u64)
    }

    /// Evict least-recently-used entries until both quotas hold. Recency is the
    /// monotonic `last_seq` value, so the order is deterministic even when
    /// several writes happen in the same wall-clock second. `None` disables a
    /// quota. Returns the number of evicted entries.
    pub fn enforce_quota(
        &mut self,
        max_entries: Option<u64>,
        max_bytes: Option<u64>,
    ) -> Result<u64> {
        let stats = self.stats()?;
        let entries_ok = max_entries.is_none_or(|limit| stats.entries <= limit);
        let bytes_ok = max_bytes.is_none_or(|limit| stats.bytes <= limit);
        if entries_ok && bytes_ok {
            return Ok(0);
        }

        let rows: Vec<(String, i64)> = {
            let mut statement = self.conn.prepare(
                "SELECT key, LENGTH(value) FROM queries ORDER BY last_seq ASC, created_at ASC",
            )?;
            let mapped = statement.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?;
            let mut rows = Vec::new();
            for row in mapped {
                rows.push(row?);
            }
            rows
        };

        let mut entries = stats.entries;
        let mut bytes = stats.bytes;
        let mut victims = Vec::new();
        for (key, size) in rows {
            let entries_ok = max_entries.is_none_or(|limit| entries <= limit);
            let bytes_ok = max_bytes.is_none_or(|limit| bytes <= limit);
            if entries_ok && bytes_ok {
                break;
            }
            entries = entries.saturating_sub(1);
            bytes = bytes.saturating_sub(size.max(0) as u64);
            victims.push(key);
        }
        for key in &victims {
            self.conn
                .execute("DELETE FROM queries WHERE key = ?1", params![key])?;
        }
        Ok(victims.len() as u64)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saqima_common::hash_str;

    fn key(kind: &str, module: &str, source: &str) -> QueryKey {
        QueryKey::new(
            kind,
            module,
            ContentHash::new(hash_str(source)),
            "saqc 0.1.0",
        )
    }

    #[test]
    fn roundtrip_and_hit_accounting() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        let key = key("check", "demo", "source-1");
        assert!(db.get(&key).unwrap().is_none());
        db.put(&key, b"cached value").unwrap();
        assert_eq!(db.get(&key).unwrap(), Some(b"cached value".to_vec()));
        let stats = db.stats().unwrap();
        assert_eq!(stats.entries, 1);
        assert_eq!(stats.bytes, 12);
        assert_eq!(stats.total_hits, 1);
    }

    #[test]
    fn keys_are_sensitive_to_every_input() {
        let base = key("check", "demo", "source-1");
        let mut variants = Vec::new();
        variants.push(QueryKey::new(
            "codegen",
            "demo",
            base.input_hash,
            "saqc 0.1.0",
        ));
        variants.push(QueryKey::new(
            "check",
            "other",
            base.input_hash,
            "saqc 0.1.0",
        ));
        variants.push(QueryKey::new(
            "check",
            "demo",
            ContentHash::new(hash_str("source-2")),
            "saqc 0.1.0",
        ));
        variants.push(QueryKey::new(
            "check",
            "demo",
            base.input_hash,
            "saqc 0.2.0",
        ));
        for variant in variants {
            assert_ne!(base.digest(), variant.digest());
        }
    }

    #[test]
    fn persists_across_reopen() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("query.db");
        let key = key("check", "demo", "source");
        {
            let mut db = QueryDatabase::open(&path).unwrap();
            db.put(&key, b"persistent").unwrap();
        }
        let mut db = QueryDatabase::open(&path).unwrap();
        assert_eq!(db.get(&key).unwrap(), Some(b"persistent".to_vec()));
        assert_eq!(db.stats().unwrap().entries, 1);
    }

    #[test]
    fn corruption_is_a_miss_and_row_is_removed() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        let key = key("check", "demo", "source");
        db.put(&key, b"value").unwrap();
        db.conn
            .execute(
                "UPDATE queries SET value = ?1",
                params![b"tampered".as_slice()],
            )
            .unwrap();
        assert!(db.get(&key).unwrap().is_none());
        assert_eq!(db.stats().unwrap().entries, 0);
    }

    #[test]
    fn clear_removes_entries() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        db.put(&key("check", "demo", "a"), b"a").unwrap();
        db.clear().unwrap();
        assert_eq!(db.stats().unwrap().entries, 0);
    }
}

#[cfg(test)]
mod quota_tests {
    use super::*;
    use saqima_common::hash_str;

    fn key(kind: &str, module: &str, source: &str) -> QueryKey {
        QueryKey::new(
            kind,
            module,
            ContentHash::new(hash_str(source)),
            "saqc 0.1.0",
        )
    }

    #[test]
    fn evicts_least_recently_used_first() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        let a = key("check", "a", "a");
        let b = key("check", "b", "b");
        let c = key("check", "c", "c");
        db.put(&a, b"aaaa").unwrap();
        db.put(&b, b"bbbb").unwrap();
        db.put(&c, b"cccc").unwrap();
        // Refresh `a`; `b` becomes the least recently used entry.
        assert_eq!(db.get(&a).unwrap(), Some(b"aaaa".to_vec()));

        let evicted = db.enforce_quota(Some(2), None).unwrap();
        assert_eq!(evicted, 1);
        assert_eq!(db.get(&a).unwrap(), Some(b"aaaa".to_vec()));
        assert_eq!(db.get(&b).unwrap(), None);
        assert_eq!(db.get(&c).unwrap(), Some(b"cccc".to_vec()));
        assert_eq!(db.stats().unwrap().entries, 2);
    }

    #[test]
    fn evicts_until_the_byte_budget_holds() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        for index in 0..4 {
            let key = key("codegen", &format!("m{index}"), &format!("s{index}"));
            db.put(&key, &[b'x'; 100]).unwrap();
        }
        let evicted = db.enforce_quota(None, Some(150)).unwrap();
        assert_eq!(evicted, 3);
        let stats = db.stats().unwrap();
        assert_eq!(stats.entries, 1);
        assert!(stats.bytes <= 150);
    }

    #[test]
    fn quota_is_a_noop_when_within_budget() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        db.put(&key("check", "demo", "source"), b"value").unwrap();
        assert_eq!(db.enforce_quota(Some(10), Some(1024)).unwrap(), 0);
        assert_eq!(db.stats().unwrap().entries, 1);
    }

    #[test]
    fn reports_per_kind_stats_and_prunes_one_kind() {
        let mut db = QueryDatabase::open_in_memory().unwrap();
        db.put(&key("check", "demo", "a"), b"aaaa").unwrap();
        db.put(&key("codegen", "demo", "a"), b"12345678").unwrap();
        let stats = db.stats_by_kind().unwrap();
        assert_eq!(stats.len(), 2);
        assert_eq!(stats[0].kind, "check");
        assert_eq!(stats[0].bytes, 4);
        assert_eq!(stats[1].kind, "codegen");
        assert_eq!(stats[1].bytes, 8);

        assert_eq!(db.prune_kind("check").unwrap(), 1);
        let stats = db.stats_by_kind().unwrap();
        assert_eq!(stats.len(), 1);
        assert_eq!(stats[0].kind, "codegen");
    }

    #[test]
    fn opening_an_old_schema_drops_unreachable_rows() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("query.db");
        {
            let mut db = QueryDatabase::open(&path).unwrap();
            db.put(&key("check", "demo", "a"), b"value").unwrap();
            db.conn
                .execute("UPDATE queries SET schema_version = 1", [])
                .unwrap();
        }
        let db = QueryDatabase::open(&path).unwrap();
        assert_eq!(db.stats().unwrap().entries, 0);
    }
}
