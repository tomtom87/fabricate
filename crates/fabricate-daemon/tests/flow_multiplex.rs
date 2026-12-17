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
}

/// Two project configs in alpha/ and beta/ and a registry listing both.
fn setup() -> Projects {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let alpha = root.join("alpha/fabricate.toml");
    let beta = root.join("beta/fabricate.toml");
    for (c, name) in [(&alpha, "alpha"), (&beta, "beta")] {
        std::fs::create_dir_all(c.parent().unwrap()).unwrap();
        std::fs::write(c, config_for(name)).unwrap();
    }
    let registry = root.join("projects.toml");
    std::fs::write(
        &registry,
        format!(
            "[[projects]]\nname = \"alpha\"\nconfig = \"{}\"\n\n[[projects]]\nname = \"beta\"\nconfig = \"{}\"\n",
            alpha.display(),
            beta.display()
        ),
    )
    .unwrap();
    Projects {
        dir,
        registry,
        alpha,
        beta,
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
