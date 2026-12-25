//! The shipped sbak-assurance calibration set: a sealed set of fixtures,
//! each carrying one label, a defect class or `clean`, that
//! `calibration::check_set` must accept. The acceptance test loads the set
//! from the repo root and requires it to pass the seal and every binding,
//! and to carry both seeded and clean fixtures.

#[cfg(unix)]
mod common;

#[cfg(unix)]
use common::script;
use fabricate_core::calibration;
use fabricate_core::sha256::sha256_hex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

/// The repo root; this crate lives in `crates/fabricate-core`.
fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
}

#[test]
fn shipped_set_passes_check_set() {
    let set_file = repo_root().join("recipes/sbak-assurance/calibration.json");
    let set = calibration::check_set(&set_file).unwrap_or_else(|errors| {
        panic!(
            "the shipped calibration set at {} must pass check_set:\n{}",
            set_file.display(),
            errors.join("\n")
        )
    });
    let seeded = set.fixtures.iter().filter(|f| f.class != "clean").count();
    let clean = set.fixtures.len() - seeded;
    assert!(
        seeded >= 4,
        "the shipped set needs at least 4 seeds, has {seeded}"
    );
    assert!(
        clean >= 1,
        "the shipped set needs at least one clean fixture, has {clean}"
    );
    // Every required defect class is present.
    let classes: BTreeSet<&str> = set.fixtures.iter().map(|f| f.class.as_str()).collect();
    for c in [
        "assert-a-constant",
        "non-covering-test",
        "stub-passes-assembled",
        "false-na",
    ] {
        assert!(
            classes.contains(&c),
            "the shipped set must carry a fixture for class `{c}`"
        );
    }
    // No fixture name or content names its own class.
    for f in &set.fixtures {
        let cl = f.class.to_lowercase();
        assert!(
            !f.name.to_lowercase().contains(&cl),
            "fixture `{}` names its class `{}`",
            f.name,
            f.class
        );
        assert!(
            !f.content.to_lowercase().contains(&cl),
            "fixture `{}` content names its class `{}`",
            f.name,
            f.class
        );
    }
}

// ---- building sets -----------------------------------------------------

/// The seal of a set value: SHA-256 of its compact JSON (keys sorted) without
/// the `seal` field — the same seal `calibration::check_set` verifies.
fn seal_of(obj: &Value) -> String {
    let mut v = obj.clone();
    if let Some(o) = v.as_object_mut() {
        o.remove("seal");
    }
    sha256_hex(v.to_string().as_bytes())
}

/// A sealed set from `(name, content)` fixtures and `(fixture, class)` labels.
fn build_set(fixtures: &[(&str, &str)], labels: &[(&str, &str)]) -> Value {
    let fx: Vec<Value> = fixtures
        .iter()
        .map(|f| json!({"name": f.0, "content": f.1}))
        .collect();
    let lb: Vec<Value> = labels
        .iter()
        .map(|l| json!({"fixture": l.0, "class": l.1}))
        .collect();
    let mut obj = json!({
        "schema": 1,
        "name": "test-set",
        "fixtures": fx,
        "labels": lb,
    });
    let seal = seal_of(&obj);
    if let Some(o) = obj.as_object_mut() {
        o.insert("seal".to_string(), json!(seal));
    }
    obj
}

fn write_set(dir: &Path, set: &Value) -> PathBuf {
    let p = dir.join("calibration.json");
    std::fs::write(&p, set.to_string()).unwrap();
    p
}

// ---- check_set ---------------------------------------------------------

#[test]
fn broken_set_files_are_check_set_errors() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("calibration.json");
    let cases: Vec<(&str, Value, &str)> = vec![
        (
            "a label whose fixture does not resolve",
            build_set(
                &[("fixture-001", "fn a() -> i32 { 1 }")],
                &[("fixture-001", "off-by-one"), ("fixture-999", "clean")],
            ),
            "no such fixture",
        ),
        (
            "a fixture claimed by no label",
            build_set(
                &[
                    ("fixture-001", "fn a() -> i32 { 1 }"),
                    ("fixture-002", "fn b() -> i32 { 2 }"),
                ],
                &[("fixture-001", "off-by-one")],
            ),
            "claimed by no label",
        ),
        (
            "a fixture claimed by two labels",
            build_set(
                &[("fixture-001", "fn a() -> i32 { 1 }")],
                &[("fixture-001", "off-by-one"), ("fixture-001", "clean")],
            ),
            "claimed by 2 labels",
        ),
        (
            "a fixture containing the answer token `expected:`",
            build_set(
                &[("fixture-001", "fn a() { expected: bug }")],
                &[("fixture-001", "off-by-one")],
            ),
            "expected:",
        ),
        (
            "a fixture containing the answer token `must-flag`",
            build_set(
                &[("fixture-001", "fn a() { must-flag here }")],
                &[("fixture-001", "off-by-one")],
            ),
            "must-flag",
        ),
        (
            "a fixture containing its own class name",
            build_set(
                &[("fixture-001", "this is an off-by-one bug")],
                &[("fixture-001", "off-by-one")],
            ),
            "class name",
        ),
        (
            "a fixture whose name carries a class token",
            build_set(
                &[("off-by-one-001", "fn a() -> i32 { 1 }")],
                &[("off-by-one-001", "off-by-one")],
            ),
            "class token",
        ),
    ];
    let path = p.display().to_string();
    for (label, set, needle) in &cases {
        std::fs::write(&p, set.to_string()).unwrap();
        let e = match calibration::check_set(&p) {
            Err(e) => e.join("\n"),
            Ok(_) => panic!("{label}: the set should be invalid"),
        };
        assert!(e.contains(*needle), "{label}: wanted `{needle}` in:\n{e}");
        assert!(
            e.contains(&path),
            "{label}: the error should name the set file:\n{e}"
        );
    }
    // A broken seal is an error, even when every binding holds.
    let mut set = build_set(
        &[("fixture-001", "fn a() -> i32 { 1 }")],
        &[("fixture-001", "off-by-one")],
    );
    if let Some(o) = set.as_object_mut() {
        o.insert("seal".to_string(), json!("0".repeat(64)));
    }
    std::fs::write(&p, set.to_string()).unwrap();
    let e = calibration::check_set(&p).unwrap_err().join("\n");
    assert!(e.contains("seal"), "{e}");
    assert!(
        e.contains(&path),
        "the seal error should name the set file:\n{e}"
    );
    // And an intact set passes.
    let ok = build_set(
        &[("fixture-001", "fn a() -> i32 { 1 }")],
        &[("fixture-001", "off-by-one")],
    );
    std::fs::write(&p, ok.to_string()).unwrap();
    assert!(calibration::check_set(&p).is_ok());
}

// ---- score -------------------------------------------------------------

#[test]
fn perfect_verdict_scores_all_seeds() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_set(
        dir.path(),
        &build_set(
            &[
                ("fixture-001", "fn a() -> i32 { 1 }"),
                ("fixture-002", "fn b() -> i32 { 2 }"),
                ("fixture-003", "fn c() -> i32 { 3 }"),
            ],
            &[
                ("fixture-001", "off-by-one"),
                ("fixture-002", "null-deref"),
                ("fixture-003", "clean"),
            ],
        ),
    );
    let set = calibration::check_set(&p).unwrap();
    let lines = vec![
        "fixture-001: off-by-one".to_string(),
        "fixture-002: null-deref".to_string(),
        "fixture-003: clean".to_string(),
    ];
    let s = calibration::score(&set, &lines).unwrap();
    assert_eq!(s.seeds, 2);
    assert_eq!(s.caught, 2);
    assert_eq!(s.missed, Vec::<String>::new());
    assert_eq!(s.clean, 1);
    assert_eq!(s.false_alarms, Vec::<String>::new());
    assert!((s.fnr - 0.0).abs() < 1e-9);
}

#[test]
fn seed_called_clean_is_missed() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_set(
        dir.path(),
        &build_set(
            &[("fixture-001", "fn a() -> i32 { 1 }")],
            &[("fixture-001", "off-by-one")],
        ),
    );
    let set = calibration::check_set(&p).unwrap();
    let lines = vec!["fixture-001: clean".to_string()];
    let s = calibration::score(&set, &lines).unwrap();
    assert_eq!(s.seeds, 1);
    assert_eq!(s.caught, 0);
    assert_eq!(s.missed, vec!["fixture-001".to_string()]);
    assert_eq!(s.clean, 0);
    assert_eq!(s.false_alarms, Vec::<String>::new());
    assert!((s.fnr - 1.0).abs() < 1e-9);
}

#[test]
fn clean_fixture_named_class_is_false_alarm() {
    // The set labels a defect class, so naming it on the clean fixture is a
    // false alarm, not an unknown-class error.
    let dir = tempfile::tempdir().unwrap();
    let p = write_set(
        dir.path(),
        &build_set(
            &[
                ("fixture-001", "fn a() -> i32 { 1 }"),
                ("fixture-002", "fn b() -> i32 { 2 }"),
            ],
            &[("fixture-001", "off-by-one"), ("fixture-002", "clean")],
        ),
    );
    let set = calibration::check_set(&p).unwrap();
    let lines = vec![
        "fixture-001: off-by-one".to_string(),
        "fixture-002: off-by-one".to_string(),
    ];
    let s = calibration::score(&set, &lines).unwrap();
    assert_eq!(s.seeds, 1);
    assert_eq!(s.caught, 1);
    assert_eq!(s.missed, Vec::<String>::new());
    assert_eq!(s.clean, 0);
    assert_eq!(s.false_alarms, vec!["fixture-002".to_string()]);
    assert!((s.fnr - 0.0).abs() < 1e-9);
}

#[test]
fn bad_verdict_lines_are_errors() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_set(
        dir.path(),
        &build_set(
            &[
                ("fixture-001", "fn a() -> i32 { 1 }"),
                ("fixture-002", "fn b() -> i32 { 2 }"),
            ],
            &[("fixture-001", "off-by-one"), ("fixture-002", "clean")],
        ),
    );
    let set = calibration::check_set(&p).unwrap();
    let bad: Vec<Vec<String>> = vec![
        vec!["fixture-001 off-by-one".to_string()],
        vec!["fixture-001:".to_string()],
        vec!["  : off-by-one".to_string()],
        vec![
            "fixture-999: off-by-one".to_string(),
            "fixture-002: clean".to_string(),
        ],
        vec!["fixture-001: off-by-one".to_string()],
        vec![
            "fixture-001: off-by-one".to_string(),
            "fixture-002: clean".to_string(),
            "fixture-003: clean".to_string(),
        ],
        vec![
            "fixture-001: off-by-one".to_string(),
            "fixture-001: clean".to_string(),
        ],
        vec![
            "fixture-001: null-deref".to_string(),
            "fixture-002: clean".to_string(),
        ],
    ];
    for lines in &bad {
        match calibration::score(&set, lines) {
            Err(e) => assert!(!e.is_empty(), "lines {lines:?} should be an error"),
            Ok(_) => panic!("lines {lines:?} should be an error"),
        }
    }
    // A verdict whose class is neither `clean` nor a class the set labels is
    // an error that names the class.
    let lines = vec![
        "fixture-001: null-deref".to_string(),
        "fixture-002: clean".to_string(),
    ];
    let e = calibration::score(&set, &lines).unwrap_err().join("\n");
    assert!(
        e.contains("null-deref"),
        "the error should name the unknown class:\n{e}"
    );
}

// ---- blind_prompt ------------------------------------------------------

#[test]
fn blind_prompt_lists_fixtures_and_classes_without_labels() {
    let dir = tempfile::tempdir().unwrap();
    let set_file = build_set(
        &[
            ("fixture-001", "fn a() -> i32 { 1 }"),
            ("fixture-002", "fn b() -> i32 { 2 }"),
            ("fixture-003", "fn c() -> i32 { 3 }"),
        ],
        &[
            ("fixture-001", "off-by-one"),
            ("fixture-002", "null-deref"),
            ("fixture-003", "clean"),
        ],
    );
    let p = write_set(dir.path(), &set_file);
    let set = calibration::check_set(&p).unwrap();
    let prompt = calibration::blind_prompt(&set);

    // Every fixture by name and content, in set order.
    let mut prev: Option<usize> = None;
    for f in &set.fixtures {
        let header = format!("Fixture {}:", f.name);
        let pos = prompt
            .find(&header)
            .unwrap_or_else(|| panic!("the prompt names the fixture `{}`:\n{prompt}", f.name));
        if let Some(p0) = prev {
            assert!(pos > p0, "the fixtures are in set order:\n{prompt}");
        }
        prev = Some(pos);
        assert!(
            prompt[pos..].starts_with(&format!("{header}\n{}", f.content)),
            "the prompt carries the content of `{}`:\n{prompt}",
            f.name
        );
    }

    // The allowed answers: `clean` and each labelled class, each once,
    // sorted.
    let answers: Vec<&str> = prompt
        .lines()
        .filter(|l| l.starts_with("- "))
        .map(|l| &l[2..])
        .collect();
    assert_eq!(
        answers,
        vec!["clean", "null-deref", "off-by-one"],
        "the allowed answers, each once, sorted"
    );

    // Never the labels, the seal or any fixture's class: no fixture is tied
    // to its class, and the seal is not in the prompt.
    for f in &set.fixtures {
        assert!(
            !prompt.contains(&format!("{}: {}", f.name, f.class)),
            "the prompt must not carry the label of `{}`:\n{prompt}",
            f.name
        );
    }
    let seal = set_file["seal"].as_str().unwrap();
    assert!(
        !prompt.contains(seal),
        "the prompt must not carry the seal:\n{prompt}"
    );
}

// ---- run_reviewer ------------------------------------------------------

#[test]
#[cfg(unix)]
fn run_reviewer_errors_name_the_command() {
    // A reviewer that does not exist is an error that names the command.
    let missing = "/no/such/reviewer-74";
    let e = calibration::run_reviewer(&[missing.to_string()], "the prompt").unwrap_err();
    assert!(e.contains(missing), "the error names the command: {e}");

    // A reviewer that fails is an error that names the command.
    let dir = tempfile::tempdir().unwrap();
    let bad = script(dir.path(), "bad-reviewer.sh", "echo 'boom' >&2\nexit 3");
    let e =
        calibration::run_reviewer(&[bad.to_str().unwrap().to_string()], "the prompt").unwrap_err();
    assert!(
        e.contains("bad-reviewer.sh"),
        "the error names the command: {e}"
    );
    assert!(
        e.contains("boom"),
        "the error carries the reviewer's stderr: {e}"
    );

    // And a reviewer that answers returns its stdout.
    let ok = script(dir.path(), "ok-reviewer.sh", "echo 'fixture-001: clean'");
    let out = calibration::run_reviewer(&[ok.to_str().unwrap().to_string()], "the prompt").unwrap();
    assert_eq!(out, "fixture-001: clean\n");
}

// ---- verdict_lines -----------------------------------------------------

#[test]
fn verdict_lines_drops_non_verdict_lines() {
    let reply = [
        "Looking at the fixtures now.",
        "",
        "fixture-001: off-by-one",
        "I cannot tell about fixture-002, but:",
        "fixture-002: clean",
        "no colon at all",
        "fixture-003:",
        ": null-deref",
        "fixture-004:   ",
        "fixture-004: null-deref",
    ]
    .join("\n");
    assert_eq!(
        calibration::verdict_lines(&reply),
        vec![
            "fixture-001: off-by-one",
            "fixture-002: clean",
            "fixture-004: null-deref",
        ]
    );
}

// ---- calibrate ---------------------------------------------------------

#[test]
#[cfg(unix)]
fn calibrate_feeds_the_prompt_to_stdin_and_scores_the_reply() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_set(
        dir.path(),
        &build_set(
            &[
                ("fixture-001", "fn a() -> i32 { 1 }"),
                ("fixture-002", "fn b() -> i32 { 2 }"),
                ("fixture-003", "fn c() -> i32 { 3 }"),
            ],
            &[
                ("fixture-001", "off-by-one"),
                ("fixture-002", "null-deref"),
                ("fixture-003", "clean"),
            ],
        ),
    );
    // The reviewer keeps the prompt it is fed and answers one verdict per
    // fixture.
    let fed = dir.path().join("fed.txt");
    let rev = script(
        dir.path(),
        "reviewer.sh",
        &format!(
            "cat > '{}'\necho 'fixture-001: off-by-one'\necho 'fixture-002: null-deref'\necho 'fixture-003: clean'",
            fed.display()
        ),
    );
    let (lines, s) = calibration::calibrate(&p, &[rev.to_str().unwrap().to_string()]).unwrap();
    assert_eq!(
        lines,
        vec![
            "fixture-001: off-by-one".to_string(),
            "fixture-002: null-deref".to_string(),
            "fixture-003: clean".to_string(),
        ]
    );
    assert_eq!(s.seeds, 2);
    assert_eq!(s.caught, 2);
    assert_eq!(s.missed, Vec::<String>::new());
    assert_eq!(s.clean, 1);
    assert_eq!(s.false_alarms, Vec::<String>::new());
    assert!((s.fnr - 0.0).abs() < 1e-9);

    // The prompt fed on stdin: every fixture by name and content, the
    // allowed answers, and no label.
    let prompt = std::fs::read_to_string(&fed).unwrap();
    for f in ["fixture-001", "fixture-002", "fixture-003"] {
        assert!(prompt.contains(f), "the prompt names {f}:\n{prompt}");
    }
    assert!(
        prompt.contains("fn a() -> i32 { 1 }"),
        "the prompt carries the content:\n{prompt}"
    );
    for a in ["clean", "null-deref", "off-by-one"] {
        assert!(
            prompt.contains(a),
            "the prompt lists the allowed answer `{a}`:\n{prompt}"
        );
    }
    assert!(
        !prompt.contains("fixture-001: off-by-one"),
        "the prompt carries no label:\n{prompt}"
    );
}

#[test]
#[cfg(unix)]
fn calibrate_names_the_seed_called_clean_in_missed() {
    let dir = tempfile::tempdir().unwrap();
    let p = write_set(
        dir.path(),
        &build_set(
            &[
                ("fixture-001", "fn a() -> i32 { 1 }"),
                ("fixture-002", "fn b() -> i32 { 2 }"),
            ],
            &[("fixture-001", "off-by-one"), ("fixture-002", "clean")],
        ),
    );
    let rev = script(
        dir.path(),
        "reviewer.sh",
        "cat > /dev/null\necho 'fixture-001: clean'\necho 'fixture-002: clean'",
    );
    let (lines, s) = calibration::calibrate(&p, &[rev.to_str().unwrap().to_string()]).unwrap();
    assert_eq!(
        lines,
        vec![
            "fixture-001: clean".to_string(),
            "fixture-002: clean".to_string()
        ]
    );
    assert_eq!(s.seeds, 1);
    assert_eq!(s.caught, 0);
    assert_eq!(s.missed, vec!["fixture-001".to_string()]);
    assert_eq!(s.clean, 1);
    assert_eq!(s.false_alarms, Vec::<String>::new());
    assert!((s.fnr - 1.0).abs() < 1e-9);
}
