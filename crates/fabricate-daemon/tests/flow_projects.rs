//! Flow scenario S31b: the multi-project registry CLI — `fabricated
//! projects [list | add | remove | use]` and the global `--project <name>`.
//! The child process gets `FABRICATE_PROJECTS` set to a temp registry path;
//! the project configs are minimal factories with distinct names.

mod common;

use std::path::{Path, PathBuf};

use common::*;

/// A minimal valid factory config with a distinct factory name.
fn config_for(name: &str) -> String {
    format!(
        r#"
[factory]
name = "{name}"
state_root = "state"
"#
    )
}

/// A temp dir holding the registry path and three project configs.
struct Projects {
    dir: tempfile::TempDir,
    registry: PathBuf,
    alpha: PathBuf,
    beta: PathBuf,
    gamma: PathBuf,
}

fn setup() -> Projects {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let registry = root.join("projects.toml");
    let alpha = root.join("alpha/fabricate.toml");
    let beta = root.join("beta/fabricate.toml");
    let gamma = root.join("gamma/fabricate.toml");
    for (c, name) in [
        (&alpha, "proj-alpha"),
        (&beta, "proj-beta"),
        (&gamma, "proj-gamma"),
    ] {
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        std::fs::write(c, config_for(name)).unwrap();
    }
    Projects {
        dir,
        registry,
        alpha,
        beta,
        gamma,
    }
}

impl Projects {
    fn cwd(&self) -> &Path {
        self.dir.path()
    }
    fn alpha_str(&self) -> &str {
        self.alpha.to_str().unwrap()
    }
    fn beta_str(&self) -> &str {
        self.beta.to_str().unwrap()
    }
    fn gamma_str(&self) -> &str {
        self.gamma.to_str().unwrap()
    }
}

/// Run `fabricated <args>` from the temp dir against the temp registry and
/// require success.
fn run_ok(p: &Projects, args: &[&str]) -> serde_json::Value {
    let out = run_projects(p.cwd(), &p.registry, args);
    assert!(
        out.status.success(),
        "fabricated {args:?} failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    json(&String::from_utf8(out.stdout).unwrap())
}

#[test]
fn f_projects_list_missing_registry_is_empty() {
    let p = setup();

    let v = run_ok(&p, &["projects"]);
    assert_eq!(v["projects"], serde_json::json!([]));
    assert_eq!(v["counts"]["total"], 0);

    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["projects"], serde_json::json!([]));
}

#[test]
fn f_projects_add_list_use_remove_round_trip() {
    let p = setup();

    // The first project added becomes the selected one.
    let v = run_ok(&p, &["projects", "add", "alpha", p.alpha_str()]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "added");
    assert_eq!(v["selected"], "alpha");

    let v = run_ok(&p, &["projects", "add", "beta", p.beta_str()]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["selected"], "alpha");

    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["counts"]["total"], 2);
    assert_eq!(v["selected"], "alpha");
    assert_eq!(v["projects"][0]["name"], "alpha");
    assert_eq!(v["projects"][0]["selected"], true);
    assert_eq!(v["projects"][1]["name"], "beta");
    assert_eq!(v["projects"][1]["selected"], false);

    let v = run_ok(&p, &["projects", "use", "beta"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "selected");
    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["selected"], "beta");
    assert_eq!(v["projects"][1]["selected"], true);

    let v = run_ok(&p, &["projects", "remove", "alpha"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["action"], "removed");
    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["counts"]["total"], 1);
    assert_eq!(v["projects"][0]["name"], "beta");
}

#[test]
fn f_projects_dry_run_leaves_the_registry_bytes() {
    let p = setup();
    run_ok(&p, &["projects", "add", "alpha", p.alpha_str()]);
    run_ok(&p, &["projects", "add", "beta", p.beta_str()]);
    let before = std::fs::read(&p.registry).unwrap();

    let v = run_ok(
        &p,
        &["projects", "add", "gamma", p.gamma_str(), "--dry-run"],
    );
    assert_eq!(v["dry_run"], true);
    assert_eq!(std::fs::read(&p.registry).unwrap(), before);

    let v = run_ok(&p, &["projects", "use", "beta", "--dry-run"]);
    assert_eq!(v["dry_run"], true);
    assert_eq!(std::fs::read(&p.registry).unwrap(), before);

    let v = run_ok(&p, &["projects", "remove", "alpha", "--dry-run"]);
    assert_eq!(v["dry_run"], true);
    assert_eq!(std::fs::read(&p.registry).unwrap(), before);

    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["counts"]["total"], 2);
    assert_eq!(v["selected"], "alpha");
}

#[test]
fn f_projects_add_relative_config_stores_absolute() {
    let p = setup();

    // The cwd is the temp dir, so the relative path joins with it.
    let v = run_ok(&p, &["projects", "add", "alpha", "alpha/fabricate.toml"]);
    assert_eq!(v["ok"], true);
    assert_eq!(v["project"]["config"], p.alpha_str());

    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["projects"][0]["config"], p.alpha_str());
    assert_eq!(v["projects"][0]["exists"], true);
}

#[test]
fn f_projects_bad_args_and_global_project_print_usage() {
    let p = setup();

    let bad: &[&[&str]] = &[
        &["projects", "add", "alpha"],
        &["projects", "add", "alpha", "cfg", "--bogus"],
        &["projects", "remove"],
        &["projects", "use"],
        &["projects", "list", "extra"],
        &["projects", "bogus"],
        &["--project", "alpha", "projects"],
    ];
    for args in bad {
        let out = run_projects(p.cwd(), &p.registry, args);
        assert!(!out.status.success(), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(stderr.contains("usage:"), "{args:?}: {stderr}");
    }
}

#[test]
fn f_projects_add_missing_config_fails_and_leaves_registry() {
    let p = setup();
    run_ok(&p, &["projects", "add", "alpha", p.alpha_str()]);
    let before = std::fs::read(&p.registry).unwrap();

    let missing = p.cwd().join("nope/fabricate.toml");
    let out = run_projects(
        p.cwd(),
        &p.registry,
        &["projects", "add", "beta", missing.to_str().unwrap()],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.starts_with("fabricated:"), "{stderr}");
    assert_eq!(std::fs::read(&p.registry).unwrap(), before);

    let v = run_ok(&p, &["projects", "list"]);
    assert_eq!(v["counts"]["total"], 1);
}

#[test]
fn f_project_flag_selects_the_config() {
    let p = setup();
    run_ok(&p, &["projects", "add", "alpha", p.alpha_str()]);
    run_ok(&p, &["projects", "add", "beta", p.beta_str()]);

    let v = run_ok(&p, &["--project", "beta", "config"]);
    assert_eq!(v["factory"]["name"], "proj-beta");

    let v = run_ok(&p, &["--project", "alpha", "config"]);
    assert_eq!(v["factory"]["name"], "proj-alpha");
}

#[test]
fn f_project_flag_errors() {
    let p = setup();
    run_ok(&p, &["projects", "add", "alpha", p.alpha_str()]);

    let out = run_projects(
        p.cwd(),
        &p.registry,
        &["--config", p.alpha_str(), "--project", "alpha", "config"],
    );
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("use either --config or --project"),
        "{stderr}"
    );

    let out = run_projects(p.cwd(), &p.registry, &["--project", "nope", "config"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("unknown project nope"), "{stderr}");
}

#[test]
fn f_selected_project_is_the_default_without_a_local_config() {
    let p = setup();
    run_ok(&p, &["projects", "add", "alpha", p.alpha_str()]);
    run_ok(&p, &["projects", "add", "beta", p.beta_str()]);
    run_ok(&p, &["projects", "use", "beta"]);

    // No fabricate.toml in the cwd: the selected project's config is used.
    let v = run_ok(&p, &["config"]);
    assert_eq!(v["factory"]["name"], "proj-beta");

    // A local fabricate.toml wins over the selected project (old behaviour).
    std::fs::write(p.cwd().join("fabricate.toml"), config_for("local")).unwrap();
    let v = run_ok(&p, &["config"]);
    assert_eq!(v["factory"]["name"], "local");
}
