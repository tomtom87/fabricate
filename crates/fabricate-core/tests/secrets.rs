use fabricate_core::config::Config;
use fabricate_core::secrets::{SecretError, SecretRef};

fn cfg_with_secret(body: &str) -> String {
    format!("[factory]\nname = \"t\"\nstate_root = \"/tmp/x\"\n\n[secrets.tok]\n{body}\n")
}

#[test]
fn resolves_from_env() {
    std::env::set_var("FABRICATE_TEST_SECRET_ENV_A", "s3cr3t-a");
    let r = SecretRef::Env {
        env: "FABRICATE_TEST_SECRET_ENV_A".into(),
    };
    assert_eq!(r.resolve().unwrap().expose(), "s3cr3t-a");
}

#[test]
fn missing_env_is_an_error_naming_the_var_not_the_value() {
    let r = SecretRef::Env {
        env: "FABRICATE_TEST_SECRET_ENV_MISSING".into(),
    };
    let err = r.resolve().unwrap_err();
    assert!(
        matches!(err, SecretError::EnvMissing(ref v) if v == "FABRICATE_TEST_SECRET_ENV_MISSING")
    );
}

#[test]
fn empty_env_is_an_error() {
    std::env::set_var("FABRICATE_TEST_SECRET_ENV_EMPTY", "");
    let r = SecretRef::Env {
        env: "FABRICATE_TEST_SECRET_ENV_EMPTY".into(),
    };
    assert!(matches!(r.resolve(), Err(SecretError::Empty)));
}

#[test]
fn resolves_from_file_trimming_trailing_newline() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("tok");
    std::fs::write(&p, "file-secret\n").unwrap();
    let r = SecretRef::File { file: p };
    assert_eq!(r.resolve().unwrap().expose(), "file-secret");
}

#[test]
fn missing_file_is_an_error() {
    let r = SecretRef::File {
        file: "/nonexistent/fabricate/tok".into(),
    };
    assert!(matches!(r.resolve(), Err(SecretError::File { .. })));
}

#[test]
fn debug_and_display_never_show_the_value() {
    std::env::set_var("FABRICATE_TEST_SECRET_ENV_B", "do-not-print-me");
    let s = SecretRef::Env {
        env: "FABRICATE_TEST_SECRET_ENV_B".into(),
    }
    .resolve()
    .unwrap();
    assert!(!format!("{s:?}").contains("do-not-print-me"));
    assert!(!format!("{s}").contains("do-not-print-me"));
}

#[test]
fn config_accepts_env_and_file_refs() {
    let c = Config::from_toml_str(&cfg_with_secret("env = \"X\"")).unwrap();
    assert_eq!(c.secrets["tok"], SecretRef::Env { env: "X".into() });
    let c = Config::from_toml_str(&cfg_with_secret("file = \"/run/tok\"")).unwrap();
    assert_eq!(
        c.secrets["tok"],
        SecretRef::File {
            file: "/run/tok".into()
        }
    );
}

#[test]
fn config_rejects_inline_secret_values() {
    assert!(Config::from_toml_str(&cfg_with_secret("value = \"hunter2\"")).is_err());
}

#[test]
fn config_rejects_secret_with_two_sources() {
    assert!(Config::from_toml_str(&cfg_with_secret("env = \"X\"\nfile = \"/run/tok\"")).is_err());
}
