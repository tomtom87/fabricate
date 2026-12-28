//! Flow scenario: the `/land` and QA-status intake surfaces (GH-84) —
//! the MCP `land_submit` and `land_status` tools and the CLI `land` and
//! `qa status` commands build a `QaRequest` and call `qa::submit`
//! directly, never through the Unix-only control socket, so they work
//! identically with no running daemon.

mod common;

use common::*;
use fabricate_core::config::Config;
use fabricate_core::inbox::Inbox;
use fabricate_core::qa::{propose_checks, QaConfigMode, QaMode, QaRecord, QaRequest, QaState};

const CONFIG: &str = r#"
[factory]
name = "flow-land"
state_root = "state"
"#;

/// Run the real `fabricated` from `cwd` with no `--config` (the
/// zero-factory `qa init` scenarios, which must work with no existing
/// `fabricate.toml`), whatever the exit status. A command that has not
/// finished after 30s is killed and the test fails: the bound is a
/// harness watchdog, the way `common::run_raw` bounds a command.
fn run_no_config(cwd: &std::path::Path, args: &[&str]) -> std::process::Output {
    let mut cmd = std::process::Command::new(common::BIN);
    cmd.current_dir(cwd);
    let child = cmd
        .args(args)
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn fabricated");
    let (tx, rx) = std::sync::mpsc::channel();
    let pid = child.id();
    std::thread::spawn(move || {
        let _ = tx.send(child.wait_with_output());
    });
    match rx.recv_timeout(std::time::Duration::from_secs(30)) {
        Ok(out) => out.unwrap(),
        Err(_) => {
            let _ = std::process::Command::new("kill")
                .arg("-9")
                .arg(pid.to_string())
                .status();
            panic!("fabricated {args:?} blocked for 30s");
        }
    }
}

/// The acceptance test: an MCP `land_submit` against a factory with no
/// control socket started returns `{"request_id":"qa-000001"}`, persists
/// the `Queued` record at `<state_root>/state/qa/qa-000001.json` holding
/// the normalized request, and wakes the factory with exactly one
/// `land.requested` inbox event carrying the request.
#[test]
fn f_mcp_land_submit_persists_queued_record_and_emits_wake() {
    let (dir, cfg) = common::factory(CONFIG);
    let lines = mcp(
        &cfg,
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"land_submit","arguments":{"ref":"fabricate/GH-84","mode":"land","jobs":["ci","impact"],"targets":["linux-x86_64"],"project":"demo"}}}"#,
        ],
    );
    assert_eq!(lines.len(), 1);
    assert_eq!(lines[0]["jsonrpc"], "2.0");

    // The tool succeeds and returns the allocated request id.
    assert_eq!(lines[0]["result"]["isError"], false);
    let text = lines[0]["result"]["content"][0]["text"].as_str().unwrap();
    assert_eq!(json(text), serde_json::json!({ "request_id": "qa-000001" }));

    // The Queued record lives at the contract path and holds the
    // normalized request. `state_root` is `state` relative to the config
    // file, so the record is at `<dir>/state/state/qa/qa-000001.json`.
    let state_root = dir.path().join("state");
    let record_path = state_root.join("state").join("qa").join("qa-000001.json");
    assert!(record_path.is_file(), "{} missing", record_path.display());
    let record: QaRecord =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(record.request_id, "qa-000001");
    assert_eq!(record.state, QaState::Queued);
    assert_eq!(
        record.request,
        QaRequest {
            mode: QaMode::Land,
            r#ref: Some("fabricate/GH-84".to_owned()),
            patch: None,
            jobs: vec!["ci".to_owned(), "impact".to_owned()],
            targets: vec!["linux-x86_64".to_owned()],
            project: "demo".to_owned(),
        }
    );

    // Exactly one wake event: `land.requested`, carrying the request.
    let events = Inbox::attach(&state_root).history().unwrap();
    assert_eq!(
        events.len(),
        1,
        "expected exactly one inbox event, got {events:?}"
    );
    let event = &events[0];
    assert_eq!(event.kind, "land.requested");
    assert_eq!(event.payload["request_id"], "qa-000001");
    assert_eq!(event.payload["mode"], "land");
    assert_eq!(event.payload["ref"], "fabricate/GH-84");
    assert_eq!(event.payload["jobs"], serde_json::json!(["ci", "impact"]));
    assert_eq!(
        event.payload["targets"],
        serde_json::json!(["linux-x86_64"])
    );
    assert_eq!(event.payload["project"], "demo");
}

/// The CLI `land` of the same input the MCP `land_submit` took prints
/// the next request id and stores a record whose `request` and `state`
/// equal the MCP record's.
#[test]
fn f_cli_land_record_matches_the_mcp_submission() {
    let (dir, cfg) = common::factory(CONFIG);

    // The MCP submission first: qa-000001, the project defaulting to
    // the factory name, the way the CLI's does.
    let lines = mcp(
        &cfg,
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"land_submit","arguments":{"ref":"fabricate/GH-84","mode":"land","jobs":["ci","impact"],"targets":["linux-x86_64"]}}}"#,
        ],
    );
    assert_eq!(lines[0]["result"]["isError"], false);
    assert_eq!(
        json(lines[0]["result"]["content"][0]["text"].as_str().unwrap()),
        serde_json::json!({ "request_id": "qa-000001" })
    );

    // The CLI land of the same input: qa-000002.
    let out = run(
        &cfg,
        &[
            "land",
            "fabricate/GH-84",
            "--mode",
            "land",
            "--job",
            "ci",
            "--job",
            "impact",
            "--target",
            "linux-x86_64",
        ],
    );
    assert_eq!(json(&out), serde_json::json!({ "request_id": "qa-000002" }));

    // The CLI record's request and state equal the MCP record's.
    let state_root = dir.path().join("state");
    let qa_dir = state_root.join("state").join("qa");
    let read = |id: &str| -> QaRecord {
        serde_json::from_str(&std::fs::read_to_string(qa_dir.join(format!("{id}.json"))).unwrap())
            .unwrap()
    };
    let mcp_record = read("qa-000001");
    let cli_record = read("qa-000002");
    assert_eq!(cli_record.request, mcp_record.request);
    assert_eq!(cli_record.state, mcp_record.state);
}

/// `qa status <id>` (CLI) and `land_status` (MCP) each return the
/// stored record's JSON, read from
/// `<state_root>/state/qa/<request_id>.json`.
#[test]
fn f_land_status_reads_back_the_stored_record() {
    let (dir, cfg) = common::factory(CONFIG);
    let lines = mcp(
        &cfg,
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"land_submit","arguments":{"ref":"fabricate/GH-84"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"land_status","arguments":{"request_id":"qa-000001"}}}"#,
        ],
    );
    assert_eq!(lines[0]["result"]["isError"], false);
    assert_eq!(lines[1]["result"]["isError"], false);
    let mcp_record = json(lines[1]["result"]["content"][0]["text"].as_str().unwrap());

    // The CLI reads back the same stored record.
    let cli_record = json(&run(&cfg, &["qa", "status", "qa-000001"]));
    assert_eq!(cli_record, mcp_record);

    // And both are the record on disk.
    let state_root = dir.path().join("state");
    let record_path = state_root.join("state").join("qa").join("qa-000001.json");
    let disk: QaRecord =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(serde_json::to_value(&disk).unwrap(), mcp_record);
}

/// An invalid or missing request id is a non-zero CLI exit and an MCP
/// tool error: empty, `/`, `\` and `..` ids are refused before any file
/// is read, and a well-formed id with no record is refused when the
/// file is missing.
#[test]
fn f_invalid_and_traversal_request_ids_are_rejected() {
    let (_dir, cfg) = common::factory(CONFIG);

    // The CLI exits non-zero for every invalid and every missing id.
    for id in ["", "a/b", "a\\b", "../qa", "qa-999999"] {
        let out = run_raw(&cfg, &["qa", "status", id]);
        assert!(
            !out.status.success(),
            "qa status {id:?} must exit non-zero: {}",
            String::from_utf8_lossy(&out.stdout)
        );
    }

    // The MCP tool errors on a traversal id and on a missing record.
    let lines = mcp(
        &cfg,
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"land_status","arguments":{"request_id":"a/b"}}}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"land_status","arguments":{"request_id":"qa-999999"}}}"#,
        ],
    );
    assert_eq!(lines[0]["result"]["isError"], true);
    assert_eq!(lines[1]["result"]["isError"], true);
}

/// `fabricated qa init [<path>]` (specs/qa-init-cli.md, GH-121, L13b):
/// the zero-factory drop-in. From a repo with no `fabricate.toml` and
/// no `--config`, `qa init` (and `qa init <path>`) write
/// `qa::init_config(root)` to `<root>/fabricate.toml` — `root` is
/// `<path>` when given, else the current directory — and print exactly
/// one JSON line `{"config": "<path written>", "mode": "qa-only"}`,
/// writing nothing else. The written file loads with
/// `Config::load_resolved` with `qa.enabled` true, `qa.mode`
/// `qa-only`, and checks exactly the ones `qa::propose_checks`
/// proposes for that repo. An existing `<root>/fabricate.toml` is a
/// non-zero exit with the existing file's name on stderr and its bytes
/// unchanged; a `<path>` that is not an existing directory is a
/// non-zero exit that writes nothing. `qa status <request_id>` is
/// unchanged, any other `qa` subcommand still fails with the usage
/// error, and the usage text lists `qa init [<path>]`.
#[test]
fn qa_init_writes_a_config_that_loads_as_qa_only() {
    // A minimal Rust repo: the `Cargo.toml` language marker, a
    // `rustfmt.toml` (the fmt marker) and a `clippy.toml` (the clippy
    // marker) — `propose_checks` proposes `fmt`, `clippy` and `test`.
    let fixture = |d: &std::path::Path| {
        std::fs::write(
            d.join("Cargo.toml"),
            "[package]\nname = \"fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n",
        )
        .unwrap();
        std::fs::write(d.join("rustfmt.toml"), "hard_max_width = 100\n").unwrap();
        std::fs::write(d.join("clippy.toml"), "msrv = \"1.75\"\n").unwrap();
    };
    let dir = tempfile::tempdir().unwrap();
    let repo = dir.path();
    fixture(repo);

    // The checks `propose_checks` proposes for this repo with no
    // operator checks: the fixture's `fmt`, `clippy` and `test`.
    let probe_cfg =
        Config::from_toml_str("[factory]\nname = \"qa-init\"\nstate_root = \"state\"\n").unwrap();
    let proposed = propose_checks(repo, &probe_cfg);
    assert_eq!(
        proposed.iter().map(|c| c.name.as_str()).collect::<Vec<_>>(),
        vec!["fmt", "clippy", "test"]
    );

    // `qa init` from the repo cwd: no `--config`, no existing
    // `fabricate.toml` — the zero-factory drop-in.
    let out = run_no_config(repo, &["qa", "init"]);
    assert!(
        out.status.success(),
        "qa init failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one line on stdout: {stdout:?}");
    let written = repo.join("fabricate.toml");
    assert_eq!(
        json(lines[0]),
        serde_json::json!({
            "config": written.display().to_string(),
            "mode": "qa-only"
        })
    );
    // It writes nothing else: the only new entry is `fabricate.toml`.
    let mut after: Vec<String> = std::fs::read_dir(repo)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    after.sort();
    assert_eq!(
        after,
        vec![
            "Cargo.toml",
            "clippy.toml",
            "fabricate.toml",
            "rustfmt.toml"
        ]
    );

    // The written file loads as a `qa-only` config whose checks are
    // exactly the proposed ones.
    let loaded = Config::load_resolved(&written).unwrap();
    assert!(loaded.qa.enabled, "the loaded config is not enabled");
    assert_eq!(
        loaded.qa.mode,
        QaConfigMode::QaOnly,
        "the loaded config is not `qa-only`"
    );
    assert_eq!(loaded.qa.checks, proposed);

    // `qa init <path>` with an explicit path: the same contract, run
    // from a cwd that now has a `fabricate.toml` of its own.
    let other = tempfile::tempdir().unwrap();
    fixture(other.path());
    let out = run_no_config(repo, &["qa", "init", other.path().to_str().unwrap()]);
    assert!(
        out.status.success(),
        "qa init <path> failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let lines: Vec<&str> = stdout.lines().collect();
    assert_eq!(lines.len(), 1, "exactly one line on stdout: {stdout:?}");
    let written = other.path().join("fabricate.toml");
    assert_eq!(
        json(lines[0]),
        serde_json::json!({
            "config": written.display().to_string(),
            "mode": "qa-only"
        })
    );
    let loaded = Config::load_resolved(&written).unwrap();
    assert!(loaded.qa.enabled, "the loaded config is not enabled");
    assert_eq!(
        loaded.qa.mode,
        QaConfigMode::QaOnly,
        "the loaded config is not `qa-only`"
    );
    assert_eq!(loaded.qa.checks, propose_checks(other.path(), &probe_cfg));

    // An existing `<root>/fabricate.toml` is never overwritten: a
    // non-zero exit, the existing file's name on stderr, its bytes
    // unchanged.
    let kept = tempfile::tempdir().unwrap();
    let existing = kept.path().join("fabricate.toml");
    let sentinel = "[factory]\nname = \"kept\"\nstate_root = \"state\"\n";
    std::fs::write(&existing, sentinel).unwrap();
    let out = run_no_config(kept.path(), &["qa", "init"]);
    assert!(
        !out.status.success(),
        "qa init must refuse an existing config"
    );
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert!(
        stderr.contains(existing.to_str().unwrap()),
        "stderr must name the existing file: {stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&existing).unwrap(),
        sentinel,
        "the existing config was modified"
    );

    // A `<path>` that is not an existing directory: a non-zero exit
    // that writes nothing.
    let missing = repo.join("no-such-dir");
    let out = run_no_config(repo, &["qa", "init", missing.to_str().unwrap()]);
    assert!(
        !out.status.success(),
        "qa init <missing> must exit non-zero: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !missing.exists(),
        "qa init must not create a missing <path>"
    );

    // `qa status <request_id>` is unchanged: it still works via
    // `--config`.
    let (_fdir, cfg) = common::factory(CONFIG);
    let lines = mcp(
        &cfg,
        &[],
        &[
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"land_submit","arguments":{"ref":"fabricate/GH-121"}}}"#,
        ],
    );
    assert_eq!(lines[0]["result"]["isError"], false);
    let record = json(&run(&cfg, &["qa", "status", "qa-000001"]));
    assert_eq!(record["request_id"], "qa-000001");
    assert_eq!(record["state"], "queued");

    // Any other `qa` subcommand still fails with the usage error, and
    // so does a `qa init` with more than one positional.
    for args in [vec!["qa", "frobnicate", "x"], vec!["qa", "init", "a", "b"]] {
        let out = run_raw(&cfg, &args);
        assert!(
            !out.status.success(),
            "fabricated {args:?} must exit non-zero: {}",
            String::from_utf8_lossy(&out.stdout)
        );
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("usage: fabricated"),
            "no usage error for {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }

    // The usage text lists `qa init [<path>]`.
    let out = run_no_config(repo, &["--help"]);
    assert!(out.status.success(), "fabricated --help failed");
    let help = String::from_utf8(out.stdout).unwrap();
    assert!(
        help.contains("qa init [<path>]"),
        "the usage text does not list `qa init [<path>]`:\n{help}"
    );
}
