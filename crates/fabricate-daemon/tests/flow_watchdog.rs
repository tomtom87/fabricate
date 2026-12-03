#![cfg(unix)]
//! Flow scenario F14: the outside watchdog (docs/watchdog.md). A worker that
//! dies mid-order (here: killed by its own coder) leaves the order active;
//! `fabricated watchdog`, run from outside, reports it (`watchdog.stuck`,
//! `state/watchdog/report.json`) and, with `--requeue`, puts it back for a
//! new worker. A worker that is only slow is reported when it passes the
//! threshold, never requeued and never killed. Real processes, real git.
//! See docs/flow/F14-watchdog.md.

mod common;

use std::path::PathBuf;

use common::*;
use serde_json::Value;

const SPEC: &str = "\
# add: Add two numbers
Behaviour: `add 2 3` prints 5.
Wiring: none
Depends: none
Files:
- src/add.sh
- tests/add.sh

## Tests
Acceptance: tests/add.sh::adds
New: tests/add.sh::adds
Update: none
";

const PLAN: &str = "\
# Plan: add
Spec: specs/add.md
Ticket: T-14
Author: planner

## Steps
1. Write tests/add.sh: source src/add.sh and check `add 2 3` is 5; it fails first.
2. Fix add in src/add.sh; the test passes.
";

const CODER: &str = r#"
cat >/dev/null
here="$(dirname "$0")"
if [ "$FABRICATE_PHASE" = test ]; then
  if [ -e "$here/die-once" ]; then
    rm "$here/die-once"
    kill -9 $PPID
    exit 1
  fi
  if [ -e "$here/hold" ]; then
    cat "$here/hold" >/dev/null
  fi
  printf '. ./src/add.sh\n[ "$(add 2 3)" = 5 ]\n' > tests/add.sh
else
  echo 'add() { echo $(($1 + $2)); }' > src/add.sh
fi
"#;

const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'pr list') echo '[]' ;;
  'pr create') echo 'https://github.example/o/n/pull/11' ;;
esac
"#;

struct F14 {
    dir: tempfile::TempDir,
    cfg: PathBuf,
}

fn rig() -> F14 {
    let dir = tempfile::tempdir().unwrap();
    let co = init_repo(dir.path());
    for d in ["specs", "plans", "src", "tests"] {
        std::fs::create_dir_all(co.join(d)).unwrap();
    }
    std::fs::write(co.join("src/add.sh"), "add() { echo 0; }\n").unwrap();
    std::fs::write(co.join("tests/add.sh"), "").unwrap();
    git(&co, &["add", "."]);
    git(&co, &["commit", "-q", "-m", "code"]);
    git(
        dir.path(),
        &["init", "--bare", "-q", "-b", "main", "remote.git"],
    );
    git(
        &co,
        &[
            "remote",
            "add",
            "origin",
            dir.path().join("remote.git").to_str().unwrap(),
        ],
    );
    git(&co, &["push", "-q", "origin", "main"]);
    std::fs::write(co.join("specs/add.md"), SPEC).unwrap();
    std::fs::write(co.join("plans/add.md"), PLAN).unwrap();
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    script(&tools, "coder", CODER);
    script(&tools, "gh", GH);
    let _ = std::fs::remove_file(tools.join("gh.log"));
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f14"
state_root = "root"

[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "checkout"

[worktrees]
root = "wt"
backend = "plain"

[tools]
gh = "{tools}/gh"

[readiness]
require_ready = false

[coder]
command = ["tools/coder"]
test = ["sh", "{{file}}", "{{test}}"]
max_attempts = 3

[merge]
remote = "origin"
base = "main"
author_name = "Fabricate Bot"
author_email = "bot@example.com"

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "watchdog.stuck"
lane = "operator"

[[routes]]
kind = "code.done"
lane = "operator"
"#,
            tools = tools.display(),
        ),
    )
    .unwrap();
    let f = F14 { dir, cfg };
    f.run(&["open", "T-14"]);
    f
}

impl F14 {
    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }
    fn run(&self, args: &[&str]) -> String {
        run(&self.cfg, args)
    }
    fn state(&self) -> Value {
        json(&self.run(&["state"]))
    }
    fn approve(&self) {
        self.run(&[
            "emit",
            "plan.approved",
            "--payload",
            r#"{"plan": "plans/add.md", "spec": "specs/add.md"}"#,
        ]);
        self.run(&["drain"]);
    }
    fn active(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("root/state/work/coder/active"))
            .map(|rd| {
                rd.filter_map(Result::ok)
                    .filter(|e| e.path().extension().is_some_and(|x| x == "json"))
                    .count()
            })
            .unwrap_or(0)
    }
    fn pending(&self) -> usize {
        std::fs::read_dir(self.dir.path().join("root/state/work/coder/pending"))
            .map(|rd| rd.filter_map(Result::ok).count())
            .unwrap_or(0)
    }
    fn lines(&self, args: &[&str]) -> (bool, Vec<Value>) {
        let o = run_raw(&self.cfg, args);
        let out = String::from_utf8_lossy(&o.stdout);
        (o.status.success(), out.lines().map(json).collect())
    }
    fn watchdog_events(&self) -> usize {
        // Announced events are in the inbox until the daemon drains them,
        // and in processed/ after.
        ["events", "processed"]
            .iter()
            .map(|d| {
                std::fs::read_dir(self.dir.path().join("root/inbox").join(d))
                    .map(|rd| {
                        rd.filter_map(Result::ok)
                            .filter(|e| {
                                std::fs::read_to_string(e.path())
                                    .is_ok_and(|t| t.contains("\"watchdog.stuck\""))
                            })
                            .count()
                    })
                    .unwrap_or(0)
            })
            .sum()
    }
}

fn pid_alive(pid: u64) -> bool {
    std::path::Path::new(&format!("/proc/{pid}")).exists()
        || std::process::Command::new("kill")
            .args(["-0", &pid.to_string()])
            .status()
            .is_ok_and(|s| s.success())
}

#[test]
fn f14_a_worker_that_dies_mid_order_is_found_and_its_order_requeued() {
    let f = rig();
    std::fs::write(f.tools().join("die-once"), "").unwrap();
    f.approve();
    // The coder kills its own worker: the order is left active.
    let o = run_raw(&f.cfg, &["work", "coder", "--drain"]);
    assert!(!o.status.success(), "the worker was killed");
    assert_eq!((f.active(), f.pending()), (1, 0));

    // Report only, by default: the order stays where it is.
    let (ok, l) = f.lines(&["watchdog"]);
    assert!(
        !ok,
        "a stuck order makes the check fail, for the health check to see"
    );
    let stuck = &l[0];
    assert_eq!(stuck["lane"], "coder");
    assert_eq!(stuck["kind"], "plan.approved");
    assert_eq!(stuck["plan"], "plans/add.md");
    assert_eq!(stuck["reasons"][0], "worker-dead");
    assert_eq!(stuck["worker"]["state"], "gone");
    assert_eq!(stuck["requeued"], false);
    assert_eq!(l.last().unwrap()["watchdog"], "stuck");
    assert_eq!(l.last().unwrap()["announced"], true);
    assert_eq!((f.active(), f.pending()), (1, 0));
    let rep = json(
        &std::fs::read_to_string(f.dir.path().join("root/state/watchdog/report.json")).unwrap(),
    );
    assert_eq!(rep["schema"], "fabricate.watchdog.v1");
    assert_eq!(rep["stuck"][0]["event_id"], stuck["event_id"]);
    // `state` shows it, and so does the lane: the job is still running.
    assert_eq!(f.state()["watchdog"]["stuck"][0]["lane"], "coder");

    // The same problem is announced once.
    let (_, l) = f.lines(&["watchdog"]);
    assert_eq!(l.last().unwrap()["announced"], false);
    assert_eq!(f.watchdog_events(), 1);
    // The daemon routes the announcement like any event.
    let drained = f.run(&["drain"]);
    assert!(
        drained
            .lines()
            .map(json)
            .any(|l| l["outcome"] == "routed" && l["lane"] == "operator"),
        "{drained}"
    );

    // Requeue: the order goes back, a new worker does it.
    let (ok, l) = f.lines(&["watchdog", "--requeue"]);
    assert!(ok, "everything stuck was dealt with: {l:?}");
    assert_eq!(l[0]["requeued"], true);
    assert_eq!((f.active(), f.pending()), (0, 1));
    let out = f.run(&["work", "coder", "--drain"]);
    assert!(
        out.lines().map(json).any(|l| l["result"] == "code.done"),
        "{out}"
    );
    f.run(&["drain"]);
    // The slot is free and nothing is stuck.
    let (ok, l) = f.lines(&["watchdog"]);
    assert!(ok && l.last().unwrap()["watchdog"] == "ok", "{l:?}");
    let s = f.state();
    let coder = s["lanes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|l| l["lane"] == "coder")
        .unwrap();
    assert!(coder["running"].as_array().unwrap().is_empty(), "{coder}");
}

#[test]
fn f14_a_slow_worker_is_reported_but_never_requeued_or_killed() {
    let f = rig();
    let hold = f.tools().join("hold");
    let made = std::process::Command::new("mkfifo")
        .arg(&hold)
        .status()
        .unwrap();
    assert!(made.success());
    let w = Running::start_with(&f.cfg, &["work", "coder"]);
    w.next_where(&|l| l["status"] == "working");
    f.approve();
    // The coder is now blocked reading the fifo. Wait until the order is
    // active (a harness wait on an event-free fact: the order file moved).
    let t0 = std::time::Instant::now();
    while f.active() == 0 {
        assert!(t0.elapsed().as_secs() < 20, "the order was never taken");
        std::thread::yield_now();
    }
    // A moment past a one second threshold (harness only).
    std::thread::sleep(std::time::Duration::from_millis(2200));
    let (ok, l) = f.lines(&["watchdog", "--max-age", "1", "--requeue"]);
    assert!(!ok);
    let s = &l[0];
    assert_eq!(s["reasons"], serde_json::json!(["too-long"]));
    assert_eq!(s["worker"]["state"], "alive");
    assert_eq!(s["requeued"], false, "a slow worker is never requeued");
    let pid = s["worker"]["pid"].as_u64().unwrap();
    assert!(pid_alive(pid), "and never killed");
    assert_eq!(f.active(), 1);
    // Let it finish: the slow worker was fine all along.
    std::fs::write(&hold, "go\n").unwrap();
    assert_eq!(
        w.next_where(&|l| l["outcome"] == "stage")["result"],
        "code.done"
    );
    let (ok, l) = f.lines(&["watchdog", "--max-age", "1"]);
    assert!(ok && l.last().unwrap()["watchdog"] == "ok", "{l:?}");
}

#[test]
fn f14_a_healthy_factory_is_a_clean_check_and_the_threshold_is_configurable() {
    let f = rig();
    let (ok, l) = f.lines(&["watchdog"]);
    assert!(ok);
    assert_eq!(l.last().unwrap()["watchdog"], "ok");
    assert_eq!(l.last().unwrap()["stuck"], 0);
    let o = run_raw(&f.cfg, &["watchdog", "--max-age", "soon"]);
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("--max-age"));
    assert_eq!(f.watchdog_events(), 0);
}

#[test]
fn f14_orders_waiting_with_no_worker_running_are_reported_and_a_worker_clears_it() {
    let f = rig();
    f.approve();
    assert_eq!((f.active(), f.pending()), (0, 1));
    // Just queued: nobody has had time to start a worker.
    let (ok, l) = f.lines(&["watchdog", "--pending-grace", "1"]);
    assert!(ok && l.last().unwrap()["unserved"] == 0, "{l:?}");
    // A moment past the one second grace (harness only).
    std::thread::sleep(std::time::Duration::from_millis(2200));
    let (ok, l) = f.lines(&["watchdog", "--pending-grace", "1"]);
    assert!(!ok, "an unattended lane fails the check");
    let u = &l[0]["unserved"];
    assert_eq!(
        (u["lane"].as_str(), u["pending"].as_u64()),
        (Some("coder"), Some(1))
    );
    assert_eq!(u["kinds"][0], "plan.approved");
    assert_eq!(u["workers_running"], 0);
    assert_eq!(l.last().unwrap()["watchdog"], "stuck");
    assert_eq!(l.last().unwrap()["announced"], true);
    assert_eq!(f.state()["watchdog"]["unserved"][0]["lane"], "coder");
    // Report only: the order is untouched, and nothing was started.
    assert_eq!((f.active(), f.pending()), (0, 1));
    // Not announced twice.
    let (_, l) = f.lines(&["watchdog", "--pending-grace", "1"]);
    assert_eq!(l.last().unwrap()["announced"], false);
    assert_eq!(f.watchdog_events(), 1);
    // The grace can be turned off.
    let (ok, _) = f.lines(&["watchdog", "--pending-grace", "0"]);
    assert!(ok);

    // A worker takes the order, and leaves no record behind when it stops.
    let out = f.run(&["work", "coder", "--drain"]);
    assert!(
        out.lines().map(json).any(|l| l["result"] == "code.done"),
        "{out}"
    );
    let workers = f.dir.path().join("root/state/work/coder/workers");
    assert_eq!(std::fs::read_dir(&workers).unwrap().count(), 0);
    let (ok, l) = f.lines(&["watchdog", "--pending-grace", "1"]);
    assert!(ok && l.last().unwrap()["unserved"] == 0, "{l:?}");
}

#[test]
fn f14_a_running_worker_is_on_record_and_serves_its_lane() {
    let f = rig();
    let w = Running::start_with(&f.cfg, &["work", "coder"]);
    w.next_where(&|l| l["status"] == "working");
    let workers = f.dir.path().join("root/state/work/coder/workers");
    let files: Vec<_> = std::fs::read_dir(&workers)
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert_eq!(files.len(), 1);
    let rec = json(&std::fs::read_to_string(files[0].path()).unwrap());
    assert_eq!(rec["pid"].as_u64().unwrap(), u64::from(w.pid()));
    assert!(rec["start"].is_string());
    f.approve();
    // Whatever it has waited, a lane with a worker running is served.
    let (ok, l) = f.lines(&["watchdog", "--pending-grace", "1"]);
    assert!(ok, "{l:?}");
}
