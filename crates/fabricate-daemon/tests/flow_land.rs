//! Flow scenario: the `/land` and QA-status intake surfaces (GH-84) —
//! the MCP `land_submit` and `land_status` tools and the CLI `land` and
//! `qa status` commands build a `QaRequest` and call `qa::submit`
//! directly, never through the Unix-only control socket, so they work
//! identically with no running daemon.

mod common;

use common::*;
use fabricate_core::inbox::Inbox;
use fabricate_core::qa::{QaMode, QaRecord, QaRequest, QaState};

const CONFIG: &str = r#"
[factory]
name = "flow-land"
state_root = "state"
"#;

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
