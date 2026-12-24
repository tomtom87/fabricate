#![cfg(unix)]
//! The forge adapter interface and its GitHub implementation, driven by
//! the `gh` CLI. A fake `gh` script stands in for GitHub.

mod common;
use common::script;

use std::path::Path;

use fabricate_core::config::{Config, MergeMethod};
use fabricate_core::forge::{
    forge_for, CiCheck, CiCheckEntry, CiCheckOutcome, CiStatus, Forge, ForgeError, Issue,
    ListedIssue, PullRequest, PullRequestSpec, RepoRef,
};

struct Rig {
    dir: tempfile::TempDir,
    cfg: Config,
}

/// `gh_body` is the fake gh. It gets the args on stdin-less argv.
fn rig(forge: &str, gh_body: &str, token: Option<&str>) -> Rig {
    let dir = tempfile::tempdir().unwrap();
    let gh = script(dir.path(), "gh", gh_body);
    let tokfile = dir.path().join("token");
    if let Some(t) = token {
        std::fs::write(&tokfile, format!("{t}\n")).unwrap();
    }
    let toml = format!(
        r#"
[factory]
name = "forge"
state_root = "{root}/state"

[repo]
forge = "{forge}"
owner = "o"
name = "n"
checkout = "{root}"

[tools]
gh = "{gh}"

[merge]
token = "forge_token"

[secrets.forge_token]
file = "{tok}"
"#,
        root = dir.path().display(),
        gh = gh.display(),
        tok = tokfile.display(),
    );
    Rig {
        cfg: Config::from_toml_str(&toml).unwrap(),
        dir,
    }
}

fn spec() -> PullRequestSpec {
    PullRequestSpec {
        repo: RepoRef {
            owner: "o".into(),
            name: "n".into(),
        },
        head: "fabricate/T-1".into(),
        base: "main".into(),
        title: "T-1: Add two numbers".into(),
        body: "Behaviour: add.".into(),
    }
}

const LOG: &str = r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
[ -n "$GH_TOKEN" ] && echo token-set >> "$here/gh.log"
"#;

/// `RepoRef::from_config` is the single way the issue fetch and the merge
/// push/PR step build the ref the forge gets, so the forge sees the
/// configured `[repo]` owner and name, and a config without `[repo]` has no
/// ref to build. The helper reads the configured `[repo]`, and both call
/// sites build the ref through it rather than cloning `cfg.repo`'s fields.
#[test]
fn repo_ref_from_config_reads_the_configured_repo() {
    // The helper reads the configured `[repo]` owner and name.
    let r = rig("github", "exit 0", None);
    assert_eq!(
        RepoRef::from_config(&r.cfg),
        Some(RepoRef {
            owner: "o".into(),
            name: "n".into(),
        })
    );
    // A config without a `[repo]` table has no configured repo.
    let bare = Config::from_toml_str(&format!(
        "[factory]\nname = \"bare\"\nstate_root = \"{}\"\n",
        r.dir.path().display()
    ))
    .unwrap();
    assert_eq!(RepoRef::from_config(&bare), None);

    // The issue fetch and the merge push/PR step build the ref through the
    // helper, so the forge gets the same owner and name. `repo.owner` marks
    // the old field-clone; the other `[repo]` reads in these files bind a
    // different name, so it is a safe marker for it.
    for file in ["issue_source.rs", "merge.rs"] {
        let src =
            std::fs::read_to_string(Path::new(env!("CARGO_MANIFEST_DIR")).join("src").join(file))
                .unwrap();
        assert!(
            src.contains("RepoRef::from_config"),
            "{file} must build the ref through RepoRef::from_config"
        );
        assert!(
            !src.contains("repo.owner"),
            "{file} must not clone cfg.repo's fields into the ref"
        );
    }
}

#[test]
fn the_github_adapter_opens_a_pull_request_with_gh_and_the_referenced_token() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'pr list') echo '[]';; 'pr create') echo 'https://github.com/o/n/pull/7';; esac"
        ),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    assert_eq!(f.name(), "github");
    assert_eq!(f.find_open(&spec().repo, "fabricate/T-1").unwrap(), None);
    let pr = f.open(&spec()).unwrap();
    assert_eq!(
        pr,
        PullRequest {
            number: Some(7),
            url: "https://github.com/o/n/pull/7".into()
        }
    );
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains("pr list --repo o/n --head fabricate/T-1"),
        "{log}"
    );
    assert!(log.contains("--repo o/n"), "{log}");
    assert!(log.contains("--head fabricate/T-1 --base main"), "{log}");
    assert!(log.contains("--title T-1: Add two numbers"), "{log}");
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// A process can already have a `GH_TOKEN` (or `GITHUB_TOKEN`) in its
/// environment. `[merge] token` must still win: the child `gh` sees the
/// referenced secret, not the inherited value. This is the path a factory
/// uses when the operator names a token by file or env, rather than
/// signing `gh` in for the process.
#[test]
fn a_referenced_token_overrides_an_inherited_gh_token() {
    let r = rig(
        "github",
        r#"
here=$(dirname "$0")
echo "$*" >> "$here/gh.log"
case "$GH_TOKEN" in
  inherited-bad) echo inherited >> "$here/gh.log"; exit 1 ;;
  tok-from-file) echo from-file >> "$here/gh.log" ;;
  *) echo "token-unexpected" >> "$here/gh.log"; exit 1 ;;
esac
echo '[]'
"#,
        Some("tok-from-file"),
    );
    let mut env = EnvGuard::lock();
    env.set("GH_TOKEN", "inherited-bad");
    env.set("GITHUB_TOKEN", "inherited-bad");
    assert_eq!(
        forge_for(&r.cfg)
            .unwrap()
            .find_open(&spec().repo, "fabricate/T-1")
            .unwrap(),
        None
    );
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(log.contains("from-file"), "{log}");
    assert!(!log.contains("inherited"), "{log}");
    assert!(
        !log.contains("tok-from-file"),
        "the token must not be written to the log: {log}"
    );
}

/// Restores a process environment variable when dropped, so a test that
/// overrides `GH_TOKEN` cannot leak a sentinel (or the original) into
/// other tests. Holding `ENV_LOCK` for the guard's life keeps those tests
/// from interleaving.
static ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

struct EnvGuard {
    saved: Vec<(&'static str, Option<std::ffi::OsString>)>,
    _lock: std::sync::MutexGuard<'static, ()>,
}

impl EnvGuard {
    fn lock() -> Self {
        let _lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        Self {
            saved: Vec::new(),
            _lock,
        }
    }

    fn set(&mut self, key: &'static str, value: &str) {
        self.saved.push((key, std::env::var_os(key)));
        std::env::set_var(key, value);
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (key, old) in self.saved.drain(..).rev() {
            match old {
                Some(v) => std::env::set_var(key, v),
                None => std::env::remove_var(key),
            }
        }
    }
}

#[test]
fn an_already_open_pull_request_for_the_branch_is_found() {
    let r = rig(
        "github",
        "echo '[{\"number\":3,\"url\":\"https://github.com/o/n/pull/3\"}]'",
        Some("t"),
    );
    let pr = forge_for(&r.cfg)
        .unwrap()
        .find_open(&spec().repo, "fabricate/T-1")
        .unwrap();
    assert_eq!(
        pr,
        Some(PullRequest {
            number: Some(3),
            url: "https://github.com/o/n/pull/3".into()
        })
    );
}

#[test]
fn a_token_that_cannot_do_it_is_reported_as_refused_and_never_echoed() {
    let r = rig(
        "github",
        "echo 'HTTP 403: Resource not accessible by personal access token (secret-abc)' >&2; exit 1",
        Some("secret-abc"),
    );
    let err = forge_for(&r.cfg).unwrap().open(&spec()).unwrap_err();
    let ForgeError::Refused(msg) = &err else {
        panic!("{err:?}")
    };
    assert!(msg.contains("403"), "{msg}");
    assert!(!msg.contains("secret-abc"), "{msg}");
    assert!(msg.contains("[redacted]"), "{msg}");
    assert!(!format!("{err:?}{err}").contains("secret-abc"));
}

#[test]
fn another_gh_failure_is_a_plain_failure() {
    let r = rig(
        "github",
        "echo 'network is down' >&2; exit 1",
        Some("tok-xyz"),
    );
    let err = forge_for(&r.cfg).unwrap().open(&spec()).unwrap_err();
    assert!(
        matches!(err, ForgeError::Failed(ref m) if m.contains("network is down")),
        "{err:?}"
    );
}

#[test]
fn github_reads_an_issue() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'issue view') echo '{{\"number\":12,\"title\":\"T-12: Fix the bug\",\"body\":\"the body\",\"labels\":[{{\"name\":\"bug\",\"id\":\"1\"}},{{\"name\":\"core\"}}]}}';; 'pr list') echo '[]';; esac"
        ),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    let issue = f.issue(&spec().repo, 12).unwrap();
    assert_eq!(
        issue,
        Issue {
            number: 12,
            title: "T-12: Fix the bug".into(),
            body: "the body".into(),
            labels: vec!["bug".into(), "core".into()],
        }
    );
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains("issue view 12 --repo o/n --json number,title,body,labels"),
        "{log}"
    );
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// The GitHub adapter lists the open issues with one read-only `gh issue
/// list` call, issues only, never pull requests. Each issue is parsed into
/// a `ListedIssue`: the label names, `created_at` from `createdAt` (ISO
/// 8601, so string order is time order), and the milestone title and due
/// date when the issue has a milestone with one, `None`/`None` otherwise.
/// The token reaches `gh` only in its environment, never on its command
/// line.
#[test]
fn github_lists_open_issues_with_gh() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'issue list') echo '[{{\"number\":12,\"title\":\"T-12: Fix the bug\",\"labels\":[{{\"name\":\"ready\"}},{{\"name\":\"core\"}}],\"createdAt\":\"2026-12-01T10:00:00Z\",\"milestone\":{{\"title\":\"v1\",\"dueOn\":\"2026-12-31\"}}}},{{\"number\":7,\"title\":\"T-7: Add the feature\",\"labels\":[],\"createdAt\":\"2026-11-20T08:30:00Z\",\"milestone\":null}}]';; esac"
        ),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    assert_eq!(
        f.list_issues(&spec().repo, None).unwrap(),
        vec![
            ListedIssue {
                number: 12,
                title: "T-12: Fix the bug".into(),
                labels: vec!["ready".into(), "core".into()],
                created_at: "2026-12-01T10:00:00Z".into(),
                milestone: Some("v1".into()),
                milestone_due: Some("2026-12-31".into()),
            },
            ListedIssue {
                number: 7,
                title: "T-7: Add the feature".into(),
                labels: Vec::new(),
                created_at: "2026-11-20T08:30:00Z".into(),
                milestone: None,
                milestone_due: None,
            },
        ]
    );
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains(
            "issue list --repo o/n --state open --limit 1000 --json number,title,labels,createdAt,milestone"
        ),
        "{log}"
    );
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// `list_issues` with a label runs the same read-only `gh issue list`
/// call with `--label <label>` appended.
#[test]
fn list_issues_with_a_label_passes_the_label_flag() {
    let r = rig(
        "github",
        &format!("{LOG}case \"$1 $2\" in 'issue list') echo '[]';; esac"),
        Some("tok-123"),
    );
    forge_for(&r.cfg)
        .unwrap()
        .list_issues(&spec().repo, Some("ready"))
        .unwrap();
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains(
            "issue list --repo o/n --state open --limit 1000 --json number,title,labels,createdAt,milestone --label ready"
        ),
        "{log}"
    );
}

/// An empty `gh issue list` answer is an empty list, not an error.
#[test]
fn an_empty_issue_list_is_an_empty_vec() {
    let r = rig(
        "github",
        &format!("{LOG}case \"$1 $2\" in 'issue list') echo '[]';; esac"),
        Some("tok-123"),
    );
    assert_eq!(
        forge_for(&r.cfg)
            .unwrap()
            .list_issues(&spec().repo, None)
            .unwrap(),
        Vec::new()
    );
}

/// A forge refusal (401/403) on the issue list is `Refused`, with the
/// token scrubbed.
#[test]
fn github_issue_list_refused_is_refused() {
    let r = rig(
        "github",
        &format!(
            "{LOG}echo 'HTTP 403: Resource not accessible by personal access token (tok-403)' >&2; exit 1"
        ),
        Some("tok-403"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .list_issues(&spec().repo, None)
        .unwrap_err();
    let ForgeError::Refused(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("403"), "{m}");
    assert!(!m.contains("tok-403"), "{m}");
}

/// A forge that does not list issues keeps the trait's default: it
/// reports `Unsupported` without touching the forge at all.
#[test]
fn a_forge_that_does_not_list_issues_reports_unsupported() {
    let err = NoIssueForge.list_issues(&spec().repo, None).unwrap_err();
    assert_eq!(
        err,
        ForgeError::Unsupported("this forge cannot list issues".into())
    );
}

#[test]
fn the_github_adapter_posts_a_comment_with_gh() {
    let r = rig(
        "github",
        &format!("{LOG}case \"$1 $2\" in 'issue comment') exit 0;; 'pr list') echo '[]';; esac"),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    f.comment(&spec().repo, 7, "looks good").unwrap();
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains("issue comment 7 --repo o/n --body looks good"),
        "{log}"
    );
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// The GitHub adapter merges a pull request with `gh pr merge`. The
/// `rebase` method runs `gh pr merge <number> --repo <owner>/<name>
/// --rebase`; the token reaches `gh` only in its environment, never on its
/// command line.
#[test]
fn the_github_adapter_merges_a_pull_request_with_rebase() {
    let r = rig(
        "github",
        &format!("{LOG}case \"$1 $2\" in 'pr merge') exit 0;; esac"),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    f.merge_pr(&spec().repo, 7, MergeMethod::Rebase).unwrap();
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(log.contains("pr merge 7 --repo o/n --rebase"), "{log}");
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// The `merge` method runs `gh pr merge <number> --repo <owner>/<name>
/// --merge`; the token reaches `gh` only in its environment, never on its
/// command line.
#[test]
fn merge_pr_with_merge_method_calls_gh_pr_merge_merge() {
    let r = rig(
        "github",
        &format!("{LOG}case \"$1 $2\" in 'pr merge') exit 0;; esac"),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    f.merge_pr(&spec().repo, 7, MergeMethod::Merge).unwrap();
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(log.contains("pr merge 7 --repo o/n --merge"), "{log}");
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// A forge refusal (401/403) on the merge is `Refused`, reported with the
/// token scrubbed, and not retried with another credential: exactly one
/// `pr merge` call, the token nowhere in the log.
#[test]
fn a_refused_merge_is_refused_and_not_retried() {
    let r = rig(
        "github",
        &format!(
            "{LOG}echo 'HTTP 403: Resource not accessible by personal access token (tok-403)' >&2; exit 1"
        ),
        Some("tok-403"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .merge_pr(&spec().repo, 7, MergeMethod::Rebase)
        .unwrap_err();
    let ForgeError::Refused(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("403"), "{m}");
    assert!(!m.contains("tok-403"), "{m}");
    assert!(m.contains("[redacted]"), "{m}");
    assert!(!format!("{err:?}{err}").contains("tok-403"));
    // The merge was refused; it was not retried with another credential.
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    let merges: Vec<&str> = log.lines().filter(|l| l.starts_with("pr merge")).collect();
    assert_eq!(merges, vec!["pr merge 7 --repo o/n --rebase"], "{log}");
    assert!(
        !log.contains("tok-403"),
        "the token must not be in the log: {log}"
    );
}

/// The GitHub adapter closes an issue with `gh issue close`. The token
/// reaches `gh` only in its environment, never on its command line.
#[test]
fn the_github_adapter_closes_an_issue_with_gh() {
    let r = rig(
        "github",
        &format!("{LOG}case \"$1 $2\" in 'issue close') exit 0;; esac"),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    f.close_issue(&spec().repo, 12).unwrap();
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(log.contains("issue close 12 --repo o/n"), "{log}");
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// A forge refusal (401/403) on the issue close is `Refused`, with the
/// token scrubbed to `[redacted]` and nowhere in the message or its
/// `Debug` form.
#[test]
fn a_failed_issue_close_returns_the_error() {
    let r = rig(
        "github",
        &format!(
            "{LOG}echo 'HTTP 403: Resource not accessible by personal access token (tok-403)' >&2; exit 1"
        ),
        Some("tok-403"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .close_issue(&spec().repo, 12)
        .unwrap_err();
    let ForgeError::Refused(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("403"), "{m}");
    assert!(!m.contains("tok-403"), "{m}");
    assert!(m.contains("[redacted]"), "{m}");
    assert!(!format!("{err:?}{err}").contains("tok-403"));
}

/// The forge folds the check runs and the commit statuses of a pull
/// request head's SHA into one result. The fake `gh` answers the two
/// read-only `api` calls with one failing and one passing entry each;
/// the fold reports exactly the two failures, by name and URL, and the
/// token reaches `gh` only in its environment, never on its command line.
#[test]
fn the_forge_folds_check_runs_and_statuses_into_one_result() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'api repos/o/n/commits/deadbeef/statuses') echo '[{{\"state\":\"failure\",\"context\":\"ci/build\",\"target_url\":\"https://ci.example.com/build/7\"}},{{\"state\":\"success\",\"context\":\"ci/lint\",\"target_url\":\"https://ci.example.com/lint/7\"}}]';; 'api repos/o/n/commits/deadbeef/check-runs') echo '{{\"total_count\":2,\"check_runs\":[{{\"name\":\"CI / test\",\"status\":\"completed\",\"conclusion\":\"failure\",\"html_url\":\"https://github.com/o/n/runs/7\"}},{{\"name\":\"CI / lint\",\"status\":\"completed\",\"conclusion\":\"success\",\"html_url\":\"https://github.com/o/n/runs/8\"}}]}}';; esac"
        ),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    assert_eq!(
        f.ci_status(&spec().repo, "deadbeef").unwrap(),
        CiStatus::Failed {
            failing: vec![
                CiCheck {
                    name: "ci/build".into(),
                    url: "https://ci.example.com/build/7".into(),
                },
                CiCheck {
                    name: "CI / test".into(),
                    url: "https://github.com/o/n/runs/7".into(),
                },
            ],
        }
    );
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/statuses"),
        "{log}"
    );
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/check-runs"),
        "{log}"
    );
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// While a check run is queued or in progress, the fold reports
/// `Pending`, even beside passing entries.
#[test]
fn a_queued_or_running_check_folds_to_pending() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'api repos/o/n/commits/deadbeef/statuses') echo '[{{\"state\":\"success\",\"context\":\"ci/lint\",\"target_url\":\"https://ci.example.com/lint/7\"}}]';; 'api repos/o/n/commits/deadbeef/check-runs') echo '{{\"total_count\":2,\"check_runs\":[{{\"name\":\"CI / test\",\"status\":\"in_progress\",\"conclusion\":null,\"html_url\":\"https://github.com/o/n/runs/7\"}},{{\"name\":\"CI / lint\",\"status\":\"completed\",\"conclusion\":\"success\",\"html_url\":\"https://github.com/o/n/runs/8\"}}]}}';; esac"
        ),
        Some("tok-123"),
    );
    assert_eq!(
        forge_for(&r.cfg)
            .unwrap()
            .ci_status(&spec().repo, "deadbeef")
            .unwrap(),
        CiStatus::Pending
    );
}

#[test]
fn all_green_checks_and_statuses_fold_to_passed() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'api repos/o/n/commits/deadbeef/statuses') echo '[{{\"state\":\"success\",\"context\":\"ci/lint\",\"target_url\":\"https://ci.example.com/lint/7\"}}]';; 'api repos/o/n/commits/deadbeef/check-runs') echo '{{\"total_count\":1,\"check_runs\":[{{\"name\":\"CI / test\",\"status\":\"completed\",\"conclusion\":\"success\",\"html_url\":\"https://github.com/o/n/runs/7\"}}]}}';; esac"
        ),
        Some("tok-123"),
    );
    assert_eq!(
        forge_for(&r.cfg)
            .unwrap()
            .ci_status(&spec().repo, "deadbeef")
            .unwrap(),
        CiStatus::Passed
    );
}

#[test]
fn no_check_runs_and_no_statuses_fold_to_none() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'api repos/o/n/commits/deadbeef/statuses') echo '[]';; 'api repos/o/n/commits/deadbeef/check-runs') echo '{{\"total_count\":0,\"check_runs\":[]}}';; esac"
        ),
        Some("tok-123"),
    );
    assert_eq!(
        forge_for(&r.cfg)
            .unwrap()
            .ci_status(&spec().repo, "deadbeef")
            .unwrap(),
        CiStatus::None
    );
}

/// A `gh` 403 on the CI read is `Refused`, reported, and not retried with
/// another credential: the second read-only call is never made.
#[test]
fn a_refused_ci_read_is_refused_and_not_retried() {
    let r = rig(
        "github",
        &format!(
            "{LOG}echo 'HTTP 403: Resource not accessible by personal access token' >&2; exit 1"
        ),
        Some("tok-403"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .ci_status(&spec().repo, "deadbeef")
        .unwrap_err();
    let ForgeError::Refused(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("403"), "{m}");
    // The first read was refused; the second was never made.
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    let api: Vec<&str> = log.lines().filter(|l| l.starts_with("api ")).collect();
    assert_eq!(
        api,
        vec!["api repos/o/n/commits/deadbeef/statuses"],
        "{log}"
    );
}

/// `Forge::ci_checks` reports one entry per commit status and per check
/// run of the SHA, statuses first, each with its `name`, `url` and
/// outcome, through the same two read-only `api` calls as `ci_status`; the
/// token reaches `gh` only in its environment, never on its command line.
#[test]
fn the_forge_reports_each_check_run_and_status_with_its_outcome() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'api repos/o/n/commits/deadbeef/statuses') echo '[{{\"state\":\"failure\",\"context\":\"ci/build\",\"target_url\":\"https://ci.example.com/build/7\"}},{{\"state\":\"success\",\"context\":\"ci/lint\",\"target_url\":\"https://ci.example.com/lint/7\"}}]';; 'api repos/o/n/commits/deadbeef/check-runs') echo '{{\"total_count\":2,\"check_runs\":[{{\"name\":\"CI / test\",\"status\":\"completed\",\"conclusion\":\"failure\",\"html_url\":\"https://github.com/o/n/runs/7\"}},{{\"name\":\"CI / lint\",\"status\":\"completed\",\"conclusion\":\"success\",\"html_url\":\"https://github.com/o/n/runs/8\"}}]}}';; esac"
        ),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    assert_eq!(
        f.ci_checks(&spec().repo, "deadbeef").unwrap(),
        vec![
            CiCheckEntry {
                name: "ci/build".into(),
                url: "https://ci.example.com/build/7".into(),
                outcome: CiCheckOutcome::Failed,
            },
            CiCheckEntry {
                name: "ci/lint".into(),
                url: "https://ci.example.com/lint/7".into(),
                outcome: CiCheckOutcome::Passed,
            },
            CiCheckEntry {
                name: "CI / test".into(),
                url: "https://github.com/o/n/runs/7".into(),
                outcome: CiCheckOutcome::Failed,
            },
            CiCheckEntry {
                name: "CI / lint".into(),
                url: "https://github.com/o/n/runs/8".into(),
                outcome: CiCheckOutcome::Passed,
            },
        ]
    );
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/statuses"),
        "{log}"
    );
    assert!(
        log.contains("api repos/o/n/commits/deadbeef/check-runs"),
        "{log}"
    );
    assert!(log.contains("token-set"), "{log}");
    assert!(
        !log.contains("tok-123"),
        "the token must not be an argument: {log}"
    );
}

/// A check run that concluded `timed_out` is reported `timed_out`, and a
/// commit status is never `timed_out`: beside a `timed_out` run, a failing
/// status is `failed`.
#[test]
fn a_timed_out_check_run_is_timed_out_and_statuses_are_never_timed_out() {
    let r = rig(
        "github",
        &format!(
            "{LOG}case \"$1 $2\" in 'api repos/o/n/commits/deadbeef/statuses') echo '[{{\"state\":\"failure\",\"context\":\"ci/build\",\"target_url\":\"https://ci.example.com/build/7\"}}]';; 'api repos/o/n/commits/deadbeef/check-runs') echo '{{\"total_count\":1,\"check_runs\":[{{\"name\":\"CI / test\",\"status\":\"completed\",\"conclusion\":\"timed_out\",\"html_url\":\"https://github.com/o/n/runs/7\"}}]}}';; esac"
        ),
        Some("tok-123"),
    );
    let f = forge_for(&r.cfg).unwrap();
    let checks = f.ci_checks(&spec().repo, "deadbeef").unwrap();
    assert_eq!(
        checks,
        vec![
            CiCheckEntry {
                name: "ci/build".into(),
                url: "https://ci.example.com/build/7".into(),
                outcome: CiCheckOutcome::Failed,
            },
            CiCheckEntry {
                name: "CI / test".into(),
                url: "https://github.com/o/n/runs/7".into(),
                outcome: CiCheckOutcome::TimedOut,
            },
        ]
    );
    // The commit-status entry is `failed`, never `timed_out`.
    let status = checks.iter().find(|c| c.name == "ci/build").unwrap();
    assert_eq!(status.outcome, CiCheckOutcome::Failed);
}

/// A `gh` 403 on the `ci_checks` read is `Refused`, reported, and not
/// retried with another credential: the check-runs read is never made.
#[test]
fn a_refused_ci_checks_read_is_refused_and_not_retried() {
    let r = rig(
        "github",
        &format!(
            "{LOG}echo 'HTTP 403: Resource not accessible by personal access token' >&2; exit 1"
        ),
        Some("tok-403"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .ci_checks(&spec().repo, "deadbeef")
        .unwrap_err();
    let ForgeError::Refused(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("403"), "{m}");
    // The first read was refused; the check-runs read was never made.
    let log = std::fs::read_to_string(r.dir.path().join("gh.log")).unwrap();
    let api: Vec<&str> = log.lines().filter(|l| l.starts_with("api ")).collect();
    assert_eq!(
        api,
        vec!["api repos/o/n/commits/deadbeef/statuses"],
        "{log}"
    );
}

/// Read-only, against the real `gh` and the real GitHub. Off unless
/// `FABRICATE_REAL_GH_REPO=owner/name` is set (and `gh` is signed in); it
/// opens nothing. Run: `FABRICATE_REAL_GH_REPO=tomtom87/fabricate cargo test
/// -p fabricate-core --test forge real_gh_read_only`.
#[test]
fn real_gh_read_only_ci_status_is_folded() {
    let Ok(slug) = std::env::var("FABRICATE_REAL_GH_REPO") else {
        return;
    };
    let (owner, name) = slug.split_once('/').expect("owner/name");
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config::from_toml_str(&format!(
        "[factory]\nname = \"real\"\nstate_root = \"{r}/state\"\n\n[repo]\nforge = \"github\"\nowner = \"{owner}\"\nname = \"{name}\"\ncheckout = \"{r}\"\n",
        r = dir.path().display()
    ))
    .unwrap();
    let forge = forge_for(&cfg).unwrap();
    let repo = RepoRef {
        owner: owner.into(),
        name: name.into(),
    };
    // The API accepts a branch name where a SHA goes; resolve the default
    // branch read-only.
    let out = std::process::Command::new("gh")
        .args([
            "api",
            &format!("repos/{owner}/{name}"),
            "--jq",
            ".default_branch",
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "cannot resolve the default branch: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let branch = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    let status = forge.ci_status(&repo, &branch).unwrap();
    if let CiStatus::Failed { failing } = &status {
        for c in failing {
            assert!(!c.name.is_empty(), "{status:?}");
            assert!(!c.url.is_empty(), "{status:?}");
        }
    }
}

#[test]
fn github_issue_with_null_body_and_no_labels() {
    let r = rig(
        "github",
        "case \"$1 $2\" in 'issue view') echo '{\"number\":5,\"title\":\"T-5: No body\",\"body\":null,\"labels\":[]}';; esac",
        Some("t"),
    );
    let issue = forge_for(&r.cfg).unwrap().issue(&spec().repo, 5).unwrap();
    assert_eq!(
        issue,
        Issue {
            number: 5,
            title: "T-5: No body".into(),
            body: String::new(),
            labels: Vec::new(),
        }
    );
}

#[test]
fn github_issue_refused_is_refused() {
    let r = rig(
        "github",
        "echo 'HTTP 403: Resource not accessible by personal access token' >&2; exit 1",
        Some("tok-403"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .issue(&spec().repo, 9)
        .unwrap_err();
    let ForgeError::Refused(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("403"), "{m}");
}

/// A forge that does not read issues keeps the trait's default: it reports
/// `Unsupported` without touching the forge at all.
struct NoIssueForge;

impl Forge for NoIssueForge {
    fn name(&self) -> &str {
        "no-issue"
    }
    fn find_open(&self, _: &RepoRef, _: &str) -> Result<Option<PullRequest>, ForgeError> {
        Ok(None)
    }
    fn open(&self, _: &PullRequestSpec) -> Result<PullRequest, ForgeError> {
        Err(ForgeError::Unsupported("no open".into()))
    }
}

#[test]
fn a_forge_that_does_not_read_issues_reports_unsupported() {
    let err = NoIssueForge.issue(&spec().repo, 1).unwrap_err();
    assert_eq!(
        err,
        ForgeError::Unsupported("this forge cannot read issues".into())
    );
}

#[test]
fn a_forge_without_an_adapter_is_unsupported() {
    let r = rig("gitlab", "exit 0", None);
    match forge_for(&r.cfg) {
        Err(ForgeError::Unsupported(m)) => assert!(m.contains("gitlab"), "{m}"),
        Err(e) => panic!("{e:?}"),
        Ok(_) => panic!("gitlab has no adapter yet"),
    }
}

#[test]
fn an_unresolvable_token_reference_is_named_but_nothing_is_run() {
    let r = rig("github", "echo ran >> \"$(dirname \"$0\")/ran\"", None);
    // `script()` runs the fake once to be sure it is executable.
    let _ = std::fs::remove_file(r.dir.path().join("ran"));
    let err = forge_for(&r.cfg).err().expect("no token file");
    let ForgeError::Failed(m) = &err else {
        panic!("{err:?}")
    };
    assert!(m.contains("forge_token"), "{m}");
    assert!(!r.dir.path().join("ran").exists());
}

// The next three pin the adapter to what real `gh` 2.103.0 printed on
// 2026-12-03 against tomtom87/fabricate (docs/forge-probe.md). The fake gh
// prints those exact words, so a change in how errors are classified is
// caught here and not only against GitHub.

#[test]
fn real_gh_bad_credentials_text_is_refused() {
    let r = rig(
        "github",
        "echo 'HTTP 401: Bad credentials (https://api.github.com/graphql)' >&2; echo 'Try authenticating with:  gh auth login -h github.com' >&2; exit 1",
        Some("tok-probe-9"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .find_open(&spec().repo, "fabricate/T-1")
        .unwrap_err();
    assert!(
        matches!(err, ForgeError::Refused(ref m) if m.contains("401")),
        "{err:?}"
    );
}

#[test]
fn real_gh_missing_or_hidden_repository_text_is_a_failure_not_a_refusal() {
    // GitHub answers the same way for a repository that does not exist and
    // one the token cannot see, so the adapter cannot call it a refusal.
    let r = rig(
        "github",
        "echo \"GraphQL: Could not resolve to a Repository with the name 'o/n'. (repository)\" >&2; exit 1",
        Some("tok-probe-9"),
    );
    let err = forge_for(&r.cfg)
        .unwrap()
        .find_open(&spec().repo, "fabricate/T-1")
        .unwrap_err();
    assert!(
        matches!(err, ForgeError::Failed(ref m) if m.contains("Could not resolve to a Repository")),
        "{err:?}"
    );
}

#[test]
fn real_gh_create_failure_for_a_missing_branch_is_a_failure() {
    let r = rig(
        "github",
        "echo \"pull request create failed: GraphQL: Head sha can't be blank, Base sha can't be blank, No commits between main and fabricate/T-1, Head ref must be a branch (createPullRequest)\" >&2; exit 1",
        Some("tok-probe-9"),
    );
    let err = forge_for(&r.cfg).unwrap().open(&spec()).unwrap_err();
    assert!(
        matches!(err, ForgeError::Failed(ref m) if m.contains("No commits between")),
        "{err:?}"
    );
}

/// Read-only, against the real `gh` and the real GitHub. Off unless
/// `FABRICATE_REAL_GH_REPO=owner/name` is set (and `gh` is signed in); it
/// opens nothing. Run: `FABRICATE_REAL_GH_REPO=tomtom87/fabricate cargo test
/// -p fabricate-core --test forge real_gh_read_only`.
#[test]
fn real_gh_read_only_listing_matches_what_the_adapter_parses() {
    let Ok(slug) = std::env::var("FABRICATE_REAL_GH_REPO") else {
        return;
    };
    let (owner, name) = slug.split_once('/').expect("owner/name");
    let dir = tempfile::tempdir().unwrap();
    let cfg = Config::from_toml_str(&format!(
        "[factory]\nname = \"real\"\nstate_root = \"{r}/state\"\n\n[repo]\nforge = \"github\"\nowner = \"{owner}\"\nname = \"{name}\"\ncheckout = \"{r}\"\n",
        r = dir.path().display()
    ))
    .unwrap();
    let forge = forge_for(&cfg).unwrap();
    let repo = RepoRef {
        owner: owner.into(),
        name: name.into(),
    };
    // No such branch: the real output is `[]`, which is "none".
    assert_eq!(
        forge
            .find_open(&repo, "fabricate/no-such-branch-for-a-probe")
            .unwrap(),
        None
    );
    // A repository that does not exist: a plain failure, with GitHub's words.
    let nope = RepoRef {
        owner: owner.into(),
        name: "no-such-repo-for-a-probe".into(),
    };
    assert!(matches!(
        forge.find_open(&nope, "x").unwrap_err(),
        ForgeError::Failed(ref m) if m.contains("Could not resolve to a Repository")
    ));
}
