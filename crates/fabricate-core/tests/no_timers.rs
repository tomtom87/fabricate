//! Guard for docs/RULES.md §1: no timers, sleeps, polling intervals or
//! timeouts in factory source. Test code may use a harness watchdog; this
//! scans `src/` only.

use std::path::{Path, PathBuf};

const FORBIDDEN: &[&str] = &[
    "thread::sleep",
    "sleep(",
    "Instant::now",
    "interval(",
    "tokio::time",
    "recv_timeout",
    "Duration::from_",
    "PollWatcher",
    "poll_interval",
];

/// The one stopwatch: `bench::measure` times a run for the readiness
/// report. It may read `Instant::now`; nothing else, anywhere, may.
fn allowed(file: &Path, pat: &str) -> bool {
    pat == "Instant::now" && file.ends_with("fabricate-core/src/bench.rs")
}

fn violations(text: &str) -> Vec<(usize, &'static str)> {
    let mut out = Vec::new();
    for (n, line) in text.lines().enumerate() {
        let code = line.split("//").next().unwrap_or("");
        for pat in FORBIDDEN {
            if code.contains(pat) {
                out.push((n + 1, *pat));
            }
        }
    }
    out
}

fn rust_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in std::fs::read_dir(dir).unwrap() {
        let p = entry.unwrap().path();
        if p.is_dir() {
            rust_files(&p, out);
        } else if p.extension().is_some_and(|e| e == "rs") {
            out.push(p);
        }
    }
}

#[test]
fn scanner_flags_known_timer_calls() {
    assert_eq!(violations("std::thread::sleep(d);").len(), 2);
    assert_eq!(
        violations("let t = Instant::now();"),
        vec![(1, "Instant::now")]
    );
    assert_eq!(violations("rx.recv_timeout(x)"), vec![(1, "recv_timeout")]);
    assert!(violations("// we never sleep(..) here").is_empty());
    assert!(violations("let ok = rx.recv();").is_empty());
}

#[test]
fn factory_sources_have_no_timers() {
    let crates = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let mut files = Vec::new();
    for c in std::fs::read_dir(crates).unwrap() {
        let src = c.unwrap().path().join("src");
        if src.is_dir() {
            rust_files(&src, &mut files);
        }
    }
    assert!(
        !files.is_empty(),
        "no sources found under {}",
        crates.display()
    );
    let mut bad = Vec::new();
    for f in &files {
        let text = std::fs::read_to_string(f).unwrap();
        for (line, pat) in violations(&text) {
            if allowed(f, pat) {
                continue;
            }
            bad.push(format!("{}:{line}: `{pat}`", f.display()));
        }
    }
    assert!(
        bad.is_empty(),
        "timers are not allowed in factory code (docs/RULES.md §1). Name the event instead:\n{}",
        bad.join("\n")
    );
}

#[test]
fn the_stopwatch_exception_is_narrow() {
    assert!(allowed(
        Path::new("crates/fabricate-core/src/bench.rs"),
        "Instant::now"
    ));
    assert!(!allowed(
        Path::new("crates/fabricate-core/src/worker.rs"),
        "Instant::now"
    ));
    assert!(!allowed(
        Path::new("crates/fabricate-core/src/bench.rs"),
        "thread::sleep"
    ));
    assert!(!allowed(
        Path::new("crates/fabricate-core/src/bench.rs"),
        "recv_timeout"
    ));
}
