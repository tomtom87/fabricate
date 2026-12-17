//! Regression tests (s42t) for concurrent file edits losing data.
//!
//! Written against the current code, so they are EXPECTED TO FAIL until:
//! 1. `atomic::write_bytes_atomic` / `write_json_atomic` use a unique temp
//!    name per writer instead of the shared `.<file>.tmp`, and
//! 2. registry edits (`projects::add_project`) and config edits
//!    (`plugins::add_plugin` via `config_edit::apply_edit`) serialize their
//!    read -> modify -> write cycle.

use std::path::Path;
use std::sync::{Arc, Barrier};
use std::thread;

use fabricate_core::atomic;
use fabricate_core::config::Config;
use fabricate_core::plugins;
use fabricate_core::projects;
use tempfile::tempdir;

/// A minimal valid `fabricate.toml`, same shape as the `projects.rs` tests.
const BASE_CONFIG: &str = "[factory]\nname = \"demo\"\nstate_root = \"state\"\n";

fn no_tmp_files(dir: &Path) {
    for e in std::fs::read_dir(dir).unwrap() {
        let n = e.unwrap().file_name().to_string_lossy().into_owned();
        assert!(!n.ends_with(".tmp"), "temp file left behind: {n}");
    }
}

/// A distinct, exactly 4 KiB payload for thread `t`, call `i`.
fn payload_for(t: usize, i: usize) -> Vec<u8> {
    format!("{t:08}{i:08}").repeat(256).into()
}

#[test]
fn atomic_writes_to_one_path_from_many_threads_all_succeed() {
    const THREADS: usize = 16;
    const CALLS: usize = 25;

    for _round in 0..5 {
        let dir = tempdir().unwrap();
        let path = dir.path().join("data.bin");
        let barrier = Arc::new(Barrier::new(THREADS));

        let mut handles = Vec::new();
        for t in 0..THREADS {
            let path = path.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                let mut oks = Vec::new();
                for i in 0..CALLS {
                    let payload = payload_for(t, i);
                    oks.push(atomic::write_bytes_atomic(&path, &payload).is_ok());
                }
                oks
            }));
        }
        for h in handles {
            let oks = h.join().unwrap();
            assert!(
                oks.iter().all(|&ok| ok),
                "a write_bytes_atomic call failed; {} of {} Ok",
                oks.iter().filter(|&&ok| ok).count(),
                CALLS
            );
        }

        let final_bytes = std::fs::read(&path).unwrap();
        let all: Vec<Vec<u8>> = (0..THREADS)
            .flat_map(|t| (0..CALLS).map(move |i| payload_for(t, i)))
            .collect();
        assert!(
            all.contains(&final_bytes),
            "final file is torn: not exactly one of the payloads written"
        );
        no_tmp_files(dir.path());
    }
}

#[test]
fn concurrent_registry_adds_lose_nothing() {
    const PROJECTS: usize = 12;

    for round in 0..5 {
        let dir = tempdir().unwrap();
        let reg = dir.path().join("projects.toml");
        let names: Vec<String> = (0..PROJECTS).map(|i| format!("p{i:02}")).collect();

        // Each project gets its own valid config in its own subdirectory.
        let configs: Vec<std::path::PathBuf> = names
            .iter()
            .map(|name| {
                let cfg = dir.path().join(name).join("fabricate.toml");
                std::fs::create_dir_all(cfg.parent().unwrap()).unwrap();
                std::fs::write(&cfg, BASE_CONFIG).unwrap();
                cfg
            })
            .collect();

        let barrier = Arc::new(Barrier::new(PROJECTS));
        let mut handles = Vec::new();
        for (name, cfg) in names.iter().zip(&configs) {
            let reg = reg.clone();
            let name = name.clone();
            let cfg = cfg.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                projects::add_project(&reg, &name, &cfg, false)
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
        expected.sort();
        assert_eq!(got, expected, "round {round}: projects lost or duplicated");
        no_tmp_files(dir.path());
    }
}

#[test]
fn concurrent_plugin_adds_lose_nothing() {
    const PLUGINS: usize = 12;

    for round in 0..5 {
        let dir = tempdir().unwrap();
        let path = dir.path().join("fabricate.toml");
        std::fs::write(&path, BASE_CONFIG).unwrap();
        let names: Vec<String> = (0..PLUGINS).map(|i| format!("p{i:02}")).collect();

        let barrier = Arc::new(Barrier::new(PLUGINS));
        let mut handles = Vec::new();
        for name in names.iter().cloned() {
            let path = path.clone();
            let barrier = barrier.clone();
            handles.push(thread::spawn(move || {
                barrier.wait();
                let source = format!("owner/repo{}", &name[1..]);
                plugins::add_plugin(&path, &name, "github", &source, None, true, false)
            }));
        }
        for h in handles {
            let v = h.join().unwrap();
            assert!(v.is_ok(), "round {round}: add_plugin failed: {v:?}");
        }

        let cfg = Config::from_toml_str(&std::fs::read_to_string(&path).unwrap())
            .unwrap_or_else(|e| panic!("round {round}: config no longer parses: {e}"));
        let mut got: Vec<String> = cfg.plugins.iter().map(|p| p.name.clone()).collect();
        got.sort();
        let mut expected = names.clone();
        expected.sort();
        assert_eq!(got, expected, "round {round}: plugins lost");
        no_tmp_files(dir.path());
    }
}
