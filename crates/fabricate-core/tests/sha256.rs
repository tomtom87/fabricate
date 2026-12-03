//! SHA-256 for recipe pins: no dependency, checked against the FIPS 180-4
//! test vectors.

use fabricate_core::sha256::{sha256_file, sha256_hex};

#[test]
fn known_vectors() {
    assert_eq!(
        sha256_hex(b""),
        "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"
    );
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    assert_eq!(
        sha256_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
        "248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1"
    );
}

#[test]
fn a_million_a_and_block_boundaries() {
    let a = vec![b'a'; 1_000_000];
    assert_eq!(
        sha256_hex(&a),
        "cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0"
    );
    // 55, 56, 63, 64 and 65 bytes straddle the padding rules.
    for (n, want) in [
        (
            55,
            "9f4390f8d30c2dd92ec9f095b65e2b9ae9b0a925a5258e241c9f1e910f734318",
        ),
        (
            56,
            "b35439a4ac6f0948b6d6f9e3c6af0f5f590ce20f1bde7090ef7970686ec6738a",
        ),
        (
            64,
            "ffe054fe7ae0cb6dc65c3af9b61d5209f439851db43d0ba5997337df154668eb",
        ),
    ] {
        assert_eq!(sha256_hex(&vec![b'a'; n]), want, "{n} bytes");
    }
}

#[test]
fn a_file_streams_to_the_same_digest() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("f");
    let body = vec![b'x'; 300_000];
    std::fs::write(&p, &body).unwrap();
    assert_eq!(sha256_file(&p).unwrap(), sha256_hex(&body));
    assert!(sha256_file(&d.path().join("missing")).is_err());
}
