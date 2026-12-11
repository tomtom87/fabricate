#![cfg(unix)]
//! Flow scenario F20: a `forge.issue.opened` delivery starts the issue
//! source — a lane with `stage = "issue-source"` turns the delivery into
//! what `fabricated issue <n>` does: the issue file, `ticket.opened`, and
//! the `issue.fetched` the planner lane picks up.
//!
//! This drives the real `fabricated webhook` process end to end, the way a
//! reverse proxy in front of it would (a signed POST), with a fake `gh`, a
//! scripted planner and a real checkout. Other `forge.issue.*` kinds are not
//! routed to the source, so they fetch nothing. No timers, no polling.

mod common;

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use fabricate_core::hmac::hmac_sha256;

use common::*;

const SECRET_ENV: &str = "F20_WEBHOOK_SECRET";
const SECRET: &str = "s3cr3t";

/// The fake GitHub: logs every call, answers `issue view` with one issue.
const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'issue view') echo '{"number":1,"title":"Add two numbers","body":"`add 2 3` prints 5.","labels":[{"name":"demo"}]}' ;;
esac
"#;

/// A forge that says no to everything.
const GH_REFUSE: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
echo 'HTTP 404: Not Found' >&2
exit 1
"#;

/// A planner that always prints a clean spec.
const GOOD_PLANNER: &str = r#"
cat <<'SPEC'
# add-two-numbers: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: the `add` command, owned by this spec
Depends: none
Files:
- src/main.rs (new)
- tests/add.rs (new)

## Tests
Acceptance: tests/add.rs::add_two
New: tests/add.rs::add_two
Update: none
SPEC
"#;

struct Rig {
    dir: tempfile::TempDir,
    _tools: tempfile::TempDir,
    cfg: PathBuf,
    gh_log: PathBuf,
}

/// A factory over a real git checkout, with a fake `gh`, a scripted planner,
/// a webhook listener, and the issue-source -> planner -> specs lanes.
fn rig(gh: &str, planner: &str) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    // A real checkout beside the config: the ticket worktrees come from it.
    init_repo(dir.path());
    let tools = tempfile::tempdir().unwrap();
    let gh = script(tools.path(), "gh", gh);
    let gh_log = tools.path().join("gh.log");
    let planner = script(tools.path(), "planner", planner);
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f20"
state_root = "root"

[repo]
forge = "github"
owner = "demo"
name = "demo"
checkout = "checkout"

[worktrees]
root = "wt"

[webhook]
listen = "127.0.0.1:0"
secret = "webhook_secret"

[secrets.webhook_secret]
env = "{secret_env}"

[tools]
gh = "{gh}"

[planner]
command = ["{planner}"]

[[lanes]]
name = "issue-source"
slots = 1
stage = "issue-source"

[[lanes]]
name = "planner"
slots = 1
stage = "planner"

[[lanes]]
name = "specs"
slots = 1
stage = "spec-lint"

[[routes]]
kind = "forge.issue.opened"
lane = "issue-source"

[[routes]]
kind = "issue.fetched"
lane = "planner"

[[routes]]
kind = "spec.saved"
lane = "specs"
"#,
            secret_env = SECRET_ENV,
            gh = gh.display(),
            planner = planner.display(),
        ),
    )
    .unwrap();
    // `script()` ran the fake once to be sure it executes.
    let _ = std::fs::remove_file(&gh_log);
    Rig {
        dir,
        _tools: tools,
        cfg,
        gh_log,
    }
}

impl Rig {
    /// The stage results a `work <lane> --drain` printed, as JSON lines.
    fn work(&self, lane: &str) -> Vec<serde_json::Value> {
        run(&self.cfg, &["work", lane, "--drain"])
            .lines()
            .map(json)
            .collect()
    }
    /// The one line whose `result` is `kind`.
    fn result(&self, lines: &[serde_json::Value], kind: &str) -> serde_json::Value {
        lines
            .iter()
            .find(|l| l["result"] == kind)
            .cloned()
            .unwrap_or_else(|| panic!("no `{kind}` among {lines:?}"))
    }
    /// How many times the fake `gh` answered `issue view`.
    fn gh_issue_view_count(&self) -> usize {
        std::fs::read_to_string(&self.gh_log)
            .unwrap_or_default()
            .lines()
            .filter(|l| l.starts_with("issue view"))
            .count()
    }
}

/// Start `fabricated webhook` with the secret in `SECRET_ENV` and read its
/// first stdout line: the listening address. The child is killed on drop.
fn start_webhook(cfg: &Path) -> (common::Daemon, SocketAddr) {
    let mut child = Command::new(common::BIN)
        .arg("--config")
        .arg(cfg)
        .arg("webhook")
        .env(SECRET_ENV, SECRET)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("spawn fabricated webhook");
    let stdout = child.stdout.take().unwrap();
    let daemon = common::Daemon(child);
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let line = BufReader::new(stdout).lines().next();
        let _ = tx.send(line);
    });
    let first = rx
        .recv_timeout(Duration::from_secs(20))
        .expect("the webhook went quiet")
        .expect("the webhook closed stdout before saying it is listening")
        .expect("reading the webhook's first line failed");
    let v = common::json(&first);
    assert_eq!(v["status"], "listening");
    let addr: SocketAddr = v["addr"].as_str().unwrap().parse().unwrap();
    (daemon, addr)
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

/// `X-Hub-Signature-256` for `body` under `secret`.
fn sign(secret: &str, body: &[u8]) -> String {
    format!("sha256={}", hex(&hmac_sha256(secret.as_bytes(), body)))
}

/// An `issues` delivery body for issue 1 in `repo`, with `action`.
fn issue_body(repo: &str, action: &str) -> Vec<u8> {
    serde_json::json!({
        "action": action,
        "issue": {
            "number": 1,
            "title": "Add two numbers",
            "labels": [{"name": "demo"}],
            "html_url": "https://github.com/demo/demo/issues/1"
        },
        "repository": {"full_name": repo},
        "sender": {"login": "demo"}
    })
    .to_string()
    .into_bytes()
}

/// POST one signed delivery on a raw TcpStream; `delivery` is the
/// `X-GitHub-Delivery` header, absent when `None`; returns the whole
/// response.
fn post(
    addr: SocketAddr,
    event: &str,
    body: &[u8],
    signature: &str,
    delivery: Option<&str>,
) -> String {
    let delivery_header = match delivery {
        Some(id) => format!("X-GitHub-Delivery: {id}\r\n"),
        None => String::new(),
    };
    let mut stream = TcpStream::connect(addr).unwrap();
    let request = format!(
        "POST /webhook HTTP/1.1\r\nHost: localhost\r\nX-GitHub-Event: {event}\r\n{delivery_header}X-Hub-Signature-256: {signature}\r\nContent-Length: {}\r\n\r\n",
        body.len()
    ) + std::str::from_utf8(body).unwrap();
    stream.write_all(request.as_bytes()).unwrap();
    stream.shutdown(Shutdown::Write).unwrap();
    let mut out = String::new();
    stream.read_to_string(&mut out).unwrap();
    out
}

fn status_of(response: &str) -> u16 {
    response
        .split_whitespace()
        .nth(1)
        .expect("a status in the response line")
        .parse()
        .unwrap()
}

/// Every inbox event file, in `events/` and `processed/`, as parsed JSON.
fn inbox_events(dir: &Path) -> Vec<serde_json::Value> {
    let mut out = Vec::new();
    for sub in ["events", "processed"] {
        let rd = match std::fs::read_dir(dir.join("root/inbox").join(sub)) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        for e in rd.filter_map(|e| e.ok()) {
            let p = e.path();
            if p.extension().is_some_and(|x| x == "json") {
                out.push(json(&std::fs::read_to_string(p).unwrap()));
            }
        }
    }
    out
}

/// The first inbox event (pending or handled) of `kind`, if any.
fn find_event(dir: &Path, kind: &str) -> Option<serde_json::Value> {
    inbox_events(dir).into_iter().find(|e| e["kind"] == kind)
}

/// How many inbox events (pending or handled) of `kind` have
/// `payload[key] == value`.
fn count_events(dir: &Path, kind: &str, key: &str, value: &serde_json::Value) -> usize {
    inbox_events(dir)
        .iter()
        .filter(|e| e["kind"] == kind && e["payload"][key] == *value)
        .count()
}

/// The issue file a half-done fetch left behind: what `fetch_issue_file`
/// writes for issue 1, by hand, with no event in the inbox.
fn write_issue_file(r: &Rig) {
    let issues = r.dir.path().join("root/issues");
    std::fs::create_dir_all(&issues).unwrap();
    std::fs::write(
        issues.join("1.md"),
        "# Add two numbers\n\nIssue: 1\nTicket: GH-1\nLabels: demo\n\n`add 2 3` prints 5.\n",
    )
    .unwrap();
}

#[test]
fn f20_a_signed_issue_opened_delivery_starts_the_planner() {
    let r = rig(GH, GOOD_PLANNER);
    let (_daemon, addr) = start_webhook(&r.cfg);

    // A signed `issues`/`opened` delivery for issue 1 in demo/demo.
    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    // Route the delivery to the issue-source lane and dispatch the order.
    run(&r.cfg, &["drain"]);

    // The issue source fetches the issue, opens the ticket, announces
    // issue.fetched.
    let source = r.work("issue-source");
    let fetched = r.result(&source, "issue.fetched");
    assert_eq!(fetched["detail"]["ticket"], "GH-1");
    assert_eq!(fetched["detail"]["issue"], 1);

    // The issue file is in the state root.
    let file = r.dir.path().join("root/issues/1.md");
    assert!(file.is_file(), "{}", file.display());

    // ticket.opened creates the worktree; issue.fetched routes to the
    // planner lane.
    run(&r.cfg, &["drain"]);
    let wt = r.dir.path().join("wt/GH-1");
    assert!(wt.is_dir(), "{}", wt.display());

    // The planner plans the issue into a spec and announces spec.saved.
    let planner = r.work("planner");
    let saved = r.result(&planner, "spec.saved");
    assert_eq!(saved["detail"]["ticket"], "GH-1");

    // The inbox shows issue.fetched and ticket.opened for GH-1.
    let fetched_ev = find_event(r.dir.path(), "issue.fetched").expect("issue.fetched in the inbox");
    assert_eq!(fetched_ev["payload"]["ticket"], "GH-1");
    let opened_ev = find_event(r.dir.path(), "ticket.opened").expect("ticket.opened in the inbox");
    assert_eq!(opened_ev["payload"]["ticket"], "GH-1");

    // Route spec.saved to the specs lane.
    run(&r.cfg, &["drain"]);
}

#[test]
fn f20_an_opened_delivery_for_another_repo_fetches_nothing() {
    let r = rig(GH, GOOD_PLANNER);
    let (_daemon, addr) = start_webhook(&r.cfg);

    // A signed `issues`/`opened` delivery, but for another repo.
    let body = issue_body("other/thing", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    let skipped = r.result(&source, "issue.skipped");
    assert_eq!(skipped["detail"]["reason"], "other-repo");
    assert_eq!(skipped["detail"]["repo"], "other/thing");
    assert_eq!(skipped["detail"]["number"], 1);

    // Nothing was fetched: no issues dir, no forge call.
    assert!(!r.dir.path().join("root/issues").exists());
    assert_eq!(r.gh_issue_view_count(), 0);
}

#[test]
fn f20_an_already_fetched_issue_is_not_fetched_twice() {
    let r = rig(GH, GOOD_PLANNER);

    // A manual `fabricated issue 1` gets there first.
    let v = json(&run(&r.cfg, &["issue", "1"]));
    assert_eq!(v["kind"], "issue.fetched");
    assert_eq!(r.gh_issue_view_count(), 1);

    let (_daemon, addr) = start_webhook(&r.cfg);
    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    let skipped = r.result(&source, "issue.skipped");
    assert_eq!(skipped["detail"]["reason"], "already-fetched");
    assert_eq!(skipped["detail"]["number"], 1);

    // Still one `issue view` in the gh log: the manual fetch, not a second.
    assert_eq!(r.gh_issue_view_count(), 1);
}

#[test]
fn f20_a_delivery_completes_a_fetch_that_crashed_before_ticket_opened() {
    let r = rig(GH, GOOD_PLANNER);

    // A crash left the fetch half done: the issue file is there, but no
    // event ever reached the inbox.
    write_issue_file(&r);

    let (_daemon, addr) = start_webhook(&r.cfg);
    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    // The run completes the half-done fetch: the missing announce only.
    let fetched = r.result(&source, "issue.fetched");
    assert_eq!(fetched["detail"]["ticket"], "GH-1");
    assert_eq!(fetched["detail"]["issue"], 1);
    assert_eq!(fetched["detail"]["title"], "Add two numbers");

    // ticket.opened for GH-1 is in the inbox exactly once.
    assert_eq!(
        count_events(
            r.dir.path(),
            "ticket.opened",
            "ticket",
            &serde_json::json!("GH-1")
        ),
        1
    );

    // No forge call: the completion read the file, not the forge.
    assert_eq!(r.gh_issue_view_count(), 0);

    // The ticket.opened the run emitted gets its worktree on the next drain.
    run(&r.cfg, &["drain"]);
    let wt = r.dir.path().join("wt/GH-1");
    assert!(wt.is_dir(), "{}", wt.display());
}

#[test]
fn f20_a_delivery_after_ticket_opened_but_before_issue_fetched_still_announces_it() {
    let r = rig(GH, GOOD_PLANNER);

    // A crash left the fetch half done after the ticket was opened: the
    // issue file and ticket.opened are there, but no issue.fetched.
    write_issue_file(&r);
    run(&r.cfg, &["open", "GH-1"]);

    let (_daemon, addr) = start_webhook(&r.cfg);
    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    let fetched = r.result(&source, "issue.fetched");
    assert_eq!(fetched["detail"]["ticket"], "GH-1");
    assert_eq!(fetched["detail"]["issue"], 1);
    assert_eq!(fetched["detail"]["title"], "Add two numbers");

    // The run emitted no second ticket.opened: still exactly one.
    assert_eq!(
        count_events(
            r.dir.path(),
            "ticket.opened",
            "ticket",
            &serde_json::json!("GH-1")
        ),
        1
    );

    // No forge call: the completion read the file, not the forge.
    assert_eq!(r.gh_issue_view_count(), 0);
}

#[test]
fn f20_a_second_delivery_after_completion_is_skipped() {
    let r = rig(GH, GOOD_PLANNER);
    let (_daemon, addr) = start_webhook(&r.cfg);

    // A plain delivery run to completion.
    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    let fetched = r.result(&source, "issue.fetched");
    assert_eq!(fetched["detail"]["ticket"], "GH-1");

    // A second delivery for the same issue: the fetch is complete, so it
    // is a skip — no second fetch.
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("22222222-3333-4444-5555-666666666666"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    let skipped = r.result(&source, "issue.skipped");
    assert_eq!(skipped["detail"]["reason"], "already-fetched");
    assert_eq!(skipped["detail"]["number"], 1);

    // One `issue view` in the gh log: the first fetch, not a second.
    assert_eq!(r.gh_issue_view_count(), 1);
}

#[test]
fn f20_a_forge_refusal_emits_no_issue_fetched() {
    let r = rig(GH_REFUSE, GOOD_PLANNER);
    let (_daemon, addr) = start_webhook(&r.cfg);

    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    run(&r.cfg, &["drain"]);
    let source = r.work("issue-source");
    // The job is reported failed, with the forge's message.
    let err = r.result(&source, "error");
    let reason = err["detail"]["reason"].as_str().unwrap_or("");
    assert!(reason.contains("404"), "reason: {reason}");

    // No issue.fetched, no file.
    assert!(find_event(r.dir.path(), "issue.fetched").is_none());
    assert!(!r.dir.path().join("root/issues/1.md").exists());
}

#[test]
fn f20_reopened_and_labeled_deliveries_are_not_routed_to_the_source() {
    let r = rig(GH, GOOD_PLANNER);
    let (_daemon, addr) = start_webhook(&r.cfg);

    // `issues`/`reopened` and `issues`/`labeled`: neither is
    // `forge.issue.opened`, so neither is routed to the issue source.
    for (i, action) in ["reopened", "labeled"].into_iter().enumerate() {
        let body = issue_body("demo/demo", action);
        let response = post(
            addr,
            "issues",
            &body,
            &sign(SECRET, &body),
            Some(&format!("11111111-2222-3333-4444-55555555555{i}")),
        );
        assert_eq!(status_of(&response), 202);
    }

    run(&r.cfg, &["drain"]);

    // No work order for the issue source: the kinds are not routed to it.
    let source = r.work("issue-source");
    assert!(
        source.is_empty(),
        "no work order for the issue source: {source:?}"
    );

    // No issue.fetched, no forge call.
    assert!(find_event(r.dir.path(), "issue.fetched").is_none());
    assert_eq!(r.gh_issue_view_count(), 0);
}

#[test]
fn f20_a_running_daemon_carries_a_delivery_to_spec_saved() {
    let r = rig(GH, GOOD_PLANNER);
    let d = Running::start(&r.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let mut workers = Vec::new();
    for lane in ["issue-source", "planner"] {
        let w = Running::start_with(&r.cfg, &["work", lane]);
        w.next_where(&|l| l["status"] == "working");
        workers.push(w);
    }
    let (_wh, addr) = start_webhook(&r.cfg);

    // A signed `issues`/`opened` delivery for issue 1 in demo/demo. From
    // here on nothing is driven by hand: the daemon and the two live
    // workers react to filesystem events only.
    let body = issue_body("demo/demo", "opened");
    let response = post(
        addr,
        "issues",
        &body,
        &sign(SECRET, &body),
        Some("11111111-2222-3333-4444-555555555555"),
    );
    assert_eq!(status_of(&response), 202);

    // The issue source fetches the issue and opens the ticket.
    let fetched = workers[0].next_where(&|l| l["outcome"] == "stage");
    assert_eq!(fetched["result"], "issue.fetched");
    assert_eq!(fetched["detail"]["ticket"], "GH-1");

    // The planner plans it into a spec.
    let saved = workers[1].next_where(&|l| l["outcome"] == "stage");
    assert_eq!(saved["result"], "spec.saved");
    assert_eq!(saved["detail"]["ticket"], "GH-1");

    // The daemon carried spec.saved to the specs lane.
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "specs");

    // The ticket's worktree exists, the issue file is in the state root,
    // and the forge was called exactly once.
    let wt = r.dir.path().join("wt/GH-1");
    assert!(wt.is_dir(), "{}", wt.display());
    let file = r.dir.path().join("root/issues/1.md");
    assert!(file.is_file(), "{}", file.display());
    assert_eq!(r.gh_issue_view_count(), 1);
}
