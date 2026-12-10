//! HMAC-SHA-256 (RFC 2104) over the crate's SHA-256, for authenticating
//! payloads. `verify_sha256_hex` compares in constant time.

use crate::sha256::sha256_bytes;

const BLOCK: usize = 64;

/// HMAC-SHA-256 of `msg` under `key` (RFC 2104). Keys longer than the
/// 64-byte block are hashed first.
pub fn hmac_sha256(key: &[u8], msg: &[u8]) -> [u8; 32] {
    let mut k = [0u8; BLOCK];
    if key.len() > BLOCK {
        k[..32].copy_from_slice(&sha256_bytes(key));
    } else {
        k[..key.len()].copy_from_slice(key);
    }
    let mut inner = Vec::with_capacity(BLOCK + msg.len());
    inner.extend(k.iter().map(|b| b ^ 0x36));
    inner.extend_from_slice(msg);
    let inner = sha256_bytes(&inner);
    let mut outer = Vec::with_capacity(BLOCK + 32);
    outer.extend(k.iter().map(|b| b ^ 0x5c));
    outer.extend_from_slice(&inner);
    sha256_bytes(&outer)
}

/// Constant-time check that the HMAC-SHA-256 of `msg` under `key` equals
/// `hex`, a 64-character lowercase or uppercase hex string. A wrong length
/// or non-hex input is false; the 32-byte comparison never exits early.
pub fn verify_sha256_hex(key: &[u8], msg: &[u8], hex: &str) -> bool {
    let h = hex.as_bytes();
    if h.len() != 64 {
        return false;
    }
    let mut expected = [0u8; 32];
    let (pairs, _) = h.as_chunks::<2>();
    for (i, pair) in pairs.iter().enumerate() {
        let (hi, lo) = match (hex_val(pair[0]), hex_val(pair[1])) {
            (Some(hi), Some(lo)) => (hi, lo),
            _ => return false,
        };
        expected[i] = hi * 16 + lo;
    }
    let actual = hmac_sha256(key, msg);
    let mut diff = 0u8;
    for (a, e) in actual.iter().zip(expected.iter()) {
        diff |= a ^ e;
    }
    diff == 0
}

fn hex_val(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}
