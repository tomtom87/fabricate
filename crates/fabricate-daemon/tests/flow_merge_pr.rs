#![cfg(unix)]
//! Flow scenario F8: the M6 exit. A canary ticket goes issue → spec → plan →
//! grill → code → merge hooks → a pull request opened, announced and routed.
//! Real processes, real git, a local bare remote, a fake `gh` standing in
//! for GitHub, and fake reviewer and coder scripts. No real forge is ever
//! contacted. See docs/flow/F8-merge-pr.md.

mod common;

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use common::*;
use serde_json::{json, Value};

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
Ticket: T-8
Author: planner

## Steps
1. Write tests/add.sh: source src/add.sh and check `add 2 3` is 5; it fails first.
2. Fix add in src/add.sh; the test passes.
";

const TOKEN: &str = "ghp_FAKE_not_a_real_token_8f3a91";

const CODER: &str = r#"
cat >/dev/null
if [ "$FABRICATE_PHASE" = test ]; then
  printf '. ./src/add.sh\n[ "$(add 2 3)" = 5 ]\n' > tests/add.sh
else
  echo 'add() { echo $(($1 + $2)); }' > src/add.sh
fi
"#;

/// The fake GitHub: logs every call, and its mode file says how it behaves.
/// It never prints the token it is given.
const GH: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
[ "$GH_TOKEN" = "$(cat "$here/token")" ] && echo token-ok >> "$here/gh.log"
case "$(cat "$here/gh-mode")" in
  refuse) echo "HTTP 403: Resource not accessible by personal access token" >&2; exit 1 ;;
esac
case "$1 $2" in
  'pr list') echo '[]' ;;
  'pr create') echo 'https://github.example/o/n/pull/42' ;;
esac
"#;

struct F8 {
    dir: tempfile::TempDir,
    cfg: PathBuf,
    transcript: RefCell<String>,
}

fn rig(extra: &str) -> F8 {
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
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    std::fs::write(tools.join("token"), format!("{TOKEN}\n")).unwrap();
    std::fs::write(tools.join("gh-mode"), "ok").unwrap();
    script(&tools, "coder", CODER);
    script(&tools, "reviewer", "cat >/dev/null; [ -z \"$FABRICATE_GRILL_ROUND\" ] && exit 0; echo '{\"pass\": true, \"objections\": []}'");
    script(&tools, "gh", GH);
    // `script()` ran the fakes once to be sure they execute.
    let _ = std::fs::remove_file(tools.join("gh.log"));
    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        format!(
            r#"
[factory]
name = "flow-f8"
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

[grill]
reviewer = ["tools/reviewer"]
reviewer_name = "fresh-reviewer"

[readiness]
require_ready = false

[coder]
command = ["tools/coder"]
test = ["sh", "{{file}}", "{{test}}"]
max_attempts = 2

[hooks]
end_of_task = [["sh", "-c", "if [ \"$FABRICATE_PHASE\" = merge ] && [ -e {tools}/lint-fails-at-merge ]; then echo 'lint: late failure'; exit 1; fi"]]

[merge]
remote = "origin"
base = "main"
token = "forge_token"
author_name = "Fabricate Bot"
author_email = "bot@example.com"

[secrets.forge_token]
file = "{tools}/token"

[[lanes]]
name = "grill"
slots = 1
stage = "grill"

[[lanes]]
name = "coder"
slots = 1
stage = "code"

[[lanes]]
name = "merge"
slots = 1
stage = "merge"

[[lanes]]
name = "planner"
slots = 1

[[lanes]]
name = "review"
slots = 1

[[lanes]]
name = "operator"
slots = 1

[[routes]]
kind = "plan.saved"
lane = "grill"

[[routes]]
kind = "plan.approved"
lane = "coder"

[[routes]]
kind = "code.failed"
lane = "coder"

[[routes]]
kind = "code.rejected"
lane = "coder"

[[routes]]
kind = "code.done"
lane = "merge"

[[routes]]
kind = "code.escalated"
lane = "planner"

[[routes]]
kind = "pr.*"
lane = "review"

[[routes]]
kind = "merge.failed"
lane = "operator"
{extra}
"#,
            tools = tools.display(),
        ),
    )
    .unwrap();
    let f = F8 {
        dir,
        cfg,
        transcript: RefCell::new(String::new()),
    };
    f.write("specs/add.md", SPEC);
    f.write("plans/add.md", PLAN);
    f.run(&["open", "T-8"]);
    f
}

impl F8 {
    fn co(&self) -> PathBuf {
        self.dir.path().join("checkout")
    }
    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }
    fn remote(&self) -> PathBuf {
        self.dir.path().join("remote.git")
    }
    fn write(&self, rel: &str, text: &str) {
        std::fs::write(self.co().join(rel), text).unwrap();
    }
    fn run(&self, args: &[&str]) -> String {
        let out = run(&self.cfg, args);
        self.transcript.borrow_mut().push_str(&out);
        out
    }
    fn state(&self) -> Value {
        json(&self.run(&["state"]))
    }
    fn worktree(&self) -> PathBuf {
        PathBuf::from(self.state()["tickets"][0]["path"].as_str().unwrap())
    }
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.tools().join("gh.log")).unwrap_or_default()
    }
    fn remote_has_branch(&self) -> bool {
        std::process::Command::new("git")
            .arg("-C")
            .arg(self.remote())
            .args(["rev-parse", "--verify", "-q", "refs/heads/fabricate/T-8"])
            .status()
            .unwrap()
            .success()
    }
    /// Emit, then run the dispatcher and the workers (separate processes)
    /// until nothing is left. Returns the stage results.
    fn emit(&self, kind: &str, payload: &str) -> Vec<Value> {
        self.run(&["emit", kind, "--payload", payload]);
        let mut out = Vec::new();
        loop {
            self.run(&["drain"]);
            let mut ran = 0;
            for lane in ["grill", "coder", "merge"] {
                for l in self.run(&["work", lane, "--drain"]).lines().map(json) {
                    ran += 1;
                    out.push(l);
                }
            }
            if ran == 0 {
                return out;
            }
        }
    }
    fn results(out: &[Value]) -> Vec<String> {
        out.iter()
            .map(|l| l["result"].as_str().unwrap().to_owned())
            .collect()
    }
    /// The event kinds waiting in or running on a lane.
    fn lane_kinds(&self, lane: &str) -> Vec<String> {
        let s = self.state();
        let l = s["lanes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|l| l["lane"] == lane)
            .unwrap();
        l["running"]
            .as_array()
            .unwrap()
            .iter()
            .chain(l["queued"].as_array().unwrap())
            .map(|j| j["kind"].as_str().unwrap().to_owned())
            .collect()
    }
    fn assert_no_token_anywhere(&self) {
        assert!(!self.transcript.borrow().contains(TOKEN), "token in output");
        fn walk(d: &Path, hits: &mut Vec<PathBuf>) {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, hits);
                } else if p.file_name().is_some_and(|n| n != "token")
                    && std::fs::read(&p)
                        .map(|b| b.windows(TOKEN.len()).any(|w| w == TOKEN.as_bytes()))
                        .unwrap_or(false)
                {
                    hits.push(p);
                }
            }
        }
        let mut hits = Vec::new();
        walk(self.dir.path(), &mut hits);
        assert!(hits.is_empty(), "token written to {hits:?}");
    }
}

#[test]
fn f8_a_canary_ticket_ends_with_a_pull_request_opened_announced_and_routed() {
    let f = rig("");
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    assert_eq!(
        F8::results(&out),
        vec!["plan.approved", "code.done", "pr.opened"]
    );
    let pr = &out[2]["detail"];
    assert_eq!(pr["url"], "https://github.example/o/n/pull/42");
    assert_eq!(pr["number"], 42);
    assert_eq!(pr["branch"], "fabricate/T-8");
    assert_eq!(pr["committed"], json!(["src/add.sh", "tests/add.sh"]));

    // The branch is on the remote at the committed work, by the bot.
    let wt = f.worktree();
    let head = git(&wt, &["rev-parse", "HEAD"]);
    assert_eq!(pr["commit"], head.as_str());
    assert!(f.remote_has_branch());
    assert_eq!(
        git(&f.remote(), &["rev-parse", "refs/heads/fabricate/T-8"]),
        head
    );
    assert_eq!(
        git(&wt, &["log", "-1", "--format=%an <%ae>"]),
        "Fabricate Bot <bot@example.com>"
    );
    assert_eq!(
        git(&wt, &["show", "--name-only", "--format=", "HEAD"]),
        "src/add.sh\ntests/add.sh"
    );
    // The checkout's own working tree is untouched.
    assert_eq!(
        std::fs::read_to_string(f.co().join("src/add.sh")).unwrap(),
        "add() { echo 0; }\n"
    );

    // The fake GitHub was asked to open exactly one PR, with the token by
    // environment only.
    let log = f.gh_log();
    assert_eq!(log.matches("pr create").count(), 1, "{log}");
    assert!(log.contains("--head fabricate/T-8 --base main"), "{log}");
    assert!(log.contains("--title T-8: Add two numbers"), "{log}");
    assert!(log.contains("token-ok"), "{log}");

    // pr.opened was announced and routed to the review lane; state keeps it.
    assert_eq!(f.lane_kinds("review"), vec!["pr.opened"]);
    let s = f.state();
    assert_eq!(s["merges"][0]["pr"]["number"], 42);
    assert_eq!(s["merges"][0]["history"][0]["result"], "pr.opened");
    assert_eq!(s["code"][0]["status"], "done");
    for l in ["grill", "coder", "merge"] {
        assert_eq!(s["work"][l]["pending"], 0);
        assert_eq!(s["work"][l]["active"], 0);
    }
    f.assert_no_token_anywhere();
}

#[test]
fn f8_a_token_that_cannot_open_the_pr_is_reported_and_nothing_is_worked_around() {
    let f = rig("");
    std::fs::write(f.tools().join("gh-mode"), "refuse").unwrap();
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    assert_eq!(
        F8::results(&out),
        vec!["plan.approved", "code.done", "merge.failed"]
    );
    let d = &out[2]["detail"];
    assert_eq!(
        (d["stage"].as_str(), d["refused"].clone()),
        (Some("pull-request"), json!(true))
    );
    assert!(d["reason"].as_str().unwrap().contains("403"), "{d}");
    // The operator is told. The branch is pushed. gh was called once, got
    // its 403 and was not asked anything else: no other route was tried.
    assert_eq!(f.lane_kinds("operator"), vec!["merge.failed"]);
    assert!(f.remote_has_branch());
    let log = f.gh_log();
    let calls: Vec<&str> = log.lines().filter(|l| l.starts_with("pr ")).collect();
    assert_eq!(calls.len(), 1, "{log}");
    assert!(calls[0].starts_with("pr list"), "{log}");
    assert!(
        log.lines().all(|l| l == "token-ok" || l.starts_with("pr ")),
        "{log}"
    );
    assert_eq!(f.state()["merges"][0]["pr"], Value::Null);
    // With a token that works, the same code.done opens it, without a
    // second commit.
    std::fs::write(f.tools().join("gh-mode"), "ok").unwrap();
    let out = f.emit(
        "code.done",
        r#"{"ticket":"T-8","plan":"plans/add.md","spec":"specs/add.md"}"#,
    );
    assert_eq!(F8::results(&out), vec!["pr.opened"]);
    assert_eq!(
        f.state()["merges"][0]["commits"].as_array().unwrap().len(),
        1
    );
    f.assert_no_token_anywhere();
}

#[test]
fn f8_a_hook_that_fails_at_merge_goes_back_to_the_coder_and_then_escalates() {
    let f = rig("");
    std::fs::write(f.tools().join("lint-fails-at-merge"), "").unwrap();
    let out = f.emit("plan.saved", r#"{"plan":"plans/add.md"}"#);
    // Rejected twice (the budget), then back for re-spec: no retry spiral.
    assert_eq!(
        F8::results(&out),
        vec![
            "plan.approved",
            "code.done",
            "code.rejected",
            "code.done",
            "code.rejected",
            "code.escalated"
        ]
    );
    assert_eq!(out[2]["detail"]["stage"], "merge-hooks");
    assert!(out[2]["detail"]["reason"]
        .as_str()
        .unwrap()
        .contains("lint: late failure"));
    // The second brief carried the rejection.
    assert_eq!(f.lane_kinds("planner"), vec!["code.escalated"]);
    // Nothing was committed, pushed or opened.
    assert!(!f.remote_has_branch());
    assert_eq!(f.gh_log(), "");
    let wt = f.worktree();
    assert_eq!(
        git(&wt, &["rev-parse", "HEAD"]),
        git(&wt, &["rev-parse", "main"])
    );
    assert_eq!(f.state()["code"][0]["status"], "escalated");
}

#[test]
fn f8_a_running_merge_worker_opens_the_pr_on_events_alone() {
    let f = rig("");
    let d = Running::start(&f.cfg);
    d.next_where(&|l| l["status"] == "ready");
    let w = Running::start_with(&f.cfg, &["work", "merge"]);
    w.next_where(&|l| l["status"] == "working");
    // A coder's finished work is in the worktree; code.done is the event.
    let wt = f.worktree();
    std::fs::write(wt.join("src/add.sh"), "add() { echo $(($1 + $2)); }\n").unwrap();
    std::fs::write(
        wt.join("tests/add.sh"),
        ". ./src/add.sh\n[ \"$(add 2 3)\" = 5 ]\n",
    )
    .unwrap();
    run(
        &f.cfg,
        &[
            "emit",
            "code.done",
            "--payload",
            r#"{"ticket":"T-8","plan":"plans/add.md","spec":"specs/add.md"}"#,
        ],
    );
    d.next_where(&|l| l["outcome"] == "dispatched" && l["lane"] == "merge");
    let s = w.next_where(&|l| l["outcome"] == "stage");
    assert_eq!(s["result"], "pr.opened");
    d.next_where(&|l| l["outcome"] == "routed" && l["lane"] == "review");
    assert!(f.remote_has_branch());
}
