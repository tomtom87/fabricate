//! Regression tests (s43t): edit lock files must not be created beside
//! the edited file.
//!
//! Today `atomic::lock_for_edit` creates `.<file>.lock` right next to the
//! edited file (`.fabricate.toml.lock`, `.projects.toml.lock`), which
//! pollutes git checkouts. s43 moves the locks into a dedicated lock
//! directory outside any repo. These tests describe the wanted behaviour
//! and are EXPECTED TO FAIL on today's code.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::thread;

#[cfg(unix)]
use std::sync::mpsc;
#[cfg(unix)]
use std::sync::{Arc, Barrier};
#[cfg(unix)]
use std::time::Duration;

use fabricate_core::atomic;
use fabricate_core::config_edit;
use fabricate_core::plugins;
use fabricate_core::projects;
use serde_json::json;
use tempfile::tempdir;

#[cfg(unix)]
use fabricate_core::config::Config;

/// A minimal valid `fabricate.toml`, same shape as the
/// `concurrent_edits.rs` tests.
const BASE_CONFIG: &str = "[factory]\nname = \"demo\"\nstate_root = \"state\"\n";

/// `BASE_CONFIG` plus the `code` lane that `workers.lanes.code.slots`
/// names (the key refuses to touch a lane that does not exist).
const CODE_LANE_CONFIG: &str =
    "[factory]\nname = \"demo\"\nstate_root = \"state\"\n\n[[lanes]]\nname = \"code\"\nslots = 1\n";

fn check_name(name: &str) {
    assert!(
        !name.ends_with(".lock") && !name.ends_with(".tmp"),
        "a lock or temp file sits beside the target: {name}"
    );
    assert!(
        name != ".fabricate.toml.lock" && name != ".projects.toml.lock",
        "the sibling edit lock was left behind: {name}"
    );
}

/// Every entry in `dir` — and every entry in its direct subdirectories,
/// which hold the project configs — must not be a lock or temp file.
fn assert_clean_dir(dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let e = e.unwrap();
        check_name(&e.file_name().to_string_lossy());
        if e.path().is_dir() {
            for sub in std::fs::read_dir(e.path()).unwrap() {
                check_name(&sub.unwrap().file_name().to_string_lossy());
            }
        }
    }
}

/// The set of entry names directly inside `dir`.
fn listing(dir: &Path) -> BTreeSet<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

/// A minimal valid project config at `dir/<name>/fabricate.toml`.
fn project_config(dir: &Path, name: &str) -> PathBuf {
    let p = dir.join(name).join("fabricate.toml");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(&p, BASE_CONFIG).unwrap();
    p
}

#[test]
fn config_edits_leave_no_lock_files_beside_the_config() {
    let dir = tempdir().unwrap();
    let path = dir.path().join("fabricate.toml");
    std::fs::write(&path, CODE_LANE_CONFIG).unwrap();

    config_edit::set_config(&path, "workers.lanes.code.slots", &json!(3), false)
        .expect("set_config succeeds");
    assert_clean_dir(dir.path());

    plugins::add_plugin(&path, "gh", "github", "owner/repo", None, true, false)
        .expect("add_plugin succeeds");
    assert_clean_dir(dir.path());

    plugins::set_plugin_enabled(&path, "gh", false, false).expect("disable succeeds");
    assert_clean_dir(dir.path());
    plugins::set_plugin_enabled(&path, "gh", true, false).expect("enable succeeds");
    assert_clean_dir(dir.path());
}

#[test]
fn registry_edits_leave_no_lock_files_beside_the_registry() {
    let dir = tempdir().unwrap();
    let reg = dir.path().join("projects.toml"); // does not exist yet
    let a = project_config(dir.path(), "alpha");
    let b = project_config(dir.path(), "beta");

    projects::add_project(&reg, "alpha", &a, false).expect("add alpha");
    assert_clean_dir(dir.path());

    projects::add_project(&reg, "beta", &b, false).expect("add beta");
    assert_clean_dir(dir.path());

    projects::use_project(&reg, "beta", false).expect("use beta");
    assert_clean_dir(dir.path());

    projects::remove_project(&reg, "alpha", false).expect("remove alpha");
    assert_clean_dir(dir.path());
}

#[test]
fn dry_runs_create_no_lock_or_files() {
    // Config side.
    let dir = tempdir().unwrap();
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(&cfg, CODE_LANE_CONFIG).unwrap();
    let before = listing(dir.path());

    config_edit::set_config(&cfg, "workers.lanes.code.slots", &json!(3), true)
        .expect("dry-run set_config succeeds");
    plugins::add_plugin(&cfg, "gh", "github", "owner/repo", None, true, true)
        .expect("dry-run add_plugin succeeds");
    assert_eq!(
        listing(dir.path()),
        before,
        "a dry run changed the directory listing"
    );

    // Registry side.
    let dir = tempdir().unwrap();
    let reg = dir.path().join("projects.toml"); // does not exist yet
    let a = project_config(dir.path(), "alpha");
    let before = listing(dir.path());

    projects::add_project(&reg, "alpha", &a, true).expect("dry-run add_project succeeds");
    assert_eq!(
        listing(dir.path()),
        before,
        "a dry run changed the directory listing"
    );
    assert!(!reg.exists(), "a dry run must not create the registry");
}

#[test]
fn lock_path_is_outside_the_target_directory_and_stable_across_spellings() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("fabricate.toml");
    std::fs::write(&target, BASE_CONFIG).unwrap();

    // Outside the target directory, named `*.lock`.
    let lp = atomic::lock_path_for_edit(&target).unwrap();
    assert_ne!(
        lp.parent().unwrap(),
        target.parent().unwrap(),
        "the lock path {} is inside the target directory",
        lp.display()
    );
    assert!(
        lp.file_name().unwrap().to_string_lossy().ends_with(".lock"),
        "the lock path {} does not end in .lock",
        lp.display()
    );

    // Stable across spellings of an existing file.
    let canonical = std::fs::canonicalize(&target).unwrap();
    let dotted = dir.path().join("./fabricate.toml");
    assert_eq!(
        atomic::lock_path_for_edit(&canonical).unwrap(),
        lp,
        "the canonical spelling gives a different lock path"
    );
    assert_eq!(
        atomic::lock_path_for_edit(&dotted).unwrap(),
        lp,
        "the dotted spelling gives a different lock path"
    );
    #[cfg(unix)]
    {
        let link = dir.path().join("link.toml");
        std::os::unix::fs::symlink(&target, &link).unwrap();
        assert_eq!(
            atomic::lock_path_for_edit(&link).unwrap(),
            lp,
            "the symlink spelling gives a different lock path"
        );
    }

    // Stable across spellings of a not-yet-existing file.
    let new_target = dir.path().join("new/projects.toml");
    assert!(!dir.path().join("new").exists());
    let lp5 = atomic::lock_path_for_edit(&new_target).unwrap();
    assert_ne!(
        lp5.parent().unwrap(),
        new_target.parent().unwrap(),
        "the lock for a missing file sits inside the (future) target directory"
    );
    assert_eq!(
        atomic::lock_path_for_edit(&dir.path().join("./new/../new/projects.toml")).unwrap(),
        lp5,
        "the dotted spelling of a missing file gives a different lock path"
    );
    #[cfg(unix)]
    {
        // Create the directory only for the symlinked-directory spelling.
        std::fs::create_dir_all(dir.path().join("new")).unwrap();
        let dlink = dir.path().join("dlink");
        std::os::unix::fs::symlink(dir.path().join("new"), &dlink).unwrap();
        assert_eq!(
            atomic::lock_path_for_edit(&dir.path().join("dlink/projects.toml")).unwrap(),
            lp5,
            "the symlinked-directory spelling gives a different lock path"
        );
    }

    // Different target files give different lock paths.
    let other = dir.path().join("other.toml");
    std::fs::write(&other, BASE_CONFIG).unwrap();
    assert_ne!(
        atomic::lock_path_for_edit(&other).unwrap(),
        lp,
        "two different target files share a lock path"
    );

    // Computing the lock path creates nothing.
    let before = listing(dir.path());
    atomic::lock_path_for_edit(&target).unwrap();
    atomic::lock_path_for_edit(&new_target).unwrap();
    assert_eq!(
        listing(dir.path()),
        before,
        "lock_path_for_edit created files"
    );
}

#[cfg(unix)]
#[test]
fn different_spellings_serialize_on_the_same_lock() {
    let dir = tempdir().unwrap();
    let target = dir.path().join("fabricate.toml");
    std::fs::write(&target, CODE_LANE_CONFIG).unwrap();
    let link = dir.path().join("link.toml");
    std::os::unix::fs::symlink(&target, &link).unwrap();

    // Hold the lock the edit will need, through the symlink spelling.
    let lp = atomic::lock_path_for_edit(&link).unwrap();
    if let Some(parent) = lp.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    let held = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .open(&lp)
        .unwrap();
    held.lock().unwrap();

    let canonical = std::fs::canonicalize(&target).unwrap();
    let (tx, rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let r = plugins::add_plugin(&canonical, "gh", "github", "owner/repo", None, true, false);
        tx.send(r).unwrap();
    });

    // The edit is blocked by the lock held through the symlink spelling.
    assert!(
        matches!(
            rx.recv_timeout(Duration::from_millis(500)),
            Err(mpsc::RecvTimeoutError::Timeout)
        ),
        "the edit was not blocked by the lock held on the symlink spelling"
    );

    drop(held);
    let r = rx
        .recv_timeout(Duration::from_secs(5))
        .expect("the blocked edit finishes after the lock is dropped");
    handle.join().unwrap();
    assert!(r.is_ok(), "add_plugin failed: {r:?}");
    let cfg = Config::load(&target).unwrap();
    assert!(
        cfg.plugins.iter().any(|p| p.name == "gh"),
        "the plugin is missing after the blocked edit"
    );
    assert_clean_dir(dir.path());
}

#[cfg(unix)]
#[test]
fn concurrent_edits_via_mixed_spellings_lose_nothing() {
    const N: usize = 12;
    const ROUNDS: usize = 3;

    for round in 0..ROUNDS {
        // ---- registry: real path on even threads, symlink on odd ----
        let dir = tempdir().unwrap();
        let reg = dir.path().join("projects.toml");
        let pre = project_config(dir.path(), "base");
        projects::add_project(&reg, "base", &pre, false)
            .unwrap_or_else(|e| panic!("round {round}: pre-add failed: {e}"));
        let link = dir.path().join("reglink");
        std::os::unix::fs::symlink(&reg, &link).unwrap();

        let names: Vec<String> = (0..N).map(|i| format!("p{i:02}")).collect();
        let configs: Vec<PathBuf> = names
            .iter()
            .map(|n| project_config(dir.path(), n))
            .collect();

        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for (i, (name, cfg)) in names.iter().zip(&configs).enumerate() {
            let target = if i % 2 == 0 {
                reg.clone()
            } else {
                link.clone()
            };
            let name = name.clone();
            let cfg = cfg.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                projects::add_project(&target, &name, &cfg, false)
            }));
        }
        for h in handles {
            let v = h.join().unwrap();
            assert!(v.is_ok(), "round {round}: add_project failed: {v:?}");
        }

        let loaded = projects::load(&reg).unwrap();
        let mut got: Vec<String> = loaded.projects.iter().map(|p| p.name.clone()).collect();
        got.sort();
        let mut expected = names.clone();
        expected.push("base".to_owned());
        expected.sort();
        assert_eq!(got, expected, "round {round}: projects lost or duplicated");

        // ---- plugins: real path on even threads, symlink on odd ----
        let dir = tempdir().unwrap();
        let cfg_path = dir.path().join("fabricate.toml");
        std::fs::write(&cfg_path, BASE_CONFIG).unwrap();
        let link = dir.path().join("cfglink.toml");
        std::os::unix::fs::symlink(&cfg_path, &link).unwrap();

        let names: Vec<String> = (0..N).map(|i| format!("p{i:02}")).collect();
        let barrier = Arc::new(Barrier::new(N));
        let mut handles = Vec::new();
        for (i, name) in names.iter().enumerate() {
            let target = if i % 2 == 0 {
                cfg_path.clone()
            } else {
                link.clone()
            };
            let name = name.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                let source = format!("owner/repo{}", &name[1..]);
                plugins::add_plugin(&target, &name, "github", &source, None, true, false)
            }));
        }
        for h in handles {
            let v = h.join().unwrap();
            assert!(v.is_ok(), "round {round}: add_plugin failed: {v:?}");
        }

        let cfg = Config::load(&cfg_path).unwrap();
        let mut got: Vec<String> = cfg.plugins.iter().map(|p| p.name.clone()).collect();
        got.sort();
        let mut expected = names.clone();
        expected.sort();
        assert_eq!(got, expected, "round {round}: plugins lost");
    }
}
