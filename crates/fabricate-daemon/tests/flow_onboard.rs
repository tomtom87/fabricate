#![cfg(unix)]
//! Flow scenario: the `fabricated onboard` CLI (specs/repo-onboarding-cli.md,
//! GH-104, L18c). A git repo with a bare `origin` and a fake `gh` standing
//! in for GitHub: `fabricated onboard <repo>` probes the repo, writes the
//! Onboarding Report and the proposed config under
//! `<state_root>/onboarding/`, and prints a JSON summary; with `--pr` it
//! commits them on a new branch `fabricate/onboarding`, pushes only that
//! branch, and opens the Onboarding PR through the forge — never mutating
//! the repo's working tree, branch, HEAD or the base branch.

mod common;

use std::path::PathBuf;

use common::*;
use serde_json::json;

/// The fake GitHub: logs every call, answers `pr list` with no open pull
/// request, and prints the pull request URL for `pr create`.
const GH: &str = r#"
here=$(dirname "$0")
[ "$#" -eq 0 ] && exit 0
echo "$*" >> "$here/gh.log"
case "$1 $2" in
  'pr list') echo '[]' ;;
  'pr create') echo 'https://github.example/o/demo/pull/1' ;;
esac
"#;

struct Onboard {
    dir: tempfile::TempDir,
    cfg: PathBuf,
    repo: PathBuf,
    /// The full SHA of the repo's one commit.
    original: String,
}

impl Onboard {
    fn state_root(&self) -> PathBuf {
        self.dir.path().join("state")
    }

    fn tools(&self) -> PathBuf {
        self.dir.path().join("tools")
    }

    /// The fake `gh`'s log: one entry per call, its arguments space-
    /// joined (a `pr create` entry spans the report's lines).
    fn gh_log(&self) -> String {
        std::fs::read_to_string(self.tools().join("gh.log")).unwrap_or_default()
    }

    /// The branch names on `origin`, sorted.
    fn origin_heads(&self) -> Vec<String> {
        let mut heads = git(&self.repo, &["ls-remote", "--heads", "origin"])
            .lines()
            .filter_map(|l| l.split_whitespace().nth(1).map(str::to_owned))
            .collect::<Vec<_>>();
        heads.sort();
        heads
    }

    /// The SHA `origin` points `r` at; empty when the ref is absent.
    fn origin_ref(&self, r: &str) -> String {
        git(&self.repo, &["ls-remote", "origin", r])
            .split_whitespace()
            .next()
            .unwrap_or_default()
            .to_owned()
    }
}

/// The rig: a git repo on `main` with one commit, a bare repo as its
/// `origin` with `main` pushed, the fake `gh` under `[tools] gh`, and a
/// config with `[repo] checkout` = the repo, `forge = "github"`, owner
/// and name, the merge author, a temp state root, and one
/// `[[qa.checks]]` that exits 0.
fn rig() -> Onboard {
    let dir = tempfile::tempdir().unwrap();

    // The git repo on `main` with one commit.
    let repo = dir.path().join("repo");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("README"), "hello\n").unwrap();
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "init"]);
    let original = git(&repo, &["rev-parse", "HEAD"]);

    // The bare repo as its `origin`, with `main` pushed.
    git(
        dir.path(),
        &["init", "--bare", "-q", "-b", "main", "origin.git"],
    );
    git(
        &repo,
        &[
            "remote",
            "add",
            "origin",
            dir.path().join("origin.git").to_str().unwrap(),
        ],
    );
    git(&repo, &["push", "-q", "origin", "main"]);

    // The fake `gh`.
    let tools = dir.path().join("tools");
    std::fs::create_dir(&tools).unwrap();
    script(&tools, "gh", GH);

    let cfg = dir.path().join("fabricate.toml");
    std::fs::write(
        &cfg,
        r#"
[factory]
name = "flow-onboard"
state_root = "state"

[repo]
forge = "github"
owner = "o"
name = "demo"
checkout = "repo"

[merge]
author_name = "Fabricate Bot"
author_email = "bot@example.com"

[tools]
gh = "tools/gh"

[[qa.checks]]
name = "ok"
command = ["sh", "-c", "exit 0"]
"#,
    )
    .unwrap();

    Onboard {
        dir,
        cfg,
        repo,
        original,
    }
}

/// The acceptance test: `fabricated onboard <repo>` probes the repo,
/// writes `<state_root>/onboarding/report.md` and `fabricate.toml`, and
/// prints the JSON summary with `pr` null — the forge is never called and
/// nothing is pushed; `fabricated onboard <repo> --pr` opens the
/// Onboarding PR on `fabricate/onboarding` — `ONBOARDING.md` (the report)
/// and `fabricate.toml` (the proposal; the repo had none) — through the
/// fake `gh` against `main`, leaving the repo's working tree, branch and
/// HEAD and `origin`'s `main` unchanged and the scratch worktree removed.
#[test]
fn onboard_cli_writes_report_and_opens_onboarding_pr() {
    let f = rig();
    let repo = f.repo.to_str().unwrap();
    let onboarding = f.state_root().join("onboarding");
    let baseline = onboarding.join("baseline.json");
    let report = onboarding.join("report.md");
    let proposed = onboarding.join("fabricate.toml");

    // `fabricated onboard <repo>`: the probe, the files, the summary.
    let v = json(&run(&f.cfg, &["onboard", repo]));
    assert_eq!(
        v["commit"],
        json!(f.original),
        "the summary did not probe the repo's HEAD"
    );
    assert_eq!(v["profile"], json!("qa-only"));
    assert_eq!(
        v["checks"],
        json!([{ "name": "ok", "status": "verified" }]),
        "the summary does not carry the probed check"
    );
    assert_eq!(
        v["baseline"],
        json!(baseline.display().to_string()),
        "the summary's baseline is not the Day-0 baseline path"
    );
    assert_eq!(
        v["report"],
        json!(report.display().to_string()),
        "the summary's report is not the report path"
    );
    assert_eq!(
        v["proposed_config"],
        json!(proposed.display().to_string()),
        "the summary's proposed_config is not the proposed config path"
    );
    assert!(
        v.get("pr").is_some_and(|p| p.is_null()),
        "without --pr the summary's pr must be null: {v}"
    );

    // report.md is the printed report and names the Day-0 baseline.
    let report_text = std::fs::read_to_string(&report)
        .unwrap_or_else(|e| panic!("report.md is missing at {}: {e}", report.display()));
    assert!(
        report_text.contains("Day-0 baseline:"),
        "report.md does not name the Day-0 baseline:\n{report_text}"
    );
    assert!(
        report_text.contains(&format!("Day-0 baseline: {}", baseline.display())),
        "report.md does not name the Day-0 baseline path:\n{report_text}"
    );

    // fabricate.toml exists and parses with the config loader.
    let toml_text = std::fs::read_to_string(&proposed)
        .unwrap_or_else(|e| panic!("fabricate.toml is missing at {}: {e}", proposed.display()));
    fabricate_core::config::Config::from_toml_str(&toml_text)
        .unwrap_or_else(|e| panic!("the proposed fabricate.toml does not parse: {e}\n{toml_text}"));

    // No --pr: the forge was not called and origin has only main.
    assert!(
        f.gh_log().is_empty(),
        "the fake gh was called without --pr: {}",
        f.gh_log()
    );
    assert_eq!(f.origin_heads(), vec!["refs/heads/main"]);

    // `fabricated onboard <repo> --pr`: the Onboarding PR.
    let v = json(&run(&f.cfg, &["onboard", repo, "--pr"]));
    assert_eq!(
        v["pr"]["branch"],
        json!("fabricate/onboarding"),
        "the PR is not on fabricate/onboarding: {v}"
    );
    assert_eq!(
        v["pr"]["url"],
        json!("https://github.example/o/demo/pull/1"),
        "the PR url is not the forge's: {v}"
    );
    assert_eq!(
        v["pr"]["number"],
        json!(1),
        "the PR number is not the forge's: {v}"
    );
    assert_eq!(
        v["pr"]["reused"],
        json!(false),
        "no open PR existed to reuse: {v}"
    );

    // origin has the onboarding branch; main still points at the
    // original commit.
    assert_eq!(
        f.origin_heads(),
        vec!["refs/heads/fabricate/onboarding", "refs/heads/main"]
    );
    assert_eq!(
        f.origin_ref("refs/heads/main"),
        f.original,
        "origin's main moved: the base branch was pushed"
    );
    let pr_sha = f.origin_ref("refs/heads/fabricate/onboarding");
    assert!(
        !pr_sha.is_empty(),
        "origin has no fabricate/onboarding branch"
    );

    // The branch's tree carries ONBOARDING.md (the report) and
    // fabricate.toml (the proposal; the repo had none).
    let tree = git(&f.repo, &["ls-tree", "--name-only", &pr_sha]);
    let names: Vec<&str> = tree.lines().collect();
    assert!(
        names.contains(&"ONBOARDING.md"),
        "the onboarding branch has no ONBOARDING.md: {tree}"
    );
    assert!(
        names.contains(&"fabricate.toml"),
        "the onboarding branch has no fabricate.toml: {tree}"
    );
    let onboarding_md = git(&f.repo, &["show", &format!("{pr_sha}:ONBOARDING.md")]);
    assert!(
        onboarding_md.contains("Day-0 baseline:"),
        "ONBOARDING.md does not name the Day-0 baseline:\n{onboarding_md}"
    );
    assert_eq!(
        onboarding_md,
        report_text.trim(),
        "ONBOARDING.md differs from report.md"
    );
    let pr_toml = git(&f.repo, &["show", &format!("{pr_sha}:fabricate.toml")]);
    assert_eq!(
        pr_toml,
        toml_text.trim(),
        "the branch's fabricate.toml differs from the proposed config"
    );

    // The repo is untouched: a clean tree, the same branch, the same
    // HEAD.
    assert_eq!(
        git(&f.repo, &["status", "--porcelain"]),
        "",
        "the repo's working tree changed"
    );
    assert_eq!(
        git(&f.repo, &["rev-parse", "--abbrev-ref", "HEAD"]),
        "main",
        "the repo's branch changed"
    );
    assert_eq!(
        git(&f.repo, &["rev-parse", "HEAD"]),
        f.original,
        "the repo's HEAD changed"
    );

    // The scratch worktree is gone.
    let scratch = f.state_root().join("worktrees").join("onboard-pr");
    assert!(
        !scratch.exists(),
        "the scratch worktree was not removed: {}",
        scratch.display()
    );

    // The forge opened the PR against main from fabricate/onboarding.
    let log = f.gh_log();
    assert!(
        log.contains("pr create"),
        "the fake gh was not called with `pr create`: {log}"
    );
    assert!(
        log.contains("--base main"),
        "the PR was not opened against main: {log}"
    );
    assert!(
        log.contains("--head fabricate/onboarding"),
        "the PR head is not fabricate/onboarding: {log}"
    );
}

/// A path that is not a git repository fails and writes nothing:
/// `fabricated onboard <dir>` exits non-zero and
/// `<state_root>/onboarding/report.md` is not created.
#[test]
fn onboard_cli_non_git_path_fails_and_writes_nothing() {
    let f = rig();
    let not_git = f.dir.path().join("not-git");
    std::fs::create_dir(&not_git).unwrap();
    let out = run_raw(&f.cfg, &["onboard", not_git.to_str().unwrap()]);
    assert!(
        !out.status.success(),
        "onboard of a non-git dir must fail: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        !f.state_root().join("onboarding").join("report.md").exists(),
        "a failed onboard must not write report.md"
    );
}
