#![cfg(unix)]
//! The forge adapter interface and its GitHub implementation, driven by
//! the `gh` CLI. A fake `gh` script stands in for GitHub.

mod common;
use common::script;

use fabricate_core::config::Config;
use fabricate_core::forge::{forge_for, ForgeError, PullRequest, PullRequestSpec, RepoRef};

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
