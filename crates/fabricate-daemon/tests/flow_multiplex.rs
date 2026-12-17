//! Flow scenario s39a: `fabricated --all-projects run` — one daemon
//! process serving every registered project.

mod common;

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use common::*;

fn config_for(name: &str) -> String {
    format!(
        r#"
[factory]
name = "proj-{name}"
state_root = "state"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#
    )
}

struct Projects {
    dir: tempfile::TempDir,
    registry: PathBuf,
    alpha: PathBuf,
    beta: PathBuf,
    gamma: PathBuf,
}

/// The registry text for the given (name, config path) entries.
fn registry_text(entries: &[(&str, &Path)]) -> String {
    let mut text = String::new();
    for (name, config) in entries {
        text.push_str(&format!(
            "[[projects]]\nname = \"{name}\"\nconfig = \"{}\"\n\n",
            config.display()
        ));
    }
    text
}

/// Rewrite the registry with the given entries, the way the real edits do
/// it: a temp file `.<name>.tmp` next to it, renamed over the registry.
fn write_registry(path: &Path, entries: &[(&str, &Path)]) {
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .expect("the registry has a file name");
    let tmp = path.with_file_name(format!(".{name}.tmp"));
    std::fs::write(&tmp, registry_text(entries)).unwrap();
    std::fs::rename(&tmp, path).unwrap();
}

/// Three project configs in alpha/, beta/ and gamma/ and a registry
/// listing alpha and beta.
fn setup() -> Projects {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let alpha = root.join("alpha/fabricate.toml");
    let beta = root.join("beta/fabricate.toml");
    let gamma = root.join("gamma/fabricate.toml");
    for (c, name) in [(&alpha, "alpha"), (&beta, "beta"), (&gamma, "gamma")] {
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        std::fs::write(c, config_for(name)).unwrap();
    }
    let registry = root.join("projects.toml");
    std::fs::write(
        &registry,
        registry_text(&[("alpha", &alpha), ("beta", &beta)]),
    )
    .unwrap();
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
}

/// Spawn `fabricated --all-projects run`; the `Daemon` kills it on drop.
fn start_all(cwd: &Path, registry: &Path) -> (Daemon, mpsc::Receiver<String>) {
    let mut child = Command::new(BIN)
        .args(["--all-projects", "run"])
        .current_dir(cwd)
        .env("FABRICATE_PROJECTS", registry)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let stdout = child.stdout.take().unwrap();
    let daemon = Daemon(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stdout).lines() {
            if tx.send(line.unwrap()).is_err() {
                break;
            }
        }
    });
    (daemon, rx)
}

/// Wait for the next output line matching `pred`. The 20s bound is a
/// harness watchdog, not part of the factory.
fn next_where(
    rx: &mpsc::Receiver<String>,
    pred: &dyn Fn(&serde_json::Value) -> bool,
) -> serde_json::Value {
    loop {
        let line = json(
            &rx.recv_timeout(Duration::from_secs(20))
                .expect("daemon went quiet"),
        );
        if pred(&line) {
            return line;
        }
    }
}

#[test]
fn f_all_projects_run_serves_every_registered_project() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);

    // Each project is probed and ready, tagged with its name.
    let alpha_ready = next_where(&rx, &|l| l["status"] == "ready" && l["project"] == "alpha");
    assert_eq!(alpha_ready["factory"], "proj-alpha");
    let beta_ready = next_where(&rx, &|l| l["status"] == "ready" && l["project"] == "beta");
    assert_eq!(beta_ready["factory"], "proj-beta");
    let all = next_where(&rx, &|l| {
        l["status"] == "ready" && l["projects"] == serde_json::json!(["alpha", "beta"])
    });
    assert!(all.get("project").is_none(), "{all:?}");

    // An event for alpha is routed by the one daemon, tagged alpha.
    let a_id = json(&run(&p.alpha, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "alpha"
    });
    assert_eq!(routed["lane"], "coder");
    assert_eq!(routed["event_id"], a_id.as_str());

    // And one for beta, tagged beta.
    let b_id = json(&run(&p.beta, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| l["outcome"] == "routed" && l["project"] == "beta");
    assert_eq!(routed["lane"], "coder");
    assert_eq!(routed["event_id"], b_id.as_str());

    // Each event is archived in its own project's inbox, not the other's.
    let alpha_processed = p.cwd().join("alpha/state/inbox/processed");
    let beta_processed = p.cwd().join("beta/state/inbox/processed");
    assert!(alpha_processed.join(format!("event-{a_id}.json")).exists());
    assert!(!beta_processed.join(format!("event-{a_id}.json")).exists());
    assert!(beta_processed.join(format!("event-{b_id}.json")).exists());
    assert!(!alpha_processed.join(format!("event-{b_id}.json")).exists());

    // The daemon holds each project's writer lock: a second writer is
    // refused while it runs.
    let out = run_raw(&p.alpha, &["drain"]);
    assert!(!out.status.success());
    let out = run_raw(&p.beta, &["drain"]);
    assert!(!out.status.success());
}

#[test]
fn f_all_projects_bad_combinations_and_empty_registry() {
    let p = setup();
    let bad: &[&[&str]] = &[
        &["--all-projects", "--config", "x", "run"],
        &["--all-projects", "state"],
        &["--all-projects", "run", "extra"],
    ];
    for args in bad {
        let out = run_projects(p.cwd(), &p.registry, args);
        assert!(!out.status.success(), "{args:?}");
    }

    let missing = p.cwd().join("nope.toml");
    let out = run_projects(p.cwd(), &missing, &["--all-projects", "run"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("no projects registered"), "{stderr}");
}

#[test]
fn f_all_projects_one_broken_config_fails_before_starting() {
    let p = setup();
    std::fs::remove_file(&p.beta).unwrap();

    let out = run_projects(p.cwd(), &p.registry, &["--all-projects", "run"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("beta"), "{stderr}");

    // Nothing was opened: alpha's writer lock was never held.
    run(&p.alpha, &["drain"]);
}

/// Like `next_where`, but also returns every line seen on the way, so a
/// test can assert that no line of a given shape appeared first.
fn next_where_collect(
    rx: &mpsc::Receiver<String>,
    pred: &dyn Fn(&serde_json::Value) -> bool,
) -> Vec<serde_json::Value> {
    let mut seen = Vec::new();
    loop {
        let line = json(
            &rx.recv_timeout(Duration::from_secs(20))
                .expect("daemon went quiet"),
        );
        seen.push(line.clone());
        if pred(&line) {
            return seen;
        }
    }
}

/// Wait for the overall ready line and the per-project ready lines of a
/// fresh `--all-projects run`.
fn wait_ready(rx: &mpsc::Receiver<String>, names: &[&str]) {
    for n in names {
        let ready = next_where(rx, &|l| l["status"] == "ready" && l["project"] == *n);
        assert_eq!(ready["factory"], format!("proj-{n}"));
    }
    next_where(rx, &|l| {
        l["status"] == "ready" && l["projects"] == serde_json::json!(names)
    });
}

#[test]
fn f_all_projects_reload_adds_project() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);
    wait_ready(&rx, &["alpha", "beta"]);

    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    next_where(&rx, &|l| l["status"] == "ready" && l["project"] == "gamma");
    next_where(&rx, &|l| {
        l["status"] == "project_added" && l["project"] == "gamma"
    });

    // An event for gamma is routed by the running daemon, tagged gamma.
    let g_id = json(&run(&p.gamma, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "gamma"
    });
    assert_eq!(routed["lane"], "coder");
    assert_eq!(routed["event_id"], g_id.as_str());

    // The daemon holds gamma's writer lock: a second writer is refused.
    let out = run_raw(&p.gamma, &["drain"]);
    assert!(!out.status.success());
}

#[test]
fn f_all_projects_reload_relative_registry_path() {
    let p = setup();
    // A bare relative registry file name: its directory is the daemon's
    // cwd, which must still be watched for live reload.
    let (_daemon, rx) = start_all(p.cwd(), Path::new("projects.toml"));
    wait_ready(&rx, &["alpha", "beta"]);

    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    next_where(&rx, &|l| l["status"] == "ready" && l["project"] == "gamma");
    next_where(&rx, &|l| {
        l["status"] == "project_added" && l["project"] == "gamma"
    });

    // An event for gamma is routed by the running daemon, tagged gamma.
    let g_id = json(&run(&p.gamma, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "gamma"
    });
    assert_eq!(routed["lane"], "coder");
    assert_eq!(routed["event_id"], g_id.as_str());
}

#[test]
fn f_all_projects_reload_removes_project() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);
    wait_ready(&rx, &["alpha", "beta"]);

    write_registry(&p.registry, &[("alpha", &p.alpha)]);
    next_where(&rx, &|l| {
        l["status"] == "project_removed" && l["project"] == "beta"
    });

    // Beta's writer lock is released: a drain of beta succeeds.
    run(&p.beta, &["drain"]);

    // Alpha still works, tagged alpha.
    let a_id = json(&run(&p.alpha, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "alpha"
    });
    assert_eq!(routed["event_id"], a_id.as_str());

    // Beta is no longer served: an event for it stays pending, and the
    // next routed line after an alpha emit is alpha's.
    let b_id = json(&run(&p.beta, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let a2_id = json(&run(&p.alpha, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "alpha"
    });
    assert_eq!(routed["event_id"], a2_id.as_str());
    let pending = p
        .cwd()
        .join(format!("beta/state/inbox/events/event-{b_id}.json"));
    assert!(pending.exists(), "{}", pending.display());
}

#[test]
fn f_all_projects_reload_invalid_registry_keeps_running_and_recovers() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);
    wait_ready(&rx, &["alpha", "beta"]);

    // Invalid registry: reported, and the running projects keep running.
    let tmp = p.registry.with_file_name(".projects.toml.tmp");
    std::fs::write(&tmp, "[[projects").unwrap();
    std::fs::rename(&tmp, &p.registry).unwrap();
    let failed = next_where(&rx, &|l| l["status"] == "registry_reload_failed");
    assert!(failed["error"].as_str().is_some(), "{failed:?}");

    let a_id = json(&run(&p.alpha, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "alpha"
    });
    assert_eq!(routed["event_id"], a_id.as_str());

    // A valid registry recovers: gamma is added and served.
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    next_where(&rx, &|l| {
        l["status"] == "project_added" && l["project"] == "gamma"
    });
    let g_id = json(&run(&p.gamma, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "gamma"
    });
    assert_eq!(routed["event_id"], g_id.as_str());
}

#[test]
fn f_all_projects_reload_bad_additions_are_reported() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);
    wait_ready(&rx, &["alpha", "beta"]);

    // An added project whose config does not exist is reported, not fatal.
    let ghost = p.cwd().join("ghost/fabricate.toml");
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &ghost)],
    );
    let failed = next_where(&rx, &|l| {
        l["status"] == "project_add_failed" && l["project"] == "gamma"
    });
    assert!(failed["error"].as_str().is_some(), "{failed:?}");

    // An added project that shares alpha's state root is reported too.
    let delta = p.cwd().join("delta/fabricate.toml");
    std::fs::create_dir_all(delta.parent().unwrap()).unwrap();
    std::fs::write(
        &delta,
        format!(
            r#"
[factory]
name = "proj-delta"
state_root = "{}"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#,
            p.cwd().join("alpha/state").display()
        ),
    )
    .unwrap();
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("delta", &delta)],
    );
    let failed = next_where(&rx, &|l| {
        l["status"] == "project_add_failed" && l["project"] == "delta"
    });
    assert!(
        failed["error"]
            .as_str()
            .unwrap()
            .contains("share the state root"),
        "{failed:?}"
    );

    // The running projects are unaffected.
    let b_id = json(&run(&p.beta, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| l["outcome"] == "routed" && l["project"] == "beta");
    assert_eq!(routed["event_id"], b_id.as_str());

    // A fixed registry adds gamma for real.
    write_registry(
        &p.registry,
        &[("alpha", &p.alpha), ("beta", &p.beta), ("gamma", &p.gamma)],
    );
    next_where(&rx, &|l| {
        l["status"] == "project_added" && l["project"] == "gamma"
    });
}

#[test]
fn f_all_projects_reload_noop_touch() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);
    wait_ready(&rx, &["alpha", "beta"]);

    // The same entries again: a reload that changes nothing prints nothing.
    write_registry(&p.registry, &[("alpha", &p.alpha), ("beta", &p.beta)]);
    let a_id = json(&run(&p.alpha, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let lines = next_where_collect(&rx, &|l| {
        l["outcome"] == "routed" && l["project"] == "alpha"
    });
    assert!(
        lines.iter().all(|l| !matches!(
            l["status"].as_str(),
            Some("project_added") | Some("project_removed") | Some("registry_reload_failed")
        )),
        "{lines:?}"
    );
    assert_eq!(lines.last().unwrap()["event_id"], a_id.as_str());
}

#[test]
fn f_all_projects_reload_config_path_changed() {
    let p = setup();
    let (_daemon, rx) = start_all(p.cwd(), &p.registry);
    wait_ready(&rx, &["alpha", "beta"]);

    // Repoint beta to a new directory with its own config: the old one is
    // removed first, then the new one is added under the same name.
    let beta2 = p.cwd().join("beta2/fabricate.toml");
    std::fs::create_dir_all(beta2.parent().unwrap()).unwrap();
    std::fs::write(&beta2, config_for("beta")).unwrap();
    write_registry(&p.registry, &[("alpha", &p.alpha), ("beta", &beta2)]);
    next_where(&rx, &|l| {
        l["status"] == "project_removed" && l["project"] == "beta"
    });
    next_where(&rx, &|l| {
        l["status"] == "project_added" && l["project"] == "beta"
    });

    // The new home is served under the same name.
    let b_id = json(&run(&beta2, &["emit", "spec.saved"]))["event_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let routed = next_where(&rx, &|l| l["outcome"] == "routed" && l["project"] == "beta");
    assert_eq!(routed["event_id"], b_id.as_str());

    // The old beta's writer lock is released.
    run(&p.beta, &["drain"]);
}

#[test]
fn f_all_projects_shared_state_root_is_refused() {
    let p = setup();
    let shared = p.cwd().join("shared-state");
    std::fs::create_dir_all(&shared).unwrap();
    let shared = shared.canonicalize().unwrap();
    for (cfg, name) in [(&p.alpha, "alpha"), (&p.beta, "beta")] {
        std::fs::write(
            cfg,
            format!(
                r#"
[factory]
name = "proj-{name}"
state_root = "{}"

[[lanes]]
name = "coder"
slots = 1

[[routes]]
kind = "spec.saved"
lane = "coder"
"#,
                shared.display()
            ),
        )
        .unwrap();
    }

    let out = run_projects(p.cwd(), &p.registry, &["--all-projects", "run"]);
    assert!(!out.status.success());
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(stderr.contains("share the state root"), "{stderr}");
}
