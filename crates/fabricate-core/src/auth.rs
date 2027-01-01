//! Opt-in built-in authentication (feature `auth-builtin`): argon2id
//! password hashing and offline RFC 6238 TOTP two-factor codes.
//!
//! This is the credential side of the remote API (crate::remote_api):
//! it stores and checks the secrets a principal presents, while the
//! principal, role, scope, rate-limit and audit logic stays there and
//! is not duplicated here. Nothing in this module reads the clock or
//! talks to the network; TOTP times are passed in as arguments
//! (docs/RULES.md §1).

use argon2::{
    password_hash::{PasswordHash, PasswordVerifier, SaltString},
    Algorithm, Argon2, Params, PasswordHasher, Version,
};
use rand_core::{OsRng, RngCore};
use totp_rs::{Algorithm as TotpAlgorithm, Secret, TOTP};

/// The argon2id (v0x13) hasher. The costs are the argon2 crate
/// defaults, written out so a change is a deliberate edit: 19 MiB
/// memory, 2 iterations, 1 parallel lane, 256-bit output.
fn argon2id() -> Argon2<'static> {
    Argon2::new(
        Algorithm::Argon2id,
        Version::V0x13,
        Params::new(19 * 1024, 2, 1, Some(32)).expect("in-range argon2 parameters"),
    )
}

/// Hash `password` into a PHC string with argon2id (v0x13): a random
/// salt from the OS RNG and a 256-bit output. The salt makes two
/// hashes of the same password differ.
pub fn hash_password(password: &str) -> Result<String, String> {
    let salt = SaltString::generate(&mut OsRng);
    argon2id()
        .hash_password(password.as_bytes(), &salt)
        .map(|hash| hash.to_string())
        .map_err(|e| e.to_string())
}

/// Check `password` against a PHC string minted by `hash_password`.
/// True only for the right password; false for a wrong password, a
/// malformed PHC string, or a hash of another algorithm or version.
pub fn verify_password(password: &str, phc: &str) -> bool {
    let Ok(hash) = PasswordHash::new(phc) else {
        return false;
    };
    // Only argon2id v0x13 is accepted: this module mints exactly that.
    if hash.algorithm != Algorithm::Argon2id.ident() || hash.version != Some(19) {
        return false;
    }
    argon2id()
        .verify_password(password.as_bytes(), &hash)
        .is_ok()
}

/// TOTP parameters: RFC 6238 with the defaults every authenticator app
/// expects — SHA-1, 6 digits, a 30 s step.
const TOTP_STEP: u64 = 30;

/// One step either side of the current one is accepted, so a code
/// stays valid across the step boundary.
const TOTP_SKEW: u8 = 1;

/// A TOTP from a base32 `secret`. The RFC 6238 128-bit minimum secret
/// length is enforced by totp-rs; base32 input is case-insensitive.
fn totp(secret_base32: &str) -> Result<TOTP, String> {
    if secret_base32.is_empty() {
        return Err("empty TOTP secret".to_string());
    }
    let secret = Secret::Encoded(secret_base32.to_ascii_uppercase())
        .to_bytes()
        .map_err(|_| "malformed base32 TOTP secret".to_string())?;
    TOTP::new(TotpAlgorithm::SHA1, 6, TOTP_SKEW, TOTP_STEP, secret).map_err(|e| e.to_string())
}

/// A random TOTP secret: 160 bits (the length RFC 6238 RECOMMENDs),
/// base32-encoded without padding.
pub fn totp_generate_secret() -> String {
    let mut bytes = [0u8; 20];
    OsRng.fill_bytes(&mut bytes);
    Secret::Raw(bytes.to_vec()).to_encoded().to_string()
}

/// The 6-digit RFC 6238 code for `secret_base32` at `unix_time_secs`.
pub fn totp_code(secret_base32: &str, unix_time_secs: u64) -> Result<String, String> {
    totp(secret_base32).map(|t| t.generate(unix_time_secs))
}

/// Whether `code` is the TOTP for `secret_base32` at `unix_time_secs`,
/// accepting the current 30 s step and one step either side. False for
/// a wrong code or a malformed secret.
pub fn totp_verify(secret_base32: &str, code: &str, unix_time_secs: u64) -> bool {
    totp(secret_base32).is_ok_and(|t| t.check(code, unix_time_secs))
}
