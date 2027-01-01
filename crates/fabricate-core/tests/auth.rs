//! Opt-in built-in authentication (feature `auth-builtin`): argon2id
//! password hashing and offline RFC 6238 TOTP codes.

#![cfg(feature = "auth-builtin")]

use fabricate_core::auth::{
    hash_password, totp_code, totp_generate_secret, totp_verify, verify_password,
};

#[test]
fn argon2id_round_trip() {
    let password = "correct horse battery staple";
    let phc = hash_password(password).expect("hashing fails");
    // The PHC string says what it is: argon2id, version 0x13 (19).
    assert!(
        phc.starts_with("$argon2id$v=19$"),
        "not an argon2id v0x13 PHC string: {phc}"
    );
    assert!(verify_password(password, &phc));
}

#[test]
fn argon2id_refuses_wrong_password() {
    let phc = hash_password("correct horse battery staple").expect("hashing fails");
    assert!(!verify_password("correct horse battery stapler", &phc));
    assert!(!verify_password("Correct horse battery staple", &phc));
    assert!(!verify_password("", &phc));
}

#[test]
fn argon2id_salt_is_random() {
    let a = hash_password("same password").expect("hashing fails");
    let b = hash_password("same password").expect("hashing fails");
    assert_ne!(
        a, b,
        "two hashes of the same password must differ (random salt)"
    );
    assert!(verify_password("same password", &a));
    assert!(verify_password("same password", &b));
}

#[test]
fn argon2id_malformed_hash_is_refused() {
    for phc in [
        "",
        "not a phc string",
        "$argon2id$v=19$m=19456,t=2,p=1$",
        "argon2id$v=19$m=19456,t=2,p=1$c2FsdA=",
        "argon2id$v=18$m=19456,t=2,p=1$c2FsdA$wh2Kp2cocEccXTZ8wBxC9V9r4oYT5uIoPBeBuMjf33g=",
        "argon2i$v=19$m=19456,t=2,p=1$c2FsdA$wh2Kp2cocEccXTZ8wBxC9V9r4oYT5uIoPBeBuMjf33g=",
    ] {
        assert!(!verify_password("anything", phc), "accepted {phc:?}");
    }
}

#[test]
fn totp_round_trip_offline() {
    let secret = totp_generate_secret();
    // 160 bits of base32: the length RFC 6238 RECOMMENDs.
    assert_eq!(secret.len(), 32);
    let time = 1_700_000_000u64;
    let code = totp_code(&secret, time).expect("code generation fails");
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));
    assert!(totp_verify(&secret, &code, time));
    // Lowercase input is the same secret.
    assert!(totp_verify(&secret.to_lowercase(), &code, time));
}

#[test]
fn totp_refuses_wrong_code() {
    let secret = totp_generate_secret();
    let time = 1_700_000_000u64;
    let code = totp_code(&secret, time).expect("code generation fails");
    // A different 6-digit code, and codes of the wrong shape.
    let flipped = flip_digit(&code);
    assert_ne!(flipped, code);
    assert!(!totp_verify(&secret, &flipped, time));
    assert!(!totp_verify(&secret, "", time));
    assert!(!totp_verify(&secret, "12345", time));
    assert!(!totp_verify(&secret, "1234567", time));
    assert!(!totp_verify(&secret, "abcdef", time));
}

/// One digit of `code`, a 6-digit string, bumped by one (mod 10).
fn flip_digit(code: &str) -> String {
    let mut out: Vec<char> = code.chars().collect();
    let i = out.iter().position(|c| *c != '9').unwrap_or(0);
    out[i] = char::from_digit((out[i].to_digit(10).unwrap() + 1) % 10, 10).unwrap();
    out.into_iter().collect()
}

#[test]
fn totp_accepts_adjacent_step_only() {
    let secret = totp_generate_secret();
    let t0 = 30 * 1000u64; // the first second of step 100
    let code = totp_code(&secret, t0).expect("code generation fails");
    // The current step and one step either side are accepted.
    assert!(totp_verify(&secret, &code, t0 - 30));
    assert!(totp_verify(&secret, &code, t0));
    assert!(totp_verify(&secret, &code, t0 + 29));
    assert!(totp_verify(&secret, &code, t0 + 30));
    // Two steps away is not.
    assert!(!totp_verify(&secret, &code, t0 - 60));
    assert!(!totp_verify(&secret, &code, t0 + 61));
}

#[test]
fn totp_malformed_secret_is_refused() {
    // Not base32, padded, or shorter than the RFC 6238 128-bit minimum
    // (24 base32 chars decode to 15 bytes).
    for secret in ["", "!!!", "GEZDGNBVGY3TQOJQ=", "GEZDGNBVGY3TQOJQGEZDGNBV"] {
        assert!(
            totp_code(secret, 1_700_000_000).is_err(),
            "accepted {secret:?}"
        );
        assert!(
            !totp_verify(secret, "123456", 1_700_000_000),
            "accepted {secret:?}"
        );
    }
}

#[test]
fn rfc_6238_test_vectors() {
    // RFC 6238 appendix B: the 20-byte key "12345678901234567890",
    // SHA-1, the 6-digit code is the last six of the 8-digit vector.
    let secret = "GEZDGNBVGY3TQOJQGEZDGNBVGY3TQOJQ";
    for (time, code) in [
        (59u64, "287082"),
        (1_111_111_109, "081804"),
        (1_111_111_111, "050471"),
        (1_234_567_890, "005924"),
        (2_000_000_000, "279037"),
        (20_000_000_000, "353130"),
    ] {
        assert_eq!(totp_code(secret, time).expect("vector code fails"), code);
        assert!(totp_verify(secret, code, time));
    }
}
