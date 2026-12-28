#![cfg(unix)]
//! The `merge-train` stage: a lane keeps a serialised queue of approved pull
//! requests in `state/merge-train/queue.json` and merges them one at a time,
//! in queue order. A fake `gh` stands in for GitHub, so no real forge is ever
//! contacted.

mod common;
use common::{git, script};

use fabricate_core::config::{Config, Stage};
use fabricate_core::dispatcher::Dispatcher;
use fabricate_core::event::Event;
use fabricate_core::inbox::Inbox;
use fabricate_core::procinfo::{Liveness, ProcessId};
use fabricate_core::qa::{submit, QaMode, QaRequest};
use fabricate_core::worker;
use serde_json::json;
use std::path::{Path, PathBuf};

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
    /// The real checkout the ticket worktrees are made from.
    checkout: PathBuf,
    /// The bare `origin` remote the branches are pushed to.
    remote: PathBuf,
    /// Where the ticket worktrees live (the `[worktrees]` root).
    worktrees: PathBuf,
    /// The token the rig named (a test checks it is nowhere).
    token: Option<String>,
    /// The deploy hook script, when the rig has a `[deploy]` section.
    deploy: Option<PathBuf>,
}

/// A fake `gh` (logging its args to `gh.log`), a config with a
/// `merge-train` lane (`stage = "merge-train"`), `pm.approved`, `ci.passed`,
/// `ci.failed` and `ci.timed_out` routes to it, and the default `[merge]`
/// (`auto_merge` on, `method` rebase). The `[repo]` names the forge and a
/// real checkout (with a bare `origin` remote), and the `[worktrees]` root
/// holds the ticket worktrees.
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
    let (tok_toml, token) = token_section(dir.path(), token);
    finish_rig(dir, gh, extra_toml, &tok_toml, token, None, false)
}

/// The rig, with a `[deploy]` section and a custom fake `gh` body:
/// `command = [script, args...]` (the hook written with `common::script`,
/// harmless to run with no arguments) and `timeout_secs` when given. A
/// named `token` is the `[merge] token`, so the forge hands it to `gh` in
/// its environment and scrubs it from what `gh` says.
fn rig_deploy_gh(
    gh_body: &str,
    deploy_body: &str,
    deploy_args: &[&str],
    timeout_secs: Option<u64>,
    token: Option<&str>,
) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(dir.path(), "gh", gh_body);
    let hook = script(dir.path(), "deploy-hook", deploy_body);
    let (tok_toml, token) = token_section(dir.path(), token);
    let merge_toml = if token.is_some() {
        "[merge]\ntoken = \"forge_token\"\n"
    } else {
        ""
    };
    let mut command = vec![hook.to_string_lossy().into_owned()];
    command.extend(deploy_args.iter().map(|a| a.to_string()));
    let command_toml = command
        .iter()
        .map(|s| toml_basic_string(s))
        .collect::<Vec<_>>()
        .join(", ");
    let deploy_toml = match timeout_secs {
        Some(t) => format!("[deploy]\ncommand = [{command_toml}]\ntimeout_secs = {t}\n"),
        None => format!("[deploy]\ncommand = [{command_toml}]\n"),
    };
    finish_rig(
        dir,
        gh,
        merge_toml,
        &tok_toml,
        token,
        Some(Deploy {
            toml: deploy_toml,
            hook,
        }),
        false,
    )
}

/// The rig, with a `backlog` lane (`stage = "backlog"`) with a
/// `backlog.check` route to it (the `[backlog]` section, when the feeder
/// is on, comes in `extra_toml`), used by the tests of the
/// `backlog.check` the train emits after a merge.
fn rig_backlog(gh_body: &str, extra_toml: &str, token: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(dir.path(), "gh", gh_body);
    let (tok_toml, token) = token_section(dir.path(), token);
    finish_rig(dir, gh, extra_toml, &tok_toml, token, None, true)
}

/// The `land.passed` / `land.failed` routes to the `merge-train` lane.
const LAND_ROUTES: &str = r#"
[[routes]]
kind = "land.passed"
lane = "merge-train"
[[routes]]
kind = "land.failed"
lane = "merge-train"
"#;

/// The fake `gh` body of the land rigs: it logs its args to `gh.log` and
/// answers `gh pr list --head <branch> ... --json number,url` with a JSON
/// array, matched on the head branch by the `case` body.
fn land_gh_body(cases: &str) -> String {
    format!(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
if [ "$1" = "pr" ] && [ "$2" = "list" ]; then
  h=""
  while [ $# -gt 0 ]; do
    if [ "$1" = "--head" ]; then h="$2"; shift 2; else shift; fi
  done
  case "$h" in
{cases}  esac
fi
"#
    )
}

/// The rig with the `land.passed` / `land.failed` routes to the
/// `merge-train` lane, and a fake `gh` that answers `gh pr list --head
/// <branch> ... --json number,url` with a JSON array: the open pull request
/// for the head branch `fabricate/T-1` (number 7), `[]` for any other head.
/// It keeps logging its args to `gh.log`.
fn rig_land() -> Rig {
    rig_with(
        &land_gh_body(
            r#"  "fabricate/T-1")
    echo '[{"number":7,"url":"https://github.com/o/n/pull/7"}]'
    ;;
  *)
    echo '[]'
    ;;
"#,
        ),
        LAND_ROUTES,
        None,
    )
}

/// The land rig with two open pull requests: the head branch
/// `fabricate/T-1` resolves to the open pull request 7 and
/// `fabricate/T-2` to the open pull request 8, any other head to `[]`.
fn rig_land_two_prs() -> Rig {
    rig_with(
        &land_gh_body(
            r#"  "fabricate/T-1")
    echo '[{"number":7,"url":"https://github.com/o/n/pull/7"}]'
    ;;
  "fabricate/T-2")
    echo '[{"number":8,"url":"https://github.com/o/n/pull/8"}]'
    ;;
  *)
    echo '[]'
    ;;
"#,
        ),
        LAND_ROUTES,
        None,
    )
}

/// The rig, with a `[deploy]` section: `command = [script, args...]` (the
/// hook written with `common::script`, harmless to run with no arguments)
/// and `timeout_secs` when given, plus a named `token`. The fake `gh` logs
/// its arguments.
fn rig_deploy(
    deploy_body: &str,
    deploy_args: &[&str],
    timeout_secs: Option<u64>,
    token: Option<&str>,
) -> Rig {
    rig_deploy_gh(
        "here=$(dirname \"$0\")\necho \"$*\" >> \"$here/gh.log\"\n",
        deploy_body,
        deploy_args,
        timeout_secs,
        token,
    )
}

/// One of a target's hooks (its deploy, verify or rollback): the script
/// body (written with `common::script`, harmless to run with no
/// arguments) and the arguments the target's TOML passes to it.
struct TargetScript<'a> {
    body: &'a str,
    args: &'a [&'a str],
}

/// One of the rig's `[[deploy.targets]]` entries: the target's `name`, its
/// deploy hook, the destination `url` (when any), its verify hook (when
/// any), its `auto_promote`, and its rollback hook (when any).
struct TargetSpec<'a> {
    name: &'a str,
    deploy: TargetScript<'a>,
    url: Option<&'a str>,
    verify: Option<TargetScript<'a>>,
    auto_promote: bool,
    rollback: Option<TargetScript<'a>>,
}

/// The rig, with a `[[deploy.targets]]` section holding the given targets
/// (each `adapter = "local"`): each target's deploy command, its `url`
/// (when any), its verify command (when any), its `auto_promote` and its
/// rollback command (when any), the hooks written with `common::script`
/// (harmless to run with no arguments). The legacy `[deploy] command` hook
/// is left empty, so only the targets path is configured.
fn rig_deploy_targets(targets: &[TargetSpec<'_>]) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(
        dir.path(),
        "gh",
        "here=$(dirname \"$0\")\necho \"$*\" >> \"$here/gh.log\"\n",
    );
    let (tok_toml, token) = token_section(dir.path(), None);
    let mut toml = String::new();
    let mut hook: Option<PathBuf> = None;
    for (i, t) in targets.iter().enumerate() {
        let deploy = script(dir.path(), &format!("deploy-target-{i}"), t.deploy.body);
        let command = argv_toml(&deploy, t.deploy.args);
        if i == 0 {
            hook = Some(deploy);
        }
        let url = match t.url {
            Some(u) => format!("url = {}\n", toml_basic_string(u)),
            None => String::new(),
        };
        let verify = match &t.verify {
            Some(v) => {
                let p = script(dir.path(), &format!("verify-target-{i}"), v.body);
                format!("verify = [{}]\n", argv_toml(&p, v.args))
            }
            None => String::new(),
        };
        let rollback = match &t.rollback {
            Some(rb) => {
                let p = script(dir.path(), &format!("rollback-target-{i}"), rb.body);
                format!("rollback = [{}]\n", argv_toml(&p, rb.args))
            }
            None => String::new(),
        };
        toml.push_str(&format!(
            "[[deploy.targets]]\nname = \"{}\"\nadapter = \"local\"\ncommand = [{command}]\n{url}{verify}auto_promote = {}\n{rollback}\n",
            t.name, t.auto_promote
        ));
    }
    finish_rig(
        dir,
        gh,
        "",
        &tok_toml,
        token,
        Some(Deploy {
            toml,
            hook: hook.expect("at least one target"),
        }),
        false,
    )
}

/// The `[secrets.forge_token]` file secret for a named `token`, or empty.
fn token_section(dir: &Path, token: Option<&str>) -> (String, Option<String>) {
    match token {
        Some(t) => {
            let f = dir.join("token");
            std::fs::write(&f, format!("{t}\n")).unwrap();
            (
                format!("[secrets.forge_token]\nfile = \"{}\"\n", f.display()),
                Some(t.to_owned()),
            )
        }
        None => (String::new(), None),
    }
}

/// `s` as a TOML basic string (backslashes and double quotes escaped).
fn toml_basic_string(s: &str) -> String {
    format!("\"{}\"", s.replace('\\', "\\\\").replace('"', "\\\""))
}

/// The TOML array body (without the brackets) for `script` followed by
/// `args`, each rendered as a TOML basic string.
fn argv_toml(script: &Path, args: &[&str]) -> String {
    let mut v = vec![script.to_string_lossy().into_owned()];
    v.extend(args.iter().map(|a| a.to_string()));
    v.iter()
        .map(|s| toml_basic_string(s))
        .collect::<Vec<_>>()
        .join(", ")
}

/// The optional `[deploy]` section of the rig: the `deploy_toml` to insert
/// and the deploy hook script it names.
struct Deploy {
    toml: String,
    hook: PathBuf,
}

/// The shared rig body: a real checkout with a bare `origin` remote, a
/// worktrees root, and a config with the `merge-train` lane and its routes
/// (and, when `backlog_lane` is set, a `backlog` lane with a
/// `backlog.check` route to it), the given `extra_toml`, `tok_toml` and
/// `deploy` sections, and the deploy hook (when named).
fn finish_rig(
    dir: tempfile::TempDir,
    gh: PathBuf,
    extra_toml: &str,
    tok_toml: &str,
    token: Option<String>,
    deploy: Option<Deploy>,
    backlog_lane: bool,
) -> Rig {
    let dir_path = dir.path();
    // A real checkout with a bare `origin` remote and a worktrees root, so
    // the merge train can prepare a head in the ticket's worktree.
    let checkout = dir_path.join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    git(&checkout, &["init", "-q", "-b", "main"]);
    std::fs::write(checkout.join("README"), "base\n").unwrap();
    git(&checkout, &["add", "."]);
    git(&checkout, &["commit", "-q", "-m", "base"]);
    let remote = dir_path.join("origin.git");
    git(
        dir_path,
        &[
            "init",
            "--bare",
            "-q",
            "-b",
            "main",
            remote.to_str().unwrap(),
        ],
    );
    git(
        &checkout,
        &["remote", "add", "origin", remote.to_str().unwrap()],
    );
    git(&checkout, &["push", "-q", "origin", "main"]);
    let worktrees = dir_path.join("worktrees");
    std::fs::create_dir_all(&worktrees).unwrap();
    let (deploy_toml, hook) = match deploy {
        Some(d) => (d.toml, Some(d.hook)),
        None => (String::new(), None),
    };
    let backlog = if backlog_lane {
        r#"
[[lanes]]
name = "backlog"
slots = 1
stage = "backlog"

[[routes]]
kind = "backlog.check"
lane = "backlog"
"#
    } else {
        ""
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
checkout = "{co}"

[worktrees]
root = "{wt}"
backend = "plain"

{extra}
{tok}
{deploy}
[tools]
gh = "{gh}"

[[lanes]]
name = "merge-train"
slots = 1
stage = "merge-train"

[[routes]]
kind = "pm.approved"
lane = "merge-train"
[[routes]]
kind = "ci.passed"
lane = "merge-train"
[[routes]]
kind = "ci.failed"
lane = "merge-train"
[[routes]]
kind = "ci.timed_out"
lane = "merge-train"
{backlog}
"#,
        root = dir_path.display(),
        co = checkout.display(),
        wt = worktrees.display(),
        gh = gh.display(),
        extra = extra_toml,
        tok = tok_toml,
        deploy = deploy_toml,
        backlog = backlog,
    );
    Rig {
        cfg: Config::from_toml_str(&toml).unwrap(),
        dir,
        checkout,
        remote,
        worktrees,
        token,
        deploy: hook,
    }
}

impl Rig {
    /// Emit an event of `kind` with the given payload, let the dispatcher
    /// route it to the `merge-train` lane, and run the lane's workers.
    /// Returns the worker reports.
    fn emit_and_run(&self, kind: &str, payload: serde_json::Value) -> Vec<worker::WorkReport> {
        let disp = Dispatcher::open(&self.cfg).unwrap();
        disp.inbox()
            .emit(&Event::new(kind, "test", payload).unwrap())
            .unwrap();
        disp.drain().unwrap();
        // The workers spawn subprocesses; release the writer lock first so
        // a duplicate fd in a forked child cannot hold it across `execve`.
        drop(disp);
        worker::drain(&self.cfg, "merge-train").unwrap()
    }

    /// Emit a `pm.approved` naming `ticket` and its pull request (`number`,
    /// head `commit`), let the dispatcher route it to the `merge-train` lane,
    /// and run the lane's workers. Returns the worker reports.
    fn pm_approved(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        self.emit_and_run(
            "pm.approved",
            json!({ "ticket": ticket, "number": number, "commit": commit }),
        )
    }

    /// Emit a `ci.passed` naming `ticket`, its pull request (`number`) and
    /// the head `commit`, let the dispatcher route it to the `merge-train`
    /// lane, and run the lane's workers. Returns the worker reports.
    fn ci_passed(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        self.emit_and_run(
            "ci.passed",
            json!({ "ticket": ticket, "number": number, "commit": commit }),
        )
    }

    /// Emit a `ci.failed` naming `ticket`, its pull request (`number`) and
    /// the head `commit`, let the dispatcher route it to the `merge-train`
    /// lane, and run the lane's workers. Returns the worker reports.
    fn ci_failed(&self, ticket: &str, number: u64, commit: &str) -> Vec<worker::WorkReport> {
        self.emit_and_run(
            "ci.failed",
            json!({ "ticket": ticket, "number": number, "commit": commit }),
        )
    }

    /// Emit a `ci.timed_out` naming `ticket`, its pull request (`number`)
    /// and the head `commit`, with `timed_out` the timed-out checks (by
    /// `name`) and `failing` empty, let the dispatcher route it to the
    /// `merge-train` lane, and run the lane's workers. Returns the worker
    /// reports.
    fn ci_timed_out(
        &self,
        ticket: &str,
        number: u64,
        commit: &str,
        timed_out: &[&str],
    ) -> Vec<worker::WorkReport> {
        let checks = timed_out
            .iter()
            .map(|n| json!({ "name": n, "url": format!("https://github.com/o/n/runs/{number}") }))
            .collect::<Vec<_>>();
        self.emit_and_run(
            "ci.timed_out",
            json!({
                "ticket": ticket,
                "number": number,
                "commit": commit,
                "timed_out": checks,
                "failing": [],
            }),
        )
    }

    /// The fake `gh`'s argument log.
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.dir.path().join("gh.log")).unwrap_or_default()
    }

    /// The `backlog.check` events in the inbox (events/ and processed/),
    /// in emit order.
    fn backlog_check_events(&self) -> Vec<Event> {
        let inbox = Inbox::attach(self.dir.path().join("state").as_path());
        inbox
            .history()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind == "backlog.check")
            .collect()
    }

    /// The merge-train queue parsed from `state/merge-train/queue.json`
    /// (under the state root), or `None` when the file is absent.
    fn queue(&self) -> Option<Vec<serde_json::Value>> {
        let path = self.dir.path().join("state/state/merge-train/queue.json");
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The dropped heads parsed from `state/merge-train/failed.json` (under
    /// the state root), or `None` when the file is absent.
    fn failed(&self) -> Option<Vec<serde_json::Value>> {
        let path = self.dir.path().join("state/state/merge-train/failed.json");
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The deploy record parsed from `state/merge-train/deploy/<number>.json`
    /// (under the state root), or `None` when the file is absent.
    fn deploy_record(&self, number: u64) -> Option<serde_json::Value> {
        let path = self
            .dir
            .path()
            .join("state/state/merge-train/deploy")
            .join(format!("{number}.json"));
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The failed close record parsed from
    /// `state/merge-train/close-failed/<number>.json` (under the state root),
    /// or `None` when the file is absent.
    fn close_failed_record(&self, number: u64) -> Option<serde_json::Value> {
        let path = self
            .dir
            .path()
            .join("state/state/merge-train/close-failed")
            .join(format!("{number}.json"));
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The recorded land verdict parsed from
    /// `state/merge-train/land/<number>.json` (under the state root), or
    /// `None` when the file is absent.
    fn land_verdict(&self, number: u64) -> Option<serde_json::Value> {
        let path = self
            .dir
            .path()
            .join("state/state/merge-train/land")
            .join(format!("{number}.json"));
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The held land verdict parsed from
    /// `state/merge-train/land/held/<request_id>.json` (under the state
    /// root), or `None` when the file is absent.
    fn held_land_verdict(&self, request_id: &str) -> Option<serde_json::Value> {
        let path = self
            .dir
            .path()
            .join("state/state/merge-train/land/held")
            .join(format!("{request_id}.json"));
        std::fs::read_to_string(path)
            .ok()
            .map(|t| serde_json::from_str(&t).unwrap())
    }

    /// The `deploy.*` events in the inbox, in emit order.
    fn deploy_events(&self) -> Vec<Event> {
        let inbox = Inbox::attach(self.dir.path().join("state").as_path());
        inbox
            .history()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind.starts_with("deploy."))
            .collect()
    }

    /// The `checkout.*` events in the inbox, in emit order.
    fn checkout_events(&self) -> Vec<Event> {
        let inbox = Inbox::attach(self.dir.path().join("state").as_path());
        inbox
            .history()
            .unwrap()
            .into_iter()
            .filter(|e| e.kind.starts_with("checkout."))
            .collect()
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

    /// The ticket's worktree path (`<worktrees root>/<ticket>`).
    fn worktree_path(&self, ticket: &str) -> PathBuf {
        self.worktrees.join(ticket)
    }

    /// Create the ticket's worktree on branch `fabricate/<ticket>` (from
    /// `main`), with one commit on it, and push the branch to `origin`.
    /// Returns the branch's head SHA.
    fn ticket_worktree(&self, ticket: &str) -> String {
        let branch = format!("fabricate/{ticket}");
        let path = self.worktree_path(ticket);
        git(
            &self.checkout,
            &[
                "worktree",
                "add",
                "-b",
                branch.as_str(),
                path.to_str().unwrap(),
                "main",
            ],
        );
        std::fs::write(path.join("ticket.txt"), format!("{ticket}\n")).unwrap();
        git(&path, &["add", "."]);
        let msg = format!("{ticket}: work");
        git(&path, &["commit", "-q", "-m", msg.as_str()]);
        let head = git(&path, &["rev-parse", "HEAD"]);
        git(&path, &["push", "-q", "origin", branch.as_str()]);
        head
    }

    /// Advance the base branch on `origin` by one commit, so a ticket's
    /// branch that forked from the old base is now behind it. Returns the
    /// new base head SHA.
    fn advance_base(&self) -> String {
        let readme = self.checkout.join("README");
        let text = std::fs::read_to_string(&readme).unwrap();
        std::fs::write(&readme, format!("{text}advanced\n")).unwrap();
        git(&self.checkout, &["commit", "-q", "-am", "base advance"]);
        let head = git(&self.checkout, &["rev-parse", "HEAD"]);
        git(&self.checkout, &["push", "-q", "origin", "main"]);
        head
    }

    /// The SHA of `origin/<branch>`, empty when the branch is not on the
    /// remote.
    fn origin_head(&self, branch: &str) -> String {
        let full = format!("refs/heads/{branch}");
        let out = std::process::Command::new("git")
            .arg("-C")
            .arg(&self.remote)
            .args(["rev-parse", "--verify", "-q", full.as_str()])
            .output()
            .unwrap();
        if out.status.success() {
            String::from_utf8(out.stdout).unwrap().trim().to_owned()
        } else {
            String::new()
        }
    }
}

/// Whether `ancestor` is an ancestor of (or equal to) `descendant` in the
/// repo at `dir`.
fn is_ancestor(dir: &Path, ancestor: &str, descendant: &str) -> bool {
    std::process::Command::new("git")
        .arg("-C")
        .arg(dir)
        .args(["merge-base", "--is-ancestor", ancestor, descendant])
        .status()
        .unwrap()
        .success()
}

/// Drain the dispatcher and the `qa` worker until no more work is done,
/// returning the workers' reports in order (the `tests/qa.rs` settle
/// pattern: the dispatcher stays open across the worker drains).
fn settle_qa(cfg: &Config) -> Vec<worker::WorkReport> {
    let disp = Dispatcher::open(cfg).unwrap();
    let mut reports = Vec::new();
    loop {
        disp.drain().unwrap();
        let ran = worker::drain(cfg, "qa").unwrap();
        let n = ran.len();
        reports.extend(ran);
        if n == 0 {
            return reports;
        }
    }
}

/// Every inbox event of `kind`, scanning `events/`, `processed/` and
/// `rejected/` (not only `Inbox::history()`, which reads the first two).
fn find_inbox_events(state_root: &Path, kind: &str) -> Vec<serde_json::Value> {
    let inbox = state_root.join("inbox");
    let mut out = Vec::new();
    for sub in ["events", "processed", "rejected"] {
        let dir = inbox.join(sub);
        let Ok(rd) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in rd.filter_map(Result::ok) {
            let path = entry.path();
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            if !name.starts_with("event-") || !name.ends_with(".json") {
                continue;
            }
            let Ok(text) = std::fs::read_to_string(&path) else {
                continue;
            };
            let Ok(ev) = serde_json::from_str::<serde_json::Value>(&text) else {
                continue;
            };
            if ev["kind"] == json!(kind) {
                out.push(ev);
            }
        }
    }
    out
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
/// no git, forge or merge call: two approvals queue at positions 1 and 2,
/// the head's worktree is untouched, and the forge is never asked to merge.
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
    // A worktree for the head, so "untouched" can be checked.
    let head_before = r.ticket_worktree("T-1");
    let mut reports = r.pm_approved("T-1", 7, &head_before);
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
    // No git, forge or merge call: the head's worktree is untouched.
    assert_eq!(
        git(&r.worktree_path("T-1"), &["rev-parse", "HEAD"]),
        head_before
    );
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

/// With the default `[merge]` (`auto_merge` on, `method` rebase), two queued
/// pull requests merge serially in queue order: approving T-1 prepares it
/// (`ci.requested`), approving T-2 queues it at position 2, a `ci.passed`
/// for T-1's recorded SHA merges T-1 and prepares T-2, and a `ci.passed` for
/// T-2's recorded SHA merges T-2 — the forge merges 7 before 8.
#[test]
fn two_queued_prs_merge_serially_in_order() {
    let r = rig();
    // Two ticket branches, each one commit ahead of the base, pushed to
    // origin.
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");

    // Approving T-1 prepares it (it is the head): `ci.requested` with the
    // new head SHA, no merge call yet.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();

    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);

    // A `ci.passed` for T-1's recorded SHA merges T-1 and prepares T-2.
    let reports = r.ci_passed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    let t2_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();

    // A `ci.passed` for T-2's recorded SHA merges T-2; the queue is now
    // empty, so the outcome of the head that just finished is announced.
    let reports = r.ci_passed("T-2", 8, &t2_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-2");
    assert_eq!(d["number"], 8);
    assert_eq!(d["commit"], t2_sha.as_str());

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
/// `refused: true`: the head is dropped from the queue and recorded in
/// `state/merge-train/failed.json`, the merge is not retried with another
/// credential, and the token is out of the reason and of every file under
/// the state root.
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
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI; no merge call yet.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the forge refuses.
    let reports = r.ci_passed("T-1", 7, &sha);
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
    // The head is dropped from the queue and recorded in failed.json.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    assert_eq!(f[0]["refused"], true);
    assert!(f[0]["reason"].as_str().unwrap_or("").contains("403"));
    // The token is out of the reason and of every file under the state root.
    r.assert_token_not_in_state();
}

/// With the default `[merge]` (`auto_merge` on, `method` rebase), approving
/// the head prepares it in the ticket's worktree: it fetches the base,
/// rebases the branch onto the latest base, pushes it with
/// `--force-with-lease`, records the new head SHA on the queue entry and
/// announces `ci.requested` with it — with no merge call yet.
#[test]
fn approving_the_head_updates_it_onto_the_latest_base_pushes_and_announces_ci_requested_with_no_merge_call(
) {
    let r = rig();
    // The ticket's branch, one commit ahead of the base, pushed to origin.
    let head_before = r.ticket_worktree("T-1");
    // The base advances on origin, so the ticket's branch is behind it.
    let base = r.advance_base();
    let reports = r.pm_approved("T-1", 7, &head_before);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    // The branch was rebased onto the latest base: the new head descends
    // from the advanced base and is not the old head.
    let wt = r.worktree_path("T-1");
    let head_after = git(&wt, &["rev-parse", "HEAD"]);
    assert_ne!(head_after, head_before);
    assert!(
        is_ancestor(&wt, &base, &head_after),
        "the new head {head_after} does not descend from the base {base}"
    );
    // The new head SHA is announced, pushed to origin, and recorded on the
    // queue entry.
    assert_eq!(d["commit"], head_after.as_str());
    assert_eq!(r.origin_head("fabricate/T-1"), head_after);
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["ticket"], "T-1");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], head_after.as_str());
    // No merge call yet.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A `ci.passed` for the head's recorded SHA merges the head through the
/// forge, removes it from the queue and announces `pr.merged` with
/// `ticket`, `number` and `commit`.
#[test]
fn a_ci_passed_for_the_head_sha_merges_it_and_announces_pr_merged() {
    let r = rig();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the queue is now
    // empty, so the outcome of the head that just finished is announced.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The head is out of the queue.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    // The forge merged it, by rebase (the default `[merge]`).
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"]);
}

/// A `land.passed` for the head's recorded SHA (the finished `mode=land`
/// run's `commit`, resolved to the head's pull request by its land `ref`)
/// merges the head through the forge exactly as a matching `ci.passed`
/// does, removes it from the queue and announces `pr.merged` with
/// `ticket`, `number` and `commit`.
#[test]
fn a_land_passed_for_the_head_sha_merges_it_and_announces_pr_merged() {
    let r = rig_land();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `land.passed` for the head's recorded SHA merges it; the queue is
    // now empty, so the outcome of the head that just finished is
    // announced.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": sha.as_str(),
            "ref": "fabricate/T-1",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The head is out of the queue.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    // The forge merged it, by rebase (the default `[merge]`).
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"]);
}

/// A `land.failed` for the head's recorded SHA (the finished `mode=land`
/// run's `commit`, resolved to the head's pull request by its land `ref`)
/// drops the head exactly as a matching `ci.failed` does: it is removed
/// from the queue, recorded in `state/merge-train/failed.json` with a
/// reason naming `land.failed` and the excerpt, and `merge.train.failed`
/// is announced (the queue is empty, so no next head is prepared). No merge
/// call is made.
#[test]
fn a_land_failed_for_the_head_sha_drops_it_and_records_the_excerpt() {
    let r = rig_land();
    let head = r.ticket_worktree("T-1");
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `land.failed` for the head's recorded SHA drops it.
    let reports = r.emit_and_run(
        "land.failed",
        json!({
            "request_id": "land-1",
            "commit": sha.as_str(),
            "ref": "fabricate/T-1",
            "excerpt": "boom: expected 1, got 2",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    // The reason names `land.failed` and carries the excerpt.
    let reason = d["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("land.failed"), "{reason:?}");
    assert!(reason.contains("boom: expected 1, got 2"), "{reason:?}");
    // The head is out of the queue.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    // It is recorded in failed.json with the same reason.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    assert!(
        f[0]["reason"]
            .as_str()
            .unwrap_or("")
            .contains("land.failed"),
        "{f:?}"
    );
    // No merge call.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A `land.passed` whose `ref` names no open pull request (the forge
/// answers `[]`) — and one that names no `ref` at all (a patch-only run) —
/// is **held**, not queued: each is written to
/// `state/merge-train/land/held/<request_id>.json`, the queue is unchanged
/// and no merge call is made, and the stage announces `merge.train.idle`.
#[test]
fn a_land_passed_for_a_ref_with_no_open_pr_is_held_and_merges_nothing() {
    let r = rig_land();
    // `fabricate/T-2` names no open pull request (the fake `gh` answers
    // `[]` for any head but `fabricate/T-1`), so the verdict is held.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": "deadbeef",
            "ref": "fabricate/T-2",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.idle");
    // The verdict is held, with its payload.
    let held = r.held_land_verdict("land-1").expect("the verdict is held");
    assert_eq!(held["request_id"], "land-1");
    assert_eq!(held["ref"], "fabricate/T-2");
    assert_eq!(held["verdict"], "pass");
    // A `land.passed` that names no `ref` (a patch-only run) is held too.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-2",
            "commit": "deadbeef2",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.idle");
    let held = r.held_land_verdict("land-2").expect("the verdict is held");
    assert_eq!(held["request_id"], "land-2");
    assert_eq!(held["commit"], "deadbeef2");
    assert_eq!(held["verdict"], "pass");
    assert!(
        held.get("ref").is_none() || held["ref"].is_null(),
        "{held:?}"
    );
    // The queue is unchanged (empty) and no merge call was made.
    assert!(r.queue().map(|q| q.is_empty()).unwrap_or(true));
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A `land.passed` for an open pull request that is not in the queue (not
/// yet approved) is **recorded**, not acted on: it is written to
/// `state/merge-train/land/<number>.json`, the queue is unchanged and no
/// merge call is made, and the stage announces `merge.train.idle` (the
/// queue is empty).
#[test]
fn a_land_passed_for_a_pr_not_in_the_queue_is_recorded_and_announces_idle() {
    let r = rig_land();
    // `fabricate/T-1` resolves to the open pull request 7, which is not in
    // the queue (nothing has been approved), so the verdict is recorded.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": "deadbeef",
            "ref": "fabricate/T-1",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.idle");
    // The verdict is recorded for pull request 7.
    let recorded = r.land_verdict(7).expect("the verdict is recorded");
    assert_eq!(recorded["number"], 7);
    assert_eq!(recorded["request_id"], "land-1");
    assert_eq!(recorded["ref"], "fabricate/T-1");
    assert_eq!(recorded["commit"], "deadbeef");
    assert_eq!(recorded["verdict"], "pass");
    // The queue is unchanged (empty) and no merge call was made.
    assert!(r.queue().map(|q| q.is_empty()).unwrap_or(true));
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A `land.passed` for an open pull request that is queued behind the head
/// (not the head itself) is **recorded**, not acted on: it is written to
/// `state/merge-train/land/<number>.json`, the queue is unchanged (both
/// pull requests stay, in order), no merge call is made, and the stage
/// announces `merge.train.queued` for the head.
#[test]
fn a_land_passed_for_a_queued_pr_behind_the_head_is_recorded_and_waits() {
    let r = rig_land_two_prs();
    // Two tickets: T-1 (pull request 7) is the head, T-2 (pull request 8)
    // is queued behind it.
    let head = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `land.passed` for the queued pull request 8 (behind the head) is
    // recorded, not acted on.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": t2.as_str(),
            "ref": "fabricate/T-2",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    assert_eq!(reports[0].detail["number"], 7);
    assert_eq!(reports[0].detail["position"], 1);
    // The verdict is recorded for pull request 8.
    let recorded = r.land_verdict(8).expect("the verdict is recorded");
    assert_eq!(recorded["number"], 8);
    assert_eq!(recorded["request_id"], "land-1");
    assert_eq!(recorded["ref"], "fabricate/T-2");
    assert_eq!(recorded["commit"], t2.as_str());
    assert_eq!(recorded["verdict"], "pass");
    // The queue is unchanged: both pull requests, in order.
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

/// A `land.passed` for the head whose `commit` is not the head's recorded
/// SHA is **recorded**, not acted on: it is written to
/// `state/merge-train/land/<number>.json`, the head is neither merged nor
/// dropped (it stays in the queue with its recorded SHA), and the stage
/// announces `merge.train.queued` for the head.
#[test]
fn a_land_passed_for_the_head_with_a_different_sha_merges_nothing_and_drops_nothing() {
    let r = rig_land();
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and records the new head SHA.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `land.passed` for a different (stale) SHA records the verdict and
    // leaves the head untouched.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": "stale-sha",
            "ref": "fabricate/T-1",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    assert_eq!(reports[0].detail["number"], 7);
    assert_eq!(reports[0].detail["position"], 1);
    // The verdict is recorded for pull request 7.
    let recorded = r.land_verdict(7).expect("the verdict is recorded");
    assert_eq!(recorded["commit"], "stale-sha");
    assert_eq!(recorded["verdict"], "pass");
    // No merge call, and the head is still in the queue with its SHA.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], sha.as_str());
}

/// A `land.passed` recorded for a pull request that is not yet in the queue
/// is applied when that pull request is approved and prepared as the head:
/// the head is merged exactly as a matching `ci.passed` would, the recorded
/// verdict is removed from `state/merge-train/land/`, and `pr.merged` is
/// announced.
#[test]
fn a_land_passed_before_approval_is_recorded_and_merges_when_the_prepared_sha_matches() {
    let r = rig_land();
    let head = r.ticket_worktree("T-1");
    // A `land.passed` for the open pull request 7, not yet in the queue, is
    // recorded (the queue is empty, so the stage announces idle).
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": head.as_str(),
            "ref": "fabricate/T-1",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.idle");
    assert!(r.land_verdict(7).is_some(), "the verdict is recorded");
    // Approving the pull request prepares it as the head; the recorded
    // verdict matches the new head SHA, so the head is merged.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], head.as_str());
    // The head is out of the queue and the applied verdict is removed.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    assert!(
        r.land_verdict(7).is_none(),
        "the applied verdict is removed"
    );
    // The forge merged it, by rebase.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"]);
}

/// A `land.failed` recorded for a pull request that is not yet in the queue
/// is applied when that pull request is approved and prepared as the head:
/// the head is dropped exactly as a matching `ci.failed` would (the
/// `failed.json` reason naming `land.failed` and the excerpt), the recorded
/// verdict is removed from `state/merge-train/land/`, and
/// `merge.train.failed` is announced.
#[test]
fn a_recorded_land_failed_verdict_drops_when_the_head_is_prepared() {
    let r = rig_land();
    let head = r.ticket_worktree("T-1");
    // A `land.failed` for the open pull request 7, not yet in the queue, is
    // recorded (the queue is empty, so the stage announces idle).
    let reports = r.emit_and_run(
        "land.failed",
        json!({
            "request_id": "land-1",
            "commit": head.as_str(),
            "ref": "fabricate/T-1",
            "excerpt": "boom: expected 1, got 2",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.idle");
    assert!(r.land_verdict(7).is_some(), "the verdict is recorded");
    // Approving the pull request prepares it as the head; the recorded
    // verdict matches the new head SHA, so the head is dropped.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    let reason = d["reason"].as_str().unwrap_or_default();
    assert!(reason.contains("land.failed"), "{reason:?}");
    assert!(reason.contains("boom: expected 1, got 2"), "{reason:?}");
    // The head is out of the queue and the applied verdict is removed.
    let q = r.queue().unwrap();
    assert!(q.is_empty(), "{q:?}");
    assert!(
        r.land_verdict(7).is_none(),
        "the applied verdict is removed"
    );
    // It is recorded in failed.json; no merge call was made.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["number"], 7);
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// A recorded land verdict whose `commit` differs from the SHA the head is
/// prepared to (the base advanced, so the rebase changed the SHA) is left
/// recorded, and the head is neither merged nor dropped: the stage
/// announces `ci.requested` with the new SHA (there is no automatic
/// re-run of the land run).
#[test]
fn a_land_passed_before_approval_is_stale_when_the_rebase_changes_the_sha() {
    let r = rig_land();
    let head = r.ticket_worktree("T-1");
    // A `land.passed` for the open pull request 7, not yet in the queue, is
    // recorded for the branch's current SHA.
    let reports = r.emit_and_run(
        "land.passed",
        json!({
            "request_id": "land-1",
            "commit": head.as_str(),
            "ref": "fabricate/T-1",
        }),
    );
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.idle");
    // The base advances, so preparing the head rebases it onto the new base
    // and records a different SHA than the recorded verdict's.
    let _base = r.advance_base();
    // Approving the pull request prepares it; the recorded verdict's commit
    // differs from the new head SHA, so it is left recorded and the stage
    // asks for CI on the new SHA.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    assert_eq!(reports[0].detail["number"], 7);
    let new_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    assert_ne!(new_sha, head, "the rebase changed the head SHA");
    // The verdict is still recorded (for the old SHA), and the head is in
    // the queue with the new SHA: neither merged nor dropped.
    let recorded = r.land_verdict(7).expect("the verdict is left recorded");
    assert_eq!(recorded["commit"], head.as_str());
    assert_eq!(recorded["verdict"], "pass");
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], new_sha.as_str());
    // No merge call.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
}

/// The `[qa]` section, the `qa` lane and the wake-event routes the
/// runner-side land tests add to the rig: one check, `repro`, that runs
/// `run_test.sh` in the run's scratch worktree.
const QA_RIG_TOML: &str = r#"
[qa]
enabled = true
slots = 2
background = ["fuzz"]
reserve_land_slots = 1

[[lanes]]
name = "qa"
slots = 2
stage = "qa"

[[routes]]
kind = "land.requested"
lane = "qa"
[[routes]]
kind = "qa.requested"
lane = "qa"

[[qa.checks]]
name = "repro"
command = ["sh", "run_test.sh"]
"#;

/// Commit a failing `run_test.sh` (printing `error_line`, exiting 1) on
/// the rig checkout's `main`, so a run resolved at `main` sees it in its
/// scratch worktree. Returns the new head SHA.
fn commit_failing_check(r: &Rig, error_line: &str) -> String {
    std::fs::write(
        r.checkout.join("run_test.sh"),
        format!("#!/bin/sh\necho '{error_line}'\nexit 1\n"),
    )
    .unwrap();
    git(&r.checkout, &["add", "."]);
    git(&r.checkout, &["commit", "-q", "-m", "failing check"]);
    git(&r.checkout, &["rev-parse", "HEAD"])
}

/// A finished `mode=land` run whose check fails writes `land.failed` to
/// the inbox directly, once, with `request_id`, the full `commit` SHA, the
/// land `ref` and the failing check's `excerpt` — and no `verdict` field
/// (the kind is the verdict) — and no `land.passed`.
#[test]
fn a_finished_land_run_emits_land_failed_to_the_inbox_with_the_repro_excerpt() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        QA_RIG_TOML,
        None,
    );
    let error_line = "boom: expected 1, got 2";
    let sha = commit_failing_check(&r, error_line);
    let state_root = r.dir.path().join("state");
    // Submit the land run: `submit` writes the record and emits the
    // `land.requested` wake event itself.
    let request = QaRequest {
        mode: QaMode::Land,
        r#ref: Some("main".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "merge-train".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle_qa(&r.cfg);
    // The record ends failed with the stored result.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(record["state"], json!("failed"), "{record:?}");
    assert_eq!(record["verdict"], json!("fail"));
    assert_eq!(record["commit"], json!(sha));
    // Exactly one `land.failed`, with the run's payload and no `verdict`
    // field (the kind is the verdict); no `land.passed`.
    let failed = find_inbox_events(&state_root, "land.failed");
    assert_eq!(
        failed.len(),
        1,
        "expected exactly one `land.failed` event, got {failed:?}"
    );
    let ev = &failed[0];
    assert_eq!(ev["payload"]["request_id"], json!(request_id));
    assert_eq!(ev["payload"]["commit"], json!(sha));
    assert_eq!(ev["payload"]["ref"], json!("main"));
    assert!(
        ev["payload"]["excerpt"]
            .as_str()
            .unwrap_or_default()
            .contains(error_line),
        "the `land.failed` excerpt does not carry the error line: {:?}",
        ev["payload"]["excerpt"]
    );
    assert!(
        ev["payload"].get("verdict").is_none(),
        "the kind is the verdict: {ev:?}"
    );
    assert!(
        find_inbox_events(&state_root, "land.passed").is_empty(),
        "a failing run must not announce `land.passed`"
    );
}

/// A finished `mode=check` run writes no land verdict to the inbox: the
/// run's only result event is `qa.finished`, so a `mode=check` run can
/// never merge or drop a head.
#[test]
fn a_finished_check_run_emits_no_land_verdict() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        QA_RIG_TOML,
        None,
    );
    let error_line = "boom: expected 1, got 2";
    let sha = commit_failing_check(&r, error_line);
    let state_root = r.dir.path().join("state");
    // Submit the check run: `submit` writes the record and emits the
    // `qa.requested` wake event itself.
    let request = QaRequest {
        mode: QaMode::Check,
        r#ref: Some("main".to_owned()),
        patch: None,
        jobs: vec!["ci".to_owned()],
        targets: vec![],
        project: "merge-train".to_owned(),
    };
    let request_id = submit(&state_root, &request).unwrap();
    let _reports = settle_qa(&r.cfg);
    // The record ends failed with the stored result.
    let record_path = state_root
        .join("state")
        .join("qa")
        .join(format!("{request_id}.json"));
    let record: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&record_path).unwrap()).unwrap();
    assert_eq!(record["state"], json!("failed"), "{record:?}");
    assert_eq!(record["verdict"], json!("fail"));
    assert_eq!(record["commit"], json!(sha));
    // Exactly one `qa.finished`, and no land verdict at all.
    let finished = find_inbox_events(&state_root, "qa.finished");
    assert_eq!(
        finished.len(),
        1,
        "expected exactly one `qa.finished` event, got {finished:?}"
    );
    let ev = &finished[0];
    assert_eq!(ev["payload"]["request_id"], json!(request_id));
    assert_eq!(ev["payload"]["verdict"], json!("fail"));
    assert_eq!(ev["payload"]["commit"], json!(sha));
    assert_eq!(ev["payload"]["mode"], json!("check"));
    assert!(
        find_inbox_events(&state_root, "land.passed").is_empty(),
        "a `mode=check` run must not announce `land.passed`"
    );
    assert!(
        find_inbox_events(&state_root, "land.failed").is_empty(),
        "a `mode=check` run must not announce `land.failed`"
    );
}

/// A `ci.passed` for a SHA that is not the head's recorded SHA changes
/// nothing: no merge call, and the head stays in the queue with its recorded
/// SHA, announced as `merge.train.queued`.
#[test]
fn a_ci_passed_for_a_stale_sha_merges_nothing() {
    let r = rig();
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and records the new head SHA.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for a different (stale) SHA changes nothing.
    let reports = r.ci_passed("T-1", 7, "stale-sha");
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    assert_eq!(reports[0].detail["position"], 1);
    // No merge call, and the head is still in the queue with its SHA.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("pr merge ")),
        "{}",
        r.gh_log()
    );
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], sha.as_str());
}

/// A rebase conflict drops the head (aborted, worktree left clean, recorded
/// in `state/merge-train/failed.json` with its reason) and prepares the next
/// head in the same run, announcing its `ci.requested`.
#[test]
fn a_rebase_conflict_drops_the_head_announces_merge_train_failed_and_prepares_the_next() {
    let r = rig();
    // T-1 (the head) and T-3 (the next-next) modify different files: no
    // conflict.
    let t1 = r.ticket_worktree("T-1");
    let t3 = r.ticket_worktree("T-3");
    // T-2 (the next) modifies README, which the base will also advance: a
    // rebase conflict.
    let t2 = r.worktree_path("T-2");
    git(
        &r.checkout,
        &[
            "worktree",
            "add",
            "-q",
            "-b",
            "fabricate/T-2",
            t2.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(t2.join("README"), "base T-2\n").unwrap();
    git(&t2, &["add", "."]);
    git(&t2, &["commit", "-q", "-m", "T-2: work"]);
    let t2_head = git(&t2, &["rev-parse", "HEAD"]);
    git(&t2, &["push", "-q", "origin", "fabricate/T-2"]);

    // The three approvals queue the pull requests in order; T-1 is the
    // head and is prepared (the base has not advanced yet, so no conflict).
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    let reports = r.pm_approved("T-2", 8, &t2_head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    let reports = r.pm_approved("T-3", 9, &t3);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 3);

    // The base advances README, so T-2's rebase will conflict.
    let _base = r.advance_base();

    // A `ci.passed` for T-1's recorded SHA merges T-1; preparing T-2 (the
    // new head) conflicts, so T-2 is dropped (recorded in failed.json) and
    // T-3 is prepared and announced in the same run, without another
    // approval.
    let reports = r.ci_passed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    // The announced head is T-3 (the next), not T-2.
    assert_eq!(reports[0].detail["ticket"], "T-3");
    assert_eq!(reports[0].detail["number"], 9);
    // T-2 is recorded in failed.json with its reason.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-2");
    assert_eq!(f[0]["number"], 8);
    assert!(!f[0]["reason"].as_str().unwrap_or("").is_empty(), "{f:?}");
    // T-2's worktree is left clean (the rebase was aborted).
    assert!(git(&t2, &["status", "--porcelain"]).is_empty());
    // The queue is now [T-3]; T-1 is merged, T-2 is dropped.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 9);
    // Only T-1 was merged.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"], "{log}");
}

/// A `ci.failed` for the head's recorded SHA drops the head (recorded in
/// `state/merge-train/failed.json`) and prepares the next head in the same
/// run, announcing its `ci.requested`.
#[test]
fn a_ci_failed_for_the_head_drops_it_and_prepares_the_next() {
    let r = rig();
    // Two ticket branches, pushed to origin.
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    // Approving T-1 prepares it (the head) and asks for CI.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.failed` for T-1's recorded SHA drops T-1 and prepares T-2.
    let reports = r.ci_failed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // T-1 is recorded in failed.json.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    // The queue is now [T-2]; T-1 is gone.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 8);
}

/// A `ci.timed_out` for the head's recorded SHA drops the head like a
/// `ci.failed` (the `failed.json` reason names the timed-out checks) and
/// prepares the next head in the same run, announcing its `ci.requested`.
#[test]
fn a_ci_timed_out_for_the_head_drops_it_and_prepares_the_next() {
    let r = rig();
    // Two ticket branches, pushed to origin.
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    // Approving T-1 prepares it (the head) and asks for CI.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.timed_out` for T-1's recorded SHA drops T-1 and prepares T-2.
    let reports = r.ci_timed_out("T-1", 7, &t1_sha, &["CI / test"]);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // T-1 is recorded in failed.json, naming the timed-out check.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    assert_eq!(f[0]["reason"], "ci timed out: CI / test");
    // The queue is now [T-2]; T-1 is gone.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 8);
}

/// A `ci.timed_out` for a SHA that is not the head's recorded SHA changes
/// nothing: no merge call and no re-preparation, the head stays in the
/// queue with its recorded SHA, announced as `merge.train.queued`, and
/// nothing is dropped.
#[test]
fn a_ci_timed_out_for_a_stale_sha_changes_nothing() {
    let r = rig();
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and records the new head SHA.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.timed_out` for a different (stale) SHA changes nothing.
    let reports = r.ci_timed_out("T-1", 7, "stale-sha", &["CI / test"]);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["ticket"], "T-1");
    assert_eq!(reports[0].detail["position"], 1);
    // No merge call and no re-preparation (no push of the head's branch).
    let log = r.gh_log();
    assert!(!log.lines().any(|l| l.starts_with("pr merge ")), "{log}");
    // The head is still in the queue with its recorded SHA, and nothing
    // was dropped.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 7);
    assert_eq!(q[0]["commit"], sha.as_str());
    assert!(r.failed().is_none(), "{:?}", r.failed());
}

/// After the merge train merges a head, a successful `[deploy]` hook runs in
/// the `[repo]` checkout, after the head is out of the queue, records its
/// output (the last 3 KB) in `state/merge-train/deploy/<number>.json`, and
/// announces `deploy.done` to the inbox — leaving the stage's announced
/// result (`pr.merged`) unchanged.
#[test]
fn a_deploy_hook_that_succeeds_runs_in_the_checkout_after_the_merge_and_announces_deploy_done() {
    // The hook prints about 4 KB of filler ending in a marker line, and
    // records its working directory and the queue file's contents at run
    // time (harmless to run with no arguments).
    let hook = r#"
here=$(dirname "$0")
echo "FIRST-FILLER"
i=0
while [ "$i" -lt 64 ]; do
  echo "filler-$i 0123456789012345678901234567890123456789012345678901234567890123456789012345678901234567890123456789"
  i=$((i+1))
done
echo "DEPLOY-MARKER"
echo "pwd=$PWD" > "$here/deploy-ran.txt"
if [ -f "$here/state/state/merge-train/queue.json" ]; then
  cat "$here/state/state/merge-train/queue.json" > "$here/deploy-queue.json"
else
  echo "(absent)" > "$here/deploy-queue.json"
fi
"#;
    let r = rig_deploy(hook, &[], None, None);
    // The rig carries the deploy hook script.
    assert!(r.deploy.is_some());
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the deploy hook
    // runs in the checkout after the merge.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The stage's announced result is unchanged: `pr.merged`.
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The hook ran in the `[repo]` checkout.
    let ran = std::fs::read_to_string(r.dir.path().join("deploy-ran.txt")).unwrap();
    let pwd = ran.lines().find(|l| l.starts_with("pwd=")).unwrap();
    assert_eq!(pwd, format!("pwd={}", r.checkout.display()));
    // The hook ran after the merge: the queue no longer holds the head.
    let queue = std::fs::read_to_string(r.dir.path().join("deploy-queue.json")).unwrap();
    let q: serde_json::Value = serde_json::from_str(&queue).unwrap();
    assert!(
        q.as_array().is_some_and(|a| a.is_empty()),
        "queue at hook run time: {queue}"
    );
    // The record: ticket, number, commit, ok, exit_code, timed_out,
    // output, and no per-target results (the legacy hook is not a
    // `[[deploy.targets]]` run).
    let rec = r.deploy_record(7).unwrap();
    assert_eq!(rec["ticket"], "T-1");
    assert_eq!(rec["number"], 7);
    assert_eq!(rec["commit"], sha.as_str());
    assert_eq!(rec["ok"], true);
    assert_eq!(rec["exit_code"], 0);
    assert_eq!(rec["timed_out"], false);
    assert_eq!(rec["targets"], json!([]));
    // The output is the last 3 KB: the marker (the end) is kept, the first
    // filler line (the beginning) is truncated away.
    let output = rec["output"].as_str().unwrap();
    assert!(output.contains("DEPLOY-MARKER"), "{output}");
    assert!(!output.contains("FIRST-FILLER"), "{output}");
    assert!(output.len() <= 3000, "output is {} bytes", output.len());
    // The `deploy.done` event, in the inbox, with ticket, number and commit.
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.done");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    assert_eq!(evs[0].payload["commit"], sha.as_str());
}

/// A `[deploy]` hook that exits non-zero is announced as `deploy.failed`
/// with `reason` `exit <code>` and the scrubbed output, recorded with
/// `ok: false` and the exit code, and the train still advances: the
/// announced result is the next head's `ci.requested`, and the merge is not
/// undone.
#[test]
fn a_deploy_hook_that_fails_announces_deploy_failed_with_the_reason_and_the_train_advances() {
    let hook = r#"
echo "deploy failed badly"
exit 3
"#;
    let r = rig_deploy(hook, &[], None, None);
    // Two heads: T-1 (the head) and T-2 (next).
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    // Approving T-1 prepares it (the head) and asks for CI.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.passed` for T-1's recorded SHA merges T-1; the deploy hook fails
    // (exit 3), and the train advances to T-2.
    let reports = r.ci_passed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is the next head's `ci.requested`, unchanged by
    // the failed deploy.
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // The record: ok false, exit code 3, not timed out, the output.
    let rec = r.deploy_record(7).unwrap();
    assert_eq!(rec["ticket"], "T-1");
    assert_eq!(rec["number"], 7);
    assert_eq!(rec["commit"], t1_sha.as_str());
    assert_eq!(rec["ok"], false);
    assert_eq!(rec["exit_code"], 3);
    assert_eq!(rec["timed_out"], false);
    assert!(
        rec["output"]
            .as_str()
            .unwrap()
            .contains("deploy failed badly"),
        "{rec:?}"
    );
    // The `deploy.failed` event, with the reason and the scrubbed output.
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.failed");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    assert_eq!(evs[0].payload["commit"], t1_sha.as_str());
    assert_eq!(evs[0].payload["reason"], "exit 3");
    assert!(
        evs[0].payload["output"]
            .as_str()
            .unwrap()
            .contains("deploy failed badly"),
        "{evs:?}"
    );
    // The merge was not undone: the forge merged T-1, and T-2 is the head.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"], "{log}");
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 8);
}

/// A `[deploy]` hook that runs longer than `[deploy] timeout_secs` is killed
/// (the watchdog's signal), announced as `deploy.failed` with `reason`
/// `timed_out`, and recorded with `ok: false`, `timed_out: true` and
/// `exit_code` null. The hook's process is gone afterwards.
#[test]
fn a_deploy_hook_that_times_out_is_killed_and_announces_deploy_failed() {
    // The hook records its own pid, then sleeps far longer than the timeout.
    // It is harmless to run with no arguments (the setup run).
    let hook = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo $$ > "$here/deploy-pid.txt"
exec sleep 300
"#;
    let r = rig_deploy(hook, &["run"], Some(1), None);
    let head = r.ticket_worktree("T-1");
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the deploy hook
    // runs, exceeds the 1s timeout, and is killed.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is unchanged: `pr.merged` (the queue ran dry).
    assert_eq!(reports[0].result, "pr.merged");
    // The record: ok false, timed out, no exit code.
    let rec = r.deploy_record(7).unwrap();
    assert_eq!(rec["ok"], false);
    assert_eq!(rec["timed_out"], true);
    assert!(rec["exit_code"].is_null(), "{rec:?}");
    // The `deploy.failed` event, with the `timed_out` reason.
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.failed");
    assert_eq!(evs[0].payload["reason"], "timed_out");
    // The hook's process (the recorded pid) is gone.
    let pid: u32 = std::fs::read_to_string(r.dir.path().join("deploy-pid.txt"))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    assert_eq!(ProcessId::of(pid).liveness(), Liveness::Gone);
}

/// The `[deploy]` hook runs as argv, never through a shell: arguments
/// containing shell syntax (`;`, `$`, quotes) are passed through literally,
/// not interpreted.
#[test]
fn a_deploy_hook_is_run_as_argv_without_a_shell() {
    // The hook prints its argument count and each argument, bracketed.
    let hook = r#"
echo "argc=$#"
for a in "$@"; do
  printf 'arg=[%s]\n' "$a"
done
"#;
    // Arguments with shell syntax: a `;`, a `$`, and quotes.
    let r = rig_deploy(hook, &["a;b", "$HOME", "it's \"q\""], None, None);
    let head = r.ticket_worktree("T-1");
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    // The output shows the three arguments passed literally, not through a
    // shell (no `;` splitting, no `$HOME` expansion, quotes intact).
    let rec = r.deploy_record(7).unwrap();
    let output = rec["output"].as_str().unwrap();
    assert!(output.contains("argc=3"), "{output}");
    assert!(output.contains("arg=[a;b]"), "{output}");
    assert!(output.contains("arg=[$HOME]"), "{output}");
    assert!(output.contains("arg=[it's \"q\"]"), "{output}");
    // A `deploy.done` (the hook exited 0).
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.done");
}

/// A secret printed by the `[deploy]` hook is scrubbed: the resolved value
/// of every `[secrets.*]` entry (the `[merge] token` names one) is replaced
/// by `[redacted]` in the record and the event, and the token is in no file
/// under the state root.
#[test]
fn a_secret_printed_by_the_deploy_hook_is_nowhere_in_the_record_or_event() {
    // The hook prints the token file's value, then exits 1.
    let hook = r#"
here=$(dirname "$0")
cat "$here/token"
echo "deploy output"
exit 1
"#;
    let r = rig_deploy(hook, &[], None, Some("super-secret-token-xyz"));
    let head = r.ticket_worktree("T-1");
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    // The record's output is scrubbed: `[redacted]`, not the token.
    let rec = r.deploy_record(7).unwrap();
    assert_eq!(rec["ok"], false);
    assert_eq!(rec["exit_code"], 1);
    let output = rec["output"].as_str().unwrap();
    assert!(output.contains("[redacted]"), "{output}");
    assert!(!output.contains("super-secret-token-xyz"), "{output}");
    // The event's output is scrubbed too.
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.failed");
    let ev_output = evs[0].payload["output"].as_str().unwrap();
    assert!(ev_output.contains("[redacted]"), "{ev_output}");
    assert!(!ev_output.contains("super-secret-token-xyz"), "{ev_output}");
    // The token is in no file under the state root.
    r.assert_token_not_in_state();
}

/// With no `[deploy]` section, or an empty `command`, nothing runs: no
/// record file, no `deploy.*` event, and the train behaves exactly as
/// before.
#[test]
fn no_deploy_hook_configured_runs_nothing_and_announces_no_deploy_event() {
    let gh = "here=$(dirname \"$0\")\necho \"$*\" >> \"$here/gh.log\"\n";
    let rigs = vec![rig(), rig_with(gh, "[deploy]\ncommand = []\n", None)];
    for r in rigs {
        let head = r.ticket_worktree("T-1");
        let reports = r.pm_approved("T-1", 7, &head);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].result, "ci.requested");
        let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
        let reports = r.ci_passed("T-1", 7, &sha);
        assert_eq!(reports.len(), 1, "{reports:?}");
        // The train behaves exactly as before: `pr.merged`.
        assert_eq!(reports[0].result, "pr.merged");
        // No deploy record, no deploy event.
        assert!(r.deploy_record(7).is_none(), "no record file");
        assert!(r.deploy_events().is_empty(), "no deploy.* event");
    }
}

/// A dropped head (a `ci.failed`) never runs the `[deploy]` hook: the hook's
/// marker file is never written, no record, no event, and
/// `merge.train.failed` is announced as before.
#[test]
fn a_dropped_head_runs_no_deploy_hook() {
    // The hook writes a marker file when it runs (only when given an
    // argument, so the setup run is a no-op).
    let hook = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "ran" > "$here/deploy-marker.txt"
"#;
    let r = rig_deploy(hook, &["run"], None, None);
    let head = r.ticket_worktree("T-1");
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.failed` for the head's recorded SHA drops it; no merge, no
    // deploy hook.
    let reports = r.ci_failed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    // The hook never ran: no marker file, no record, no event.
    assert!(
        !r.dir.path().join("deploy-marker.txt").exists(),
        "the deploy hook must not run for a dropped head"
    );
    assert!(r.deploy_record(7).is_none());
    assert!(r.deploy_events().is_empty());
    // The head is recorded in failed.json, as before.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
}

/// A merged head whose ticket is `GH-<n>` has its linked issue closed through
/// the forge right after the merge and before the `[deploy]` hook: the
/// announced result is still `pr.merged` with `ticket`, `number` and `commit`,
/// the `gh` log shows the close after the merge, the `gh.log` the deploy hook
/// saw already contains the close (the close ran before the hook), the hook
/// ran (`deploy.done`), and a successful close writes no failure record.
#[test]
fn a_merged_head_with_a_gh_ticket_closes_the_linked_issue_after_the_merge() {
    // The hook records the `gh.log` contents and the queue file at run time
    // (harmless to run with no arguments).
    let hook = r#"
here=$(dirname "$0")
if [ -f "$here/gh.log" ]; then
  cat "$here/gh.log" > "$here/deploy-gh.log"
else
  echo "(absent)" > "$here/deploy-gh.log"
fi
if [ -f "$here/state/state/merge-train/queue.json" ]; then
  cat "$here/state/state/merge-train/queue.json" > "$here/deploy-queue.json"
else
  echo "(absent)" > "$here/deploy-queue.json"
fi
"#;
    let r = rig_deploy(hook, &[], None, None);
    // The head's ticket is `GH-12` (pull request 7).
    let head = r.ticket_worktree("GH-12");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("GH-12", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges the head and closes
    // its linked issue, then runs the deploy hook.
    let reports = r.ci_passed("GH-12", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is unchanged: `pr.merged` with ticket, number and
    // commit.
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "GH-12");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The forge closed the linked issue (12) after it merged the pull request
    // (7), by rebase.
    let log = r.gh_log();
    let lines: Vec<&str> = log.lines().collect();
    let merge = lines
        .iter()
        .position(|l| *l == "pr merge 7 --repo o/n --rebase");
    let close = lines.iter().position(|l| *l == "issue close 12 --repo o/n");
    assert!(merge.is_some(), "no `pr merge` in the gh log: {log}");
    assert!(close.is_some(), "no `issue close` in the gh log: {log}");
    assert!(
        close.unwrap() > merge.unwrap(),
        "the close must come after the merge: {log}"
    );
    // The deploy hook saw the close in the `gh` log: the close ran before the
    // hook.
    let hook_log = std::fs::read_to_string(r.dir.path().join("deploy-gh.log")).unwrap();
    assert!(
        hook_log.contains("issue close 12 --repo o/n"),
        "the gh log the deploy hook saw must contain the close: {hook_log}"
    );
    // The hook ran (`deploy.done`).
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.done");
    // A successful close writes no failure record.
    assert!(r.close_failed_record(7).is_none(), "no close-failed record");
}

/// A failed issue close (a forge refusal) is recorded in
/// `state/merge-train/close-failed/<number>.json` with `ticket`, `number`
/// (the pull request's), `issue` and the scrubbed `reason`, and never
/// undoes the merge or stops the queue: the merge stays, the `[deploy]`
/// hook still runs, and the train advances to the next head's
/// `ci.requested` exactly as before.
#[test]
fn a_failed_issue_close_writes_the_record_keeps_the_merge_and_advances_the_train() {
    // The fake `gh` logs its args and refuses the issue close with a 403
    // that names the token.
    let gh = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'issue close') echo 'HTTP 403: Resource not accessible by personal access token (tok-403)' >&2; exit 1 ;;
esac
"#;
    // The deploy hook writes a marker when it runs (only when given an
    // argument, so the setup run is a no-op).
    let hook = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "ran" > "$here/deploy-marker.txt"
"#;
    let r = rig_deploy_gh(gh, hook, &["run"], None, Some("tok-403"));
    // Two heads: GH-12 (the head, pull request 7) and T-2 (next, pull
    // request 8).
    let t1 = r.ticket_worktree("GH-12");
    let t2 = r.ticket_worktree("T-2");
    // Approving GH-12 prepares it (the head) and asks for CI.
    let reports = r.pm_approved("GH-12", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.passed` for the head's recorded SHA merges it; the issue close
    // is refused, and the train advances to T-2.
    let reports = r.ci_passed("GH-12", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is the next head's `ci.requested`, unchanged by
    // the failed close.
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // The record: ticket, the pull request number, the issue number and the
    // scrubbed reason.
    let rec = r.close_failed_record(7).unwrap();
    assert_eq!(rec["ticket"], "GH-12");
    assert_eq!(rec["number"], 7);
    assert_eq!(rec["issue"], 12);
    let reason = rec["reason"].as_str().unwrap_or("");
    assert!(reason.contains("403"), "{reason}");
    assert!(reason.contains("[redacted]"), "{reason}");
    assert!(!reason.contains("tok-403"), "{reason}");
    // The merge stays: the forge merged the pull request.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"], "{log}");
    // The deploy hook still ran: its marker and `deploy.done`.
    assert!(
        r.dir.path().join("deploy-marker.txt").exists(),
        "the deploy hook must still run after a failed close"
    );
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.done");
    // The train advanced: the queue is now [T-2].
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 8);
    // The token is in no file under the state root.
    r.assert_token_not_in_state();
}

/// A merged head whose ticket is not `GH-<n>` with a positive integer
/// (`T-1`, `GH-x`, `GH-0`) closes nothing: the head still merges
/// (`pr.merged`), the forge is never asked to close an issue, and no
/// close-failed record is written.
#[test]
fn a_ticket_that_is_not_a_gh_number_makes_no_issue_close_call() {
    for ticket in ["T-1", "GH-x", "GH-0"] {
        let r = rig();
        let head = r.ticket_worktree(ticket);
        // Approving the head prepares it and asks for CI.
        let reports = r.pm_approved(ticket, 7, &head);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].result, "ci.requested");
        let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
        // A `ci.passed` for the head's recorded SHA merges it.
        let reports = r.ci_passed(ticket, 7, &sha);
        assert_eq!(reports.len(), 1, "{reports:?}");
        assert_eq!(reports[0].result, "pr.merged");
        assert_eq!(reports[0].detail["ticket"], ticket);
        // No issue close call, and no close-failed record.
        assert!(
            !r.gh_log().lines().any(|l| l.starts_with("issue close ")),
            "{ticket}: {}",
            r.gh_log()
        );
        assert!(
            r.close_failed_record(7).is_none(),
            "{ticket}: no close-failed record"
        );
    }
}

/// A dropped head never closes an issue: a `ci.failed` for the head's
/// recorded SHA drops a `GH-12` head (`merge.train.failed`, recorded in
/// `failed.json`) with no `issue close` call and no close-failed record.
#[test]
fn a_dropped_head_closes_no_issue() {
    let r = rig();
    let head = r.ticket_worktree("GH-12");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("GH-12", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.failed` for the head's recorded SHA drops it.
    let reports = r.ci_failed("GH-12", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    // The head is recorded in failed.json.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "GH-12");
    assert_eq!(f[0]["number"], 7);
    // No issue close call, and no close-failed record.
    assert!(
        !r.gh_log().lines().any(|l| l.starts_with("issue close ")),
        "{}",
        r.gh_log()
    );
    assert!(r.close_failed_record(7).is_none());
}

/// A merged head fast-forwards the `[repo]` checkout to the merged base:
/// with the checkout behind `origin/main` (the base advanced on the remote
/// through a throwaway worktree, so the checkout's local `main` is
/// untouched), the head is approved and merged, and the checkout is
/// fast-forwarded to `origin/main` — one `checkout.synced` in the inbox
/// with `ticket`, `number`, `commit` (the checkout's new HEAD SHA, equal to
/// `origin/main`) and `updated: true`, and the announced result is still
/// `pr.merged`.
#[test]
fn a_merged_head_fast_forwards_the_checkout_to_origin_main_and_announces_checkout_synced() {
    let r = rig();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Advance origin/main through a throwaway worktree, so the checkout's
    // local main is untouched (still at the base commit) and the checkout
    // is behind origin/main.
    let throwaway = r.dir.path().join("throwaway");
    git(
        &r.checkout,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            throwaway.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(throwaway.join("advance.txt"), "base advance\n").unwrap();
    git(&throwaway, &["add", "."]);
    git(&throwaway, &["commit", "-q", "-m", "base advance"]);
    git(&throwaway, &["push", "-q", "origin", "HEAD:main"]);
    let origin_main = r.origin_head("main");
    // The checkout is still at the base, behind origin/main.
    assert_ne!(git(&r.checkout, &["rev-parse", "HEAD"]), origin_main);
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the checkout is
    // fast-forwarded to origin/main before the train advances.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is unchanged: `pr.merged`.
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The checkout was fast-forwarded to origin/main: its HEAD is the
    // remote's main, still on branch main.
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]), origin_main);
    assert_eq!(
        git(&r.checkout, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "main"
    );
    // One `checkout.synced` in the inbox: ticket, number, the checkout's
    // new HEAD SHA, and `updated: true` (the HEAD moved).
    let evs = r.checkout_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "checkout.synced");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    assert_eq!(evs[0].payload["commit"], origin_main.as_str());
    assert_eq!(evs[0].payload["updated"], true);
}

/// With the checkout already at `origin/main`, the merge announces
/// `checkout.synced` with `updated: false` and `commit` the unchanged HEAD,
/// the announced result is still `pr.merged`, and the checkout is
/// untouched.
#[test]
fn a_checkout_already_at_origin_main_announces_checkout_synced_with_updated_false() {
    let r = rig();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // The checkout is already at origin/main.
    let before = git(&r.checkout, &["rev-parse", "HEAD"]);
    assert_eq!(before, r.origin_head("main"));
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the checkout is
    // already at origin/main, so the sync moves nothing.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is unchanged: `pr.merged`.
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The checkout is untouched: its HEAD is the unchanged one.
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]), before);
    // One `checkout.synced` in the inbox: `updated: false` (the HEAD did
    // not move) and `commit` the unchanged HEAD.
    let evs = r.checkout_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "checkout.synced");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    assert_eq!(evs[0].payload["commit"], before.as_str());
    assert_eq!(evs[0].payload["updated"], false);
}

/// A checkout that cannot be fast-forwarded (an unpushed local commit while
/// `origin/main` advanced) is left exactly as it was: the merge announces
/// `checkout.sync.failed` with `ticket`, `number` and a scrubbed `reason`
/// including git's message, the merge stays (the `gh` log shows
/// `pr merge`), and the train advances to the next head's `ci.requested`.
#[test]
fn a_diverged_checkout_is_left_untouched_announces_checkout_sync_failed_and_the_train_advances() {
    let r = rig();
    // Two ticket branches, pushed to origin, so both can be prepared.
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    // Advance origin/main through a throwaway worktree, so the checkout's
    // local main is untouched by the advance...
    let throwaway = r.dir.path().join("throwaway");
    git(
        &r.checkout,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            throwaway.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(throwaway.join("advance.txt"), "base advance\n").unwrap();
    git(&throwaway, &["add", "."]);
    git(&throwaway, &["commit", "-q", "-m", "base advance"]);
    git(&throwaway, &["push", "-q", "origin", "HEAD:main"]);
    // ...and give the checkout an unpushed local commit, so the checkout's
    // main and origin/main have diverged.
    std::fs::write(r.checkout.join("local.txt"), "local\n").unwrap();
    git(&r.checkout, &["add", "."]);
    git(&r.checkout, &["commit", "-q", "-m", "local"]);
    let local_head = git(&r.checkout, &["rev-parse", "HEAD"]);
    assert_ne!(local_head, r.origin_head("main"));
    // Approving T-1 prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.passed` for T-1's recorded SHA merges T-1; the checkout cannot
    // be fast-forwarded, so the sync fails and the train advances to T-2.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The train advanced: the next head's `ci.requested` is announced.
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // The merge stays: the forge merged 7.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(
        merges,
        vec!["pr merge 7 --repo o/n --rebase"],
        "{}",
        r.gh_log()
    );
    // The checkout is left exactly as it was: HEAD and worktree.
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]), local_head);
    assert_eq!(
        std::fs::read_to_string(r.checkout.join("local.txt")).unwrap(),
        "local\n"
    );
    // One `checkout.sync.failed` in the inbox: ticket, number and a
    // scrubbed reason including git's message; no `checkout.synced`.
    let evs = r.checkout_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "checkout.sync.failed");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    let reason = evs[0].payload["reason"].as_str().unwrap_or("");
    assert!(reason.contains("fast-forward"), "{reason}");
}

/// A dropped head never syncs the checkout: a `ci.failed` for the head's
/// recorded SHA drops it (`merge.train.failed`, recorded in
/// `failed.json`), emits neither `checkout.synced` nor
/// `checkout.sync.failed`, and leaves the checkout untouched.
#[test]
fn a_dropped_head_announces_no_checkout_sync_event() {
    let r = rig();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Advance origin/main through a throwaway worktree, so a (wrong) sync
    // would have moved the checkout.
    let throwaway = r.dir.path().join("throwaway");
    git(
        &r.checkout,
        &[
            "worktree",
            "add",
            "-q",
            "--detach",
            throwaway.to_str().unwrap(),
            "main",
        ],
    );
    std::fs::write(throwaway.join("advance.txt"), "base advance\n").unwrap();
    git(&throwaway, &["add", "."]);
    git(&throwaway, &["commit", "-q", "-m", "base advance"]);
    git(&throwaway, &["push", "-q", "origin", "HEAD:main"]);
    let base_head = git(&r.checkout, &["rev-parse", "HEAD"]);
    assert_ne!(base_head, r.origin_head("main"));
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.failed` for the head's recorded SHA drops it.
    let reports = r.ci_failed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    // The head is recorded in failed.json.
    let f = r.failed().unwrap();
    assert_eq!(f.len(), 1, "{f:?}");
    assert_eq!(f[0]["ticket"], "T-1");
    assert_eq!(f[0]["number"], 7);
    // No checkout sync event, and the checkout is untouched.
    assert!(r.checkout_events().is_empty());
    assert_eq!(git(&r.checkout, &["rev-parse", "HEAD"]), base_head);
}

/// A merged head wakes the backlog feeder: with `[backlog] enabled` and a
/// route matching `backlog.check`, the train emits `backlog.check` to the
/// inbox directly (an empty payload) after the checkout sync, and the
/// announced result is unchanged (`pr.merged` with `ticket`, `number` and
/// `commit`).
#[test]
fn a_merged_head_wakes_the_backlog_feeder_with_a_backlog_check() {
    let r = rig_backlog(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[backlog]\nenabled = true\n",
        None,
    );
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is unchanged: `pr.merged` with ticket, number
    // and commit.
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The merge woke the feeder: one `backlog.check` with an empty payload.
    let evs = r.backlog_check_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].payload, json!({}));
}

/// Without `[backlog] enabled` (the default), a merged head wakes nothing:
/// no `backlog.check` in the inbox, and the announced result is unchanged.
#[test]
fn a_merged_head_with_a_disabled_backlog_wakes_nothing() {
    let r = rig();
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    // No `backlog.check` in the inbox.
    assert!(r.backlog_check_events().is_empty());
}

/// A dropped head never wakes the backlog feeder: even with `[backlog]
/// enabled` and a route matching `backlog.check`, a `ci.failed` for the
/// head's recorded SHA drops it (`merge.train.failed`) and emits no
/// `backlog.check`.
#[test]
fn a_dropped_head_wakes_no_backlog_feeder() {
    let r = rig_backlog(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[backlog]\nenabled = true\n",
        None,
    );
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.failed` for the head's recorded SHA drops it.
    let reports = r.ci_failed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.failed");
    // No `backlog.check` in the inbox.
    assert!(r.backlog_check_events().is_empty());
}

/// With `[backlog] enabled` but no route matching `backlog.check`, a
/// merged head emits nothing: no `backlog.check` in the inbox, and the
/// announced result is unchanged.
#[test]
fn a_merged_head_without_a_backlog_check_route_emits_nothing() {
    let r = rig_with(
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
"#,
        "[backlog]\nenabled = true\n",
        None,
    );
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "pr.merged");
    // No `backlog.check` in the inbox.
    assert!(r.backlog_check_events().is_empty());
}

/// After the merge train merges a head, a `[[deploy.targets]]` `staging`
/// target (`adapter = "local"`) runs its deploy in the checkout, then runs
/// its `verify` with `FABRICATE_DEPLOY_URL` set to the target's `url`; when
/// the verify fails, the target is recorded as failed, `deploy.failed` is
/// announced with `target`, and the target's `rollback` runs (its exit
/// recorded) — the merge is not undone and the queue advances.
#[test]
fn staging_deploy_runs_verify_against_staging_url_and_failed_verify_rolls_back() {
    // The deploy writes a marker and exits 0 (harmless to run with no
    // arguments).
    let deploy = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "deploy ran"
echo "deploy-marker" > "$here/deploy-marker.txt"
"#;
    // The verify records the `FABRICATE_DEPLOY_URL` it saw, fails when it
    // is not the expected url (its first argument), and otherwise fails on
    // purpose (the deploy is up but the health check fails).
    let verify = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
expected="$1"
echo "url=$FABRICATE_DEPLOY_URL" > "$here/verify-url.txt"
if [ "$FABRICATE_DEPLOY_URL" != "$expected" ]; then
  echo "wrong url: $FABRICATE_DEPLOY_URL (expected $expected)"
  exit 2
fi
echo "verify failed on purpose"
exit 1
"#;
    // The rollback writes a marker and exits 0 (harmless to run with no
    // arguments).
    let rollback = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "rollback ran"
echo "rollback-marker" > "$here/rollback-marker.txt"
"#;
    let url = "https://staging.example.com";
    let r = rig_deploy_targets(&[TargetSpec {
        name: "staging",
        deploy: TargetScript {
            body: deploy,
            args: &["run"],
        },
        url: Some(url),
        verify: Some(TargetScript {
            body: verify,
            args: &[url],
        }),
        auto_promote: false,
        rollback: Some(TargetScript {
            body: rollback,
            args: &["run"],
        }),
    }]);
    // Two heads: T-1 (the head, pull request 7) and T-2 (next, pull
    // request 8).
    let t1 = r.ticket_worktree("T-1");
    let t2 = r.ticket_worktree("T-2");
    // Approving T-1 prepares it (the head) and asks for CI.
    let reports = r.pm_approved("T-1", 7, &t1);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let t1_sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // Approving T-2 queues it at position 2.
    let reports = r.pm_approved("T-2", 8, &t2);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "merge.train.queued");
    assert_eq!(reports[0].detail["position"], 2);
    // A `ci.passed` for T-1's recorded SHA merges T-1; the staging target's
    // deploy runs, its verify fails, and the rollback runs. The train
    // advances to T-2.
    let reports = r.ci_passed("T-1", 7, &t1_sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The announced result is the next head's `ci.requested`, unchanged by
    // the failed deploy/verify.
    assert_eq!(reports[0].result, "ci.requested");
    assert_eq!(reports[0].detail["ticket"], "T-2");
    // The staging deploy ran in the checkout.
    assert!(
        r.dir.path().join("deploy-marker.txt").exists(),
        "the staging deploy must run"
    );
    // The verify ran against the staging url.
    let verify_url = std::fs::read_to_string(r.dir.path().join("verify-url.txt")).unwrap();
    assert_eq!(verify_url.trim(), format!("url={url}"), "{verify_url:?}");
    // The rollback ran after the failed verify.
    assert!(
        r.dir.path().join("rollback-marker.txt").exists(),
        "the staging rollback must run after the failed verify"
    );
    // The record: the run failed, the staging target is failed, the
    // rollback exit recorded.
    let rec = r.deploy_record(7).unwrap();
    assert_eq!(rec["ticket"], "T-1");
    assert_eq!(rec["number"], 7);
    assert_eq!(rec["commit"], t1_sha.as_str());
    assert_eq!(rec["ok"], false);
    let target = &rec["targets"][0];
    assert_eq!(target["name"], "staging");
    assert_eq!(target["ok"], false);
    assert!(
        target["reason"].as_str().is_some_and(|s| !s.is_empty()),
        "{target:?}"
    );
    assert_eq!(target["rollback_exit"], 0);
    // The `deploy.failed` event, with `target`, a reason and the scrubbed
    // output; no `deploy.done`.
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.failed");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    assert_eq!(evs[0].payload["commit"], t1_sha.as_str());
    assert_eq!(evs[0].payload["target"], "staging");
    assert!(
        evs[0].payload["reason"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{evs:?}"
    );
    // The verify step failed, so the reason is prefixed `verify`.
    assert!(
        evs[0].payload["reason"]
            .as_str()
            .is_some_and(|s| s.starts_with("verify")),
        "{evs:?}"
    );
    assert!(
        evs[0].payload["output"]
            .as_str()
            .is_some_and(|s| !s.is_empty()),
        "{evs:?}"
    );
    // The merge was not undone: the forge merged T-1.
    let log = r.gh_log();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge ")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"], "{log}");
    // The queue advanced: T-2 is now the head.
    let q = r.queue().unwrap();
    assert_eq!(q.len(), 1, "{q:?}");
    assert_eq!(q[0]["number"], 8);
}

/// After the merge train merges a head, a `[[deploy.targets]]` `staging`
/// target (`adapter = "local"`, `auto_promote = false`) runs its deploy in
/// the checkout, then runs its `verify` with `FABRICATE_DEPLOY_URL` set to
/// the target's `url`; when the verify passes, the target is recorded as
/// passed and `deploy.done` is announced with `target` `staging`. Because
/// `auto_promote` is false and a later target exists, the run stops there:
/// the `production` target does not run, and the record's
/// `promotion_waiting` holds the next target's name (`production`).
#[test]
fn a_passing_staging_deploy_stops_and_records_the_next_target_in_promotion_waiting() {
    // The staging deploy writes a marker and exits 0 (harmless to run with
    // no arguments).
    let deploy = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "staging deploy ran"
echo "staging-deploy-marker" > "$here/staging-deploy-marker.txt"
"#;
    // The staging verify records the `FABRICATE_DEPLOY_URL` it saw and
    // exits 0 (harmless to run with no arguments).
    let verify = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "$FABRICATE_DEPLOY_URL" > "$here/staging-verify-url.txt"
"#;
    // The production deploy writes a marker and exits 0 (it must not run).
    let production = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "production deploy ran"
echo "production-deploy-marker" > "$here/production-deploy-marker.txt"
"#;
    let url = "https://staging.example";
    let r = rig_deploy_targets(&[
        TargetSpec {
            name: "staging",
            deploy: TargetScript {
                body: deploy,
                args: &["run"],
            },
            url: Some(url),
            verify: Some(TargetScript {
                body: verify,
                args: &["run"],
            }),
            auto_promote: false,
            rollback: None,
        },
        TargetSpec {
            name: "production",
            deploy: TargetScript {
                body: production,
                args: &["run"],
            },
            url: None,
            verify: None,
            auto_promote: false,
            rollback: None,
        },
    ]);
    // The ticket's branch, pushed to origin, so the head can be prepared.
    let head = r.ticket_worktree("T-1");
    // Approving the head prepares it and asks for CI.
    let reports = r.pm_approved("T-1", 7, &head);
    assert_eq!(reports.len(), 1, "{reports:?}");
    assert_eq!(reports[0].result, "ci.requested");
    let sha = reports[0].detail["commit"].as_str().unwrap().to_owned();
    // A `ci.passed` for the head's recorded SHA merges it; the staging
    // target's deploy and verify pass, and the run stops before production.
    let reports = r.ci_passed("T-1", 7, &sha);
    assert_eq!(reports.len(), 1, "{reports:?}");
    // The stage's announced result is unchanged: `pr.merged`.
    assert_eq!(reports[0].result, "pr.merged");
    let d = &reports[0].detail;
    assert_eq!(d["ticket"], "T-1");
    assert_eq!(d["number"], 7);
    assert_eq!(d["commit"], sha.as_str());
    // The staging deploy ran in the checkout.
    assert!(
        r.dir.path().join("staging-deploy-marker.txt").exists(),
        "the staging deploy must run"
    );
    // The verify ran against the staging url.
    let verify_url = std::fs::read_to_string(r.dir.path().join("staging-verify-url.txt")).unwrap();
    assert_eq!(verify_url.trim(), url, "{verify_url:?}");
    // The production target did not run: `auto_promote` is false and a
    // later target exists, so the run stopped at staging.
    assert!(
        !r.dir.path().join("production-deploy-marker.txt").exists(),
        "the production target must not run"
    );
    // The record: the run passed, the staging target is passed, and
    // `promotion_waiting` holds the next target's name (production).
    let rec = r.deploy_record(7).unwrap();
    assert_eq!(rec["ticket"], "T-1");
    assert_eq!(rec["number"], 7);
    assert_eq!(rec["commit"], sha.as_str());
    assert_eq!(rec["ok"], true);
    assert_eq!(rec["promotion_waiting"], "production");
    let targets = rec["targets"].as_array().unwrap();
    assert_eq!(targets.len(), 1, "{rec:?}");
    let target = &targets[0];
    assert_eq!(target["name"], "staging");
    assert_eq!(target["ok"], true);
    assert_eq!(target["reason"], "");
    assert_eq!(target["rollback_exit"], serde_json::Value::Null);
    // The `deploy.done` event names the staging target; no `deploy.failed`.
    let evs = r.deploy_events();
    assert_eq!(evs.len(), 1, "{evs:?}");
    assert_eq!(evs[0].kind, "deploy.done");
    assert_eq!(evs[0].payload["ticket"], "T-1");
    assert_eq!(evs[0].payload["number"], 7);
    assert_eq!(evs[0].payload["commit"], sha.as_str());
    assert_eq!(evs[0].payload["target"], "staging");
}
