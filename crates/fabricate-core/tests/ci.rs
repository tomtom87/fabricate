#![cfg(unix)]
//! The `ci` stage: a lane reads a pull request head's CI status through the
//! forge and announces exactly one `ci.*` event. A fake `gh` stands in for
//! GitHub, so no real forge is ever contacted.

mod common;
use common::script;

use fabricate_core::config::Config;
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::worker;
use serde_json::json;

/// The `gh` dispatch for a pull request head with one failing commit status
/// and one failing check run (the same shapes the forge tests fold).
const FAILING: &str = r#"
case "$1 $2" in
  'api repos/o/n/commits/deadbeef/statuses') echo '[{"state":"failure","context":"ci/build","target_url":"https://ci.example.com/build/7"},{"state":"success","context":"ci/lint","target_url":"https://ci.example.com/lint/7"}]' ;;
  'api repos/o/n/commits/deadbeef/check-runs') echo '{"total_count":2,"check_runs":[{"name":"CI / test","status":"completed","conclusion":"failure","html_url":"https://github.com/o/n/runs/7"},{"name":"CI / lint","status":"completed","conclusion":"success","html_url":"https://github.com/o/n/runs/8"}]}' ;;
esac
"#;

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
}

/// A fake `gh` (logging its args to `gh.log`, then running `dispatch`), a
/// config with a `ci` lane (`stage = "ci"`), routes for `pr.opened`,
/// `pr.updated` and `ci.requested`, and `[ci] enabled` when `ci_enabled`.
/// The `[repo]` names the forge but has no checkout: the stage reads no repo
/// of the factory's.
fn rig(dispatch: &str, ci_enabled: bool) -> Rig {
    let ci = if ci_enabled {
        "[ci]\nenabled = true\n"
    } else {
        ""
    };
    rig_with_ci(dispatch, ci)
}

/// `rig`, but with the `[ci]` section given verbatim (so a test can set
/// `[ci] required`); an empty section leaves the stage disabled, like
/// `rig(_, false)`.
fn rig_with_ci(dispatch: &str, ci: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh_body = format!(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
{dispatch}
"#,
        dispatch = dispatch,
    );
    let gh = script(dir.path(), "gh", &gh_body);
    let toml = format!(
        r#"
[factory]
name = "ci"
state_root = "{root}/state"

[repo]
forge = "github"
owner = "o"
name = "n"

[tools]
gh = "{gh}"

{ci}
[[lanes]]
name = "ci"
slots = 1
stage = "ci"

[[routes]]
kind = "pr.opened"
lane = "ci"
[[routes]]
kind = "pr.updated"
lane = "ci"
[[routes]]
kind = "ci.requested"
lane = "ci"
"#,
        root = dir.path().display(),
        gh = gh.display(),
        ci = ci,
    );
    Rig {
        cfg: Config::from_toml_str(&toml).unwrap(),
        dir,
    }
}

#[test]
fn a_pr_opened_with_failing_checks_announces_ci_failed_with_the_failing_checks() {
    let r = rig(FAILING, true);
    let disp = Dispatcher::open(&r.cfg).unwrap();
    disp.inbox()
        .emit(
            &Event::new(
                "pr.opened",
                "test",
                json!({"ticket": "T-1", "number": 7, "commit": "deadbeef"}),
            )
            .unwrap(),
        )
        .unwrap();
    disp.drain().unwrap();
    let reports = worker::drain(&r.cfg, "ci").unwrap();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(
        d["failing"],
        json!([
            {"name": "ci/build", "url": "https://ci.example.com/build/7"},
            {"name": "CI / test", "url": "https://github.com/o/n/runs/7"},
        ])
    );
    // The inbox's history holds exactly one announced `ci.*` event.
    let inbox = Inbox::attach(&r.cfg.factory.state_root);
    let history = inbox.history().unwrap();
    let ci_events: Vec<_> = history
        .iter()
        .filter(|e| e.kind.starts_with("ci."))
        .collect();
    assert_eq!(ci_events.len(), 1, "{history:?}");
    assert_eq!(ci_events[0].kind, "ci.failed");
    // The gh log holds both `api` calls.
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/statuses"),
        "{log}"
    );
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/check-runs"),
        "{log}"
    );
}

/// A check run still running beside a passing one: the fold is `Pending`.
const RUNNING: &str = r#"
case "$1 $2" in
  'api repos/o/n/commits/deadbeef/statuses') echo '[{"state":"success","context":"ci/lint","target_url":"https://ci.example.com/lint/7"}]' ;;
  'api repos/o/n/commits/deadbeef/check-runs') echo '{"total_count":2,"check_runs":[{"name":"CI / test","status":"in_progress","conclusion":null,"html_url":"https://github.com/o/n/runs/7"},{"name":"CI / lint","status":"completed","conclusion":"success","html_url":"https://github.com/o/n/runs/8"}]}' ;;
esac
"#;

/// Every check green: the fold is `Passed`.
const GREEN: &str = r#"
case "$1 $2" in
  'api repos/o/n/commits/deadbeef/statuses') echo '[{"state":"success","context":"ci/lint","target_url":"https://ci.example.com/lint/7"}]' ;;
  'api repos/o/n/commits/deadbeef/check-runs') echo '{"total_count":1,"check_runs":[{"name":"CI / test","status":"completed","conclusion":"success","html_url":"https://github.com/o/n/runs/7"}]}' ;;
esac
"#;

/// No checks at all: the `None` fold, announced as `ci.pending`.
const NO_CHECKS: &str = r#"
case "$1 $2" in
  'api repos/o/n/commits/deadbeef/statuses') echo '[]' ;;
  'api repos/o/n/commits/deadbeef/check-runs') echo '{"total_count":0,"check_runs":[]}' ;;
esac
"#;

/// A check run whose conclusion is `timed_out`: a failing check.
const TIMED_OUT: &str = r#"
case "$1 $2" in
  'api repos/o/n/commits/deadbeef/statuses') echo '[]' ;;
  'api repos/o/n/commits/deadbeef/check-runs') echo '{"total_count":1,"check_runs":[{"name":"CI / test","status":"completed","conclusion":"timed_out","html_url":"https://github.com/o/n/runs/7"}]}' ;;
esac
"#;

/// A `timed_out` check run beside a failing commit status and a failing
/// check run: the fold is `Failed` with a timed-out run.
const TIMED_OUT_BESIDE_FAILURE: &str = r#"
case "$1 $2" in
  'api repos/o/n/commits/deadbeef/statuses') echo '[{"state":"failure","context":"ci/build","target_url":"https://ci.example.com/build/7"}]' ;;
  'api repos/o/n/commits/deadbeef/check-runs') echo '{"total_count":2,"check_runs":[{"name":"CI / test","status":"completed","conclusion":"timed_out","html_url":"https://github.com/o/n/runs/7"},{"name":"CI / lint","status":"completed","conclusion":"failure","html_url":"https://github.com/o/n/runs/8"}]}' ;;
esac
"#;

/// The forge refuses the read (HTTP 403) and the fake `gh` exits 1.
const REFUSED: &str = r#"
echo 'HTTP 403: Resource not accessible by personal access token' >&2; exit 1
"#;

impl Rig {
    /// Emit the standard `pr.opened` (ticket `T-1`, number `7`, commit
    /// `deadbeef`), let the dispatcher route it to the `ci` lane, and run the
    /// lane's workers. Returns the worker reports.
    fn pr_opened(&self) -> Vec<worker::WorkReport> {
        let disp = Dispatcher::open(&self.cfg).unwrap();
        disp.inbox()
            .emit(
                &Event::new(
                    "pr.opened",
                    "test",
                    json!({"ticket": "T-1", "number": 7, "commit": "deadbeef"}),
                )
                .unwrap(),
            )
            .unwrap();
        disp.drain().unwrap();
        worker::drain(&self.cfg, "ci").unwrap()
    }

    /// The fake `gh`'s argument log.
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default()
    }

    /// The `ci.*` events in the inbox's history.
    fn ci_events(&self) -> Vec<Event> {
        let inbox = Inbox::attach(&self.cfg.factory.state_root);
        inbox
            .history()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind.starts_with("ci."))
            .collect()
    }
}

#[test]
fn a_pr_opened_with_a_running_check_announces_ci_pending() {
    let r = rig(RUNNING, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.pending");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
}

#[test]
fn a_pr_opened_with_all_green_checks_announces_ci_passed() {
    let r = rig(GREEN, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.passed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
}

#[test]
fn a_missing_required_check_announces_ci_pending_with_the_missing_names() {
    // Every check is green, but the required name `CI / docs` has not
    // reported yet: the fold would be `Passed`, yet the stage announces
    // `ci.pending` naming the missing required check in `missing`, so a
    // later `ci.requested` or `pr.updated` re-reads it.
    let ci = "[ci]\nenabled = true\nrequired = [\"CI / test\", \"CI / docs\"]\n";
    let r = rig_with_ci(GREEN, ci);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.pending");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(d["missing"], json!(["CI / docs"]));
    // The inbox's history holds exactly one announced `ci.*` event.
    let ci_events = r.ci_events();
    assert_eq!(ci_events.len(), 1, "{ci_events:?}");
    assert_eq!(ci_events[0].kind, "ci.pending");
}

#[test]
fn a_pr_opened_with_every_required_check_passing_announces_ci_passed() {
    // Every check is green and the only required name is present with
    // outcome `passed`: the stage announces `ci.passed`.
    let ci = "[ci]\nenabled = true\nrequired = [\"CI / test\"]\n";
    let r = rig_with_ci(GREEN, ci);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.passed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    // The inbox's history holds exactly one announced `ci.*` event.
    let ci_events = r.ci_events();
    assert_eq!(ci_events.len(), 1, "{ci_events:?}");
    assert_eq!(ci_events[0].kind, "ci.passed");
}

#[test]
fn a_failing_required_check_announces_ci_failed() {
    // The required check `CI / test` failed: the `Failed` fold keeps its
    // current event, `ci.failed` with the failing checks.
    let ci = "[ci]\nenabled = true\nrequired = [\"CI / test\"]\n";
    let r = rig_with_ci(FAILING, ci);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(
        d["failing"],
        json!([
            {"name": "ci/build", "url": "https://ci.example.com/build/7"},
            {"name": "CI / test", "url": "https://github.com/o/n/runs/7"},
        ])
    );
}

#[test]
fn a_pr_opened_with_an_empty_required_list_announces_ci_passed() {
    // An empty `required` list changes nothing: the `Passed` fold
    // announces `ci.passed` as before.
    let ci = "[ci]\nenabled = true\nrequired = []\n";
    let r = rig_with_ci(GREEN, ci);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.passed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
}

#[test]
fn a_pr_opened_with_no_checks_announces_ci_pending() {
    let r = rig(NO_CHECKS, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.pending");
}

#[test]
fn a_timed_out_conclusion_announces_ci_failed_with_the_check() {
    let r = rig(TIMED_OUT, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.timed_out");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(
        d["timed_out"],
        json!([{"name": "CI / test", "url": "https://github.com/o/n/runs/7"}])
    );
    assert_eq!(d["failing"], json!([]));
}

#[test]
fn a_timed_out_conclusion_announces_ci_timed_out_with_the_check() {
    let r = rig(TIMED_OUT, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.timed_out");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(
        d["timed_out"],
        json!([{"name": "CI / test", "url": "https://github.com/o/n/runs/7"}])
    );
    assert_eq!(d["failing"], json!([]));
    // The inbox's history holds exactly one announced `ci.*` event of kind
    // `ci.timed_out`.
    let ci_events = r.ci_events();
    assert_eq!(ci_events.len(), 1, "{ci_events:?}");
    assert_eq!(ci_events[0].kind, "ci.timed_out");
    // The gh log holds both `api` reads.
    let log = r.gh_log();
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/statuses"),
        "{log}"
    );
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/check-runs"),
        "{log}"
    );
}

#[test]
fn a_timed_out_conclusion_beside_a_failure_announces_ci_timed_out_and_lists_the_other_in_failing() {
    let r = rig(TIMED_OUT_BESIDE_FAILURE, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.timed_out");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    // Only the timed-out run is in `timed_out`; the other failing checks
    // (the failing status and the failing run) are in `failing`.
    assert_eq!(
        d["timed_out"],
        json!([{"name": "CI / test", "url": "https://github.com/o/n/runs/7"}])
    );
    assert_eq!(
        d["failing"],
        json!([
            {"name": "ci/build", "url": "https://ci.example.com/build/7"},
            {"name": "CI / lint", "url": "https://github.com/o/n/runs/8"},
        ])
    );
}

#[test]
fn a_refused_ci_read_announces_ci_failed_as_refused_and_is_not_retried() {
    let r = rig(REFUSED, true);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], "deadbeef");
    assert_eq!(d["refused"], true);
    // The first read was refused; the second was never made.
    let log = r.gh_log();
    let api: Vec<&str> = log.lines().filter(|l| l.starts_with("api ")).collect();
    assert_eq!(
        api,
        vec!["api repos/o/n/commits/deadbeef/statuses"],
        "{log:?}"
    );
}

#[test]
fn a_disabled_ci_stage_calls_no_forge_and_announces_nothing() {
    let r = rig(FAILING, false);
    let reports = r.pr_opened();
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "error");
    let reason = reports[0].detail["reason"].as_str().unwrap_or("");
    assert!(reason.contains("[ci] enabled"), "{reason}");
    // No forge call.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("api ")),
        "{:?}",
        r.gh_log()
    );
    // Nothing announced.
    assert!(r.ci_events().is_empty());
}
