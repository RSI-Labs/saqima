//! Ed25519 package signing and verification.
//!
//! A signature covers the canonical JSON of the package metadata (without the
//! signature itself) plus the publisher identity and public key. The public key
//! is embedded in the signature record, so a client can verify without a
//! separate key distribution step. A production registry should pin publisher
//! keys in an account record as well; this module makes the cryptographic
//! payload and verification deterministic.

use ring::rand::SystemRandom;
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use saqima_common::{canonical_json, ContentHash};
use serde::{Deserialize, Serialize};

use crate::resolver::{PackageSignature, RegistryIndex, RegistryPackage};
use crate::PackageError;

const KEY_PROTOCOL: &str = "saqima-ed25519-private-v1";

#[derive(Serialize)]
struct SigningPayload<'a> {
    name: &'a str,
    version: &'a str,
    source: &'a str,
    checksum: &'a Option<String>,
    source_hash: &'a Option<ContentHash>,
    interface_hash: &'a Option<ContentHash>,
    dependencies: &'a std::collections::BTreeMap<String, String>,
    source_files: &'a std::collections::BTreeMap<String, String>,
    artifacts: &'a [crate::RegistryArtifact],
    publisher: &'a str,
    public_key: &'a str,
}

/// A publisher signing key.
pub struct PackageSigner {
    publisher: String,
    key_pair: Ed25519KeyPair,
    pkcs8: Option<Vec<u8>>,
}

impl std::fmt::Debug for PackageSigner {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("PackageSigner")
            .field("publisher", &self.publisher)
            .field("public_key", &self.public_key_hex())
            .finish_non_exhaustive()
    }
}

impl PackageSigner {
    /// Generate a fresh Ed25519 key pair using the system RNG.
    pub fn generate(publisher: impl Into<String>) -> Result<Self, PackageError> {
        let publisher = publisher.into();
        validate_publisher(&publisher)?;
        let document = Ed25519KeyPair::generate_pkcs8(&SystemRandom::new())
            .map_err(|error| PackageError::Signature(format!("key generation failed: {error}")))?;
        let bytes = document.as_ref().to_vec();
        let key_pair = Ed25519KeyPair::from_pkcs8(&bytes)
            .map_err(|error| PackageError::Signature(format!("invalid generated key: {error}")))?;
        Ok(Self {
            publisher,
            key_pair,
            pkcs8: Some(bytes),
        })
    }

    /// Deterministic test/fixture key from a 32-byte seed. Production callers
    /// should use `generate` or `from_private_key_hex`.
    pub fn from_seed(publisher: impl Into<String>, seed: [u8; 32]) -> Result<Self, PackageError> {
        let publisher = publisher.into();
        validate_publisher(&publisher)?;
        let key_pair = Ed25519KeyPair::from_seed_unchecked(&seed)
            .map_err(|error| PackageError::Signature(format!("invalid seed: {error}")))?;
        Ok(Self {
            publisher,
            key_pair,
            pkcs8: None,
        })
    }

    pub fn from_private_key_hex(
        publisher: impl Into<String>,
        value: &str,
    ) -> Result<Self, PackageError> {
        let publisher = publisher.into();
        validate_publisher(&publisher)?;
        let value = value.trim();
        let value = value.strip_prefix(KEY_PROTOCOL).unwrap_or(value).trim();
        let bytes = decode_hex(value)
            .map_err(|error| PackageError::Signature(format!("invalid private key: {error}")))?;
        let key_pair = Ed25519KeyPair::from_pkcs8(&bytes).map_err(|error| {
            PackageError::Signature(format!("invalid PKCS#8 Ed25519 private key: {error}"))
        })?;
        Ok(Self {
            publisher,
            key_pair,
            pkcs8: Some(bytes),
        })
    }

    pub fn publisher(&self) -> &str {
        &self.publisher
    }

    pub fn public_key_hex(&self) -> String {
        encode_hex(self.key_pair.public_key().as_ref())
    }

    /// Private key encoding for `saq package keygen`. Seed-based signers do not
    /// carry an exportable PKCS#8 representation.
    pub fn private_key_hex(&self) -> Result<String, PackageError> {
        let bytes = self.pkcs8.as_ref().ok_or_else(|| {
            PackageError::Signature(
                "this signer was created from a seed and has no PKCS#8 export".to_string(),
            )
        })?;
        Ok(format!("{KEY_PROTOCOL}\n{}\n", encode_hex(bytes)))
    }

    pub fn sign_package(&self, package: &mut RegistryPackage) -> Result<(), PackageError> {
        let public_key = self.public_key_hex();
        let payload = signing_payload(package, &self.publisher, &public_key)?;
        let signature = self.key_pair.sign(&payload);
        package.signature = Some(PackageSignature {
            algorithm: "ed25519".to_string(),
            publisher: self.publisher.clone(),
            public_key,
            signature: encode_hex(signature.as_ref()),
        });
        Ok(())
    }

    pub fn sign_index(&self, index: &mut RegistryIndex) -> Result<usize, PackageError> {
        for package in &mut index.packages {
            self.sign_package(package)?;
        }
        Ok(index.packages.len())
    }
}

/// Publisher name -> Ed25519 public key pins used by offline verification.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct PackageTrustStore {
    #[serde(default)]
    pub publishers: std::collections::BTreeMap<String, String>,
}

impl PackageTrustStore {
    pub fn parse(value: &str) -> Result<Self, PackageError> {
        let store: Self = toml::from_str(value)?;
        for (publisher, key) in &store.publishers {
            validate_publisher(publisher)?;
            decode_hex(key).map_err(|error| {
                PackageError::Signature(format!(
                    "trust store has an invalid key for publisher `{publisher}`: {error}"
                ))
            })?;
        }
        Ok(store)
    }

    pub fn is_empty(&self) -> bool {
        self.publishers.is_empty()
    }

    pub fn verify_package(
        &self,
        package: &RegistryPackage,
        require: bool,
    ) -> Result<(), PackageError> {
        package.verify_signature(require)?;
        if self.publishers.is_empty() {
            return Ok(());
        }
        let Some(signature) = &package.signature else {
            return Err(PackageError::Signature(format!(
                "package `{} {}` is unsigned but a publisher trust store is in use",
                package.name, package.version
            )));
        };
        let Some(pinned) = self.publishers.get(&signature.publisher) else {
            return Err(PackageError::Signature(format!(
                "publisher `{}` is not present in the trust store",
                signature.publisher
            )));
        };
        if pinned != &signature.public_key {
            return Err(PackageError::Signature(format!(
                "package `{} {}` publisher key {} does not match the trusted key for `{}`",
                package.name, package.version, signature.public_key, signature.publisher
            )));
        }
        Ok(())
    }

    pub fn verify_index(
        &self,
        index: &RegistryIndex,
        require: bool,
    ) -> Result<usize, PackageError> {
        for package in &index.packages {
            self.verify_package(package, require)?;
        }
        Ok(index.packages.len())
    }
}

impl RegistryPackage {
    pub fn is_signed(&self) -> bool {
        self.signature.is_some()
    }

    /// Verify this package's embedded signature. When `require` is false an
    /// unsigned package is accepted; a present-but-invalid signature always
    /// fails.
    pub fn verify_signature(&self, require: bool) -> Result<(), PackageError> {
        let Some(signature) = &self.signature else {
            return if require {
                Err(PackageError::Signature(format!(
                    "package `{} {}` is unsigned",
                    self.name, self.version
                )))
            } else {
                Ok(())
            };
        };
        if signature.algorithm != "ed25519" {
            return Err(PackageError::Signature(format!(
                "unsupported signature algorithm `{}`",
                signature.algorithm
            )));
        }
        validate_publisher(&signature.publisher)?;
        let public_key = decode_hex(&signature.public_key).map_err(|error| {
            PackageError::Signature(format!(
                "package `{} {}` has an invalid public key: {error}",
                self.name, self.version
            ))
        })?;
        let signature_bytes = decode_hex(&signature.signature).map_err(|error| {
            PackageError::Signature(format!(
                "package `{} {}` has an invalid signature encoding: {error}",
                self.name, self.version
            ))
        })?;
        let payload = signing_payload(self, &signature.publisher, &signature.public_key)?;
        UnparsedPublicKey::new(&ED25519, &public_key)
            .verify(&payload, &signature_bytes)
            .map_err(|_| {
                PackageError::Signature(format!(
                    "signature verification failed for `{} {}` (publisher `{}`)",
                    self.name, self.version, signature.publisher
                ))
            })
    }
}

impl RegistryPackage {
    /// Verify a package and, when the lockfile/trust store carries a pinned
    /// publisher key, require the embedded signature to use exactly that key.
    /// This prevents a package from switching to a different self-signed key
    /// while keeping the same publisher name.
    pub fn verify_signature_with_pin(
        &self,
        require: bool,
        pinned_public_key: Option<&str>,
    ) -> Result<(), PackageError> {
        self.verify_signature(require)?;
        let Some(pinned) = pinned_public_key else {
            return Ok(());
        };
        let Some(signature) = &self.signature else {
            return Err(PackageError::Signature(format!(
                "package `{} {}` is unsigned but the lockfile pins publisher `{}`",
                self.name, self.version, pinned
            )));
        };
        if signature.public_key != pinned {
            return Err(PackageError::Signature(format!(
                "package `{} {}` publisher key {} does not match the pinned key {}",
                self.name, self.version, signature.public_key, pinned
            )));
        }
        Ok(())
    }
}

impl RegistryIndex {
    /// Verify every package. `require` rejects unsigned entries; an invalid
    /// signature is always rejected.
    pub fn verify_signatures(&self, require: bool) -> Result<usize, PackageError> {
        for package in &self.packages {
            package.verify_signature(require)?;
        }
        Ok(self
            .packages
            .iter()
            .filter(|package| package.is_signed())
            .count())
    }

    pub fn signed_count(&self) -> usize {
        self.packages
            .iter()
            .filter(|package| package.is_signed())
            .count()
    }
}

pub(crate) fn signing_payload(
    package: &RegistryPackage,
    publisher: &str,
    public_key: &str,
) -> Result<Vec<u8>, PackageError> {
    canonical_json(&SigningPayload {
        name: &package.name,
        version: &package.version,
        source: &package.source,
        checksum: &package.checksum,
        source_hash: &package.source_hash,
        interface_hash: &package.interface_hash,
        dependencies: &package.dependencies,
        source_files: &package.source_files,
        artifacts: &package.artifacts,
        publisher,
        public_key,
    })
    .map_err(|error| PackageError::Signature(format!("canonical payload failed: {error}")))
}

fn validate_publisher(publisher: &str) -> Result<(), PackageError> {
    if publisher.trim().is_empty() {
        return Err(PackageError::Signature(
            "publisher must not be empty".to_string(),
        ));
    }
    if publisher.len() > 128 || publisher.chars().any(|ch| ch.is_control()) {
        return Err(PackageError::Signature(
            "publisher must be at most 128 printable characters".to_string(),
        ));
    }
    Ok(())
}

fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn decode_hex(value: &str) -> Result<Vec<u8>, String> {
    let value = value.trim();
    if !value.len().is_multiple_of(2) {
        return Err("hex string has an odd length".to_string());
    }
    let mut bytes = Vec::with_capacity(value.len() / 2);
    let raw = value.as_bytes();
    for index in (0..raw.len()).step_by(2) {
        let pair = std::str::from_utf8(&raw[index..index + 2])
            .map_err(|error| format!("hex is not UTF-8: {error}"))?;
        let byte =
            u8::from_str_radix(pair, 16).map_err(|_| format!("invalid hex byte `{pair}`"))?;
        bytes.push(byte);
    }
    Ok(bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeMap;

    fn package() -> RegistryPackage {
        RegistryPackage {
            name: "math".to_string(),
            version: "1.2.0".to_string(),
            source: "registry+https://packages.saqima.dev".to_string(),
            checksum: Some("blake3:math".to_string()),
            source_hash: None,
            interface_hash: None,
            dependencies: BTreeMap::from([("core".to_string(), "^1.0".to_string())]),
            source_files: BTreeMap::new(),
            artifacts: Vec::new(),
            signature: None,
        }
    }

    fn signer() -> PackageSigner {
        PackageSigner::from_seed("alice", [7u8; 32]).unwrap()
    }

    #[test]
    fn signs_and_verifies_a_package() {
        let mut package = package();
        let signer = signer();
        signer.sign_package(&mut package).unwrap();
        assert!(package.is_signed());
        package.verify_signature(true).unwrap();
        let index = RegistryIndex {
            packages: vec![package],
        };
        assert_eq!(index.verify_signatures(true).unwrap(), 1);
        assert_eq!(index.signed_count(), 1);
    }

    #[test]
    fn trust_store_binds_a_publisher_name_to_a_key() {
        let signer = signer();
        let mut package = package();
        signer.sign_package(&mut package).unwrap();
        let key = signer.public_key_hex();

        let trusted =
            PackageTrustStore::parse(&format!("[publishers]\nalice = \"{key}\"\n")).unwrap();
        trusted.verify_package(&package, true).unwrap();
        trusted
            .verify_index(
                &RegistryIndex {
                    packages: vec![package.clone()],
                },
                true,
            )
            .unwrap();

        let other = PackageSigner::from_seed("alice", [8u8; 32])
            .unwrap()
            .public_key_hex();
        let wrong =
            PackageTrustStore::parse(&format!("[publishers]\nalice = \"{other}\"\n")).unwrap();
        assert!(wrong.verify_package(&package, true).is_err());

        let unknown =
            PackageTrustStore::parse(&format!("[publishers]\nbob = \"{key}\"\n")).unwrap();
        assert!(unknown.verify_package(&package, true).is_err());

        let empty = PackageTrustStore::default();
        empty.verify_package(&package, true).unwrap();
    }

    #[test]
    fn rejects_tampered_metadata_and_signatures() {
        let mut package = package();
        signer().sign_package(&mut package).unwrap();
        let mut tampered = package.clone();
        tampered.checksum = Some("blake3:evil".to_string());
        assert!(tampered.verify_signature(true).is_err());

        let mut tampered = package.clone();
        tampered.version = "9.9.9".to_string();
        assert!(tampered.verify_signature(true).is_err());

        let mut tampered = package.clone();
        if let Some(signature) = &mut tampered.signature {
            signature.publisher = "mallory".to_string();
        }
        assert!(tampered.verify_signature(true).is_err());

        let mut tampered = package;
        if let Some(signature) = &mut tampered.signature {
            signature.signature = "00".repeat(64);
        }
        assert!(tampered.verify_signature(true).is_err());
    }

    #[test]
    fn unsigned_is_only_allowed_when_not_required() {
        let package = package();
        package.verify_signature(false).unwrap();
        assert!(package.verify_signature(true).is_err());
        let index = RegistryIndex {
            packages: vec![package],
        };
        assert!(index.verify_signatures(true).is_err());
        assert_eq!(index.verify_signatures(false).unwrap(), 0);
        assert_eq!(index.signed_count(), 0);
    }

    #[test]
    fn rejects_bad_algorithms_and_encodings() {
        let mut package = package();
        signer().sign_package(&mut package).unwrap();
        let mut bad = package.clone();
        if let Some(signature) = &mut bad.signature {
            signature.algorithm = "rsa".to_string();
        }
        assert!(bad.verify_signature(true).is_err());

        let mut bad = package.clone();
        if let Some(signature) = &mut bad.signature {
            signature.public_key = "not-hex".to_string();
        }
        assert!(bad.verify_signature(true).is_err());

        let mut bad = package;
        if let Some(signature) = &mut bad.signature {
            signature.signature = "abc".to_string();
        }
        assert!(bad.verify_signature(true).is_err());
    }

    #[test]
    fn private_key_roundtrip_preserves_public_identity() {
        let signer = PackageSigner::generate("bob").unwrap();
        let public = signer.public_key_hex();
        let private = signer.private_key_hex().unwrap();
        assert!(private.starts_with(KEY_PROTOCOL));
        let restored = PackageSigner::from_private_key_hex("bob", &private).unwrap();
        assert_eq!(restored.public_key_hex(), public);

        let mut package = package();
        restored.sign_package(&mut package).unwrap();
        package.verify_signature(true).unwrap();
    }

    #[test]
    fn deterministic_key_is_stable() {
        let first = signer().public_key_hex();
        let second = signer().public_key_hex();
        assert_eq!(first, second);
        assert!(PackageSigner::from_seed("", [1u8; 32]).is_err());
    }
}
