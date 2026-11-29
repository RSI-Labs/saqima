//! A tiny local action-result cache.
//!
//! This is the bridge between the content-addressed object store and the
//! incremental compiler: an `ActionKey` maps to a reusable executable or
//! object. Production will store richer metadata and dependency edges; the
//! invariant is the same, and the key is already complete.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use saqima_common::ContentHash;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum ActionCacheError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
}

pub type Result<T> = std::result::Result<T, ActionCacheError>;

#[derive(Debug, Clone)]
pub struct ActionCache {
    root: PathBuf,
}

impl ActionCache {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        fs::create_dir_all(&root).map_err(|source| ActionCacheError::Io {
            path: root.clone(),
            source,
        })?;
        Ok(Self { root })
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path_for(&self, action_key: &ContentHash) -> PathBuf {
        self.root.join(action_key.to_hex())
    }

    pub fn get(&self, action_key: &ContentHash) -> Option<PathBuf> {
        let path = self.path_for(action_key);
        path.is_file().then_some(path)
    }

    pub fn put_bytes(&self, action_key: &ContentHash, bytes: &[u8]) -> Result<PathBuf> {
        let final_path = self.path_for(action_key);
        let temp_path = final_path.with_extension("tmp");
        fs::write(&temp_path, bytes).map_err(|source| ActionCacheError::Io {
            path: temp_path.clone(),
            source,
        })?;
        fs::rename(&temp_path, &final_path).map_err(|source| ActionCacheError::Io {
            path: final_path.clone(),
            source,
        })?;
        Ok(final_path)
    }

    pub fn put_file(&self, action_key: &ContentHash, source: &Path) -> Result<PathBuf> {
        let final_path = self.path_for(action_key);
        let temp_path = final_path.with_extension("tmp");
        fs::copy(source, &temp_path).map_err(|error| ActionCacheError::Io {
            path: temp_path.clone(),
            source: error,
        })?;
        fs::rename(&temp_path, &final_path).map_err(|error| ActionCacheError::Io {
            path: final_path.clone(),
            source: error,
        })?;
        Ok(final_path)
    }

    pub fn get_bytes(&self, action_key: &ContentHash) -> Result<Option<Vec<u8>>> {
        let Some(path) = self.get(action_key) else {
            return Ok(None);
        };
        fs::read(&path)
            .map(Some)
            .map_err(|source| ActionCacheError::Io { path, source })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use saqima_common::hash_str;

    #[test]
    fn roundtrips_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ActionCache::new(dir.path()).unwrap();
        let key = ContentHash::new(hash_str("action"));
        assert!(cache.get(&key).is_none());
        cache.put_bytes(&key, b"result").unwrap();
        assert_eq!(cache.get_bytes(&key).unwrap(), Some(b"result".to_vec()));
    }

    #[test]
    fn roundtrips_files() {
        let dir = tempfile::tempdir().unwrap();
        let cache = ActionCache::new(dir.path()).unwrap();
        let key = ContentHash::new(hash_str("file-action"));
        let source = dir.path().join("binary");
        fs::write(&source, b"binary").unwrap();
        let path = cache.put_file(&key, &source).unwrap();
        assert_eq!(fs::read(path).unwrap(), b"binary");
        assert!(cache.get(&key).is_some());
    }
}
