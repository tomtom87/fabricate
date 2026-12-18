//! Flow scenario: `fabricated tickets` and `fabricated ticket <id>` print
//! the two ticket views as one JSON array / object each. Both are
//! read-only: no lock, nothing written.

mod common;

use serde_json::json;

use common::*;

const CONFIG: &str = r#"
[factory]
name = "flow-tickets"
state_root = "state"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"
"#;

fn rig() -> (tempfile::TempDir, std::path::PathBuf) {
    factory(CONFIG)
}

#[test]
fn f_tickets_on_an_empty_factory_prints_an_empty_array() {
    let (_dir, cfg) = rig();
    let out = run(&cfg, &["tickets"]);
    assert_eq!(json(&out), json!([]));
}

#[test]
fn f_tickets_and_ticket_after_open_and_issue_fetched() {
    let (_dir, cfg) = rig();
    run(&cfg, &["open", "GH-7"]);
    run(
        &cfg,
        &[
            "emit",
            "issue.fetched",
            "--payload",
            r#"{"ticket":"GH-7","number":7,"title":"Fix bug"}"#,
        ],
    );

    let list = json(&run(&cfg, &["tickets"]));
    let gh7 = list
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["ticket"] == "GH-7")
        .expect("GH-7 is tracked: {list}");
    assert_eq!(gh7["issue_number"], json!(7));
    assert_eq!(gh7["github_url"], json!("https://github.com/o/n/issues/7"));

    let d = json(&run(&cfg, &["ticket", "GH-7"]));
    assert_eq!(d["ticket"], json!("GH-7"));
    assert!(
        d["events"].as_array().is_some(),
        "the detail view has an events array: {d}"
    );
}

#[test]
fn f_ticket_unknown_is_an_error() {
    let (_dir, cfg) = rig();
    let out = run_raw(&cfg, &["ticket", "NO-SUCH"]);
    assert!(!out.status.success());
}

#[test]
fn f_tickets_usage_errors() {
    let (_dir, cfg) = rig();
    for args in [&["tickets", "extra"][..], &["ticket"][..]] {
        let out = run_raw(&cfg, args);
        assert!(!out.status.success(), "{args:?}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("usage: fabricated"),
            "stderr for {args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
