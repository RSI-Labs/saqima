//! Local content-addressed store.
//!
//! Layout:
//!
//! ```text
//! <root>/
//!   objects/aa/bb/<64-hex-digest>
//!   tmp/<digest>.<pid>.<counter>
//! ```
//!
//! Object writes are atomic: bytes are written to a temporary file inside the
//! store and renamed into place. A reader therefore never observes a partially
//! written object.

use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use saqima_common::{hash_bytes, to_hex, ContentHash, Hash};
use thiserror::Error;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Error)]
pub enum CasError {
    #[error("I/O error at {path}: {source}")]
    Io {
        path: PathBuf,
        #[source]
        source: io::Error,
    },
    #[error("object {0} is not present in the store")]
    NotFound(ContentHash),
    #[error("content hash mismatch: expected {expected}, computed {actual}")]
    HashMismatch {
        expected: ContentHash,
        actual: ContentHash,
    },
    #[error("invalid object path")]
    InvalidPath,
}

pub type Result<T> = std::result::Result<T, CasError>;

/// A local content-addressed object store.
#[derive(Debug, Clone)]
pub struct ContentAddressedStore {
    root: PathBuf,
}

impl ContentAddressedStore {
    pub fn new(root: impl Into<PathBuf>) -> Result<Self> {
        let root = root.into();
        let store = Self { root };
        store.ensure_layout()?;
        Ok(store)
    }

    fn ensure_layout(&self) -> Result<()> {
        for path in [self.root.join("objects"), self.root.join("tmp")] {
            fs::create_dir_all(&path).map_err(|source| CasError::Io { path, source })?;
        }
        Ok(())
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    pub fn path_for(&self, hash: &ContentHash) -> PathBuf {
        let hex = to_hex(&hash.0);
        self.root
            .join("objects")
            .join(&hex[0..2])
            .join(&hex[2..4])
            .join(hex)
    }

    pub fn contains(&self, hash: &ContentHash) -> bool {
        self.path_for(hash).is_file()
    }

    /// Store bytes and return their digest. Storing the same bytes twice is a
    /// no-op.
    pub fn put(&self, bytes: &[u8]) -> Result<ContentHash> {
        let hash = ContentHash::new(hash_bytes(bytes));
        self.put_verified(hash, bytes)
    }

    /// Store bytes only if they match the caller-supplied digest.
    pub fn put_verified(&self, expected: ContentHash, bytes: &[u8]) -> Result<ContentHash> {
        let actual = ContentHash::new(hash_bytes(bytes));
        if actual != expected {
            return Err(CasError::HashMismatch { expected, actual });
        }

        let final_path = self.path_for(&expected);
        if final_path.is_file() {
            return Ok(expected);
        }

        let parent = final_path.parent().ok_or(CasError::InvalidPath)?;
        fs::create_dir_all(parent).map_err(|source| CasError::Io {
            path: parent.to_path_buf(),
            source,
        })?;

        let temp_path = self.temp_path(&expected);
        {
            let mut file = fs::OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&temp_path)
                .map_err(|source| CasError::Io {
                    path: temp_path.clone(),
                    source,
                })?;
            file.write_all(bytes).map_err(|source| CasError::Io {
                path: temp_path.clone(),
                source,
            })?;
            file.flush().map_err(|source| CasError::Io {
                path: temp_path.clone(),
                source,
            })?;
        }

        match fs::rename(&temp_path, &final_path) {
            Ok(()) => Ok(expected),
            Err(source) if final_path.is_file() => {
                let _ = fs::remove_file(&temp_path);
                let _ = source;
                Ok(expected)
            }
            Err(source) => Err(CasError::Io {
                path: final_path,
                source,
            }),
        }
    }

    pub fn get(&self, hash: &ContentHash) -> Result<Vec<u8>> {
        let path = self.path_for(hash);
        fs::read(&path).map_err(|source| {
            if source.kind() == io::ErrorKind::NotFound {
                CasError::NotFound(*hash)
            } else {
                CasError::Io { path, source }
            }
        })
    }

    pub fn get_verified(&self, hash: &ContentHash) -> Result<Vec<u8>> {
        let bytes = self.get(hash)?;
        let actual = ContentHash::new(hash_bytes(&bytes));
        if actual != *hash {
            return Err(CasError::HashMismatch {
                expected: *hash,
                actual,
            });
        }
        Ok(bytes)
    }

    pub fn size(&self, hash: &ContentHash) -> Result<u64> {
        let path = self.path_for(hash);
        fs::metadata(&path)
            .map(|metadata| metadata.len())
            .map_err(|source| {
                if source.kind() == io::ErrorKind::NotFound {
                    CasError::NotFound(*hash)
                } else {
                    CasError::Io { path, source }
                }
            })
    }

    /// Total bytes currently stored in the CAS.
    pub fn total_size(&self) -> Result<u64> {
        fn walk(directory: &Path, total: &mut u64) -> Result<()> {
            let entries = fs::read_dir(directory).map_err(|source| CasError::Io {
                path: directory.to_path_buf(),
                source,
            })?;
            for entry in entries {
                let entry = entry.map_err(|source| CasError::Io {
                    path: directory.to_path_buf(),
                    source,
                })?;
                let path = entry.path();
                if path.is_dir() {
                    walk(&path, total)?;
                } else if let Ok(metadata) = path.metadata() {
                    *total = total.saturating_add(metadata.len());
                }
            }
            Ok(())
        }
        let mut total = 0u64;
        walk(&self.root.join("objects"), &mut total)?;
        Ok(total)
    }

    pub fn remove(&self, hash: &ContentHash) -> Result<bool> {
        let path = self.path_for(hash);
        match fs::remove_file(&path) {
            Ok(()) => Ok(true),
            Err(source) if source.kind() == io::ErrorKind::NotFound => Ok(false),
            Err(source) => Err(CasError::Io { path, source }),
        }
    }

    fn temp_path(&self, hash: &ContentHash) -> PathBuf {
        let counter = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        self.root.join("tmp").join(format!(
            "{}.{}.{}",
            to_hex(&hash.0),
            std::process::id(),
            counter
        ))
    }
}

/// Convenience helper for callers that only have a raw digest.
pub fn hash_of(bytes: &[u8]) -> Hash {
    hash_bytes(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_and_dedup() {
        let dir = tempfile::tempdir().unwrap();
        let store = ContentAddressedStore::new(dir.path()).unwrap();
        let hash = store.put(b"hello saqima").unwrap();
        assert!(store.contains(&hash));
        assert_eq!(store.get(&hash).unwrap(), b"hello saqima");
        assert_eq!(store.put(b"hello saqima").unwrap(), hash);
        assert_eq!(store.size(&hash).unwrap(), 12);
    }

    #[test]
    fn missing_object_is_reported() {
        let dir = tempfile::tempdir().unwrap();
        let store = ContentAddressedStore::new(dir.path()).unwrap();
        let hash = ContentHash::new(hash_bytes(b"not there"));
        assert!(matches!(store.get(&hash), Err(CasError::NotFound(_))));
    }

    #[test]
    fn wrong_digest_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let store = ContentAddressedStore::new(dir.path()).unwrap();
        let expected = ContentHash::new(hash_bytes(b"one"));
        assert!(matches!(
            store.put_verified(expected, b"two"),
            Err(CasError::HashMismatch { .. })
        ));
    }

    #[test]
    fn layout_is_fanout_by_digest() {
        let dir = tempfile::tempdir().unwrap();
        let store = ContentAddressedStore::new(dir.path()).unwrap();
        let hash = store.put(b"layout").unwrap();
        let path = store.path_for(&hash);
        assert!(path.starts_with(dir.path().join("objects")));
        assert!(path.ends_with(hash.to_hex()));
        assert_eq!(path.parent().unwrap().file_name().unwrap().len(), 2);
    }
}
