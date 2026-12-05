//! Hashing, HMAC, signatures and key material mirroring the compiled `crypto`
//! module.

use crate::encoding::{hex_decode, hex_encode, Bytes};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair as RingKeyPair, UnparsedPublicKey, ED25519};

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

fn gf_mul(mut left: u8, mut right: u8) -> u8 {
    let mut result = 0u8;
    for _ in 0..8 {
        if right & 1 != 0 {
            result ^= left;
        }
        let high = left & 0x80;
        left <<= 1;
        if high != 0 {
            left ^= 0x1B;
        }
        right >>= 1;
    }
    result
}

fn gf_pow(value: u8, exponent: u32) -> u8 {
    let mut result = 1u8;
    for _ in 0..exponent {
        result = gf_mul(result, value);
    }
    result
}

fn rotl8(value: u8, bits: u32) -> u8 {
    value.rotate_left(bits)
}

fn aes_sbox(value: u8) -> u8 {
    let inverse = if value == 0 { 0 } else { gf_pow(value, 254) };
    inverse ^ rotl8(inverse, 1) ^ rotl8(inverse, 2) ^ rotl8(inverse, 3) ^ rotl8(inverse, 4) ^ 0x63
}

fn aes_expand_key(key: &[u8]) -> Option<[u8; 176]> {
    if key.len() != 16 {
        return None;
    }
    let mut schedule = [0u8; 176];
    schedule[..16].copy_from_slice(key);
    let mut rcon = 1u8;
    for word in 4..44 {
        let offset = word * 4;
        let mut first = schedule[offset - 4];
        let mut second = schedule[offset - 3];
        let mut third = schedule[offset - 2];
        let mut fourth = schedule[offset - 1];
        if word % 4 == 0 {
            let saved = first;
            first = aes_sbox(second) ^ rcon;
            second = aes_sbox(third);
            third = aes_sbox(fourth);
            fourth = aes_sbox(saved);
            rcon = gf_mul(rcon, 2);
        }
        schedule[offset] = schedule[offset - 16] ^ first;
        schedule[offset + 1] = schedule[offset - 15] ^ second;
        schedule[offset + 2] = schedule[offset - 14] ^ third;
        schedule[offset + 3] = schedule[offset - 13] ^ fourth;
    }
    Some(schedule)
}

fn aes_add_round_key(state: &mut [u8; 16], schedule: &[u8; 176], round: usize) {
    for index in 0..16 {
        state[index] ^= schedule[round * 16 + index];
    }
}

fn aes_sub_bytes(state: &mut [u8; 16]) {
    for byte in state.iter_mut() {
        *byte = aes_sbox(*byte);
    }
}

fn aes_shift_rows(state: &mut [u8; 16]) {
    let source = *state;
    state[1] = source[5];
    state[5] = source[9];
    state[9] = source[13];
    state[13] = source[1];
    state[2] = source[10];
    state[6] = source[14];
    state[10] = source[2];
    state[14] = source[6];
    state[3] = source[15];
    state[7] = source[3];
    state[11] = source[7];
    state[15] = source[11];
}

fn aes_mix_columns(state: &mut [u8; 16]) {
    for column in 0..4 {
        let offset = column * 4;
        let a0 = state[offset];
        let a1 = state[offset + 1];
        let a2 = state[offset + 2];
        let a3 = state[offset + 3];
        let total = a0 ^ a1 ^ a2 ^ a3;
        state[offset] = a0 ^ total ^ gf_mul(a0 ^ a1, 2);
        state[offset + 1] = a1 ^ total ^ gf_mul(a1 ^ a2, 2);
        state[offset + 2] = a2 ^ total ^ gf_mul(a2 ^ a3, 2);
        state[offset + 3] = a3 ^ total ^ gf_mul(a3 ^ a0, 2);
    }
}

/// Encrypt one 16-byte AES block.
pub fn aes_encrypt_block(key: &Bytes, block: &Bytes) -> Option<Bytes> {
    if key.len() != 16 || block.len() != 16 {
        return None;
    }
    let schedule = aes_expand_key(key.as_slice())?;
    let mut state = [0u8; 16];
    state.copy_from_slice(block.as_slice());
    aes_add_round_key(&mut state, &schedule, 0);
    for round in 1..=9 {
        aes_sub_bytes(&mut state);
        aes_shift_rows(&mut state);
        aes_mix_columns(&mut state);
        aes_add_round_key(&mut state, &schedule, round);
    }
    aes_sub_bytes(&mut state);
    aes_shift_rows(&mut state);
    aes_add_round_key(&mut state, &schedule, 10);
    Some(Bytes::from_slice(&state))
}

fn aes_increment_counter(counter: &mut [u8; 16]) {
    for byte in counter.iter_mut().rev() {
        let (value, overflow) = byte.overflowing_add(1);
        *byte = value;
        if !overflow {
            break;
        }
    }
}

/// Encrypt bytes with AES-128-CTR. `nonce` is a 16-byte initial counter block.
pub fn aes_encrypt(key: &Bytes, nonce: &Bytes, plaintext: &Bytes) -> Option<Bytes> {
    if key.len() != 16 || nonce.len() != 16 {
        return None;
    }
    let mut counter = [0u8; 16];
    counter.copy_from_slice(nonce.as_slice());
    let mut output = Vec::with_capacity(plaintext.len());
    for chunk in plaintext.as_slice().chunks(16) {
        let block = aes_encrypt_block(key, &Bytes::from_slice(&counter))?;
        for (index, byte) in chunk.iter().enumerate() {
            output.push(byte ^ block.as_slice()[index]);
        }
        aes_increment_counter(&mut counter);
    }
    Some(Bytes::from_slice(&output))
}

/// Decrypt AES-128-CTR ciphertext (CTR is symmetric).
pub fn aes_decrypt(key: &Bytes, nonce: &Bytes, ciphertext: &Bytes) -> Option<Bytes> {
    aes_encrypt(key, nonce, ciphertext)
}

/// AES-128 is available.
pub fn aes_supported() -> bool {
    true
}

/// An Ed25519 key pair.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyPair {
    pub private: Bytes,
    pub public: Bytes,
}

/// Generate a fresh Ed25519 key pair.
pub fn signature_keypair() -> Option<KeyPair> {
    let rng = SystemRandom::new();
    let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng).ok()?;
    let key = Ed25519KeyPair::from_pkcs8(pkcs8.as_ref()).ok()?;
    Some(KeyPair {
        private: Bytes::from_slice(pkcs8.as_ref()),
        public: Bytes::from_slice(key.public_key().as_ref()),
    })
}

/// Sign a message with an Ed25519 private key.
pub fn sign(private_key: &Bytes, message: &Bytes) -> Option<Bytes> {
    let key = Ed25519KeyPair::from_pkcs8(private_key.as_slice()).ok()?;
    Some(Bytes::from_slice(key.sign(message.as_slice()).as_ref()))
}

/// Verify an Ed25519 signature.
pub fn verify(public_key: &Bytes, message: &Bytes, signature: &Bytes) -> bool {
    UnparsedPublicKey::new(&ED25519, public_key.as_slice())
        .verify(message.as_slice(), signature.as_slice())
        .is_ok()
}

/// Public-key Ed25519 signatures are available.
pub fn signature_supported() -> bool {
    true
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
        assert!(aes_supported());
        assert!(signature_supported());
    }

    #[test]
    fn aes_matches_the_nist_block_vector_and_ctr_roundtrips() {
        let key = hex_decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let block = hex_decode("00112233445566778899aabbccddeeff").unwrap();
        let encrypted = aes_encrypt_block(&key, &block).unwrap();
        assert_eq!(hex_encode(&encrypted), "69c4e0d86a7b0430d8cdb78070b4c55a");

        let nonce = hex_decode("000102030405060708090a0b0c0d0e0f").unwrap();
        let plaintext = Bytes::from_string("hello aes ctr");
        let ciphertext = aes_encrypt(&key, &nonce, &plaintext).unwrap();
        let decrypted = aes_decrypt(&key, &nonce, &ciphertext).unwrap();
        assert_eq!(decrypted, plaintext);
    }

    #[test]
    fn ed25519_signatures_roundtrip_and_reject_tampering() {
        let pair = signature_keypair().unwrap();
        let message = Bytes::from_string("sign me");
        let signature = sign(&pair.private, &message).unwrap();
        assert!(verify(&pair.public, &message, &signature));
        assert!(!verify(
            &pair.public,
            &Bytes::from_string("other"),
            &signature
        ));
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
