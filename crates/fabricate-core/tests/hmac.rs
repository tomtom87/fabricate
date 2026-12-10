//! HMAC-SHA-256 (RFC 2104) checked against the RFC 4231 test vectors, plus
//! the constant-time hex verifier.

use fabricate_core::hmac::{hmac_sha256, verify_sha256_hex};

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[test]
fn rfc_4231_test_case_1() {
    let key = [0x0bu8; 20];
    assert_eq!(
        hex(&hmac_sha256(&key, b"Hi There")),
        "b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7"
    );
}

#[test]
fn rfc_4231_test_case_2() {
    assert_eq!(
        hex(&hmac_sha256(b"Jefe", b"what do ya want for nothing?")),
        "5bdcc146bf60754e6a042426089575c75a003f089d2739839dec58b964ec3843"
    );
}

#[test]
fn a_key_longer_than_the_block_is_hashed_first() {
    let key = [0xaau8; 131];
    assert_eq!(
        hex(&hmac_sha256(
            &key,
            b"Test Using Larger Than Block-Size Key - Hash Key First"
        )),
        "60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54"
    );
}

#[test]
fn verify_accepts_the_right_digest_in_either_case() {
    let key = [0x0bu8; 20];
    let msg = b"Hi There";
    let digest = hex(&hmac_sha256(&key, msg));
    assert!(verify_sha256_hex(&key, msg, &digest));
    assert!(verify_sha256_hex(&key, msg, &digest.to_uppercase()));
}

#[test]
fn verify_rejects_wrong_short_long_and_non_hex() {
    let key = [0x0bu8; 20];
    let msg = b"Hi There";
    let digest = hex(&hmac_sha256(&key, msg));
    // Right shape, wrong digest.
    let mut wrong = digest.clone();
    wrong.replace_range(0..2, "ff");
    assert!(!verify_sha256_hex(&key, msg, &wrong));
    // Short and long input.
    assert!(!verify_sha256_hex(&key, msg, &digest[..63]));
    assert!(!verify_sha256_hex(&key, msg, &format!("{digest}00")));
    // Non-hex input, right length.
    assert!(!verify_sha256_hex(&key, msg, &format!("g{}", &digest[1..])));
}
