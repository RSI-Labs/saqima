//! Durable publisher accounts, key rotation and an append-only transparency log.
//!
//! The registry package signature embeds its own public key, which is enough for
//! first-use pinning but not for durable identity. This module records publisher
//! accounts on disk, pins every accepted key, supports rotation/revocation and
//! records trust decisions in a hash-chained log. Verification always uses the
//! pinned key rather than the key embedded in the package.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use ring::signature::{UnparsedPublicKey, ED25519};
use saqima_common::{hash_canonical_json, ContentHash};
use serde::{Deserialize, Serialize};

use crate::resolver::{PackageSignature, RegistryPackage};
use crate::signing::signing_payload;
use crate::PackageError;

pub const PUBLISHER_STORE_SCHEMA: u32 = 1;
const GENESIS: &str = "genesis";
const MAX_PUBLISHER: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublisherKey {
    pub key_id: String,
    /// Lowercase hex Ed25519 public key.
    pub public_key: String,
    /// Monotonic rotation generation; 0 is the first key.
    pub rotation: u32,
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revoked_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub revocation_reason: Option<String>,
}

impl PublisherKey {
    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublisherAccount {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub display_name: Option<String>,
    pub created_at: u64,
    pub updated_at: u64,
    #[serde(default)]
    pub keys: Vec<PublisherKey>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TransparencyEntry {
    pub sequence: u64,
    pub action: String,
    pub publisher: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub key_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub public_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subject: String,
    pub recorded_at: u64,
    /// Previous entry hash, or `genesis`.
    pub previous: String,
    pub hash: String,
}

#[derive(Serialize)]
struct TransparencyPayload<'a> {
    sequence: u64,
    action: &'a str,
    publisher: &'a str,
    key_id: &'a str,
    public_key: &'a str,
    subject: &'a str,
    recorded_at: u64,
    previous: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PublisherStore {
    pub schema_version: u32,
    #[serde(default)]
    pub accounts: BTreeMap<String, PublisherAccount>,
    #[serde(default)]
    pub log: Vec<TransparencyEntry>,
    #[serde(default)]
    pub revoked_publishers: BTreeSet<String>,
    #[serde(skip)]
    path: Option<PathBuf>,
}

impl Default for PublisherStore {
    fn default() -> Self {
        Self {
            schema_version: PUBLISHER_STORE_SCHEMA,
            accounts: BTreeMap::new(),
            log: Vec::new(),
            revoked_publishers: BTreeSet::new(),
            path: None,
        }
    }
}

impl PublisherStore {
    /// Open a store from `path`, creating an empty one when the file does not
    /// exist. The path is retained for `save`.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, PackageError> {
        let path = path.as_ref().to_path_buf();
        let mut store = match std::fs::read(&path) {
            Ok(bytes) => {
                let store: Self = serde_json::from_slice(&bytes)
                    .map_err(|error| PackageError::Invalid(format!("publisher store: {error}")))?;
                if store.schema_version != PUBLISHER_STORE_SCHEMA {
                    return Err(PackageError::Invalid(format!(
                        "unsupported publisher store schema {}, expected {}",
                        store.schema_version, PUBLISHER_STORE_SCHEMA
                    )));
                }
                store
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Self::default(),
            Err(error) => {
                return Err(PackageError::Io {
                    path: path.display().to_string(),
                    source: error,
                })
            }
        };
        store.path = Some(path);
        Ok(store)
    }

    pub fn path(&self) -> Option<&Path> {
        self.path.as_deref()
    }

    /// Persist atomically (write a sibling temporary file, then rename).
    pub fn save(&self) -> Result<(), PackageError> {
        let path = self.path.as_ref().ok_or_else(|| {
            PackageError::Invalid("publisher store has no path; use save_to".to_string())
        })?;
        self.save_to(path)
    }

    pub fn save_to(&self, path: impl AsRef<Path>) -> Result<(), PackageError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|source| PackageError::Io {
                    path: parent.display().to_string(),
                    source,
                })?;
            }
        }
        let temporary =
            path.with_extension(format!("tmp-{}-{}", std::process::id(), self.log.len()));
        let bytes = serde_json::to_vec_pretty(self)
            .map_err(|error| PackageError::Invalid(format!("publisher store: {error}")))?;
        std::fs::write(&temporary, bytes).map_err(|source| PackageError::Io {
            path: temporary.display().to_string(),
            source,
        })?;
        std::fs::rename(&temporary, path).map_err(|source| PackageError::Io {
            path: path.display().to_string(),
            source,
        })?;
        Ok(())
    }

    pub fn account(&self, publisher: &str) -> Option<&PublisherAccount> {
        self.accounts.get(publisher)
    }

    pub fn create_account(
        &mut self,
        publisher: &str,
        display_name: Option<&str>,
        now: u64,
    ) -> Result<&PublisherAccount, PackageError> {
        validate_publisher(publisher)?;
        if self.accounts.contains_key(publisher) {
            return Err(PackageError::Signature(format!(
                "publisher `{publisher}` already exists"
            )));
        }
        let display_name = display_name.map(str::trim).filter(|name| !name.is_empty());
        if display_name.is_some_and(|name| name.len() > 256) {
            return Err(PackageError::Invalid(
                "display name must be at most 256 characters".to_string(),
            ));
        }
        self.accounts.insert(
            publisher.to_string(),
            PublisherAccount {
                name: publisher.to_string(),
                display_name: display_name.map(str::to_string),
                created_at: now,
                updated_at: now,
                keys: Vec::new(),
            },
        );
        self.append_log(
            "account-created",
            publisher,
            "",
            "",
            display_name.unwrap_or(publisher),
            now,
        )?;
        Ok(self.accounts.get(publisher).expect("account inserted"))
    }

    pub fn add_key(
        &mut self,
        publisher: &str,
        public_key: &str,
        now: u64,
    ) -> Result<PublisherKey, PackageError> {
        self.ensure_account(publisher)?;
        let public_key = validate_public_key(public_key)?;
        let key_id = key_id(&public_key);
        {
            let account = self.accounts.get(publisher).expect("account");
            if account.keys.iter().any(|key| key.public_key == public_key) {
                return Err(PackageError::Signature(format!(
                    "publisher `{publisher}` already pins key {key_id}"
                )));
            }
        }
        let rotation = self
            .accounts
            .get(publisher)
            .expect("account")
            .keys
            .iter()
            .map(|key| key.rotation)
            .max()
            .map_or(0, |rotation| rotation + 1);
        let key = PublisherKey {
            key_id: key_id.clone(),
            public_key: public_key.clone(),
            rotation,
            created_at: now,
            revoked_at: None,
            revocation_reason: None,
        };
        let account = self.accounts.get_mut(publisher).expect("account");
        account.keys.push(key.clone());
        account.updated_at = now;
        self.append_log("key-added", publisher, &key_id, &public_key, "", now)?;
        Ok(key)
    }

    /// Revoke every active key and pin a new key at the next rotation
    /// generation.
    pub fn rotate_key(
        &mut self,
        publisher: &str,
        public_key: &str,
        now: u64,
    ) -> Result<PublisherKey, PackageError> {
        self.ensure_account(publisher)?;
        let public_key = validate_public_key(public_key)?;
        let key_id = key_id(&public_key);
        if self
            .accounts
            .get(publisher)
            .expect("account")
            .keys
            .iter()
            .any(|key| key.public_key == public_key)
        {
            return Err(PackageError::Signature(format!(
                "publisher `{publisher}` already pins key {key_id}"
            )));
        }
        let rotation = {
            let account = self.accounts.get_mut(publisher).expect("account");
            for key in &mut account.keys {
                if key.is_active() {
                    key.revoked_at = Some(now);
                    key.revocation_reason = Some("rotated".to_string());
                }
            }
            account
                .keys
                .iter()
                .map(|key| key.rotation)
                .max()
                .map_or(0, |rotation| rotation + 1)
        };
        let key = PublisherKey {
            key_id: key_id.clone(),
            public_key: public_key.clone(),
            rotation,
            created_at: now,
            revoked_at: None,
            revocation_reason: None,
        };
        let account = self.accounts.get_mut(publisher).expect("account");
        account.keys.push(key.clone());
        account.updated_at = now;
        self.append_log("key-rotated", publisher, &key_id, &public_key, "", now)?;
        Ok(key)
    }

    pub fn revoke_key(
        &mut self,
        publisher: &str,
        key_id: &str,
        reason: Option<&str>,
        now: u64,
    ) -> Result<(), PackageError> {
        let account = self
            .accounts
            .get_mut(publisher)
            .ok_or_else(|| PackageError::Signature(format!("unknown publisher `{publisher}`")))?;
        let key = account
            .keys
            .iter_mut()
            .find(|key| key.key_id == key_id)
            .ok_or_else(|| {
                PackageError::Signature(format!("publisher `{publisher}` has no key `{key_id}`"))
            })?;
        if key.revoked_at.is_some() {
            return Err(PackageError::Signature(format!(
                "key `{key_id}` is already revoked"
            )));
        }
        key.revoked_at = Some(now);
        key.revocation_reason = reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(|reason| reason.chars().take(256).collect());
        let public_key = key.public_key.clone();
        let reason = key.revocation_reason.clone().unwrap_or_default();
        account.updated_at = now;
        self.append_log("key-revoked", publisher, key_id, &public_key, &reason, now)?;
        Ok(())
    }

    /// Revoke every active key matching a public key, across publishers.
    /// Returns the number of revoked keys.
    pub fn revoke_public_key(
        &mut self,
        public_key_hex: &str,
        reason: Option<&str>,
        now: u64,
    ) -> Result<usize, PackageError> {
        let public_key = public_key_hex.trim().to_ascii_lowercase();
        let targets: Vec<(String, String)> = self
            .accounts
            .iter()
            .flat_map(|(publisher, account)| {
                account
                    .keys
                    .iter()
                    .filter(|key| key.public_key == public_key && key.is_active())
                    .map(move |key| (publisher.clone(), key.key_id.clone()))
            })
            .collect();
        for (publisher, key_id) in &targets {
            self.revoke_key(publisher, key_id, reason, now)?;
        }
        Ok(targets.len())
    }

    /// Durable publisher-level revocation. Preemptive revocation of an unknown
    /// publisher creates a revoked account record instead of silently dropping
    /// the decision.
    pub fn revoke_publisher(
        &mut self,
        publisher: &str,
        reason: Option<&str>,
        now: u64,
    ) -> Result<(), PackageError> {
        validate_publisher(publisher)?;
        if self.revoked_publishers.contains(publisher) {
            return Err(PackageError::Signature(format!(
                "publisher `{publisher}` is already revoked"
            )));
        }
        if !self.accounts.contains_key(publisher) {
            self.create_account(publisher, None, now)?;
        }
        let reason = reason
            .map(str::trim)
            .filter(|reason| !reason.is_empty())
            .map(|reason| reason.chars().take(256).collect::<String>());
        let account = self.accounts.get_mut(publisher).expect("account");
        for key in &mut account.keys {
            if key.is_active() {
                key.revoked_at = Some(now);
                key.revocation_reason = reason.clone();
            }
        }
        account.updated_at = now;
        self.revoked_publishers.insert(publisher.to_string());
        self.append_log(
            "publisher-revoked",
            publisher,
            "",
            "",
            reason.as_deref().unwrap_or(""),
            now,
        )?;
        Ok(())
    }

    /// Find a pinned, non-revoked key for a publisher. The key embedded in a
    /// package is only a hint; this lookup is the trust decision.
    pub fn authorize(
        &self,
        publisher: &str,
        public_key_hex: &str,
    ) -> Result<&PublisherKey, PackageError> {
        if self.revoked_publishers.contains(publisher) {
            return Err(PackageError::Signature(format!(
                "publisher `{publisher}` is revoked"
            )));
        }
        let account = self.accounts.get(publisher).ok_or_else(|| {
            PackageError::Signature(format!("publisher `{publisher}` is not trusted"))
        })?;
        let key = account
            .keys
            .iter()
            .find(|key| key.public_key == public_key_hex)
            .ok_or_else(|| {
                PackageError::Signature(format!(
                    "publisher `{publisher}` has not pinned key {}",
                    key_id(public_key_hex)
                ))
            })?;
        if let Some(revoked_at) = key.revoked_at {
            return Err(PackageError::Signature(format!(
                "publisher `{publisher}` key `{}` was revoked at {revoked_at}",
                key.key_id
            )));
        }
        Ok(key)
    }

    /// Verify a package against the pinned account/key. Unsigned packages are
    /// accepted only when `require` is false, and are never pinned by this call.
    pub fn verify_package(
        &self,
        package: &RegistryPackage,
        require: bool,
    ) -> Result<Option<PublisherKey>, PackageError> {
        let Some(signature) = &package.signature else {
            return if require {
                Err(PackageError::Signature(format!(
                    "package `{} {}` is unsigned",
                    package.name, package.version
                )))
            } else {
                Ok(None)
            };
        };
        if signature.algorithm != "ed25519" {
            return Err(PackageError::Signature(format!(
                "unsupported signature algorithm `{}`",
                signature.algorithm
            )));
        }
        let key = self.authorize(&signature.publisher, &signature.public_key)?;
        verify_with_pinned_key(package, signature, &key.public_key)?;
        Ok(Some(key.clone()))
    }

    /// Verify and append a `package-published` transparency record.
    pub fn record_package(
        &mut self,
        package: &RegistryPackage,
        now: u64,
    ) -> Result<TransparencyEntry, PackageError> {
        let key = self
            .verify_package(package, true)?
            .expect("required package is signed");
        let publisher = package
            .signature
            .as_ref()
            .expect("required package is signed")
            .publisher
            .clone();
        let subject = format!("{}@{}", package.name, package.version);
        self.append_log(
            "package-published",
            &publisher,
            &key.key_id,
            &key.public_key,
            &subject,
            now,
        )?;
        Ok(self.log.last().expect("entry appended").clone())
    }

    pub fn verify_log(&self) -> Result<(), PackageError> {
        let mut previous = GENESIS.to_string();
        for (index, entry) in self.log.iter().enumerate() {
            if entry.sequence != index as u64 {
                return Err(PackageError::Signature(format!(
                    "transparency entry {index} has sequence {}",
                    entry.sequence
                )));
            }
            if entry.previous != previous {
                return Err(PackageError::Signature(format!(
                    "transparency entry {index} has a broken previous link"
                )));
            }
            let expected = entry_hash(
                entry.sequence,
                &entry.action,
                &entry.publisher,
                &entry.key_id,
                &entry.public_key,
                &entry.subject,
                entry.recorded_at,
                &entry.previous,
            )?;
            if entry.hash != expected {
                return Err(PackageError::Signature(format!(
                    "transparency entry {index} hash mismatch"
                )));
            }
            previous = entry.hash.clone();
        }
        Ok(())
    }

    pub fn log_entries(&self) -> &[TransparencyEntry] {
        &self.log
    }

    fn ensure_account(&self, publisher: &str) -> Result<(), PackageError> {
        if self.accounts.contains_key(publisher) {
            Ok(())
        } else {
            Err(PackageError::Signature(format!(
                "unknown publisher `{publisher}`; create the account first"
            )))
        }
    }

    fn append_log(
        &mut self,
        action: &str,
        publisher: &str,
        key_id: &str,
        public_key: &str,
        subject: &str,
        now: u64,
    ) -> Result<(), PackageError> {
        let sequence = self.log.len() as u64;
        let previous = self
            .log
            .last()
            .map(|entry| entry.hash.clone())
            .unwrap_or_else(|| GENESIS.to_string());
        let hash = entry_hash(
            sequence, action, publisher, key_id, public_key, subject, now, &previous,
        )?;
        self.log.push(TransparencyEntry {
            sequence,
            action: action.to_string(),
            publisher: publisher.to_string(),
            key_id: key_id.to_string(),
            public_key: public_key.to_string(),
            subject: subject.to_string(),
            recorded_at: now,
            previous,
            hash,
        });
        Ok(())
    }
}

fn verify_with_pinned_key(
    package: &RegistryPackage,
    signature: &PackageSignature,
    pinned_public_key: &str,
) -> Result<(), PackageError> {
    if signature.public_key != pinned_public_key {
        return Err(PackageError::Signature(format!(
            "package `{} {}` names key {} but the publisher account pins {}",
            package.name,
            package.version,
            key_id(&signature.public_key),
            key_id(pinned_public_key)
        )));
    }
    let public_key = decode_hex(pinned_public_key).map_err(|error| {
        PackageError::Signature(format!("pinned public key is invalid: {error}"))
    })?;
    let signature_bytes = decode_hex(&signature.signature)
        .map_err(|error| PackageError::Signature(format!("invalid signature encoding: {error}")))?;
    let payload = signing_payload(package, &signature.publisher, pinned_public_key)?;
    UnparsedPublicKey::new(&ED25519, &public_key)
        .verify(&payload, &signature_bytes)
        .map_err(|_| {
            PackageError::Signature(format!(
                "signature verification failed for `{} {}` (publisher `{}`)",
                package.name, package.version, signature.publisher
            ))
        })
}

#[allow(clippy::too_many_arguments)]
fn entry_hash(
    sequence: u64,
    action: &str,
    publisher: &str,
    key_id: &str,
    public_key: &str,
    subject: &str,
    recorded_at: u64,
    previous: &str,
) -> Result<String, PackageError> {
    let hash = hash_canonical_json(&TransparencyPayload {
        sequence,
        action,
        publisher,
        key_id,
        public_key,
        subject,
        recorded_at,
        previous,
    })
    .map_err(|error| PackageError::Invalid(format!("transparency payload: {error}")))?;
    Ok(ContentHash::new(hash).to_hex())
}

fn validate_publisher(publisher: &str) -> Result<(), PackageError> {
    if publisher.trim().is_empty() {
        return Err(PackageError::Signature(
            "publisher must not be empty".to_string(),
        ));
    }
    if publisher.len() > MAX_PUBLISHER || publisher.chars().any(char::is_control) {
        return Err(PackageError::Signature(format!(
            "publisher must be at most {MAX_PUBLISHER} printable characters"
        )));
    }
    Ok(())
}

fn validate_public_key(value: &str) -> Result<String, PackageError> {
    let value = value.trim().to_ascii_lowercase();
    let bytes = decode_hex(&value)
        .map_err(|error| PackageError::Signature(format!("invalid public key: {error}")))?;
    if bytes.len() != 32 {
        return Err(PackageError::Signature(format!(
            "ed25519 public key must be 32 bytes, found {}",
            bytes.len()
        )));
    }
    Ok(value)
}

pub fn key_id(public_key_hex: &str) -> String {
    let hash = saqima_common::hash_str(&public_key_hex.trim().to_ascii_lowercase());
    ContentHash::new(hash).to_hex()[..16].to_string()
}

fn decode_hex(value: &str) -> Result<Vec<u8>, String> {
    let value = value.trim();
    if !value.len().is_multiple_of(2) {
        return Err("hex string has an odd length".to_string());
    }
    let raw = value.as_bytes();
    let mut bytes = Vec::with_capacity(raw.len() / 2);
    for index in (0..raw.len()).step_by(2) {
        let pair =
            std::str::from_utf8(&raw[index..index + 2]).map_err(|error| error.to_string())?;
        bytes.push(u8::from_str_radix(pair, 16).map_err(|_| format!("invalid hex byte `{pair}`"))?);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::PackageSigner;

    fn package(signer: &PackageSigner) -> RegistryPackage {
        let mut package = RegistryPackage {
            name: "math".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+test".to_string(),
            checksum: Some("math-1".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::new(),
            source_files: BTreeMap::new(),
            artifacts: Vec::new(),
            signature: None,
        };
        signer.sign_package(&mut package).unwrap();
        package
    }

    fn store_with(signer: &PackageSigner) -> PublisherStore {
        let mut store = PublisherStore::default();
        store.create_account("alice", Some("Alice"), 100).unwrap();
        store
            .add_key("alice", &signer.public_key_hex(), 101)
            .unwrap();
        store
    }

    #[test]
    fn pinned_keys_verify_packages_and_persist() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("publishers.json");
        let signer = PackageSigner::from_seed("alice", [7u8; 32]).unwrap();
        let package = package(&signer);
        let mut store = PublisherStore::open(&path).unwrap();
        store.create_account("alice", Some("Alice"), 100).unwrap();
        store
            .add_key("alice", &signer.public_key_hex(), 101)
            .unwrap();
        let key = store.verify_package(&package, true).unwrap().unwrap();
        assert_eq!(key.rotation, 0);
        store.record_package(&package, 102).unwrap();
        store.verify_log().unwrap();
        store.save().unwrap();

        let reopened = PublisherStore::open(&path).unwrap();
        assert_eq!(reopened.account("alice").unwrap().keys.len(), 1);
        assert_eq!(reopened.log_entries().len(), 3);
        reopened.verify_log().unwrap();
        reopened.verify_package(&package, true).unwrap();
    }

    #[test]
    fn unknown_publisher_unpinned_key_and_tampering_are_rejected() {
        let signer = PackageSigner::from_seed("alice", [7u8; 32]).unwrap();
        let signed = package(&signer);
        let mut store = PublisherStore::default();
        assert!(store.verify_package(&signed, true).is_err());
        store.create_account("alice", None, 100).unwrap();
        assert!(store.verify_package(&signed, true).is_err());

        let other = PackageSigner::from_seed("alice", [8u8; 32]).unwrap();
        store
            .add_key("alice", &signer.public_key_hex(), 101)
            .unwrap();
        let substituted = package(&other);
        assert!(store.verify_package(&substituted, true).is_err());

        let mut tampered = signed;
        tampered.checksum = Some("tampered".to_string());
        assert!(store.verify_package(&tampered, true).is_err());
        assert!(store.verify_package(&tampered, false).is_err());
    }

    #[test]
    fn rotation_revokes_old_keys_and_records_the_chain() {
        let old = PackageSigner::from_seed("alice", [7u8; 32]).unwrap();
        let new = PackageSigner::from_seed("alice", [9u8; 32]).unwrap();
        let mut store = store_with(&old);
        let key = store
            .rotate_key("alice", &new.public_key_hex(), 200)
            .unwrap();
        assert_eq!(key.rotation, 1);
        assert!(store.verify_package(&package(&old), true).is_err());
        assert!(store.verify_package(&package(&new), true).is_ok());
        assert!(store.verify_log().is_ok());

        let actions: Vec<_> = store
            .log_entries()
            .iter()
            .map(|entry| entry.action.as_str())
            .collect();
        assert_eq!(actions, vec!["account-created", "key-added", "key-rotated"]);

        store
            .revoke_key("alice", &key.key_id, Some("compromised"), 300)
            .unwrap();
        assert!(store.verify_package(&package(&new), true).is_err());
        assert!(store.revoke_key("alice", &key.key_id, None, 301).is_err());
        assert!(store.verify_log().is_ok());
    }

    #[test]
    fn the_transparency_log_detects_tampering_and_bad_keys() {
        let signer = PackageSigner::from_seed("alice", [7u8; 32]).unwrap();
        let mut store = store_with(&signer);
        store.record_package(&package(&signer), 102).unwrap();
        let mut tampered = store.clone();
        tampered.log[1].subject = "evil".to_string();
        assert!(tampered.verify_log().is_err());
        let mut reordered = store.clone();
        reordered.log.swap(0, 1);
        assert!(reordered.verify_log().is_err());

        assert!(store.add_key("alice", "not-hex", 103).is_err());
        assert!(store.add_key("alice", &"00".repeat(31), 103).is_err());
        assert!(store
            .add_key("alice", &signer.public_key_hex(), 103)
            .is_err());
        assert!(store.create_account("alice", None, 104).is_err());
        store.verify_log().unwrap();
    }

    #[test]
    fn unsigned_packages_are_optional_but_required_when_requested() {
        let store = PublisherStore::default();
        let mut package = RegistryPackage {
            name: "math".to_string(),
            version: "1.0.0".to_string(),
            source: "registry+test".to_string(),
            checksum: None,
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::new(),
            source_files: BTreeMap::new(),
            artifacts: Vec::new(),
            signature: None,
        };
        assert!(store.verify_package(&package, false).unwrap().is_none());
        assert!(store.verify_package(&package, true).is_err());
        package.name = "other".to_string();
        assert!(store.verify_package(&package, true).is_err());
    }
}
