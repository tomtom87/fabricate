# Built-in auth (opt-in)

`fabricate-core` has an opt-in feature, `auth-builtin`, that adds
argon2id password hashing and offline RFC 6238 TOTP two-factor codes.
It is off by default: the default build does not compile the module and
pulls in no extra dependencies (`argon2`, `rand_core`, `totp-rs` are
optional and enabled only by the feature).

It is the credential side of the remote API (`fabricate_core::remote_api`):
it stores and checks the secrets a principal presents. The principal,
role (viewer / agent / operator / super-admin), project scope,
rate-limit and audit-log logic stays in `remote_api` and is not
duplicated here.

## Building

```sh
cargo build -p fabricate-core --features auth-builtin
cargo test -p fabricate-core --features auth-builtin
```

## Passwords

- `hash_password(password: &str) -> Result<String, String>` —
  argon2id (v0x13) with a random salt from the OS RNG and a 256-bit
  output, returned as a PHC string. Two hashes of the same password
  differ.
- `verify_password(password: &str, phc: &str) -> bool` — true only for
  the right password. False, never a panic, for a wrong password, a
  malformed PHC string, or a hash of another algorithm or version.

Only the PHC string is stored; the password itself is never kept or
logged.

## TOTP

- `totp_generate_secret() -> String` — a random 160-bit secret,
  base32-encoded without padding (the length RFC 6238 RECOMMENDs).
- `totp_code(secret_base32: &str, unix_time_secs: u64)
  -> Result<String, String>` — the 6-digit RFC 6238 code (SHA-1,
  30 s step) for that time.
- `totp_verify(secret_base32: &str, code: &str, unix_time_secs: u64)
  -> bool` — accepts the current 30 s step and one step either side.
  False for a wrong code or a malformed secret.

The time is passed in as an argument; the module reads no clock and
talks to no network, so it stays inside the no-timers rule
(RULES §1).
