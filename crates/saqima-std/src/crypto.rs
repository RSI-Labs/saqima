//! Hashing, HMAC, signatures and key material mirroring the compiled `crypto`
//! module.

use crate::encoding::{hex_decode, hex_encode, Bytes};
use ring::rand::{SecureRandom, SystemRandom};

/// SHA-256 digest bytes.
pub fn sha256(value: &Bytes) -> Bytes {
    let digest = ring::digest::digest(&ring::digest::SHA256, value.as_slice());
    Bytes::from_slice(digest.as_ref())
}

/// SHA-256 as lowercase hexadecimal.
pub fn sha256_hex(value: &Bytes) -> String {
    hex_encode(&sha256(value))
}

/// SHA-1 digest bytes (legacy protocol compatibility).
pub fn sha1(value: &Bytes) -> Bytes {
    let digest = ring::digest::digest(&ring::digest::SHA1_FOR_LEGACY_USE_ONLY, value.as_slice());
    Bytes::from_slice(digest.as_ref())
}

/// SHA-1 as lowercase hexadecimal.
pub fn sha1_hex(value: &Bytes) -> String {
    hex_encode(&sha1(value))
}

/// HMAC-SHA256 bytes.
pub fn hmac_sha256(key: &Bytes, message: &Bytes) -> Bytes {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key.as_slice());
    let tag = ring::hmac::sign(&key, message.as_slice());
    Bytes::from_slice(tag.as_ref())
}

/// HMAC-SHA256 as lowercase hexadecimal.
pub fn hmac_sha256_hex(key: &Bytes, message: &Bytes) -> String {
    hex_encode(&hmac_sha256(key, message))
}

/// Compare two byte buffers in constant time.
pub fn constant_time_eq(left: &Bytes, right: &Bytes) -> bool {
    if left.len() != right.len() {
        return false;
    }
    let difference = left
        .as_slice()
        .iter()
        .zip(right.as_slice())
        .fold(0u8, |accumulator, (left, right)| {
            accumulator | (left ^ right)
        });
    difference == 0
}

/// Verify an HMAC-SHA256 tag.
pub fn verify_hmac(key: &Bytes, message: &Bytes, tag: &Bytes) -> bool {
    constant_time_eq(&hmac_sha256(key, message), tag)
}

/// Generate `length` cryptographically secure random bytes.
pub fn random_bytes(length: usize) -> Bytes {
    let mut output = vec![0u8; length];
    SystemRandom::new()
        .fill(&mut output)
        .expect("system random source");
    Bytes::from_slice(&output)
}

/// Generate a hex-encoded random key of `bytes` bytes.
pub fn random_key_hex(bytes: usize) -> String {
    hex_encode(&random_bytes(bytes))
}

/// Decode a hex key.
pub fn key_from_hex(value: &str) -> Option<Bytes> {
    hex_decode(value)
}

/// AES is not implemented in this revision.
pub fn aes_supported() -> bool {
    false
}

/// Placeholder for AES-128-CBC encryption.
pub fn aes_encrypt(_key: &Bytes, _iv: &Bytes, _plaintext: &Bytes) -> Option<Bytes> {
    None
}

/// Placeholder for AES-128-CBC decryption.
pub fn aes_decrypt(_key: &Bytes, _iv: &Bytes, _ciphertext: &Bytes) -> Option<Bytes> {
    None
}

/// Public-key signatures are not implemented in this revision.
pub fn signature_supported() -> bool {
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sha256_and_hmac_match_known_vectors() {
        let abc = Bytes::from_string("abc");
        assert_eq!(
            sha256_hex(&abc),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha256_hex(&Bytes::from_string("")),
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
        );
        assert_eq!(sha1_hex(&abc), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(&Bytes::from_string("")),
            "da39a3ee5e6b4b0d3255bfef95601890afd80709"
        );

        let key = Bytes::from_string("key");
        let message = Bytes::from_string("The quick brown fox jumps over the lazy dog");
        let tag = hmac_sha256(&key, &message);
        assert_eq!(
            hmac_sha256_hex(&key, &message),
            "f7bc83f430538424b13298e6aa6fb143ef4d59a14946175997479dbc2d1a3cd8"
        );
        assert!(verify_hmac(&key, &message, &tag));
        assert!(!constant_time_eq(&tag, &Bytes::from_string("short")));
        assert!(!aes_supported());
        assert!(!signature_supported());
    }

    #[test]
    fn random_keys_have_the_requested_length() {
        let key = random_bytes(32);
        assert_eq!(key.len(), 32);
        let hex = random_key_hex(16);
        assert_eq!(hex.len(), 32);
        assert_eq!(key_from_hex(&hex).unwrap().len(), 16);
    }
}
