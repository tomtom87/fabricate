use std::path::Path;

use fabricate_core::config::{Config, WorktreeBackend};

const BASE: &str = r#"
[factory]
name = "t"
state_root = "state"
"#;

#[test]
fn worktree_sections_are_optional_with_sensible_defaults() {
    let cfg = Config::from_toml_str(BASE).unwrap();
    assert_eq!(cfg.worktrees.backend, WorktreeBackend::Auto);
    assert_eq!(cfg.worktrees.root, None);
    assert_eq!(cfg.worktrees_root(), Path::new("state/worktrees"));
    assert_eq!(cfg.tools.git(), "git");
    assert_eq!(cfg.tools.coworktree(), "git-coworktree");
    assert_eq!(cfg.tools.cp(), "cp");
    assert_eq!(cfg.repo.as_ref().and_then(|r| r.checkout.as_ref()), None);
}

#[test]
fn parses_checkout_worktrees_and_tools() {
    let cfg = Config::from_toml_str(&format!(
        r#"{BASE}
[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "/srv/repo"

[worktrees]
root = "/srv/wt"
backend = "plain"

[tools]
git = "/opt/git/bin/git"
coworktree = "/opt/bin/git-coworktree"
cp = "/opt/bin/gcp"
"#
    ))
    .unwrap();
    assert_eq!(
        cfg.repo.as_ref().unwrap().checkout.as_deref(),
        Some(Path::new("/srv/repo"))
    );
    assert_eq!(cfg.worktrees.backend, WorktreeBackend::Plain);
    assert_eq!(cfg.worktrees_root(), Path::new("/srv/wt"));
    assert_eq!(cfg.tools.git(), "/opt/git/bin/git");
    assert_eq!(cfg.tools.coworktree(), "/opt/bin/git-coworktree");
    assert_eq!(cfg.tools.cp(), "/opt/bin/gcp");
}

#[test]
fn an_unknown_backend_or_field_is_rejected() {
    for bad in [
        "[worktrees]\nbackend = \"fastest\"",
        "[worktrees]\nnope = 1",
        "[tools]\ngti = \"git\"",
    ] {
        assert!(
            Config::from_toml_str(&format!("{BASE}\n{bad}\n")).is_err(),
            "{bad}"
        );
    }
}

#[test]
fn relative_paths_resolve_against_the_config_directory() {
    let mut cfg = Config::from_toml_str(&format!(
        r#"{BASE}
[repo]
forge = "github"
owner = "o"
name = "n"
checkout = "code/repo"

[worktrees]
root = "wt"
"#
    ))
    .unwrap();
    cfg.resolve_paths(Path::new("/etc/fab"));
    assert_eq!(cfg.factory.state_root, Path::new("/etc/fab/state"));
    assert_eq!(
        cfg.repo.as_ref().unwrap().checkout.as_deref(),
        Some(Path::new("/etc/fab/code/repo"))
    );
    assert_eq!(cfg.worktrees_root(), Path::new("/etc/fab/wt"));
}

#[test]
fn absolute_paths_and_the_default_root_are_left_alone() {
    let mut cfg = Config::from_toml_str(
        "[factory]\nname = \"t\"\nstate_root = \"/var/fab\"\n\n[worktrees]\nroot = \"/var/wt\"\n",
    )
    .unwrap();
    cfg.resolve_paths(Path::new("/etc/fab"));
    assert_eq!(cfg.factory.state_root, Path::new("/var/fab"));
    assert_eq!(cfg.worktrees_root(), Path::new("/var/wt"));
    let mut dflt = Config::from_toml_str(BASE).unwrap();
    dflt.resolve_paths(Path::new("/etc/fab"));
    assert_eq!(dflt.worktrees_root(), Path::new("/etc/fab/state/worktrees"));
}

#[test]
fn a_tool_given_as_a_relative_path_resolves_against_the_config_directory() {
    let mut cfg = Config::from_toml_str(&format!(
        "{BASE}\n[tools]\ngh = \"tools/gh\"\ngit = \"git\"\ncp = \"/bin/cp\"\n"
    ))
    .unwrap();
    cfg.resolve_paths(Path::new("/etc/fab"));
    // A path is made absolute; a bare name still means "look on PATH".
    assert_eq!(cfg.tools.gh(), "/etc/fab/tools/gh");
    assert_eq!(cfg.tools.git(), "git");
    assert_eq!(cfg.tools.cp(), "/bin/cp");
}
