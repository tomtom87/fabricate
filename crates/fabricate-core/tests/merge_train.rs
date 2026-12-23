#![cfg(unix)]
//! The `merge-train` stage: a lane keeps a serialised queue of approved pull
//! requests in `state/merge-train/queue.json` and merges them one at a time,
//! in queue order. A fake `gh` stands in for GitHub, so no real forge is ever
//! contacted.

mod common;
use common::script;

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::worker;
use serde_json::json;

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
    /// The token the rig named (a test checks it is nowhere).
    token: Option<String>,
}

/// A fake `gh` (logging its args to `gh.log`), a config with a
/// `merge-train` lane (`stage = "merge-train"`), a `pm.approved` route to it,
/// and the default `[merge]` (`auto_merge` on, `method` rebase). The `[repo]`
/// names the forge but has no checkout: the stage reads no repo of the
/// factory's.
fn rig() -> Rig {
    rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "",
        None,
    )
}

/// The rig, with a custom fake `gh` body, an `extra_toml` inserted before
/// the lanes (a `[merge]` section, a `[secrets.*]` entry, ...), and a named
/// `token` (written to a file and referenced by `[secrets.forge_token]`).
fn rig_with(gh_body: &str, extra_toml: &str, token: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(dir.path(), "gh", gh_body);
    let (tok_toml, token) = match token {
        Some(t) => {
            let f = dir.path().join("token");
            std::fs::write(&f, format!("{t}\n")).unwrap();
            (
                format!("[secrets.forge_token]\nfile = \"{f}\"\n", f = f.display()),
                Some(t.to_owned()),
            )
        }
        None => (String::new(), None),
    };
    let toml = format!(
        r#"
[factory]
name = "merge-train"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"

{extra}
{tok}
[tools]
gh = "{gh}"

[[lanes]]
name = "merge-train"
slots = 1
stage = "merge-train"

[[routes]]
kind = "pm.approved"
lane = "merge-train"
"#,
        root = dir.path().display(),
        gh = gh.display(),
        extra = extra_toml,
        tok = tok_toml,
    );
    Rig {
        cfg: Config::from_toml_str(&toml).unwrap(),
        dir,
        token,
    }
}

impl Rig {
    /// Emit a `pm.approved` naming `ticket` and its pull request (`number`,
    /// head `commit`), let the dispatcher route it to the `merge-train` lane,
    /// and run the lane's workers. Returns the worker reports.
    fn pm_approved(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        let disp = Dispatcher::open(&self.cfg).unwrap();
        disp.inbox()
            .emit(
                &Event::new(
                    "pm.approved",
                    "test",
                    json!({ "ticket": ticket, "number": number, "commit": commit }),
                )
                .unwrap(),
            )
            .unwrap();
        disp.drain().unwrap();
        worker::drain(&self.cfg, "merge-train").unwrap()
    }

    /// The fake `gh`'s argument log.
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default()
    }

    /// The merge-train queue parsed from `state/merge-train/queue.json`
    /// (under the state root), or `None` when the file is absent.
    fn queue(&self) -> Option<Vec<serde_json::Value>> {
        let path = self.dir.path().join("state/state/merge-train/queue.json");
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The rig's token (when named) is in no file under the state root.
    fn assert_token_not_in_state(&self) {
        let Some(token) = &self.token else {
            return;
        };
        let state_root = self.dir.path().join("state");
        fn walk(d: &std::path::Path, token: &str, hits: &mut Vec<std::path::PathBuf>) {
            let Ok(rd) = std::fs::read_dir(d) else {
                return;
            };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, token, hits);
                } else if let Ok(b) = std::fs::read(&p) {
                    if b.windows(token.len()).any(|w| w == token.as_bytes()) {
                        hits.push(p);
                    }
                }
            }
        }
        let mut hits = Vec::new();
        walk(&state_root, token, &mut hits);
        assert!(hits.is_empty(), "token written to {hits:?}");
    }
}

/// A lane with `stage = "merge-train"` is a built-in stage.
#[test]
fn the_merge_train_stage_parses() {
    let r = rig();
    let lane = r
        .cfg
        .lanes
        .iter()
        .find(|l| l.name == "merge-train")
        .unwrap();
    assert_eq!(lane.stage, Some(Stage::MergeTrain));
}

/// With `[merge] auto_merge` off, a `pm.approved` names the pull request and
/// records it in the queue at its 1-based position, announcing
/// `merge.train.queued`.
#[test]
fn a_pm_approved_event_queues_the_pull_request_with_its_position() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[merge]\nauto_merge = false\n",
        None,
    );
    let reports = r.pm_approved("T-1", 7, "deadbeef");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["position"], 1);
    // The entry is in the queue under the state root.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["ticket"], "T-1");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], "deadbeef");
}

/// With `[merge] auto_merge` off the stage records each position and makes
/// no merge call: two approvals queue at positions 1 and 2, and the forge is
/// never asked to merge.
#[test]
fn auto_merge_false_records_the_position_but_makes_no_merge_call() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[merge]\nauto_merge = false\n",
        None,
    );
    let mut reports = r.pm_approved("T-1", 7, "deadbeef");
    reports.extend(r.pm_approved("T-2", 8, "cafebabe"));
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 1);
    assert_eq!(reports[1].result, "merge.train.queued");
    assert_eq!(reports[1].detail["position"], 2);
    // Both are queued, in order.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 2, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[1]["number"], 8);
    // No merge call.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A pull request already in the queue is not queued twice: a second
/// approval of the same pull request adds no second entry.
#[test]
fn the_same_pull_request_is_not_queued_twice() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[merge]\nauto_merge = false\n",
        None,
    );
    let mut reports = r.pm_approved("T-1", 7, "deadbeef");
    reports.extend(r.pm_approved("T-1", 7, "deadbeef"));
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 1);
    assert_eq!(reports[1].result, "merge.train.queued");
    assert_eq!(reports[1].detail["position"], 1);
    // One entry, not two.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
}

/// With the default `[merge]` (`auto_merge` on, `method` rebase), two
/// `pm.approved` events merge serially in queue order: each report is
/// `pr.merged` with `ticket`, `number` and `commit`, and the forge merges 7
/// before 8.
#[test]
fn two_queued_prs_merge_serially_in_order() {
    let r = rig();
    let mut reports = r.pm_approved("T-1", 7, "deadbeef");
    reports.extend(r.pm_approved("T-2", 8, "cafebabe"));

    // Both approved pull requests merged, serially, in queue order.
    assert_eq!(reports.len(), 2, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(reports[1].result, "pr.merged");
    let d = &reports[1].detail;
    assert_eq!(d["ticket"], "T-2");
    assert_eq!(d["number"], 8);
    assert_eq!(d["commit"], "cafebabe");

    // The forge merged them one at a time, in queue order: 7 before 8, by
    // rebase (the default `[merge]`).
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(
        merges,
        vec![
            "pr merge 7 --repo o/n --rebase",
            "pr merge 8 --repo o/n --rebase"
        ]
    );
}

/// A forge refusal (401/403) on the merge is `merge.train.failed` with
/// `refused: true`, the pull request stays in the queue unmerged, the merge
/// is not retried with another credential, and the token is out of the
/// reason and of every file under the state root.
#[test]
fn a_refused_merge_announces_merge_train_failed_as_refused_and_is_not_retried() {
    let gh = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'pr merge') echo 'HTTP 403: Resource not accessible by personal access token (tok-403)' >&2; exit 1 ;;
esac
"#;
    let r = rig_with(gh, "[merge]\ntoken = \"forge_token\"\n", Some("tok-403"));
    let reports = r.pm_approved("T-1", 7, "deadbeef");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["refused"], true);
    let reason = d["reason"].as_str().unwrap_or("");
    assert!(reason.contains("403"), "{reason}");
    assert!(!reason.contains("tok-403"), "{reason}");
    // The merge was refused; it was not retried with another credential.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(
        merges,
        vec!["pr merge 7 --repo o/n --rebase"],
        "{}",
        r.gh_log()
    );
    // The pull request stays in the queue, unmerged.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    // The token is out of the reason and of every file under the state root.
    r.assert_token_not_in_state();
}
