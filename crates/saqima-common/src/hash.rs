use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

/// A 32-byte BLAKE3 digest.
pub type Hash = [u8; 32];

/// Error returned when a hex digest cannot be parsed.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum HashParseError {
    #[error("hash must contain exactly 64 hex characters, got {0}")]
    InvalidLength(usize),
    #[error("invalid hex character at byte {0}")]
    InvalidCharacter(usize),
}

/// A content-addressed identity.
///
/// The human-readable form is lowercase hex. The in-memory form is the raw
/// 32-byte BLAKE3 digest.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ContentHash(pub Hash);

impl ContentHash {
    pub const ZERO: Self = Self([0u8; 32]);

    pub fn new(hash: Hash) -> Self {
        Self(hash)
    }

    pub fn as_bytes(&self) -> &Hash {
        &self.0
    }

    pub fn to_hex(self) -> String {
        to_hex(&self.0)
    }

    pub fn from_hex(value: &str) -> Result<Self, HashParseError> {
        from_hex(value).map(Self)
    }
}

impl fmt::Display for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl fmt::Debug for ContentHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ContentHash({})", self.to_hex())
    }
}

impl FromStr for ContentHash {
    type Err = HashParseError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::from_hex(s)
    }
}

impl Serialize for ContentHash {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.to_hex())
    }
}

impl<'de> Deserialize<'de> for ContentHash {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let value = String::deserialize(deserializer)?;
        Self::from_hex(&value).map_err(serde::de::Error::custom)
    }
}

/// Hash arbitrary bytes with BLAKE3.
pub fn hash_bytes(bytes: &[u8]) -> Hash {
    *blake3::hash(bytes).as_bytes()
}

/// Hash a UTF-8 string with BLAKE3.
pub fn hash_str(value: &str) -> Hash {
    hash_bytes(value.as_bytes())
}

/// Hash a serializable value.
///
/// Callers MUST use ordered collections (`BTreeMap`, `Vec` with a defined
/// order) and stable struct field order. This is the canonical serialization
/// rule used by interface and action hashes.
pub fn canonical_json<T: Serialize>(value: &T) -> Result<Vec<u8>, serde_json::Error> {
    serde_json::to_vec(value)
}

/// Hash a serializable value after canonical JSON serialization.
pub fn hash_canonical_json<T: Serialize>(value: &T) -> Result<Hash, serde_json::Error> {
    canonical_json(value).map(|bytes| hash_bytes(&bytes))
}

/// Encode a digest as lowercase hex.
pub fn to_hex(hash: &Hash) -> String {
    let mut out = String::with_capacity(64);
    for byte in hash {
        use std::fmt::Write;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

/// Decode a lowercase or uppercase hex digest.
pub fn from_hex(value: &str) -> Result<Hash, HashParseError> {
    if value.len() != 64 {
        return Err(HashParseError::InvalidLength(value.len()));
    }

    let mut bytes = [0u8; 32];
    let raw = value.as_bytes();
    for (index, chunk) in raw.chunks_exact(2).enumerate() {
        let high = decode_nibble(chunk[0]).ok_or(HashParseError::InvalidCharacter(index * 2))?;
        let low = decode_nibble(chunk[1]).ok_or(HashParseError::InvalidCharacter(index * 2 + 1))?;
        bytes[index] = (high << 4) | low;
    }
    Ok(bytes)
}

fn decode_nibble(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_roundtrip() {
        let hash = hash_str("saqima");
        let encoded = to_hex(&hash);
        assert_eq!(encoded.len(), 64);
        assert_eq!(from_hex(&encoded).unwrap(), hash);
        assert_eq!(ContentHash::from_hex(&encoded).unwrap().0, hash);
    }

    #[test]
    fn rejects_bad_hashes() {
        assert_eq!(from_hex("abc"), Err(HashParseError::InvalidLength(3)));
        assert!(matches!(
            from_hex(&"z".repeat(64)),
            Err(HashParseError::InvalidCharacter(0))
        ));
    }

    #[test]
    fn hashes_are_deterministic_and_distinct() {
        assert_eq!(hash_str("abc"), hash_str("abc"));
        assert_ne!(hash_str("abc"), hash_str("abd"));
    }

    #[test]
    fn canonical_json_is_stable_for_ordered_values() {
        #[derive(Serialize)]
        struct Demo {
            b: u32,
            a: u32,
        }
        let value = Demo { b: 2, a: 1 };
        assert_eq!(
            String::from_utf8(canonical_json(&value).unwrap()).unwrap(),
            r#"{"b":2,"a":1}"#
        );
    }
}
